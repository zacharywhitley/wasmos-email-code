// M15.7 — shared browser:webgpu/gpu@0.9.0 test-harness shim.
//
// # What this is
//
// A JS-side satisfier for the fork's `test/{toy,encoder,decoder}_webgpu_test.wasm`
// modules (see `~/git/tegmentum/tvm-rt-wasm/test/*.c`), which import
// `browser:webgpu/gpu@0.9.0` at wit-bindgen-c canonical-ABI shapes.
// Each of the 34 imports (23 methods + 11 [resource-drop] slots) is
// implemented here: ABI-decode params from wasm linear memory, dispatch
// into a `WebGpuHost` (from `web/src/runtime/webgpu-host-impl.js`), then
// ABI-encode results back into the wasm-supplied ret area.
//
// # Positioning relative to the router
//
// The composed-pipeline path (runtime-tvm-webgpu.test.mjs) routes through
// `web/src/runtime/speech.js::makeWebGpuRuntimeRouter`, which lowers frames
// via `wasmos-browser`'s codec. This shim targets the SAME 23-method
// browser:webgpu/gpu@0.9.0 surface but at the canonical-ABI byte level,
// because the M14/M15 fork test drivers are plain wasm32-wasi modules —
// not composed components — and speak the raw calling convention.
//
// The M15 API-mapping doc (docs/milestone-15-api-mapping.md) is the
// single source of truth for slot ordering, ret-area layouts, struct
// wire formats, and semantic deltas (no-result-wrap; dynamic-offsets;
// mapped-range readback split). The router and this shim MUST agree
// with that doc; if wire behaviour diverges here vs speech.js one of
// them has drifted from the mapping table.
//
// # Wire summary (per docs/milestone-15-api-mapping.md §7a items)
//
// - `request-adapter(power_pref_is_some, power_pref_val, force_fallback, ret)`:
//   NO result wrapper — ret is `option<adapter>` at [0]=is_some (u8),
//   [4]=handle (i32).
// - `[method]adapter.request-device(params_ptr, ret)`: indirect params
//   (>MAX_FLAT_PARAMS) — self at params_ptr[0..4], rest zero (fork
//   passes required-features=[], required-limits=none). Ret is
//   `result<device, gpu-error>` at [0]=discr, [4]=handle (ok) or
//   [4]=case + [8]=msg_ptr + [12]=msg_len (err).
// - `[method]device.create-command-encoder(device_h) -> i32`: no ret
//   wrap; returns handle directly.
// - Same for `command-encoder.finish` / `.begin-compute-pass`.
// - `[method]device.queue-write-buffer` / `.submit`: no ret wrap; no
//   ret area param at all — fire-and-forget.
// - `[method]command-encoder.copy-buffer-to-buffer`: same — no ret area.
// - `[method]buffer.get-mapped-range(buffer_h, offset, size, ret)`:
//   result<mapped-range, gpu-error> — ret[0]=discr, ret[4]=handle (ok).
// - `[method]mapped-range.read(mr_h, offset, size, ret)`: raw list<u8>
//   — ret[0]=data_ptr (u32), ret[4]=data_len (u32). NO result wrapper.
// - `[method]compute-pass-encoder.set-bind-group(pass_h, index, group_h,
//   dyn_off_ptr, dyn_off_len)`: grew a dynamic-offsets list<u32>
//   parameter. Cognition always passes empty.
// - `buffer-usage` flag bit positions shifted: `storage` is now `1<<7`
//   (was `1<<4`) and `uniform` is `1<<6` (was `1<<5`); `index`, `vertex`,
//   `indirect`, `query-resolve` are new. See mapping doc §3 row 2.
// - `bind-group-layout-entry` wire struct grew from 16 to 40 bytes:
//   binding (u32) + visibility (u8) + pad + ty_discr (u8=0=buffer) +
//   pad + inline buffer-binding-layout { type (u8), has-dyn (u8), pad,
//   min-size.is_some (u8), pad, min-size.val (u64) } = 24 B tail.
// - `bind-group-entry` wire struct grew from 32 to 48 bytes: binding
//   (u32) + pad + resource_discr (u8=0=buffer) + pad + inline
//   buffer-binding { buffer_h (i32), pad, offset (u64), size.is_some
//   (u8), pad, size.val (u64) } = 32 B tail.
//
// Byte layouts match `wgpu_bgl_entry_wire` / `wgpu_bg_entry_wire` in
// the fork's `webgpu_js_impl.c` (verified against wit-bindgen 0.60.0).
//
// # Scratch memory
//
// Wit-bindgen normally imports `cabi_realloc` from the guest so the
// host can allocate wasm-side memory for list<u8> return values
// (mapped-range.read here) and gpu-error string payloads. The fork's
// test wasms don't export `cabi_realloc` — the readback path leaks the
// buffer today (fork docs §14.3 TODO). To keep the harnesses working
// without a WIT redesign, we reserve a bump-scratch region at the top
// of linear memory: grow memory once for headroom, then hand out
// contiguous blocks that stay valid until the wasm run ends.

/**
 * Handle table — resource-drop slots delete; every other create slot
 * mints. u32 index → underlying JS object (GPUAdapter / GPUDevice /
 * GPUBuffer / MappedRange / ...). Handle 0 reserved as "invalid".
 */
export class Handles {
  constructor() { this._next = 1; this._map = new Map(); }
  mint(obj) { const h = this._next++; this._map.set(h, obj); return h; }
  get(h) { return this._map.get(h); }
  drop(h) { this._map.delete(h); }
}

/**
 * Bump-scratch allocator over a wasm `WebAssembly.Memory`. Grows the
 * memory once by `pages` (64 KiB each) at init; subsequent `alloc`
 * calls carve 8-aligned chunks from that region. Wraps back to the
 * base cursor when exhausted — sufficient for the test harnesses
 * (single DtoH readback per output plus the occasional error string).
 */
export class Scratch {
  constructor() { this._base = 0; this._cursor = 0; this._end = 0; }
  init(memory, pages) {
    this._base = memory.buffer.byteLength;
    memory.grow(pages);
    this._cursor = this._base;
    this._end = this._base + pages * 65536;
  }
  alloc(bytes) {
    const aligned = (bytes + 7) & ~7;
    if (this._cursor + aligned > this._end) {
      this._cursor = this._base; // ring — oldest allocation clobbered
    }
    const ptr = this._cursor;
    this._cursor += aligned;
    return ptr;
  }
}

// ─── canonical-ABI ret-area helpers ───────────────────────────────

/** result<_, gpu-error> ok: [0]=0 discr. */
function writeResultOk(dv, retArea) {
  dv.setUint8(retArea, 0);
}
/** result<T=i32 handle, gpu-error> ok: [0]=0 discr, [4..8]=handle. */
function writeResultOkHandle(dv, retArea, handle) {
  dv.setUint8(retArea, 0);
  dv.setInt32(retArea + 4, handle | 0, true);
}
/**
 * result<T, gpu-error> err: [0]=1 discr, [4]=case (u8), [8]=msg_ptr,
 * [12]=msg_len. Writes the message into `scratch` and stashes the
 * pointer/length in the ret area so the fork's `wgpu_wit_forward_error`
 * can memcpy the bytes into `TVMAPISetLastError`.
 */
function writeResultErr(dv, retArea, memory, scratch, caseIdx, message) {
  dv.setUint8(retArea, 1);
  dv.setUint8(retArea + 4, caseIdx | 0);
  const bytes = new TextEncoder().encode(String(message ?? '(no message)'));
  const ptr = scratch.alloc(bytes.byteLength);
  new Uint8Array(memory.buffer, ptr, bytes.byteLength).set(bytes);
  dv.setUint32(retArea + 8, ptr >>> 0, true);
  dv.setUint32(retArea + 12, bytes.byteLength >>> 0, true);
}

/**
 * option<T=i32 handle> raw (no outer result wrapper) — used by the
 * request-adapter ret area under browser:webgpu@0.9.0: [0]=is_some
 * (u8 padded to 4 for the handle's alignment), [4]=handle (i32).
 */
function writeOptionHandleRaw(dv, retArea, handle) {
  if (handle == null) {
    dv.setUint8(retArea, 0);
  } else {
    dv.setUint8(retArea, 1);
    dv.setInt32(retArea + 4, handle | 0, true);
  }
}

/**
 * list<u8> raw (no outer result wrapper) — used by mapped-range.read
 * under browser:webgpu@0.9.0: [0]=ptr (u32), [4]=len (u32).
 */
function writeListU8Raw(dv, retArea, ptr, len) {
  dv.setUint32(retArea + 0, ptr >>> 0, true);
  dv.setUint32(retArea + 4, len >>> 0, true);
}

// ─── error-arm mapping ───────────────────────────────────────────

/**
 * WebGpuHost error tags → browser:webgpu/gpu.gpu-error case index.
 * Order per `variant gpu-error` in wit-packages/browser-webgpu/wit/webgpu.wit:
 *   0=validation, 1=out-of-memory, 2=internal, 3=device-lost, 4=other.
 * Any unknown tag routes to `other`.
 */
const GPU_ERROR_CASE = new Map([
  ['validation', 0],
  ['out-of-memory', 1],
  ['internal', 2],
  ['device-lost', 3],
  ['other', 4],
]);
function gpuErrorCaseIndex(tag) {
  const idx = GPU_ERROR_CASE.get(tag);
  return idx == null ? 4 : idx;
}

// ─── binding-type / binding-resource / buffer-binding-type mapping ─
//
// Per fork/webgpu_js_impl.c enums + docs/milestone-15-api-mapping.md
// §3. `buffer-binding-type` values reorder relative to the retiring
// host:webgpu@0.1.0 (uniform is 0 now, writable storage 1, read-only 2).

/**
 * Decode `bind-group-layout-entry` wire struct (40 bytes, align 8).
 * Fork struct `wgpu_bgl_entry_wire` — see webgpu_js_impl.c comment.
 * Returns the shape `WebGpuHost.createBindGroupLayout` accepts:
 *   `{binding, visibility: {compute:true}, ty: {tag:'buffer', val: {type, hasDynamicOffset, minBindingSize?}}}`.
 */
function decodeBglEntries(dv, ptr, count) {
  const out = [];
  for (let i = 0; i < count; i++) {
    const base = ptr + i * 40;
    const binding = dv.getUint32(base + 0, true);
    const visibilityFlags = dv.getUint8(base + 4);
    const visibility = {
      vertex: !!(visibilityFlags & (1 << 0)),
      fragment: !!(visibilityFlags & (1 << 1)),
      compute: !!(visibilityFlags & (1 << 2)),
    };
    const tyDiscr = dv.getUint8(base + 8);
    // Only 0 (buffer) is emitted by cognition's fork path — matches
    // WGPU_BINDING_TYPE_DISCR_BUFFER. Other arms would need decoders
    // matching the sampler/texture/storage-texture variant payloads.
    if (tyDiscr !== 0) {
      throw new Error(
        `bind-group-layout-entry #${i}: unsupported ty discriminator ${tyDiscr} (cognition only emits buffer arm)`,
      );
    }
    // Nested `buffer-binding-layout` at offset 16 (24 bytes, align 8).
    const bblBase = base + 16;
    const typeByte = dv.getUint8(bblBase + 0);
    const type =
      typeByte === 0 ? 'uniform'
      : typeByte === 1 ? 'storage'
      : typeByte === 2 ? 'read-only-storage'
      : (() => {
          throw new Error(
            `bind-group-layout-entry #${i}: unknown buffer-binding-type ${typeByte}`,
          );
        })();
    const hasDynamicOffset = dv.getUint8(bblBase + 1) !== 0;
    const mbsIsSome = dv.getUint8(bblBase + 8) !== 0;
    const mbsVal = Number(dv.getBigUint64(bblBase + 16, true));
    const bbl = { type, hasDynamicOffset };
    if (mbsIsSome) bbl.minBindingSize = mbsVal;
    out.push({ binding, visibility, ty: { tag: 'buffer', val: bbl } });
  }
  return out;
}

/**
 * Decode `bind-group-entry` wire struct (48 bytes, align 8).
 * Fork struct `wgpu_bg_entry_wire`. Returns the shape
 * `WebGpuHost.createBindGroup` accepts: `{binding, resource:
 * {tag:'buffer', val: {buffer, offset, size?}}}`.
 */
function decodeBgEntries(dv, ptr, count, handles) {
  const out = [];
  for (let i = 0; i < count; i++) {
    const base = ptr + i * 48;
    const binding = dv.getUint32(base + 0, true);
    const resDiscr = dv.getUint8(base + 8);
    if (resDiscr !== 0) {
      throw new Error(
        `bind-group-entry #${i}: unsupported resource discriminator ${resDiscr} (cognition only emits buffer arm)`,
      );
    }
    // Nested `buffer-binding` at offset 16 (32 bytes, align 8).
    const bbBase = base + 16;
    const bufH = dv.getInt32(bbBase + 0, true);
    const offset = dv.getBigUint64(bbBase + 8, true);
    const sizeIsSome = dv.getUint8(bbBase + 16) !== 0;
    const sizeVal = dv.getBigUint64(bbBase + 24, true);
    const bb = { buffer: handles.get(bufH), offset };
    if (sizeIsSome) bb.size = sizeVal;
    out.push({ binding, resource: { tag: 'buffer', val: bb } });
  }
  return out;
}

/**
 * Decode the buffer-usage flag mask (u32) into the object shape
 * `WebGpuHost.createBuffer → decodeBufferUsage` accepts. Bit
 * positions follow browser:webgpu declaration order (mapping doc §3
 * row 2): map-read=1<<0, map-write=1<<1, copy-src=1<<2, copy-dst=1<<3,
 * index=1<<4, vertex=1<<5, uniform=1<<6, storage=1<<7,
 * indirect=1<<8, query-resolve=1<<9. Note the shift vs the retiring
 * host:webgpu@0.1.0's 6-flag ordering (storage was 1<<4).
 */
function decodeBufferUsageMask(mask) {
  return {
    mapRead: !!(mask & (1 << 0)),
    mapWrite: !!(mask & (1 << 1)),
    copySrc: !!(mask & (1 << 2)),
    copyDst: !!(mask & (1 << 3)),
    index: !!(mask & (1 << 4)),
    vertex: !!(mask & (1 << 5)),
    uniform: !!(mask & (1 << 6)),
    storage: !!(mask & (1 << 7)),
    indirect: !!(mask & (1 << 8)),
    queryResolve: !!(mask & (1 << 9)),
  };
}

// ─── Import-table factory ────────────────────────────────────────

/**
 * Build the `browser:webgpu/gpu@0.9.0` import table for
 * `WebAssembly.instantiate`. Bundles a `Handles` table + `Scratch`
 * allocator internally.
 *
 * @param {() => WebAssembly.Memory} getMemory — accessor that returns
 *   the current `WebAssembly.Memory` export. Called on every ABI decode
 *   so buffer-detached-after-grow doesn't stale the view.
 * @param {import('../src/runtime/webgpu-host-impl.js').WebGpuHost} host
 *   — a `WebGpuHost` instance (from `createWebGpuHostImpl()`).
 * @param {Scratch} scratch — bump-scratch allocator. Caller must
 *   `scratch.init(memory, pages)` after instantiation returns the
 *   exported memory.
 * @returns {{ imports: Record<string, Function>, handles: Handles }}
 *   `imports` — pass under key `'browser:webgpu/gpu@0.9.0'` to
 *   `WebAssembly.instantiate`. `handles` — exposed for test-side
 *   inspection if useful.
 */
export function makeBrowserWebGpuImports(getMemory, host, scratch) {
  const handles = new Handles();
  const mem = () => getMemory();
  const dv = () => new DataView(getMemory().buffer);

  // Async import wrapper — turns the JS Promise into a JSPI-suspend
  // point when Node's `WebAssembly.Suspending` is available.
  const suspending = (fn) => {
    if (typeof WebAssembly.Suspending === 'function') {
      return new WebAssembly.Suspending(fn);
    }
    // Fallback for hosts without JSPI — the test will fail at the
    // first async call, but at least the plumbing is loud rather
    // than silent.
    return fn;
  };

  // Wrap a sync WIT-side impl that ends with `retArea`. On JS
  // exception the shim writes a gpu-error::other into the ret area.
  const safeSync = (fn) => (...args) => {
    try {
      fn(...args);
    } catch (e) {
      const retArea = args[args.length - 1];
      writeResultErr(dv(), retArea, mem(), scratch,
        gpuErrorCaseIndex('other'), e?.message ?? String(e));
    }
  };

  const imports = {
    // 0 — request-adapter(options: adapter-options) -> option<adapter>
    //     (no result wrapper).
    'request-adapter': suspending(
      async (powerPrefIsSome, powerPrefVal, forceFallback, retArea) => {
        try {
          // power-preference enum: 0=low-power, 1=high-performance
          // (per browser:webgpu WIT declaration order).
          const options = {
            forceFallbackAdapter: forceFallback !== 0,
          };
          if (powerPrefIsSome) {
            options.powerPreference =
              powerPrefVal === 0 ? 'low-power' : 'high-performance';
          }
          const adapter = await host.requestAdapter(options);
          writeOptionHandleRaw(dv(), retArea,
            adapter ? handles.mint(adapter) : null);
        } catch {
          // Per row 6.9 mapping — request-adapter can't surface an
          // error; JS-side failures collapse into `none`.
          writeOptionHandleRaw(dv(), retArea, null);
        }
      },
    ),

    // 1 — [method]adapter.request-device(desc: device-descriptor)
    //     -> result<device, gpu-error>. Params exceed MAX_FLAT_PARAMS,
    //     so canonical ABI passes them via an indirect params buffer:
    //     self at [0..4], rest zero (fork always sends empty features
    //     + none limits — see WGPU_REQUEST_DEVICE_PARAMS_SIZE comment).
    '[method]adapter.request-device': suspending(async (paramsPtr, retArea) => {
      try {
        const adapterH = dv().getInt32(paramsPtr + 0, true);
        // Pass empty descriptor — host.requestDevice's null-limits
        // branch restores the M14 max-out-adapter-limits pattern.
        const r = await host.requestDevice(
          handles.get(adapterH),
          { requiredFeatures: [], requiredLimits: null },
        );
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      } catch (e) {
        writeResultErr(dv(), retArea, mem(), scratch,
          gpuErrorCaseIndex('other'), e?.message ?? String(e));
      }
    }),

    // ─── [resource-drop]* slots ─────────────────────────────────
    '[resource-drop]adapter': (h) => handles.drop(h),
    '[resource-drop]device': (h) => handles.drop(h),
    '[resource-drop]buffer': (h) => handles.drop(h),
    '[resource-drop]command-encoder': (h) => handles.drop(h),
    '[resource-drop]command-buffer': (h) => handles.drop(h),
    '[resource-drop]mapped-range': (h) => handles.drop(h),
    '[resource-drop]shader-module': (h) => handles.drop(h),
    '[resource-drop]pipeline-layout': (h) => handles.drop(h),
    '[resource-drop]compute-pipeline': (h) => handles.drop(h),
    '[resource-drop]bind-group-layout': (h) => handles.drop(h),
    '[resource-drop]bind-group': (h) => handles.drop(h),
    '[resource-drop]compute-pass-encoder': (h) => handles.drop(h),

    // 4 — [method]device.create-buffer(desc) -> result<buffer, gpu-error>
    '[method]device.create-buffer': safeSync(
      (deviceH, size, usage, mappedAtCreation, retArea) => {
        const usageObj = decodeBufferUsageMask(usage >>> 0);
        const r = host.createBuffer(handles.get(deviceH), {
          size: typeof size === 'bigint' ? size : BigInt(size),
          usage: usageObj,
          mappedAtCreation: mappedAtCreation !== 0,
        });
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 5 — [method]buffer.destroy(self)
    '[method]buffer.destroy': (bufferH) => host.bufferDestroy(handles.get(bufferH)),

    // 7 — [method]device.queue-write-buffer(buf, buffer-offset, data)
    //     — no result wrapper; fire-and-forget.
    '[method]device.queue-write-buffer':
      (deviceH, dstH, dstOff, dataPtr, dataLen) => {
        const bytes = new Uint8Array(mem().buffer, dataPtr, dataLen);
        // Copy out before dispatching — host may hold onto the reference
        // past this call and the buffer will detach on `memory.grow`.
        const copy = new Uint8Array(bytes.byteLength);
        copy.set(bytes);
        host.deviceQueueWriteBuffer(
          handles.get(deviceH),
          handles.get(dstH),
          typeof dstOff === 'bigint' ? dstOff : BigInt(dstOff),
          copy,
        );
      },

    // 8 — [method]device.create-command-encoder(self) -> command-encoder
    //     (no result wrapper; returns handle directly).
    '[method]device.create-command-encoder': (deviceH) => {
      const enc = host.createCommandEncoder(handles.get(deviceH));
      return handles.mint(enc);
    },

    // 9 — [method]command-encoder.copy-buffer-to-buffer(src, srcOff, dst, dstOff, size)
    //     — no result wrapper; fire-and-forget.
    '[method]command-encoder.copy-buffer-to-buffer':
      (encoderH, srcH, srcOff, dstH, dstOff, nbytes) => {
        host.encoderCopyBufferToBuffer(
          handles.get(encoderH),
          handles.get(srcH),
          typeof srcOff === 'bigint' ? srcOff : BigInt(srcOff),
          handles.get(dstH),
          typeof dstOff === 'bigint' ? dstOff : BigInt(dstOff),
          typeof nbytes === 'bigint' ? nbytes : BigInt(nbytes),
        );
      },

    // 10 — [method]command-encoder.finish(self) -> command-buffer
    //     (no result wrapper).
    '[method]command-encoder.finish': (encoderH) => {
      const cb = host.encoderFinish(handles.get(encoderH));
      return handles.mint(cb);
    },

    // 12 — [method]device.submit(buffers: list<command-buffer>)
    //     — no result wrapper.
    '[method]device.submit': (deviceH, cmdsPtr, cmdsLen) => {
      const arr = new Int32Array(mem().buffer, cmdsPtr, cmdsLen);
      const cmdBuffers = Array.from(arr, (h) => handles.get(h));
      host.deviceSubmit(handles.get(deviceH), cmdBuffers);
    },

    // v0.9 additive — device.dispatch-compute-one(pipeline, bind-group,
    // wg-x, wg-y, wg-z). Fuses the create-encoder + begin-pass +
    // set-pipeline + set-bind-group + dispatch + end + finish + submit
    // sequence into one host call. TVM's webgpu_js_impl.c calls this
    // at every unbatched dispatch (5× native win, see memory
    // [[ort_fork_fused_dispatch_verb]]); this shim's legacy bench
    // (bench-tvm-mobilenet-webgpu.mjs, direct wasm loader without
    // adopt-mode routing) needs the entry point to instantiate the
    // fork wasm. Semantics match host-impl's case 37 in speech.js.
    '[method]device.dispatch-compute-one':
      (deviceH, pipelineH, bindGroupH, x, y, z) => {
        const device = handles.get(deviceH);
        const pipeline = handles.get(pipelineH);
        const bindGroup = handles.get(bindGroupH);
        const enc = host.createCommandEncoder(device);
        const pass = host.encoderBeginComputePass(enc);
        host.passSetPipeline(pass, pipeline);
        host.passSetBindGroup(pass, 0, bindGroup, []);
        host.passDispatchWorkgroups(pass, x >>> 0, y >>> 0, z >>> 0);
        host.passEnd(pass);
        const cb = host.encoderFinish(enc);
        host.deviceSubmit(device, [cb]);
      },

    // 13 — [method]buffer.map-async(mode, offset, size)
    //     -> result<_, gpu-error>.
    '[method]buffer.map-async': suspending(
      async (bufferH, mode, offset, size, retArea) => {
        try {
          const modeFlags = {
            read: !!(mode & (1 << 0)),
            write: !!(mode & (1 << 1)),
          };
          const r = await host.bufferMapAsync(
            handles.get(bufferH),
            modeFlags,
            typeof offset === 'bigint' ? offset : BigInt(offset),
            typeof size === 'bigint' ? size : BigInt(size),
          );
          if (r.tag !== 'ok') {
            writeResultErr(dv(), retArea, mem(), scratch,
              gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
            return;
          }
          writeResultOk(dv(), retArea);
        } catch (e) {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex('other'), e?.message ?? String(e));
        }
      },
    ),

    // 14 — [method]buffer.get-mapped-range(offset, size)
    //     -> result<mapped-range, gpu-error>. Returns a handle now;
    //     `mapped-range.read` pulls the bytes.
    '[method]buffer.get-mapped-range': safeSync(
      (bufferH, offset, size, retArea) => {
        const off = typeof offset === 'bigint' ? offset : BigInt(offset);
        const sz = typeof size === 'bigint' ? size : BigInt(size);
        const r = host.bufferGetMappedRange(handles.get(bufferH), off, sz);
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 15 — [method]buffer.unmap(self)
    '[method]buffer.unmap': (bufferH) => host.bufferUnmap(handles.get(bufferH)),

    // 16 — [method]mapped-range.read(offset, size) -> list<u8>
    //     (no result wrapper). Ret area: [0]=data_ptr (u32), [4]=len.
    //     Fork memcpy's out then leaks the ptr (deferred cabi_free
    //     hookup, matches M14 debt).
    '[method]mapped-range.read': (mrH, offset, size, retArea) => {
      const off = typeof offset === 'bigint' ? offset : BigInt(offset);
      const sz = typeof size === 'bigint' ? size : BigInt(size);
      const bytes = host.mappedRangeRead(handles.get(mrH), off, sz);
      const ptr = scratch.alloc(bytes.byteLength);
      new Uint8Array(mem().buffer, ptr, bytes.byteLength).set(bytes);
      writeListU8Raw(dv(), retArea, ptr, bytes.byteLength);
    },

    // 18 — [method]device.create-shader-module(wgsl)
    //     -> result<shader-module, gpu-error>
    '[method]device.create-shader-module': safeSync(
      (deviceH, srcPtr, srcLen, retArea) => {
        const wgsl = new TextDecoder().decode(
          new Uint8Array(mem().buffer, srcPtr, srcLen),
        );
        const r = host.createShaderModule(handles.get(deviceH), wgsl);
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 19 — [method]device.create-bind-group-layout(desc)
    //     -> result<bind-group-layout, gpu-error>
    //     Wire: entries_ptr + entries_len (list<bind-group-layout-entry>).
    //     Descriptor's `entries` field is the only member — the fork
    //     lowers the wrapper by passing the list directly.
    '[method]device.create-bind-group-layout': safeSync(
      (deviceH, entriesPtr, entriesLen, retArea) => {
        const entries = decodeBglEntries(dv(), entriesPtr, entriesLen);
        const r = host.createBindGroupLayout(handles.get(deviceH), { entries });
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 21 — [method]device.create-pipeline-layout(layouts: list<borrow<bgl>>)
    //     -> result<pipeline-layout, gpu-error>
    '[method]device.create-pipeline-layout': safeSync(
      (deviceH, bglPtr, bglLen, retArea) => {
        const bglHandles = new Int32Array(mem().buffer, bglPtr, bglLen);
        const layouts = Array.from(bglHandles, (h) => handles.get(h));
        const r = host.createPipelineLayout(handles.get(deviceH), layouts);
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 22 — [method]device.create-compute-pipeline(desc)
    //     -> result<compute-pipeline, gpu-error>.
    //     Descriptor lowered to 5 flat scalars: module (i32),
    //     entry-point (ptr, len), pipeline-layout-option discriminant
    //     (i32; 0=auto, 1=explicit), pipeline-layout handle (i32,
    //     valid only when discriminant=1).
    '[method]device.create-compute-pipeline': safeSync(
      (deviceH, moduleH, entryPtr, entryLen, layoutVariant, pipelineLayoutH, retArea) => {
        const entryPoint = new TextDecoder().decode(
          new Uint8Array(mem().buffer, entryPtr, entryLen),
        );
        const layout = layoutVariant === 1
          ? { tag: 'explicit', val: handles.get(pipelineLayoutH) }
          : { tag: 'auto', val: null };
        const r = host.createComputePipeline(handles.get(deviceH), {
          compute: { module: handles.get(moduleH), entryPoint },
          layout,
        });
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 23 — [method]device.create-compute-pipelines-async(descs) ->
    //     future<list<result<compute-pipeline, gpu-error>>>.
    //     Descriptors lowered as `list<compute-pipeline-descriptor>`
    //     — a (ptr, count) pair. Each descriptor lays out as 5
    //     scalars (i32 each, 4-byte aligned) mirroring the scalar
    //     create-compute-pipeline sig above:
    //       +0  moduleH
    //       +4  entryPtr
    //       +8  entryLen
    //       +12 layoutVariant (0=auto, 1=explicit)
    //       +16 pipelineLayoutH
    //     = 20 bytes per record.
    //
    // Output list<result<handle, gpu-error>> encoded to a scratch buffer:
    // each 16-byte slot mirrors the scalar result-area layout
    // (writeResultOkHandle / writeResultErr). retArea holds ptr + count.
    //
    // Wrapped as `suspending(async ...)` for JSPI — the wasm caller
    // sees the future resolved synchronously.
    //
    // Added 2026-08-24 to unblock TVM MobileNetV2 WebGPU adopt-mode
    // (58 kernels triggers TVM's batched-pipeline codegen path;
    // encoder's smaller kernel count used the scalar `create-compute-
    // pipeline` seam only). See docs/tvm-mobilenet-webgpu-loader-plan.md.
    '[method]device.create-compute-pipelines-async': suspending(
      async (deviceH, descsPtr, descsLen, retArea) => {
        try {
          const RECORD_SIZE = 20;
          const RESULT_SIZE = 16;
          const view = dv();
          const device = handles.get(deviceH);
          // Decode descriptors from wasm memory.
          const descs = [];
          for (let i = 0; i < descsLen; i++) {
            const base = descsPtr + i * RECORD_SIZE;
            const moduleH = view.getInt32(base + 0, true);
            const entryPtr = view.getUint32(base + 4, true);
            const entryLen = view.getUint32(base + 8, true);
            const layoutVariant = view.getInt32(base + 12, true);
            const pipelineLayoutH = view.getInt32(base + 16, true);
            const entryPoint = new TextDecoder().decode(
              new Uint8Array(mem().buffer, entryPtr, entryLen),
            );
            const layout = layoutVariant === 1
              ? { tag: 'explicit', val: handles.get(pipelineLayoutH) }
              : { tag: 'auto', val: null };
            descs.push({
              compute: { module: handles.get(moduleH), entryPoint },
              layout,
            });
          }
          // Batched host call (already parallelized via Promise.all).
          const results = await host.createComputePipelinesAsync(device, descs);
          // Allocate scratch for the output list; write per-result.
          const outPtr = scratch.alloc(descsLen * RESULT_SIZE);
          const outView = new DataView(mem().buffer);
          for (let i = 0; i < descsLen; i++) {
            const slot = outPtr + i * RESULT_SIZE;
            const r = results[i];
            if (r && r.tag === 'ok') {
              outView.setUint8(slot, 0);
              outView.setInt32(slot + 4, handles.mint(r.val) | 0, true);
            } else {
              outView.setUint8(slot, 1);
              outView.setUint8(slot + 4, gpuErrorCaseIndex(r?.val?.tag) | 0);
              const msg = String(r?.val?.val ?? '(no message)');
              const bytes = new TextEncoder().encode(msg);
              const mptr = scratch.alloc(bytes.byteLength);
              new Uint8Array(mem().buffer, mptr, bytes.byteLength).set(bytes);
              outView.setUint32(slot + 8, mptr >>> 0, true);
              outView.setUint32(slot + 12, bytes.byteLength >>> 0, true);
            }
          }
          // Write list (ptr, len) into the retArea.
          outView.setUint32(retArea + 0, outPtr >>> 0, true);
          outView.setUint32(retArea + 4, descsLen >>> 0, true);
        } catch (e) {
          // No outer result wrapper on this future's payload — but if
          // we can't decode/dispatch, we write an empty list rather
          // than propagate an exception through JSPI. Better error
          // handling is the caller's job on getting empty output.
          const outView = new DataView(mem().buffer);
          outView.setUint32(retArea + 0, 0, true);
          outView.setUint32(retArea + 4, 0, true);
          // eslint-disable-next-line no-console
          console.error(
            `[_webgpu-shim] create-compute-pipelines-async threw: `
            + `${e && e.message ? e.message : e}`,
          );
        }
      },
    ),

    // 26 — [method]device.create-bind-group(desc)
    //     -> result<bind-group, gpu-error>.
    //     Descriptor lowered to 3 flat scalars: layout (i32),
    //     entries_ptr, entries_len.
    '[method]device.create-bind-group': safeSync(
      (deviceH, layoutH, entriesPtr, entriesLen, retArea) => {
        const entries = decodeBgEntries(dv(), entriesPtr, entriesLen, handles);
        const r = host.createBindGroup(handles.get(deviceH), {
          layout: handles.get(layoutH),
          entries,
        });
        if (r.tag !== 'ok') {
          writeResultErr(dv(), retArea, mem(), scratch,
            gpuErrorCaseIndex(r.val?.tag), r.val?.val ?? String(r.val));
          return;
        }
        writeResultOkHandle(dv(), retArea, handles.mint(r.val));
      },
    ),

    // 27 — [method]command-encoder.begin-compute-pass(self) ->
    //     compute-pass-encoder (no result wrapper).
    '[method]command-encoder.begin-compute-pass': (encoderH) => {
      const pass = host.encoderBeginComputePass(handles.get(encoderH));
      return handles.mint(pass);
    },

    // 28 — [method]compute-pass-encoder.set-pipeline(pipeline)
    '[method]compute-pass-encoder.set-pipeline': (passH, pipelineH) =>
      host.passSetPipeline(handles.get(passH), handles.get(pipelineH)),

    // 29 — [method]compute-pass-encoder.set-bind-group(index, group, dynamic-offsets)
    //     Grew a required dynamic-offsets list<u32> parameter (row 6.7).
    //     Fork always passes empty; decode defensively so a non-zero
    //     length is still honoured for future callers.
    '[method]compute-pass-encoder.set-bind-group':
      (passH, index, groupH, dynOffPtr, dynOffLen) => {
        let dynamicOffsets = [];
        if (dynOffLen > 0) {
          dynamicOffsets = Array.from(
            new Uint32Array(mem().buffer, dynOffPtr, dynOffLen),
          );
        }
        host.passSetBindGroup(
          handles.get(passH), index >>> 0, handles.get(groupH), dynamicOffsets,
        );
      },

    // 30 — [method]compute-pass-encoder.dispatch-workgroups(x, y, z)
    '[method]compute-pass-encoder.dispatch-workgroups':
      (passH, x, y, z) => host.passDispatchWorkgroups(
        handles.get(passH), x >>> 0, y >>> 0, z >>> 0,
      ),

    // 31 — [method]compute-pass-encoder.end()
    '[method]compute-pass-encoder.end': (passH) =>
      host.passEnd(handles.get(passH)),
  };

  return { imports, handles };
}

/**
 * Empty stub for `browser:webgpu/types@0.9.0` — a sibling interface
 * that carries only typedefs. Some transpilation paths surface it as a
 * required import even though it has no functions. The composed
 * pipeline uses `makeTerminalNullRouter` for the same reason; the
 * plain wasm test drivers currently don't import it, but we return an
 * empty object to keep both surfaces satisfied without a follow-up
 * edit if the fork's wit-bindgen output starts referencing it.
 */
export const browserWebGpuTypesImports = {};
