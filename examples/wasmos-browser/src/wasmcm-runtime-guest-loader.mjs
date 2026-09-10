// Browser-lane loader for the RAW `wasmcm_runtime_guest.wasm` core module.
//
// # README-shaped comment: what this scaffold does
//
// This is the browser-side entry point of the wit-js-bindgen /
// runtime-guest pattern. It gives a browser page the ability to:
//
//   1. Fetch `wasmcm_runtime_guest.wasm` — a plain core-Wasm blob —
//      over HTTP, and instantiate it via `WebAssembly.instantiate`.
//   2. Bind two host-side WIT interfaces (`wasmos:host/transport@0.1.0`
//      and `wasmos:host/embedder-callbacks@0.1.0`) using the closure
//      pattern that wit-js-bindgen prescribes — jco is NOT used.
//   3. Drive the runtime-guest's raw C-ABI exports
//      (`wasmcm_parse_v2`, `wasmcm_register_host_provider`,
//      `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`)
//      to run any componentized workload against the browser page.
//
// # How to use
//
//   import { bootRuntimeGuestFromUrl } from
//     "@tegmentum/wasmos-browser/wasmcm-runtime-guest-loader";
//
//   const boot = await bootRuntimeGuestFromUrl(
//     new URL("./wasmcm_runtime_guest.wasm", import.meta.url).toString(),
//   );
//   const providerHandle = boot.driver.registerHostProvider(
//     "wasip2:host/primitives@0.1.0", /* funcCount */ 3,
//   );
//   embedderCallbacks.registerRouter(providerHandle, (funcIdx, args) => {
//     // Route inbound calls to your provider's implementation.
//   });
//   const componentHandle = boot.driver.parseComponent(componentBytes);
//   const instanceHandle = boot.driver.instantiateWithImports(
//     componentHandle,
//     [{ interfaceName: "wasip2:host/primitives@0.1.0", providerHandle }],
//   );
//   const resultFrame = boot.driver.callExport(instanceHandle, "your-export", args);
//
// # Difference from the Node lane
//
// This file is derived line-for-line from
// `examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs`. The
// only substantive divergence is the raw-bytes loader at the top: the
// Node lane reads from disk via `fs/promises.readFile`; here we fetch
// via the browser `fetch` API. Everything after boot — transport,
// embedder-callbacks, resource tables, raw-C-ABI driver — is
// byte-identical to the Node lane. If you touch either lane, keep
// them in sync.
//
// # Shape parity with existing lanes
//
// This is the browser analog of three existing loaders:
//
//   * JVM Endive/Chicory —
//     `~/git/wasm-cm/adapters/endive/src/main/java/…/WasmcmRuntimeGuestLoader.java`
//     loads the raw runtime-guest bytes via Chicory, binds
//     `wasmos:host/transport@0.1.0` / `wasmos:host/embedder-callbacks@0.1.0`
//     as core-Wasm imports, and drives the raw C-ABI exports
//     (`wasmcm_parse_v2`, `wasmcm_instantiate_with_imports_v2`,
//     `wasmcm_call_export_v2`, …).
//
//   * Rust wasmtime — `~/git/wasm-cm/hosts/rust/src/primitives.rs`
//     binds the same WIT module names via `wasmtime::Linker::func_wrap`
//     and drives the same raw C-ABI exports.
//
//   * `hosts/js-cm/src/runtime_guest.mjs` — the wasm-cm-owned JS
//     driver that predates this file; used the pre-Phase-2A
//     `env.host_*` raw-extern wire (also raw-core-Wasm shape, older
//     names).
//
// # The pattern
//
//   1. `WebAssembly.compile(rawBytes)` — the raw core module.
//   2. Build a plain imports object binding:
//        * `wasmos:host/transport@0.1.0` — 10 primitives (WIT
//          Canonical-ABI shaped; see `wrapTransport*` below).
//        * `wasmos:host/embedder-callbacks@0.1.0` — `host-call`.
//        * `[export]wasmos:host/embedder-api@0.1.0` — resource
//          lifecycle stubs. wit-bindgen synthesises these when a
//          guest module exports WIT resources; since we drive the
//          raw C-ABI exports directly (not the WIT resource methods)
//          these are never called at runtime, but the module must
//          link. Simple handle-table stubs suffice.
//   3. `new WebAssembly.Instance(module, imports)` — link everything.
//   4. Hand the resulting `memory` + `cabi_realloc` +
//      `wasmcm_dispatch_host_func` to `transport-impl.mjs` via
//      `setGuestMemory` so the transport primitives can read/write
//      guest memory when they need to (e.g. the create-host-func
//      trampoline's raw-extern fallback).
//   5. Expose thin JS helpers that speak the raw C-ABI
//      (`parseComponent`, `registerHostProvider`, `instantiateWithImports`,
//      `callExport`) so the harness can drive the sandwich fixture
//      the same way `hosts/rust/tests/smoke.rs` and the JVM
//      `WasmcmFullSandwichTest` do.
//
// # jco is not used
//
// jco specialises a component into bespoke JS + core-Wasm glue per
// component. That is the anti-pattern WasmCM eliminates: under
// ADR-009 the runtime-guest is the portable executor and handles CM
// natively via its own interpretation. Once the raw core blob is
// linked, every componentized workload the harness cares about
// (sandwich.component.wasm, etc.) flows through the runtime-guest's
// own parser + instantiator — no per-component transpile step.

// No Node imports — browser fetch and WebAssembly globals only.
import { createTransport } from "./transport-impl.mjs";
import * as cb from "./embedder-callbacks-impl.mjs";

// PERF (2026-09-02): TextEncoder is stateless and thread-safe (JS is
// single-threaded per realm; workers get their own realm and thus
// their own module instance). Hoisting it out of the per-call
// `new TextEncoder()` allocations in `#callExportSync`/`Async`,
// `writeString`, `parseComponent`, `registerHostProvider`, and
// `instantiateWithImports*` saves one small object alloc + one
// `WebAssembly` binding lookup per encode. Measurable on tight
// invoke loops (bench/scenarios/14-crossing-microbench).
const _TE = new TextEncoder();

// Re-export the transport's host-side pre-registration helper so
// consumers can register a WebAssembly.Module via the loader's public
// surface without reaching into `transport-impl.mjs` directly. See
// `preRegisterPrecompiledModules` below for the intended flow.
export { hostRegisterPrecompiledModule } from "./transport-impl.mjs";
// Multi-driver isolation entry point: `bootRuntimeGuest` now creates a
// fresh `transport` instance per call by default, so each boot's handle
// tables, guest-memory triple, and dispatch-callback singletons are
// entirely private. `createTransport` is exposed for embedders that
// want to share a transport across boots (e.g. registering a
// precompiled module once and referencing it from siblings). See
// `withFreshRuntimeGuest` below for the common shape (fresh boot, run
// a scoped body, return).
export { createTransport } from "./transport-impl.mjs";

// -----------------------------------------------------------------
// Error / capability constants (kept in sync with
// `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/host_imports.rs`).
// -----------------------------------------------------------------

const HOST_OK = 0;
const HOST_ERR_INVALID = 2;
// ValType tag used by nm3 (F2 landing)'s `driver.onImportedResourceDrop`
// when it registers a JS callable via `t.hostRegisterCallable` for the
// runtime to invoke on canon.resource.drop firings. Matches
// `wasmcm-runtime-guest/src/host_imports.rs::HOST_VT_I32`.
const HOST_VT_I32 = 0;
// Numbered per `wasmcm-runtime-guest/src/host_imports.rs::HOST_ERR_IO`
// / `wasmos:host/transport@0.1.0::error.tag`. Used by the ADR-017
// trampoline-inline `env.wasmcm_host_call_v2` fast-path handler to
// surface an embedder-callback failure through the guest's 16-byte
// err slot — matches what `wasm32_wrappers::wasmcm_host_call` writes
// on the fallback shim path.
const HOST_ERR_IO = 9;

// -----------------------------------------------------------------
// Small memory helpers keyed on the guest instance's exports.
// -----------------------------------------------------------------

class GuestMemory {
  constructor(memory, realloc) {
    this.memory = memory;
    this.realloc = realloc;
  }
  view() {
    return new DataView(this.memory.buffer);
  }
  u8() {
    return new Uint8Array(this.memory.buffer);
  }
  readBytes(ptr, len) {
    const p = ptr >>> 0;
    return this.u8().slice(p, p + (len >>> 0));
  }
  readString(ptr, len) {
    const n = len >>> 0;
    if (n === 0) return "";
    const p = ptr >>> 0;
    return new TextDecoder("utf-8").decode(this.u8().subarray(p, p + n));
  }
  writeBytes(ptr, src) {
    // `>>> 0` coerces to u32 — wasm returns i32 pointers, and once
    // guest memory grows past 2 GiB the pointer values wrap to negative
    // in JS. `Uint8Array.set(src, offset)` rejects negative offsets
    // with `RangeError: offset is out of bounds`, which surfaces
    // through the CM dispatch pipeline as `engine: io error: offset
    // is out of bounds` — the exact symptom the graph-web demo hit
    // once its per-tick readback allocations pushed memory past 2 GiB.
    this.u8().set(src, ptr >>> 0);
  }
  writeString(str) {
    const bytes = _TE.encode(str);
    if (bytes.length === 0) return [0, 0];
    const ptr = this.realloc(0, 0, 1, bytes.length) >>> 0;
    this.writeBytes(ptr, bytes);
    return [ptr, bytes.length];
  }
  /** Allocate `len` bytes inside the guest and copy `src` in. Returns ptr. */
  copyIntoGuest(src, align = 1) {
    if (src.length === 0) return 0;
    const ptr = this.realloc(0, 0, align, src.length) >>> 0;
    this.writeBytes(ptr, src);
    return ptr;
  }
  /** Current guest linear-memory size in bytes. */
  byteLength() {
    return this.memory.buffer.byteLength;
  }
}

// -----------------------------------------------------------------
// Canonical-ABI ret-area writers for the transport handlers.
//
// Ret area layouts (wit-bindgen 0.36 for wasm32):
//   result<u64, error>       : 24 bytes  (disc@0, body@8)
//   result<u32, error>       : 20 bytes  (disc@0, body@4)
//   result<_,   error>       : 20 bytes  (disc@0, err@4)
//   result<list<u8>, error>  : 20 bytes  (disc@0, list ptr+len @4/@8)
//   result<list<u8>, string> : 12 bytes  (disc@0, list ptr+len @4/@8)
//
// `error = { u32 tag, string message, u32 trap-subtag }` = 16 bytes.
// Strings/lists referenced from the ret area live in guest memory
// (allocated via cabi_realloc); the guest reads them and frees via
// wasmcm_free or the wit-bindgen post-return path.
// -----------------------------------------------------------------

function writeErrorRecord(mem, recordPtr, tag, message, trapSubtag = 0) {
  let msgPtr = 0;
  let msgLen = 0;
  if (message && message.length > 0) {
    const [p, n] = mem.writeString(message);
    msgPtr = p;
    msgLen = n;
  }
  const dv = mem.view();
  dv.setUint32(recordPtr, tag >>> 0, true);
  dv.setUint32(recordPtr + 4, msgPtr, true);
  dv.setUint32(recordPtr + 8, msgLen, true);
  dv.setUint32(recordPtr + 12, trapSubtag >>> 0, true);
}

function writeOkDisc(mem, retPtr) {
  mem.view().setUint32(retPtr, 0, true);
}

function writeErrDisc(mem, retPtr, bodyOffset, err) {
  mem.view().setUint32(retPtr, 1, true);
  const tag = (err && typeof err.tag === "number") ? err.tag : HOST_ERR_INVALID;
  const msg = (err && err.message) ? String(err.message) : String(err ?? "");
  const trapSub = (err && typeof err.trapSubtag === "number") ? err.trapSubtag : 0;
  writeErrorRecord(mem, retPtr + bodyOffset, tag, msg, trapSub);
}

// Canonical-ABI ret-area layout for `result<T, error>` puts the ok /
// err payload at `align_up(1, align_of(max(T, error)))`. The host
// `error` record is `{ u32 tag, u32 msg_ptr, u32 msg_len, u32 trap_sub }`
// — align 4, size 16. So the payload offset is:
//
//   * u8/u16/u32/f32 result → align 4 → offset 4, total size 20.
//   * u64/f64/handle result → align 8 → offset 8, total size 24.
//
// This split matters. A prior version of this loader wrote every
// scalar-result at offset 8 via `writeResultU64`, which corrupted the
// discriminant for `result<u{8,16,32}, error>` — wit-bindgen reads
// them at offset 4, so the wide write bled into the discriminant slot
// and narrow readers picked up Rust's uninitialized-memory poison
// (0xc0c0c0c0). Splitting per-width keeps every ok payload where
// wit-bindgen looks for it.

// Sync-mode Promise-return diagnostic. Every `writeResult*` variant
// below runs on the non-JSPI dispatch path — the wasm frame is
// blocking, so the writer cannot await a Promise. If the underlying
// impl (a wasi-polyfill `async` method, an embedder-provided host
// function that turns out to be async, etc.) returns a thenable the
// sync coercions further down silently produce garbage:
//
//   * `writeResultListU8` / `writeResultListU8OrString` — `new
//     Uint8Array(promise ?? 0)` yields a 0-length view, and the
//     guest reports `wasmcm canon-lower trampoline (…): interface
//     declared one result but dispatcher returned 0 values`.
//   * `writeResultU32` / `writeResultU64` — `Number(Promise)` /
//     `BigInt.asUintN(64, promise)` throw a `TypeError: Cannot
//     convert a Symbol …` or coerce to `NaN`, both of which wall
//     the guest with an opaque conversion error.
//   * `writeResultF32` / `writeResultF64` — `setFloat*(p, promise)`
//     writes `NaN`, and the guest silently observes the wrong
//     numeric result.
//   * `writeResultUnit` — the sync path immediately writes the
//     `ok` discriminant, so any error the async body would have
//     surfaced becomes an unhandled promise rejection while the
//     guest sees a successful return.
//
// Every one of these failure modes is downstream of the same root
// cause: the driver is in sync mode but the impl is async. A
// unified legible throw points the caller at JSPI (or sync-only
// impls) instead of chasing a phantom canon-lower / conversion /
// silent-drop bug per-variant.
function _throwSyncPromiseDiag(writerName) {
  throw new Error(
    "wasmcm-runtime-guest-loader: " + writerName + " received a " +
      "Promise return but the driver is in sync mode. The wit-js-bindgen " +
      "runtime-guest emitter unwraps `async` provider impls (e.g. the " +
      "wasi-polyfill's `blocking-write-and-flush`, `blocking-read`) into " +
      "Promise-returning router callbacks, which the sync " +
      "`writeResult*` writers cannot await. Boot with " +
      "`bootRuntimeGuest(bytes, { jspi: true })` — or `\"auto\"` — so the " +
      "JSPI `hostCallAsync` variant handles the await, or supply " +
      "sync-only host-provider impls.",
  );
}

function _promiseGuard(value, writerName) {
  if (value && typeof value.then === "function") {
    _throwSyncPromiseDiag(writerName);
  }
  return value;
}

function writeScalarResult(mem, retPtr, bodyOffset, writeFn, fn, writerName) {
  try {
    const value = _promiseGuard(fn(), writerName);
    writeOkDisc(mem, retPtr);
    writeFn(mem, retPtr + bodyOffset, value);
  } catch (err) {
    writeErrDisc(mem, retPtr, bodyOffset, err);
  }
}

/** `result<u32, error>` — payload aligned to 4, disc at offset 0, ok at offset 4. */
function writeResultU32(mem, retPtr, fn) {
  writeScalarResult(mem, retPtr, 4, (m, p, v) => {
    m.view().setUint32(p, (typeof v === "bigint" ? Number(v & 0xffff_ffffn) : v) >>> 0, true);
  }, fn, "writeResultU32");
}

/** `result<u64, error>` — payload aligned to 8, disc at offset 0, ok at offset 8. */
function writeResultU64(mem, retPtr, fn) {
  writeScalarResult(mem, retPtr, 8, (m, p, v) => {
    m.view().setBigUint64(p, BigInt.asUintN(64, v), true);
  }, fn, "writeResultU64");
}

/** `result<f32, error>` — payload aligned to 4, disc at offset 0, ok at offset 4. */
function writeResultF32(mem, retPtr, fn) {
  writeScalarResult(mem, retPtr, 4, (m, p, v) => {
    m.view().setFloat32(p, v, true);
  }, fn, "writeResultF32");
}

/** `result<f64, error>` — payload aligned to 8, disc at offset 0, ok at offset 8. */
function writeResultF64(mem, retPtr, fn) {
  writeScalarResult(mem, retPtr, 8, (m, p, v) => {
    m.view().setFloat64(p, v, true);
  }, fn, "writeResultF64");
}

// result<_, error> at ret_ptr (20 bytes) — used by release-* + memory-write
function writeResultUnit(mem, retPtr, fn) {
  try {
    // Even the void-return variant needs the Promise guard. The sync
    // writer immediately encodes the `ok` discriminant, so any error
    // the async body would have surfaced becomes an unhandled promise
    // rejection while the guest sees a bogus successful return.
    _promiseGuard(fn(), "writeResultUnit");
    writeOkDisc(mem, retPtr);
  } catch (err) {
    writeErrDisc(mem, retPtr, 4, err);
  }
}

// result<list<u8>, error> at ret_ptr (20 bytes)
function writeResultListU8(mem, retPtr, fn) {
  try {
    const bytes = _promiseGuard(fn(), "writeResultListU8");
    writeOkDisc(mem, retPtr);
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
    const ptr = mem.copyIntoGuest(src, 1);
    const dv = mem.view();
    dv.setUint32(retPtr + 4, ptr, true);
    dv.setUint32(retPtr + 8, src.length, true);
  } catch (err) {
    writeErrDisc(mem, retPtr, 4, err);
  }
}

// result<list<u8>, string> at ret_ptr (12 bytes) — embedder-callbacks host-call
function writeResultListU8OrString(mem, retPtr, fn) {
  try {
    // Sync-mode Promise-return diagnostic — see `_promiseGuard` above.
    // This writer is the host-call fast path (embedder-callbacks
    // `host-call`), which is the router-return surface most likely to
    // observe a Promise (any `wasi-polyfill` `async` method: streams'
    // `blocking-*`, filesystem `read`/`write`, etc.). Same treatment
    // as the sibling writers so callers see one unified diagnostic
    // regardless of which impl went async.
    const bytes = _promiseGuard(fn(), "writeResultListU8OrString");
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
    // Copy into guest FIRST (may grow memory), then write disc + ptr/len
    // using a fresh DataView so the writes land in the current buffer.
    const ptr = mem.copyIntoGuest(src, 1);
    const dv = mem.view();
    dv.setUint32(retPtr, 0, true);
    dv.setUint32(retPtr + 4, ptr, true);
    dv.setUint32(retPtr + 8, src.length, true);
  } catch (err) {
    // string error branch: (ptr, len) at retPtr+4, retPtr+8
    const msg = (err && err.message) ? String(err.message) : String(err ?? "");
    const [ptr, len] = mem.writeString(msg);
    const dv = mem.view();
    dv.setUint32(retPtr, 1, true);
    dv.setUint32(retPtr + 4, ptr, true);
    dv.setUint32(retPtr + 8, len, true);
  }
}

// -----------------------------------------------------------------
// wit-bindgen resource-lifecycle stubs.
//
// The raw runtime-guest declares:
//   [export]wasmos:host/embedder-api@0.1.0::[resource-new]host-provider
//   [export]wasmos:host/embedder-api@0.1.0::[resource-drop]host-provider
//   [export]wasmos:host/embedder-api@0.1.0::[resource-new]runtime-instance
//   [export]wasmos:host/embedder-api@0.1.0::[resource-drop]runtime-instance
//
// These are consumed by the wit-bindgen-generated resource wrappers
// (`[method]runtime-instance.instantiate`, etc.). Since this loader
// drives the raw C-ABI exports directly, the WIT resource methods
// are never reached and the lifecycle hooks are never invoked —
// but the module must still link, so we provide handle-table stubs
// (rep -> handle, drop). Same pattern as
// `~/git/wasm-cm/hosts/js/src/shim.mjs::witBindgenStub`.
// -----------------------------------------------------------------

function makeResourceTable() {
  const slots = [null];
  const free = [];
  return {
    newHandle(rep) {
      if (free.length > 0) {
        const slot = free.pop();
        slots[slot] = rep;
        return slot;
      }
      const slot = slots.length;
      slots.push(rep);
      return slot;
    },
    drop(handle) {
      if (handle < 1 || handle >= slots.length) return;
      if (slots[handle] === null) return;
      slots[handle] = null;
      free.push(handle);
    },
  };
}

// -----------------------------------------------------------------
// The loader.
// -----------------------------------------------------------------

/**
 * Fetch the raw wasmcm_runtime_guest.wasm blob from a URL.
 * @param {string | URL} url
 * @returns {Promise<Uint8Array>}
 */
export async function readRuntimeGuestBytes(url) {
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(
      `readRuntimeGuestBytes: HTTP ${res.status} ${res.statusText} for ${url}`,
    );
  }
  const buf = await res.arrayBuffer();
  return new Uint8Array(buf);
}

// -----------------------------------------------------------------
// Wasm shape detection — core module vs Component Model component.
//
// Both binaries start with the same 4-byte magic `\0asm`. The next
// 4 bytes carry the version + layer discriminator:
//
//   core module:  `\x01\x00\x00\x00`  (version=1,  layer=0)
//   component:    `\x0d\x00\x01\x00`  (version=13, layer=1)
//
// The layer byte at offset 6 is the one we key off — the
// wasm-tools crate uses the same discriminator (`Parser::is_component`
// etc.). Anything else (short buffer, wrong magic) is `"unknown"`;
// callers decide whether that's fatal or a graceful pass-through.
// -----------------------------------------------------------------

const WASM_MAGIC = [0x00, 0x61, 0x73, 0x6d];

/**
 * Coerce anything the loader accepts as "bytes" into a Uint8Array view.
 * Uint8Array passes through; ArrayBuffer gets wrapped; anything else
 * (WebAssembly.Module, string, null, …) returns null.
 *
 * @param {unknown} bytes
 * @returns {Uint8Array | null}
 */
function bytesView(bytes) {
  if (bytes instanceof Uint8Array) return bytes;
  if (bytes instanceof ArrayBuffer) return new Uint8Array(bytes);
  return null;
}

/**
 * Classify a wasm blob by inspecting its 8-byte preamble.
 *
 * @param {Uint8Array | ArrayBuffer} bytes  raw wasm bytes
 * @returns {"core-module" | "component" | "unknown"}
 */
export function detectWasmShape(bytes) {
  const view = bytesView(bytes);
  if (view === null || view.length < 8) return "unknown";
  for (let i = 0; i < 4; i++) {
    if (view[i] !== WASM_MAGIC[i]) return "unknown";
  }
  // byte[6] is the layer discriminator — 0 for core, 1 for component.
  // (The full 4-byte suffix is `\x01\x00\x00\x00` for core modules
  // and `\x0d\x00\x01\x00` for components; keying off byte[6] is
  // sufficient and lenient enough to accept future version bumps.)
  if (view[6] === 0x00) return "core-module";
  if (view[6] === 0x01) return "component";
  return "unknown";
}

/**
 * Convenience predicate — `detectWasmShape(bytes) === "core-module"`.
 * @param {Uint8Array | ArrayBuffer} bytes
 */
export function isCoreModule(bytes) {
  return detectWasmShape(bytes) === "core-module";
}

/**
 * Convenience predicate — `detectWasmShape(bytes) === "component"`.
 * @param {Uint8Array | ArrayBuffer} bytes
 */
export function isComponent(bytes) {
  return detectWasmShape(bytes) === "component";
}

/**
 * Detect the ambient JSPI capability. Chrome 137+ / Node 26 default /
 * Node 22 with `--experimental-wasm-jspi` all expose these globals.
 * Sync-mode consumers don't touch either constructor, so a missing
 * capability degrades gracefully — only explicit `{ jspi: true }`
 * throws.
 *
 * @returns {boolean}
 */
export function jspiAvailable() {
  return (
    typeof WebAssembly !== "undefined" &&
    typeof WebAssembly.Suspending === "function" &&
    typeof WebAssembly.promising === "function"
  );
}

// -----------------------------------------------------------------
// Asyncify fallback driver (Binaryen `wasm-opt --asyncify`).
//
// Ported line-for-line from the emitted Consumer-role driver at
// `wit-js-bindgen/tests/expected/9X-consumer-jspi-asyncify/simple.mjs:748`,
// which is generated by `src/emit/asyncify.rs` and already ships as
// part of `--async-fallback=asyncify` output. Keeping the shape
// identical here means every fix that lands in the emitter mechanically
// applies to the runtime-guest loader with a copy — no divergence.
//
// The driver has three surface primitives:
//   * bindInstance(instance, memName, reallocName, stackSize)
//       — allocates a stack region via realloc, wires the asyncify_*
//         exports, returns { suspend, invoke, abortAndReset }.
//   * suspend(asyncFn) — wraps a host-side async function. Called
//         TWICE per suspension by the wasm (first entry starts unwind,
//         second entry after rewind returns the cached value).
//   * invoke(exportFn, args) — drives an instrumented export through
//         however many unwind/rewind cycles it needs, returning a
//         Promise of the final result.
//
// Reentrancy is single-flight — only one suspending call may be
// in-flight per driver. JSPI hosts don't have this limit, but
// asyncify's shared descriptor + stack region make concurrent
// suspensions unsafe. Consumers that need concurrent async work
// (multi-viewer WebGPU, girder's loop-actor + turn-actor) must use
// JSPI.
// -----------------------------------------------------------------

const _ASYNCIFY_DRIVER = (() => {
  const State = { None: 0, Unwinding: 1, Rewinding: 2 };
  const DESC_HDR_BYTES = 8;
  const DEFAULT_STACK_SIZE = 16 * 1024;

  function isAvailable(instance) {
    const ex = instance && instance.exports;
    if (!ex) return false;
    return typeof ex.asyncify_get_state === "function"
      && typeof ex.asyncify_start_unwind === "function"
      && typeof ex.asyncify_stop_unwind === "function"
      && typeof ex.asyncify_start_rewind === "function"
      && typeof ex.asyncify_stop_rewind === "function";
  }

  function bindInstance(instance, memoryName, reallocName, stackSize) {
    const ex = instance.exports;
    const mem = ex[memoryName];
    if (!mem || typeof mem !== "object" || typeof mem.buffer !== "object") {
      throw new Error(
        `asyncify driver: instance is missing memory export "${memoryName}" ` +
          "(or export is not a WebAssembly.Memory)",
      );
    }
    const realloc = ex[reallocName];
    if (typeof realloc !== "function") {
      throw new Error(
        `asyncify driver: instance is missing realloc export "${reallocName}"`,
      );
    }
    const getState = ex.asyncify_get_state;
    const startUnwind = ex.asyncify_start_unwind;
    const stopUnwind = ex.asyncify_stop_unwind;
    const startRewind = ex.asyncify_start_rewind;
    const stopRewind = ex.asyncify_stop_rewind;

    const STACK_SIZE = (stackSize | 0) || DEFAULT_STACK_SIZE;
    const DATA_ADDR = realloc(0, 0, 4, DESC_HDR_BYTES + STACK_SIZE);
    const STACK_BASE = DATA_ADDR + DESC_HDR_BYTES;
    const STACK_END = STACK_BASE + STACK_SIZE;

    function view() { return new DataView(mem.buffer); }
    function initDescriptor() {
      const dv = view();
      dv.setInt32(DATA_ADDR + 0, STACK_BASE, true);
      dv.setInt32(DATA_ADDR + 4, STACK_END, true);
    }
    initDescriptor();

    let inFlight = false;
    let pending = null;
    let resolved;
    let rejected;

    function abortAndReset() {
      try {
        const s = getState();
        if (s === State.Unwinding) stopUnwind();
        else if (s === State.Rewinding) stopRewind();
      } catch (_) { /* force-reset even if stop* threw */ }
      initDescriptor();
      pending = null;
      resolved = undefined;
      rejected = undefined;
      inFlight = false;
    }

    function suspend(asyncFn) {
      return function suspending_wrap() {
        const state = getState();
        if (state === State.Rewinding) {
          stopRewind();
          if (rejected !== undefined) {
            const err = rejected;
            rejected = undefined;
            pending = null;
            // FIX (2026-09-02): clear inFlight here, not in invoke's
            // outer loop. Rationale: `inFlight` guards against
            // *concurrent* suspending calls from unrelated JS re-
            // entrance (setTimeout callbacks, event handlers). Once
            // stopRewind returns and we've thrown/returned the
            // resolved value, wasm resumes normal execution — a
            // subsequent async host call in the SAME invoke chain
            // is legal (upstream emit-side driver has this bug too;
            // its test fixtures only exercise one async call per
            // invoke, so it never surfaces). Without this clear,
            // wasm-cm's HostEngine.call → host_call trap-loops on
            // the second sequential host_call inside a callExport.
            inFlight = false;
            throw err;
          }
          const v = resolved;
          resolved = undefined;
          pending = null;
          inFlight = false;
          return v;
        }
        if (inFlight) {
          throw new Error(
            "asyncify driver: reentrant suspending call detected. " +
              "Use JSPI, or a separate component instance, for " +
              "concurrent async work.",
          );
        }
        const ret = asyncFn.apply(null, arguments);
        if (
          ret === null ||
          (typeof ret !== "object" && typeof ret !== "function") ||
          typeof ret.then !== "function"
        ) {
          return ret;
        }
        pending = ret;
        startUnwind(DATA_ADDR);
        return 0;
      };
    }

    async function invoke(exportFn, args) {
      let ret = exportFn.apply(null, args || []);
      // PERF (2026-09-02): the loop guard used to be `getState() ===
      // State.Unwinding` — a JS→wasm crossing per export return.
      // For a callExport that DOESN'T unwind (the common case —
      // most host imports are synchronous internally), this doubled
      // the wasm-crossing count and showed as ~4× overhead vs sync
      // mode in bench/backend-comparison.mjs.
      //
      // Invariant that lets us skip the wasm call: `suspending_wrap`
      // sets `pending` to the pending Promise BEFORE calling
      // startUnwind. If wasm returns and `pending === null`, no
      // suspending_wrap fired, so no unwind happened. Reading the
      // closure-scope JS variable is ~2 orders of magnitude faster
      // than the getState() wasm crossing.
      //
      // Correctness: `pending` is cleared by suspending_wrap's rewind
      // branch (both the resolved and rejected paths) and by
      // abortAndReset — so between invocations pending IS null. The
      // only way pending becomes non-null is a fresh suspending_wrap
      // firing inside `exportFn.apply` above.
      while (pending !== null) {
        inFlight = true;
        stopUnwind();
        // Defensive: getState() should be Unwinding here — if it
        // isn't, something forced pending non-null out of band.
        // Cheaper to just call stopUnwind unconditionally and let
        // asyncify_stop_unwind no-op on the wrong state than to
        // add a getState() check back. This block runs on the
        // slow path (an unwind is in flight), so a stray wasm
        // call is amortized against the awaited work.
        if (pending === null) {
          abortAndReset();
          throw new Error(
            "asyncify driver: unwinding with no pending promise",
          );
        }
        const p = pending;
        try {
          resolved = await p;
          rejected = undefined;
        } catch (e) {
          resolved = undefined;
          rejected = e === undefined
            ? new Error("asyncify: rejected with undefined")
            : e;
        }
        try {
          startRewind(DATA_ADDR);
          ret = exportFn.apply(null, args || []);
        } catch (e) {
          abortAndReset();
          throw e;
        }
        inFlight = false;
      }
      return ret;
    }

    return { invoke, suspend, abortAndReset };
  }

  return { isAvailable, bindInstance };
})();

/**
 * Detect whether a compiled module was Asyncify-instrumented (i.e. was
 * run through `wasm-opt --asyncify` with the runtime-guest's
 * suspending import list). Keyed off the presence of the five
 * canonical asyncify_* exports Binaryen injects.
 *
 * Works on a `WebAssembly.Module` — cheaper than instantiating first,
 * so the boot flow can pick the backend before wiring imports.
 *
 * @param {WebAssembly.Module} module
 * @returns {boolean}
 */
export function moduleHasAsyncifyExports(module) {
  if (!(module instanceof WebAssembly.Module)) return false;
  const names = WebAssembly.Module.exports(module).map((e) => e.name);
  return (
    names.includes("asyncify_start_unwind") &&
    names.includes("asyncify_stop_unwind") &&
    names.includes("asyncify_start_rewind") &&
    names.includes("asyncify_stop_rewind") &&
    names.includes("asyncify_get_state")
  );
}

/**
 * One-shot convenience — fetch the raw runtime-guest bytes from `url`
 * and then boot the guest. Returns the same bundle as
 * `bootRuntimeGuest(rawBytes)`.
 *
 * @param {string | URL} url
 * @param {{ jspi?: boolean | "auto" }} [options]
 * @returns {Promise<Awaited<ReturnType<typeof bootRuntimeGuest>>>}
 */
export async function bootRuntimeGuestFromUrl(url, options = {}) {
  const bytes = await readRuntimeGuestBytes(url);
  return await bootRuntimeGuest(bytes, options);
}

/**
 * Boot a fresh runtime-guest, run `fn(boot)` against it, and return
 * `fn`'s result. Each fresh boot has its own transport instance — its
 * handle tables, guest-memory triple, and dispatch-callback singletons
 * are entirely private, so it can coexist with other in-flight boots
 * on the same page without state collision. See
 * `girder/memory/loop-recv-reply-shadow-stack.md` for the motivating
 * use case: give a long-lived JSPI-parked actor its own runtime-guest
 * so its shadow stack doesn't share `__stack_pointer` with concurrent
 * dispatches on a shared instance.
 *
 * The bytes must be supplied — reusing a cached module or bytes buffer
 * from a prior boot avoids paying the compile cost per call.
 *
 * @template T
 * @param {Uint8Array | ArrayBuffer | WebAssembly.Module} rawBytes
 *   raw runtime-guest bytes, or a `WebAssembly.Module` compiled from them
 * @param {(boot: Awaited<ReturnType<typeof bootRuntimeGuest>>) => T | Promise<T>} fn
 * @param {Parameters<typeof bootRuntimeGuest>[1]} [options]  forwarded to `bootRuntimeGuest`
 * @returns {Promise<T>}
 */
export async function withFreshRuntimeGuest(rawBytes, fn, options = {}) {
  const boot = await bootRuntimeGuest(rawBytes, options);
  return await fn(boot);
}

/**
 * Boot a Component Model component workload on top of the runtime-guest
 * interpreter. Composes {@link bootRuntimeGuest},
 * `driver.parseComponent`, and `driver.instantiateWithImports` into one
 * call, so the natural "here's my `wasm-tools component new` output,
 * run it" pattern collapses to a single boot.
 *
 * The runtime-guest is still what actually executes the component — the
 * wasm-cm interpreter is portable Component Model machinery that lives
 * in a plain core-Wasm binary, and this ecosystem does not transpile
 * per component via jco. Callers therefore have to supply the runtime-
 * guest bytes (or an already-booted bundle) in `options`:
 *
 *   - `options.runtimeGuestBytes` — raw bytes of
 *     `wasmcm_runtime_guest.wasm` (or a `WebAssembly.Module` compiled
 *     from them). One-shot: this call boots the runtime-guest, parses
 *     the component, instantiates.
 *   - `options.runtimeGuest` — a bundle already returned by
 *     `bootRuntimeGuest` / `bootRuntimeGuestFromUrl`. Reuse when
 *     loading several components against the same interpreter without
 *     paying repeat boot cost.
 *
 * Exactly one of the two must be supplied. Both / neither throws.
 *
 * # Import resolution
 *
 * `options.imports` is passed straight through to
 * `driver.instantiateWithImports`. Each entry names a WIT interface
 * the component declares as an import plus the `providerHandle` from
 * a prior `driver.registerHostProvider(interfaceName, funcCount)` call.
 * The router that satisfies those imports is registered with
 * {@link registerRouter} in `embedder-callbacks-impl` — same shape as
 * the raw-C-ABI harness, just one wrapper layer removed. Callers whose
 * component has no imports (form-recovery, elena-wasm counter, …) pass
 * `[]` or omit the field.
 *
 * # Returned bundle
 *
 * The returned object extends the {@link bootRuntimeGuest} bundle with
 * three new fields:
 *
 *   - `component`   — the component `Uint8Array` (verbatim, for cache
 *                      / manifest purposes).
 *   - `componentHandle` — the opaque handle returned by
 *                          `driver.parseComponent`.
 *   - `instanceHandle`  — the opaque handle returned by
 *                          `driver.instantiateWithImports`. Use
 *                          `driver.callExport(instanceHandle, ...)`
 *                          against this.
 *
 * @param {Uint8Array | ArrayBuffer} componentBytes  component `.wasm`
 *   blob (magic `\0asm \x0d\x00\x01\x00`). Fed to
 *   `driver.parseComponent`.
 * @param {{
 *   runtimeGuestBytes?: Uint8Array | ArrayBuffer | WebAssembly.Module,
 *   runtimeGuest?: object,
 *   imports?: Array<{ interfaceName: string, providerHandle: number }>,
 *   jspi?: boolean | "auto",
 * }} [options]
 * @returns {Promise<object>} the runtime-guest boot bundle extended
 *   with `component`, `componentHandle`, `instanceHandle`.
 */
export async function bootComponentGuest(componentBytes, options = {}) {
  const shape = detectWasmShape(componentBytes);
  if (shape !== "component") {
    if (shape === "core-module") {
      throw new Error(
        "bootComponentGuest: input is a core-Wasm module, not a Component " +
          "Model component. If this is the runtime-guest itself, use " +
          "`bootRuntimeGuest(bytes)`. If it is a workload, rebuild it via " +
          "`wasm-tools component new` / `cargo component build`.",
      );
    }
    throw new Error(
      "bootComponentGuest: input does not look like a wasm blob — bytes[0..4] " +
        "must equal \\0asm.",
    );
  }
  const {
    runtimeGuestBytes,
    runtimeGuest,
    imports = [],
    jspi,
    instrumentCore,
    instantiateCore,
  } = options;
  if ((runtimeGuestBytes != null) === (runtimeGuest != null)) {
    throw new Error(
      "bootComponentGuest: options must supply exactly one of " +
        "`runtimeGuestBytes` (fresh boot) or `runtimeGuest` (reuse a " +
        "previously-booted bundle).",
    );
  }
  // Build the fresh-boot options bag with only the fields the caller
  // actually supplied — bootRuntimeGuest treats `undefined` as
  // "not provided" for `jspi` too, so we mirror that.
  const bootOpts = {};
  if (jspi !== undefined) bootOpts.jspi = jspi;
  if (instrumentCore !== undefined) bootOpts.instrumentCore = instrumentCore;
  if (instantiateCore !== undefined) bootOpts.instantiateCore = instantiateCore;
  const boot = runtimeGuest
    ? runtimeGuest
    : await bootRuntimeGuest(runtimeGuestBytes, bootOpts);
  const componentView = componentBytes instanceof Uint8Array
    ? componentBytes
    : new Uint8Array(componentBytes);
  const componentHandle = boot.driver.parseComponent(componentView);
  const maybeInstance = boot.driver.instantiateWithImports(componentHandle, imports);
  // `instantiateWithImports` returns a Promise under JSPI, a number
  // otherwise. Await unconditionally so the shape is uniform to
  // callers — a `Promise<number>` is fine to `await` on either side.
  const instanceHandle = await maybeInstance;
  return {
    ...boot,
    component: componentView,
    componentHandle,
    instanceHandle,
  };
}

/**
 * One-shot convenience — fetch the component bytes from `url`, then
 * hand them to {@link bootComponentGuest}. The `options` bag is the
 * same shape (must carry `runtimeGuestBytes` or `runtimeGuest`).
 *
 * @param {string | URL} url  component `.wasm` URL
 * @param {Parameters<typeof bootComponentGuest>[1]} [options]
 * @returns {Promise<Awaited<ReturnType<typeof bootComponentGuest>>>}
 */
export async function bootComponentGuestFromUrl(url, options = {}) {
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(
      `bootComponentGuestFromUrl: HTTP ${res.status} ${res.statusText} for ${url}`,
    );
  }
  const bytes = new Uint8Array(await res.arrayBuffer());
  return await bootComponentGuest(bytes, options);
}

/**
 * Instantiate a raw runtime-guest module with the WasmCM host-side
 * WIT imports satisfied by the closures in `transport-impl.mjs` /
 * `embedder-callbacks-impl.mjs`. Returns a driver bundle:
 *
 *   { instance, memory, ex, driver }
 *
 * where `driver` carries the raw-C-ABI helpers the harness uses.
 *
 * # `options.jspi` — async host-call trampoline
 *
 * `wasmos:host/embedder-callbacks::host-call` is invoked synchronously
 * from the runtime-guest wasm. Routers registered via
 * `embedder-callbacks-impl::registerRouter` therefore cannot await
 * Promise-returning host work (onnxruntime-web `session.run`, `fetch`,
 * anything that hits a Web API) — a Promise return traps with
 * "sync host-call binding cannot await" or "trying to suspend without
 * WebAssembly.promising".
 *
 * When JSPI is available (Chrome 137+, Node 26 default, Node 22 with
 * `--experimental-wasm-jspi`) the loader can wrap the host-call
 * closure in `new WebAssembly.Suspending(...)` and the driver's
 * export-invoking methods in `WebAssembly.promising(...)`. That lets
 * a router return a Promise; JSPI suspends the wasm stack until the
 * Promise settles, then resumes. The driver's `callExport` /
 * `instantiateWithImports` return Promises in JSPI mode.
 *
 * Modes:
 *  - `{ jspi: true }`  — force JSPI. Throws if the runtime lacks it.
 *  - `{ jspi: "auto" }` / omitted — enable when detected, else sync.
 *    This is the default: on modern browsers (Chrome 137+) and Node 26+
 *    the runtime-guest transports its workload core-module compile +
 *    instantiate through the async `WebAssembly.compile` /
 *    `WebAssembly.instantiate` routes (which have no 8 MB main-thread
 *    cap), unblocking large components (e.g. DuckLink's 42.5 MB
 *    `ducklink_core.wasm`) that would otherwise hit V8's
 *    "WebAssembly.Compile is disallowed on the main thread, if the
 *    buffer size is larger than 8MB" wall. Runtimes without JSPI fall
 *    back to sync mode — behavior identical to pre-auto callers.
 *  - `{ jspi: false }`  — force sync mode. Explicit opt-out for
 *    consumers that need the sync-shaped driver return types (numbers,
 *    not `Promise<number>`) or that know their workload fits under the
 *    8 MB cap and prefer to avoid the promising-wrapper cost.
 *
 * # `options.instrumentCore` / `options.instantiateCore` — embedder hooks
 *
 * These two optional callbacks intercept every workload core-module
 * compile + instantiate that flows through the runtime-guest's
 * transport lane. The pair matches the shape of
 * `@tegmentum/wasi-polyfill`'s hooks of the same name, ported from the
 * jco path to the runtime-guest pattern.
 *
 * `instrumentCore(bytes: Uint8Array) => Uint8Array | Promise<Uint8Array>`
 *   runs before `WebAssembly.compile` / `new WebAssembly.Module`. Return
 *   the transformed bytes. Typical use: run `wasm-opt --log-execution`
 *   to insert `env.log_execution` calls at loop headers so a runaway
 *   workload can be preempted from JS. Promise-returning form works on
 *   the async compile path (JSPI mode); on the sync path it throws.
 *
 * `instantiateCore(module: WebAssembly.Module, imports: WebAssembly.Imports)
 *   => WebAssembly.Instance | Promise<WebAssembly.Instance>` replaces
 *   the default `new WebAssembly.Instance` / `WebAssembly.instantiate`
 *   call. The `imports` object is the one the runtime-guest built from
 *   its imports frame; the hook may merge in additional bindings
 *   (e.g. supply `env.log_execution` as a JSPI `WebAssembly.Suspending`
 *   function for the auto-instrumented core module) before instantiating.
 *   Promise-returning form works on the async instantiate paths (JSPI
 *   mode or when the frame carries imports); on the sync no-imports
 *   path it throws.
 *
 * Both hooks are optional and default to a no-op pass-through. Existing
 * consumers who don't opt in are unaffected.
 *
 * @param {Uint8Array | ArrayBuffer | WebAssembly.Module} rawBytes
 * @param {{
 *   jspi?: boolean | "auto",
 *   instrumentCore?: (bytes: Uint8Array) => Uint8Array | Promise<Uint8Array>,
 *   instantiateCore?: (module: WebAssembly.Module, imports: WebAssembly.Imports)
 *     => WebAssembly.Instance | Promise<WebAssembly.Instance>,
 * }} [options]
 */
export async function bootRuntimeGuest(rawBytes, options = {}) {
  // Multi-driver isolation: every boot gets a fresh transport instance
  // so its handle tables, guest-memory triple, and dispatch-callback
  // singletons are entirely private. Embedders that host more than one
  // `bootRuntimeGuest` on a page (girder's per-loop-actor isolation,
  // see `girder/memory/loop-recv-reply-shadow-stack.md`) rely on this
  // to avoid cross-driver clobbering.
  //
  // Callers can pass `options.transport` (returned from
  // `createTransport()` themselves) to explicitly share state between
  // boots — e.g. registering a `hostRegisterPrecompiledModule` on one
  // instance and having it visible to a sibling boot. When omitted, the
  // default is per-boot isolation.
  const t = options.transport ?? createTransport();
  const jspiRequested = options.jspi;
  const jspiCap = jspiAvailable();
  // Backend selection — three modes:
  //   "jspi"     WebAssembly.Suspending + WebAssembly.promising. Real
  //              stack switching, concurrent fibers supported (scratch
  //              save/restore hooks below).
  //   "asyncify" Binaryen asyncify: JS drives explicit unwind/rewind
  //              via asyncify_* exports on the compiled module.
  //              Single-flight per driver — one suspending call at a
  //              time. Works on Firefox / Safari / older Chromium.
  //   "sync"     No suspend at all. Sync-only host impls; any Promise
  //              return from a router traps via the writer diagnostic.
  //
  // `options.jspi` decides the top-level intent for backwards compat:
  //   true      → force jspi, throw if unavailable
  //   false     → force sync (skip asyncify even if the module supports it)
  //   omitted / "auto":
  //     jspi capable        → jspi
  //     module has asyncify → asyncify
  //     else                → sync
  //
  // The transport still receives a boolean `setJspiMode(...)`
  // because sync vs "not-sync" is what its promising-wrap decision
  // key off. Both jspi and asyncify count as "not-sync" from the
  // transport's perspective — the host-call impls that go through the
  // transport (e.g. hostInstanceExportFunc) return Promises in either
  // async backend, and the driver-level suspend/invoke handles the
  // await machinery.
  let backend;
  if (jspiRequested === true) {
    if (!jspiCap) {
      throw new Error(
        "bootRuntimeGuest: options.jspi=true but WebAssembly.Suspending / " +
          "WebAssembly.promising are not available. Requires Chrome 137+, " +
          "Node 26 default, or Node 22 with --experimental-wasm-jspi.",
      );
    }
    backend = "jspi";
  } else if (jspiRequested === false) {
    backend = "sync";
  } else if (jspiCap) {
    backend = "jspi";
  } else {
    // Fall back to asyncify iff the compiled module has the injected
    // asyncify_* exports. We probe post-compile below and downgrade to
    // "sync" if the module is not asyncify-instrumented.
    backend = "maybe-asyncify";
  }
  const jspi = backend === "jspi";
  // Async-mode aggregate flag — both JSPI and asyncify want the
  // transport to wrap raw wasm exports in a promising-shaped call, so
  // hostInstanceExportFunc returns Promises the driver-level suspend
  // machinery can await.
  const asyncMode = backend === "jspi" || backend === "asyncify"
    || backend === "maybe-asyncify";
  t.setJspiMode(asyncMode);

  // Wire optional embedder hooks that intercept workload core-module
  // compile + instantiate. Null-safe on the transport side, so passing
  // undefined here restores the default pass-through behavior.
  t.setInstrumentCore(options.instrumentCore ?? null);
  t.setInstantiateCore(options.instantiateCore ?? null);

  // Fail fast — and helpfully — if the caller handed us a Component
  // Model component instead of the runtime-guest core module. Without
  // this check `WebAssembly.compile` throws deep inside the runtime
  // with a generic "expected magic word" or "section id 0" error that
  // gives no hint that the boot API pair was misused.
  if (!(rawBytes instanceof WebAssembly.Module)) {
    const shape = detectWasmShape(rawBytes);
    if (shape === "component") {
      throw new Error(
        "bootRuntimeGuest: input is a Component Model component, not the " +
          "runtime-guest core module. Use `bootComponentGuest(componentBytes, " +
          "{ runtimeGuestBytes })` to run a componentised workload through the " +
          "runtime-guest, or feed the raw `wasmcm_runtime_guest.wasm` bytes " +
          "here.",
      );
    }
  }

  const module = rawBytes instanceof WebAssembly.Module
    ? rawBytes
    : await WebAssembly.compile(rawBytes);

  // Confirm the asyncify branch. `maybe-asyncify` only sticks if the
  // compiled module actually carries the asyncify_* exports; else
  // fall back to sync mode (the pre-asyncify behaviour).
  if (backend === "maybe-asyncify") {
    backend = moduleHasAsyncifyExports(module) ? "asyncify" : "sync";
  }
  const asyncify = backend === "asyncify";

  // Instance-lazy driver shim. At bind time (before the instance
  // exists) `_driver.suspend(fn)` returns a trampoline that resolves to
  // the real backend's suspend on first invocation. `_driver.invoke`
  // wraps an export in either `WebAssembly.promising` (jspi) or the
  // asyncify state-machine driver (asyncify). Sync mode returns the
  // export unchanged.
  //
  // Same pattern as `9X-consumer-jspi-asyncify/simple.mjs`'s
  // `_driver`: the imports object is built before the instance, so we
  // can't call `bindInstance` yet, but we can hand out closures that
  // resolve `_implDriver` at call time.
  let _implDriver = null;
  // PERF (2026-09-02): the lazy trampolines cache the wrapped
  // function reference on first invocation. The previous
  // implementation called `_implDriver.suspend(asyncFn)` — which
  // creates a fresh `suspending_wrap` closure — on EVERY wasm call
  // into the import. Same for invoke's `_implDriver.invoke(exportFn,
  // arguments)` — the closure allocation showed as GC pressure on
  // the tight-loop crossings (bench/backend-comparison.mjs).
  //
  // Fix: capture the wrapped fn once per `_driver.suspend(fn)` call
  // in a mutable cell (`w`). The lazy trampoline populates the cell
  // from `_implDriver` on first fire and reuses it thereafter. This
  // preserves the pre-boot indirection (imports are bound before
  // `_implDriver` exists) while eliminating per-call allocation on
  // the hot path.
  const _driver = {
    suspend: (asyncFn) => {
      if (backend === "jspi") return new WebAssembly.Suspending(asyncFn);
      if (backend === "asyncify") {
        let w = null;
        return function asyncify_suspend_lazy() {
          if (w === null) {
            if (!_implDriver) {
              throw new Error(
                "bootRuntimeGuest: asyncify suspending import fired " +
                  "before instance was bound",
              );
            }
            w = _implDriver.suspend(asyncFn);
          }
          return w.apply(null, arguments);
        };
      }
      return asyncFn;
    },
    invoke: (exportFn) => {
      if (backend === "jspi") return WebAssembly.promising(exportFn);
      if (backend === "asyncify") {
        // For invoke there's no "wrap" to cache — `_implDriver.invoke`
        // is called fresh each time with different args. But we can
        // hoist the `_implDriver` null-check by capturing the invoke
        // reference once. Saves a Map lookup per call.
        let inv = null;
        return function () {
          if (inv === null) {
            if (!_implDriver) {
              throw new Error(
                "bootRuntimeGuest: asyncify invoke called " +
                  "before instance was bound",
              );
            }
            inv = _implDriver.invoke;
          }
          return inv(exportFn, arguments);
        };
      }
      return exportFn;
    },
  };

  const hostProviderTable = makeResourceTable();
  const runtimeInstanceTable = makeResourceTable();

  // Snapshot the imports the module actually declares — we bind only
  // those, matching the Endive `ImportSection` walker's shape.
  const decl = WebAssembly.Module.imports(module);
  const need = new Map();
  for (const imp of decl) {
    if (!need.has(imp.module)) need.set(imp.module, new Set());
    need.get(imp.module).add(imp.name);
  }

  // Build the imports object. `mem` is captured lazily because
  // wit-bindgen imports are invoked from inside guest code, well
  // after we return from `new WebAssembly.Instance`.
  let mem = null;

  // Wall 28b (per-fiber heap-backed scratch) — every JSPI-Suspending host
  // binding below saves the active-scratch handle before its `await` and
  // restores it on resume, so a fiber that interleaves with another
  // (girder's loop-actor `run()` parked on `host.recv` while a
  // turn-actor's `handle()` fires) finds its own scratch region on
  // resume rather than whatever the intervening fiber's `enter_call`
  // set. Populated below after `const ex = instance.exports` — the
  // no-op default keeps behaviour identical when the guest predates
  // the Wall 28b exports.
  const scratchHooks = {
    get: () => 0,
    set: (_h) => {},
  };

  // --------- wasmos:host/transport@0.1.0 (Canonical-ABI wire) --------
  const transport = {
    // host-engine-capabilities: func() -> u64 (no ret area; scalar)
    "host-engine-capabilities": () => t.hostEngineCapabilities(),
    // host-module-imports-count: func(mh: u64) -> u32
    "host-module-imports-count": (mh) => t.hostModuleImportsCount(mh) >>> 0,
    // host-module-exports-count: func(mh: u64) -> u32
    "host-module-exports-count": (mh) => t.hostModuleExportsCount(mh) >>> 0,
    // host-module-import-at: func(mh: u64, index: u32) -> list<u8>
    // wire: (i64 mh, i32 idx, i32 ret_ptr) — ret area 8B (ptr+len)
    "host-module-import-at": (mh, index, retPtr) => {
      const bytes = t.hostModuleImportAt(mh, index >>> 0);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    // host-module-export-at: same shape
    "host-module-export-at": (mh, index, retPtr) => {
      const bytes = t.hostModuleExportAt(mh, index >>> 0);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    // host-compile: func(bytes: list<u8>) -> result<u64, error>
    // wire: (i32 bytes_ptr, i32 bytes_len, i32 ret_ptr) — ret 24B
    "host-compile": (bytesPtr, bytesLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const bytes = mem.readBytes(bytesPtr, bytesLen >>> 0);
        return t.hostCompile(bytes);
      });
    },
    // host-instantiate: func(mh: u64) -> result<u64, error>
    // wire: (i64 mh, i32 ret_ptr) — ret 24B
    "host-instantiate": (mh, retPtr) => {
      writeResultU64(mem, retPtr, () => t.hostInstantiate(mh));
    },
    // host-instantiate-with-imports:
    //   func(mh: u64, frame: list<u8>) -> result<u64, error>
    // wire: (i64 mh, i32 frame_ptr, i32 frame_len, i32 ret_ptr) — ret 24B
    "host-instantiate-with-imports": (mh, framePtr, frameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const frame = mem.readBytes(framePtr, frameLen >>> 0);
        return t.hostInstantiateWithImports(mh, frame);
      });
    },
    // host-instance-export-func: func(ih: u64, name: string) -> result<u64, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr) — ret 24B
    "host-instance-export-func": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return t.hostInstanceExportFunc(ih, name);
      });
    },
    "host-instance-export-memory": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return t.hostInstanceExportMemory(ih, name);
      });
    },
    "host-instance-export-table": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return t.hostInstanceExportTable(ih, name);
      });
    },
    "host-instance-export-global": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return t.hostInstanceExportGlobal(ih, name);
      });
    },
    // host-func-type-of: func(fh: u64) -> list<u8>
    // wire: (i64 fh, i32 ret_ptr) — ret area 8B (ptr+len)
    "host-func-type-of": (fh, retPtr) => {
      const bytes = t.hostFuncTypeOf(fh);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    // host-func-type-size: func(fh: u64) -> u32
    "host-func-type-size": (fh) => t.hostFuncTypeSize(fh) >>> 0,
    // host-call: func(fh: u64, args: list<u8>) -> result<list<u8>, error>
    // wire: (i64 fh, i32 args_ptr, i32 args_len, i32 ret_ptr) — ret 20B
    //
    // In JSPI mode this binding is overwritten below with a
    // `WebAssembly.Suspending`-wrapped async variant so the guest can
    // suspend while `t.hostCall` awaits the (now promising-wrapped) CM
    // dispatch chain. See the JSPI branch after the transport table.
    "host-call": (fh, argsPtr, argsLen, retPtr) => {
      writeResultListU8(mem, retPtr, () => {
        const args = mem.readBytes(argsPtr, argsLen >>> 0);
        return t.hostCall(fh, args);
      });
    },
    // host-create-host-func: func(cb: u64, ty: list<u8>) -> result<u64, error>
    // wire: (i64 cb, i32 ty_ptr, i32 ty_len, i32 ret_ptr) — ret 24B
    "host-create-host-func": (cbId, tyPtr, tyLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const ty = mem.readBytes(tyPtr, tyLen >>> 0);
        return t.hostCreateHostFunc(cbId, ty);
      });
    },
    // Wall-27b two-tier dispatch sibling — same wire, but the mint
    // routes the resulting callable through the promising-wrapped CM
    // dispatch entry so JSPI stack-walk can suspend across an
    // eventual Suspending host-call.
    "host-create-host-func-suspending": (cbId, tyPtr, tyLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const ty = mem.readBytes(tyPtr, tyLen >>> 0);
        return typeof t.hostCreateHostFuncSuspending === "function"
          ? t.hostCreateHostFuncSuspending(cbId, ty)
          : t.hostCreateHostFunc(cbId, ty);
      });
    },
    // host-memory-type-of: func(mh: u64) -> list<u8>
    // wire: (i64 mh, i32 ret_ptr) — ret area 8B (ptr+len)
    "host-memory-type-of": (mh, retPtr) => {
      const bytes = t.hostMemoryTypeOf(mh);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    "host-memory-size-pages": (mh) => t.hostMemorySizePages(mh),
    "host-memory-grow": (mh, deltaPages, retPtr) => {
      // returns `result<u64, error>` per transport.wit — u64 payload at offset 8.
      writeResultU64(mem, retPtr, () => t.hostMemoryGrow(mh, deltaPages));
    },
    // host-memory-read: func(mh: u64, offset: u64, length: u64) -> result<list<u8>, error>
    // wire: (i64 mh, i64 offset, i64 length, i32 ret_ptr) — ret 20B
    "host-memory-read": (mh, offset, length, retPtr) => {
      writeResultListU8(mem, retPtr, () => {
        return t.hostMemoryRead(mh, offset, length);
      });
    },
    // host-memory-write: func(mh: u64, offset: u64, src: list<u8>) -> result<_, error>
    // wire: (i64 mh, i64 offset, i32 src_ptr, i32 src_len, i32 ret_ptr) — ret 20B
    "host-memory-write": (mh, offset, srcPtr, srcLen, retPtr) => {
      writeResultUnit(mem, retPtr, () => {
        const bytes = mem.readBytes(srcPtr, srcLen >>> 0);
        return t.hostMemoryWrite(mh, offset, bytes);
      });
    },
    // Scalar memory read/write helpers. Each returns the raw scalar
    // or writes result<_, error> at ret_ptr, per the WIT signature.
    // For read: `func(mh: u64, offset: u64) -> result<uN, error>`;
    // for write: `func(mh: u64, offset: u64, v: uN) -> result<_, error>`.
    // The u{8,16,32} reads all return `result<u32, error>` — payload at
    // offset 4 (align 4), not offset 8 (align 8) like handle results.
    "host-memory-read-u8": (mh, offset, retPtr) => {
      writeResultU32(mem, retPtr, () => t.hostMemoryReadU8(mh, offset));
    },
    "host-memory-read-u16": (mh, offset, retPtr) => {
      writeResultU32(mem, retPtr, () => t.hostMemoryReadU16(mh, offset));
    },
    "host-memory-read-u32": (mh, offset, retPtr) => {
      writeResultU32(mem, retPtr, () => t.hostMemoryReadU32(mh, offset));
    },
    "host-memory-read-u64": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => t.hostMemoryReadU64(mh, offset));
    },
    "host-memory-read-f32": (mh, offset, retPtr) => {
      // `result<f32, error>` — payload at offset 4.
      writeResultF32(mem, retPtr, () => t.hostMemoryReadF32(mh, offset));
    },
    "host-memory-read-f64": (mh, offset, retPtr) => {
      // `result<f64, error>` — payload at offset 8.
      writeResultF64(mem, retPtr, () => t.hostMemoryReadF64(mh, offset));
    },
    "host-memory-write-u8": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostMemoryWriteU8(mh, offset, v & 0xff));
    },
    "host-memory-write-u16": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostMemoryWriteU16(mh, offset, v & 0xffff));
    },
    "host-memory-write-u32": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostMemoryWriteU32(mh, offset, v >>> 0));
    },
    "host-memory-write-u64": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostMemoryWriteU64(mh, offset, v));
    },
    // Wall-27g fix: V8's WebAssembly.Function binding passes wasm f32/f64
    // params to JS as Number VALUES (preserving the float value), NOT as
    // the u32/u64 bit patterns. The prior code's `vBits >>> 0` + setUint32
    // → getFloat32 round-trip assumed bit-preserving semantics, and
    // silently truncated: `1.0 >>> 0 = 1`, then reinterpreted as f32 =
    // 1.4e-45. Every f32/f64 memory-write on the CM canon-lift chain went
    // through this corruption, showing up first as `length_scale = 1.0`
    // arriving at the ORT encoder as 1.4e-45 (SDP duration collapse to
    // 1 frame per token) in the adopt-mode audio pipeline.
    //
    // Fix: pass the incoming float value straight through to
    // t.hostMemoryWrite{F32,F64} which correctly does `setFloat{32,64}(v)`.
    "host-memory-write-f32": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostMemoryWriteF32(mh, offset, v));
    },
    "host-memory-write-f64": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostMemoryWriteF64(mh, offset, v));
    },
    // Tables + globals — same shape as memory scalars.
    "host-table-type-of": (th, retPtr) => {
      const bytes = t.hostTableTypeOf(th);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    "host-table-size": (th) => t.hostTableSize(th) >>> 0,
    "host-table-grow": (th, delta, initTag, initLo, initHi, retPtr) => {
      // returns `result<u32, error>` per transport.wit — payload at offset 4.
      writeResultU32(mem, retPtr, () => t.hostTableGrow(th, delta, initTag, initLo, initHi));
    },
    "host-table-get": (th, index, retPtr) => {
      writeResultListU8(mem, retPtr, () => t.hostTableGet(th, index));
    },
    "host-table-set": (th, index, valTag, valLo, valHi, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostTableSet(th, index, valTag, valLo, valHi));
    },
    "host-global-type-of": (gh) => t.hostGlobalTypeOf(gh),
    "host-global-get": (gh, retPtr) => {
      const bytes = t.hostGlobalGet(gh);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    "host-global-set": (gh, valTag, valLo, valHi, retPtr) => {
      writeResultUnit(mem, retPtr, () => t.hostGlobalSet(gh, valTag, valLo, valHi));
    },
    // Release primitives — each returns result<_, error> (20B).
    "host-release-module": (h, retPtr) => writeResultUnit(mem, retPtr, () => t.hostReleaseModule(h)),
    "host-release-instance": (h, retPtr) => writeResultUnit(mem, retPtr, () => t.hostReleaseInstance(h)),
    "host-release-func": (h, retPtr) => writeResultUnit(mem, retPtr, () => t.hostReleaseFunc(h)),
    "host-release-memory": (h, retPtr) => writeResultUnit(mem, retPtr, () => t.hostReleaseMemory(h)),
    "host-release-table": (h, retPtr) => writeResultUnit(mem, retPtr, () => t.hostReleaseTable(h)),
    "host-release-global": (h, retPtr) => writeResultUnit(mem, retPtr, () => t.hostReleaseGlobal(h)),
  };

  // --------- transport::host-call — JSPI override --------
  //
  // The synchronous binding installed on the transport table above
  // decodes args, calls `t.hostCall` synchronously, and lowers the
  // result into the ret area. In JSPI mode `t.hostCall` may return a
  // `Promise<Uint8Array>` — because the shim minted by
  // `hostCreateHostFunc` routes through the (now promising-wrapped)
  // CM `dispatch-host-callback` and therefore returns a Promise. The
  // sync writer would happily lower the Promise object itself, which
  // is meaningless to the guest.
  //
  // Wrap the binding in `WebAssembly.Suspending(async …)` so the guest
  // wasm frame suspends across the awaited chain, and the guest resumes
  // once we've decoded the result frame and written it into memory. We
  // snapshot `argsFrame` before the first await so it survives any
  // guest-memory grows that may happen while suspended.
  if (asyncMode) {
    const hostCallAsync = async (fh, argsPtr, argsLen, retPtr) => {
      // Wall 28b: save the fiber's active-scratch handle so that when
      // another fiber interleaves via `enter_call` during our await, we
      // restore our own handle on resume before wasm touches scratch again.
      const savedScratch = scratchHooks.get();
      let argsSnapshot;
      try {
        argsSnapshot = mem.readBytes(argsPtr, argsLen >>> 0);
      } catch (err) {
        writeErrDisc(mem, retPtr, 4, err);
        return;
      }
      try {
        const bytes = await t.hostCall(fh, argsSnapshot);
        const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
        // Copy into guest FIRST (may grow memory), then write disc +
        // ptr/len using a fresh DataView.
        const ptr = mem.copyIntoGuest(src, 1);
        const dv = mem.view();
        dv.setUint32(retPtr, 0, true);
        dv.setUint32(retPtr + 4, ptr, true);
        dv.setUint32(retPtr + 8, src.length, true);
      } catch (err) {
        writeErrDisc(mem, retPtr, 4, err);
      } finally {
        scratchHooks.set(savedScratch);
      }
    };
    transport["host-call"] = _driver.suspend(hostCallAsync);

    // host-instantiate-with-imports must go through the async
    // `WebAssembly.instantiate` API in the browser lane: the sync
    // `new WebAssembly.Instance` path throws for modules larger than
    // 8 MB on the main thread. In JSPI mode we can suspend across the
    // instantiate promise and lower the result once it resolves. The
    // sync binding stays for non-JSPI (Node's sync `new WebAssembly.
    // Instance` has no 8 MB cap).
    const hostInstantiateWithImportsAsync = async (mh, framePtr, frameLen, retPtr) => {
      const savedScratch = scratchHooks.get();
      let frameSnapshot;
      try {
        frameSnapshot = mem.readBytes(framePtr, frameLen >>> 0);
      } catch (e) {
        writeErrDisc(mem, retPtr, 8, e);
        return;
      }
      try {
        const handle = await t.hostInstantiateWithImportsAsync(mh, frameSnapshot);
        const dv = mem.view();
        dv.setUint32(retPtr, 0, true);
        dv.setBigUint64(retPtr + 8, BigInt.asUintN(64, handle), true);
      } catch (e) {
        writeErrDisc(mem, retPtr, 8, e);
      } finally {
        scratchHooks.set(savedScratch);
      }
    };
    transport["host-instantiate-with-imports"] =
      _driver.suspend(hostInstantiateWithImportsAsync);

    // Async host-compile — mirrors host-instantiate-with-imports. The
    // sync path in transport (line 725) uses `new WebAssembly.Module`
    // which V8 refuses on the main thread for modules ≥ 8 MB. In JSPI
    // mode we can suspend across `WebAssembly.compile()`, which has no
    // such cap. Snapshot bytes BEFORE suspending — the guest memory
    // might grow while we're awaiting and any pointer we captured
    // would land on stale data.
    const hostCompileAsync = async (bytesPtr, bytesLen, retPtr) => {
      const savedScratch = scratchHooks.get();
      let bytesSnapshot;
      try {
        bytesSnapshot = mem.readBytes(bytesPtr, bytesLen >>> 0);
      } catch (e) {
        writeErrDisc(mem, retPtr, 8, e);
        return;
      }
      try {
        const handle = await t.hostCompileAsync(bytesSnapshot);
        const dv = mem.view();
        dv.setUint32(retPtr, 0, true);
        dv.setBigUint64(retPtr + 8, BigInt.asUintN(64, handle), true);
      } catch (e) {
        writeErrDisc(mem, retPtr, 8, e);
      } finally {
        scratchHooks.set(savedScratch);
      }
    };
    transport["host-compile"] = _driver.suspend(hostCompileAsync);
  }

  // --------- wasmos:host/embedder-callbacks@0.1.0 --------
  // host-call: func(provider: u32, func: u32, args: list<u8>)
  //   -> result<list<u8>, string>
  // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr) — 12B ret
  //
  // Sync mode: the router callable must return a Uint8Array synchronously.
  // JSPI mode: the router callable may return a Uint8Array OR a
  //   Promise<Uint8Array>; the Suspending wrapper turns any Promise into
  //   a suspension on the wasm stack. The retPtr write happens AFTER the
  //   Promise settles so we re-view guest memory then in case a nested
  //   host operation grew it in the meantime.
  // Per-boot router registry. `driver.registerRouter(...)` writes
  // here; embedderCallbacks["host-call"] reads. Two concurrent
  // bootRuntimeGuest calls used to share cb's module-scope Map and
  // clobber each other's provider-handle → router mappings; this
  // gives each boot its own private table.
  const routerRegistry = cb.createRouterRegistry();
  const embedderCallbacks = {};
  if (asyncMode) {
    const hostCallAsync = async (providerHandle, funcIdx, argsPtr, argsLen, retPtr) => {
      // Wall 28b: see the transport::host-call sibling above.
      const savedScratch = scratchHooks.get();
      try {
        const argBytes = mem.readBytes(argsPtr, argsLen >>> 0);
        const value = await routerRegistry.hostCall(providerHandle >>> 0, funcIdx >>> 0, argBytes);
        const src = value instanceof Uint8Array ? value : new Uint8Array(value ?? 0);
        // Copy into guest FIRST (may grow memory), then write disc + ptr/len
        // using a fresh DataView so the writes land in the current buffer.
        const ptr = mem.copyIntoGuest(src, 1);
        const dv = mem.view();
        dv.setUint32(retPtr, 0, true);
        dv.setUint32(retPtr + 4, ptr, true);
        dv.setUint32(retPtr + 8, src.length, true);
      } catch (err) {
        const msgStr = (err && err.message) ? String(err.message) : String(err ?? "");
        const [ptr, len] = mem.writeString(msgStr);
        const dv = mem.view();
        dv.setUint32(retPtr, 1, true);
        dv.setUint32(retPtr + 4, ptr, true);
        dv.setUint32(retPtr + 8, len, true);
      } finally {
        scratchHooks.set(savedScratch);
      }
    };
    embedderCallbacks["host-call"] = _driver.suspend(hostCallAsync);
    // ADR-017 host-call-v2 WIT dual: same wire shape as host-call, same
    // wrapper. wasm-cm's `wit_bindings.rs::host_callback_dispatch_wit_v2`
    // uses this slot when the guest was built with the `trampoline-inline`
    // feature. Under asyncify each `_driver.suspend()` returns a
    // separate trampoline (both routing to the same underlying async fn
    // through the shared _implDriver); wasm sees two distinct suspending
    // wrappers, which is what JSPI does too.
    embedderCallbacks["host-call-v2"] = _driver.suspend(hostCallAsync);
  } else {
    embedderCallbacks["host-call"] = (providerHandle, funcIdx, argsPtr, argsLen, retPtr) => {
      writeResultListU8OrString(mem, retPtr, () => {
        const argBytes = mem.readBytes(argsPtr, argsLen >>> 0);
        return routerRegistry.hostCall(providerHandle >>> 0, funcIdx >>> 0, argBytes);
      });
    };
    embedderCallbacks["host-call-v2"] = embedderCallbacks["host-call"];
  }

  // Filter to only the imports the module actually declares so we
  // don't ship dead bindings.
  function pickDeclared(moduleName, table) {
    const declared = need.get(moduleName);
    if (!declared) return {};
    const out = {};
    for (const key of declared) {
      if (!(key in table)) {
        throw new Error(
          `wasmcm-runtime-guest-loader: module declares ${moduleName}::${key} ` +
            "which is not implemented by transport/embedder-callbacks bindings",
        );
      }
      out[key] = table[key];
    }
    return out;
  }

  // --------- ADR-017 TRAMPOLINE-INLINE: env.wasmcm_host_call_v2 -------
  //
  // When the guest is built with `--features trampoline-inline`, it
  // imports the raw `env.wasmcm_host_call_v2` extern alongside the WIT
  // `embedder-callbacks::host-call` binding above. On the JSPI hot path
  // the guest calls this extern directly, bypassing the wit-bindings
  // shim. See wasm-cm ADR-017.
  //
  // Wire (identical to the retired `wasmcm_host_call`, 7-arg C-ABI):
  //   provider_handle:      u32
  //   func_idx:             u32
  //   args_frame_ptr:       u32
  //   args_frame_len:       u32
  //   out_results_ptr:      u32   (guest ptr to u32 out-slot for buf ptr)
  //   out_results_len_ptr:  u32   (guest ptr to u32 out-slot for buf len)
  //   out_err_ptr:          u32   (guest ptr to 16-byte err slot)
  // -> u32                          (reserved; always 0 today)
  //
  // The 16-byte err slot layout is
  //   u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag
  // matching `wasmos:host/transport@0.1.0::error`. Bind the extern only
  // if the guest actually imports it (feature-off builds do not);
  // this keeps zero-cost regression for unadopted embedders.
  const envImports = {};
  const wantsHostCallV2 =
    need.get("env") && need.get("env").has("wasmcm_host_call_v2");
  if (wantsHostCallV2) {
    if (!asyncMode) {
      throw new Error(
        "wasmcm-runtime-guest-loader: guest imports " +
          "`env.wasmcm_host_call_v2` (ADR-017 trampoline-inline) but " +
          "this loader is in sync mode. The fast path needs a " +
          "suspending backend — either enable JSPI, feed an " +
          "asyncify-instrumented runtime-guest, or rebuild the guest " +
          "without `--features trampoline-inline`.",
      );
    }
    const hostCallV2Async = async (
      providerHandle,
      funcIdx,
      argsPtr,
      argsLen,
      outPtrSlot,
      outLenSlot,
      errPtr,
    ) => {
      // Wall 28b: see the transport::host-call sibling above.
      const savedScratch = scratchHooks.get();
      try {
        const argBytes = mem.readBytes(argsPtr, argsLen >>> 0);
        const value = await cb.hostCall(
          providerHandle >>> 0,
          funcIdx >>> 0,
          argBytes,
        );
        const src = value instanceof Uint8Array
          ? value
          : new Uint8Array(value ?? 0);
        // Copy into guest FIRST (may grow memory), then re-view so the
        // slot writes land in the current buffer. Same discipline as
        // the shim `hostCallAsync` above.
        const ptr = mem.copyIntoGuest(src, 1);
        const dv = mem.view();
        dv.setUint32(outPtrSlot >>> 0, ptr, true);
        dv.setUint32(outLenSlot >>> 0, src.length, true);
        dv.setUint32(errPtr >>> 0, HOST_OK, true);
        // The guest also expects the remaining 12 bytes of the err
        // slot to be zeroed on success — the guest zeroes them before
        // the call, but under JSPI the scratch can be clobbered
        // between the zero and the read (Wall-27c fix mirrored from
        // wasm32_wrappers::wasmcm_host_call). Explicit zero here.
        dv.setUint32((errPtr >>> 0) + 4, 0, true);
        dv.setUint32((errPtr >>> 0) + 8, 0, true);
        dv.setUint32((errPtr >>> 0) + 12, 0, true);
        return 0;
      } catch (err) {
        const msgStr = (err && err.message)
          ? String(err.message)
          : String(err ?? "");
        const [msgPtr, msgLen] = mem.writeString(msgStr);
        const dv = mem.view();
        dv.setUint32(outPtrSlot >>> 0, 0, true);
        dv.setUint32(outLenSlot >>> 0, 0, true);
        // 16-byte err slot: tag | payload_len | payload_ptr | trap_subtag
        // HOST_ERR_IO (=9) is the closest match for an embedder-callback
        // failure — mirrors what wasm32_wrappers::wasmcm_host_call
        // writes on the shim path.
        dv.setUint32(errPtr >>> 0, HOST_ERR_IO, true);
        dv.setUint32((errPtr >>> 0) + 4, msgLen, true);
        dv.setUint32((errPtr >>> 0) + 8, msgPtr, true);
        dv.setUint32((errPtr >>> 0) + 12, 0, true);
        return 0;
      } finally {
        scratchHooks.set(savedScratch);
      }
    };
    envImports["wasmcm_host_call_v2"] = _driver.suspend(hostCallV2Async);
  }

  const importsObject = {
    "wasmos:host/transport@0.1.0": pickDeclared("wasmos:host/transport@0.1.0", transport),
    "wasmos:host/embedder-callbacks@0.1.0": pickDeclared(
      "wasmos:host/embedder-callbacks@0.1.0",
      embedderCallbacks,
    ),
    // wit-bindgen resource-lifecycle stubs for the guest's exported
    // WIT resources (host-provider, runtime-instance). Never invoked
    // on the raw-C-ABI path this loader drives, but they must link.
    "[export]wasmos:host/embedder-api@0.1.0": {
      "[resource-new]host-provider": (rep) => hostProviderTable.newHandle(rep >>> 0),
      "[resource-drop]host-provider": (handle) => hostProviderTable.drop(handle >>> 0),
      "[resource-new]runtime-instance": (rep) => runtimeInstanceTable.newHandle(rep >>> 0),
      "[resource-drop]runtime-instance": (handle) => runtimeInstanceTable.drop(handle >>> 0),
    },
  };
  // Only attach the `env` namespace when the guest actually imports
  // something from it — an empty namespace would still be honoured by
  // the WebAssembly instantiate contract but adds noise.
  if (wantsHostCallV2) {
    importsObject["env"] = pickDeclared("env", envImports);
  }

  const instance = new WebAssembly.Instance(module, importsObject);
  const ex = instance.exports;
  const memory = ex.memory;
  if (!(memory instanceof WebAssembly.Memory)) {
    throw new Error("wasmcm-runtime-guest-loader: guest did not export `memory`");
  }
  const realloc = ex.cabi_realloc;
  if (typeof realloc !== "function") {
    throw new Error("wasmcm-runtime-guest-loader: guest did not export `cabi_realloc`");
  }
  mem = new GuestMemory(memory, realloc);

  // Wall 28b: late-bind the scratch save/restore hooks the Suspending
  // wrappers above capture in closure. Guests that predate the Wall 28b
  // exports keep the no-op defaults set at hook construction, so the
  // wrappers stay behaviour-neutral for them.
  if (typeof ex.wasmcm_scratch_get_active === "function"
      && typeof ex.wasmcm_scratch_set_active === "function") {
    scratchHooks.get = () => ex.wasmcm_scratch_get_active() >>> 0;
    scratchHooks.set = (h) => { ex.wasmcm_scratch_set_active(h >>> 0); };
  }

  // Bind the asyncify driver to the fresh instance. `_driver.suspend`
  // trampolines installed above resolve to `_implDriver.suspend(fn)`
  // starting with the first wasm-side suspending call. The 16 KiB
  // stack region default matches the emit-side driver — larger call
  // graphs (deep VTK render trees) can raise it via options.stackSize.
  if (asyncify) {
    _implDriver = _ASYNCIFY_DRIVER.bindInstance(
      instance,
      "memory",
      "cabi_realloc",
      (options.stackSize | 0) || 16 * 1024,
    );
  }

  const dispatchHostFunc = typeof ex.wasmcm_dispatch_host_func === "function"
    ? ex.wasmcm_dispatch_host_func
    : null;
  t.setGuestMemory(memory, realloc, dispatchHostFunc);

  // If the guest publishes the CM-native dispatch-host-callback WIT
  // export (Task 61B), wire it into the transport trampoline so
  // create-host-func routes through the sanctioned CM channel rather
  // than the raw-extern fallback. Same shape as the JVM/Rust hosts.
  //
  // wit-bindgen 0.36 core-wasm signature for
  //   `dispatch-host-callback(callback_id: u64, args-frame: list<u8>)
  //     -> result<list<u8>, error>`
  // is `(param i64 i32 i32) (result i32)` — the returned i32 is the
  // pointer to a wit-bindgen-managed ret area laid out as the WIT
  // `result<list<u8>, error>` variant. Post-read we invoke the
  // `cabi_post_*` export to release that area (same discipline the
  // JVM/Rust hosts use).
  //
  // Layout at the returned ret_ptr:
  //   disc @ 0        (u32, 0=ok, 1=err)
  //   payload @ 4     (max(size(list<u8>)=8, size(error)=12) = 12 bytes)
  //     ok:  list ptr @ 4, list len @ 8
  //     err: code (enum, u8+pad4) @ 4, msg ptr @ 8, msg len @ 12
  // Total = 16 bytes.
  const dispatchCallbackName =
    "wasmos:host/embedder-api@0.1.0#dispatch-host-callback";
  const dispatchCallbackPostName =
    "cabi_post_wasmos:host/embedder-api@0.1.0#dispatch-host-callback";
  if (typeof ex[dispatchCallbackName] === "function") {
    const rawDispatchExport = ex[dispatchCallbackName];
    // In JSPI mode wrap the CM dispatch export in `WebAssembly.promising`
    // so it gains its own suspender. Without this the intermediate
    // wasm frame (Wasm B: `dispatch-host-callback`) has no suspender of
    // its own, and any inner `Suspending`-triggered suspension in the
    // eventual embedder-callbacks host-call trips "trying to suspend JS
    // frames" — the un-promised wasm-B frame blocks JSPI's stack walk.
    // Wrapping here makes Wasm B suspendable in its own right; the
    // outermost `wasmcm_call_export_v2` promising wrap in the driver
    // stays untouched.
    // JSPI wraps the dispatch export in `WebAssembly.promising` so
    // any inner Suspending host-call has a suspender on the
    // intermediate wasm frame. Under asyncify the parent invoke
    // (from `driver.callExport` / `driver.instantiateWithImports`)
    // already drives the unwind/rewind loop for the whole call
    // graph — wrapping the dispatch export again would open a
    // second concurrent invoke on a single-flight driver and trip
    // the reentrancy guard mid-call.
    const rawFn = backend === "jspi"
      ? WebAssembly.promising(rawDispatchExport)
      : rawDispatchExport;
    const postFn = typeof ex[dispatchCallbackPostName] === "function"
      ? ex[dispatchCallbackPostName]
      : null;
    const decodeRet = (retPtr) => {
      try {
        const dv = new DataView(memory.buffer);
        const disc = dv.getUint32(retPtr, true);
        if (disc === 0) {
          const listPtr = dv.getUint32(retPtr + 4, true);
          const listLen = dv.getUint32(retPtr + 8, true);
          return new Uint8Array(memory.buffer, listPtr, listLen).slice();
        }
        // err branch — error record starts at retPtr+4 with (code, msg).
        // `code` is an enum lowered as u8 with 3-byte pad; string at +8/+12.
        const codeIdx = dv.getUint8(retPtr + 4);
        const msgPtr = dv.getUint32(retPtr + 8, true);
        const msgLen = dv.getUint32(retPtr + 12, true);
        const message = msgLen === 0
          ? ""
          : new TextDecoder("utf-8").decode(
              new Uint8Array(memory.buffer, msgPtr, msgLen),
            );
        const wrapped = new Error(message || `dispatch-host-callback code=${codeIdx}`);
        wrapped.payload = { code: `enum#${codeIdx}`, message };
        throw wrapped;
      } finally {
        if (postFn && retPtr !== 0) postFn(retPtr);
      }
    };
    if (asyncMode) {
      // Wall-27b two-tier dispatch. §15.9 (session 6+) established
      // that a `WebAssembly.promising`-wrapped dispatch export makes
      // scalar canon ops (counter's [context-get-0]) coerce their
      // returns via `Number(promise) → NaN → 0` and trip wit-
      // bindgen's `assert!(!state.is_null())`. But the memory-mode
      // trampolines (canon-lower over an indirect shim like
      // `wit-component:shim.indirect-wasi:random/random@0.2.3-get-
      // random-bytes`) reach a Suspending-flagged inner host-call —
      // and without a suspender on the intermediate wasm frame the
      // suspend trips "trying to suspend JS frames".
      //
      // Solution: register BOTH dispatch entries. The transport's
      // `hostCreateHostFunc` mints callables that use the sync
      // entry (below); its sibling `hostCreateHostFuncSuspending`
      // (added on the wall-27b landing) mints callables that use
      // the promising-wrapped entry. The runtime-guest picks the
      // right mint per trampoline.
      //
      // Same shape under asyncify: `rawFn` here is
      // `_driver.invoke(rawDispatchExport)`, which routes through the
      // asyncify state machine (unwind/rewind loop) instead of the
      // JSPI promising wrap.
      t.registerDispatchHostCallback((callbackId, argsFrame) => {
        const argsPtr = argsFrame.length === 0
          ? 0
          : mem.copyIntoGuest(argsFrame, 4);
        const retPtr = rawDispatchExport(
          BigInt.asUintN(64, callbackId),
          argsPtr,
          argsFrame.length,
        ) >>> 0;
        return decodeRet(retPtr);
      });
      if (typeof t.registerDispatchHostCallbackSuspending === "function") {
        t.registerDispatchHostCallbackSuspending(async (callbackId, argsFrame) => {
          const argsPtr = argsFrame.length === 0
            ? 0
            : mem.copyIntoGuest(argsFrame, 4);
          // Wall 28b: rawFn is `_driver.invoke(rawDispatchExport)` —
          // awaiting it opens a suspension window during which another
          // JSPI fiber may run its own callExport and change the active
          // scratch region. Save + restore so this fiber's region is
          // active again when we decode the ret area. (Under asyncify
          // there is only one fiber at a time — the save/restore is a
          // no-op but harmless.)
          const savedScratch = scratchHooks.get();
          let retPtr;
          try {
            retPtr = (await rawFn(
              BigInt.asUintN(64, callbackId),
              argsPtr,
              argsFrame.length,
            )) >>> 0;
          } finally {
            scratchHooks.set(savedScratch);
          }
          return decodeRet(retPtr);
        });
      }
    } else {
      t.registerDispatchHostCallback((callbackId, argsFrame) => {
        const argsPtr = argsFrame.length === 0
          ? 0
          : mem.copyIntoGuest(argsFrame, 4);
        const retPtr = rawFn(
          BigInt.asUintN(64, callbackId),
          argsPtr,
          argsFrame.length,
        ) >>> 0;
        return decodeRet(retPtr);
      });
    }
  }

  const driver = new RuntimeGuestDriver(ex, mem, {
    jspi,
    asyncify,
    asyncifyInvoke: asyncify ? _driver.invoke : null,
    transport: t,
    routerRegistry,
  });
  const bundle = {
    module,
    instance,
    memory,
    ex,
    driver,
  };
  // Graceful-teardown pass — see the block comment on `shutdown` for
  // why the bundle owns this rather than the driver.
  installShutdownOnBundle(bundle);
  return bundle;
}

// -----------------------------------------------------------------
// Graceful-teardown pass (`shutdown` method on the boot bundle).
//
// Composes two halves:
//
//   1. The wasm-cm runtime-guest export `wasmcm_shutdown() -> u32`
//      drops every registered component / RuntimeInstance / host-
//      provider entry, clears the pre-compiled module registry, and
//      clears the host-func callback registry. Idempotent — best-
//      effort in a browser tab-close hook.
//
//   2. The JS-side bundle marks itself as `poisoned` so any
//      subsequent call to `parseComponent`, `instantiateWithImports`,
//      or `callExport` throws a clear "boot bundle after shutdown"
//      error instead of blowing up deeper inside the guest.
//
// The `shutdown` method lives on the bundle rather than the driver
// because poisoning is a bundle-wide state — the wasm memory /
// exports / driver are all conceptually torn down together.
//
// Idempotent: repeat calls resolve to the same result without ever
// re-driving `wasmcm_shutdown`.
// -----------------------------------------------------------------

/** Sentinel used by the driver method-wrappers below. */
const POISONED_MESSAGE =
  "runtime-guest boot bundle: operation invoked after shutdown() — this " +
  "bundle is poisoned. Call bootRuntimeGuest(...) again to obtain a fresh " +
  "bundle.";

/**
 * Bolt a `shutdown()` method + method-wrappers onto a freshly-built
 * boot bundle. Called from `bootRuntimeGuest` right before return —
 * the bundle sees these attachments as if they had always been there.
 *
 * @param {ReturnType<typeof bootRuntimeGuest> extends Promise<infer T> ? T : never} bundle
 */
function installShutdownOnBundle(bundle) {
  const { driver, ex } = bundle;
  let poisoned = false;
  let shutdownResult = null;

  // Wrap every driver method that would touch the guest post-shutdown
  // so it throws a clear error instead of trapping deep inside wasm.
  // The list mirrors the runtime-guest exports the SDK actually calls;
  // helpers that only touch dispatch scratch (streamRead, streamIsClosed)
  // are wrapped too since they'd hit the cleared instances table.
  const guardedMethods = [
    "parseComponent",
    "instantiateWithImports",
    "callExport",
    "registerHostProvider",
    "streamRead",
    "streamIsClosed",
    "streamNewPairHost",
    "streamWriteHostBytes",
    "streamWriteHostItems",
    "streamCloseWriterHost",
  ];
  for (const name of guardedMethods) {
    const original = driver[name];
    if (typeof original !== "function") continue;
    driver[name] = function guarded(...args) {
      if (poisoned) {
        throw new Error(`${POISONED_MESSAGE} (blocked call: driver.${name})`);
      }
      return original.apply(this, args);
    };
  }

  bundle.shutdown = function shutdown() {
    if (poisoned) return shutdownResult;
    poisoned = true;
    // Drive the wasm-side teardown export. Absent (older guest blob)
    // is not a hard error — we still poison the bundle so downstream
    // calls fail loudly, matching the "always safe to call twice"
    // idempotency guarantee even when the wire pre-dates the export.
    let exportRc = null;
    if (typeof ex.wasmcm_shutdown === "function") {
      try {
        exportRc = ex.wasmcm_shutdown() >>> 0;
      } catch (err) {
        // Best-effort — a hung / trapping guest must not prevent tab
        // close. Swallow and report through the return value so a
        // caller inspecting the result can see what happened.
        exportRc = null;
        shutdownResult = { ok: false, trapped: true, error: err };
        return shutdownResult;
      }
    }
    shutdownResult = {
      ok: true,
      // `null` when the guest predates the export; `1` on a clean
      // pass; `0` when the guest reported a re-entrant partial clear
      // (state slot borrow held, scratch registries still cleared).
      exportRc,
    };
    return shutdownResult;
  };
}

// -----------------------------------------------------------------
// Manifest-driven pre-registration of build-time-compiled core modules.
//
// Solves the "Wasm code generation disallowed by embedder" wall on
// hosts that ban dynamic Wasm compilation (Cloudflare Workers being the
// motivating case). Companion to the `wasmcm-decompose` build-time
// tool in wasm-cm: the decomposer emits a manifest listing every core
// module the component embeds, keyed by SHA-256; the host bundler
// build-time-compiles each sidecar into a `WebAssembly.Module`; and
// this helper stitches the two together at boot.
// -----------------------------------------------------------------

/**
 * Register every module in the manifest with the runtime-guest so
 * subsequent `host-compile` requests short-circuit against a pre-
 * compiled `WebAssembly.Module`.
 *
 * # v2 stripping (manifest.version === 2)
 *
 * A v2 manifest asks the caller to hand over the raw module bytes
 * (`bytesByHash`) in addition to the pre-compiled
 * `WebAssembly.Module`s. The bytes are what the runtime-guest uses
 * inside `wasmcm_parse_v2` to reconstruct a v2-stripped component's
 * removed `ModuleSection`s before parsing — without them the parser
 * sees a component whose declared indices reference wire slots the
 * stripped file no longer carries.
 *
 * If `manifest.version === 2` but `bytesByHash` is omitted, this
 * helper throws: the v2 code path is guaranteed to fail on the first
 * `parseComponent(strippedBytes)` call, and failing at pre-register
 * time is much easier to trace.
 *
 * For a v1 manifest (or a v2 manifest where the caller genuinely
 * does not intend to feed stripped bytes — e.g. reconstructed
 * offline), `bytesByHash` may be omitted; the compile short-circuit
 * still works via the hash-of-incoming-bytes lookup.
 *
 * @param {RuntimeGuestDriver} driver  the driver returned from `bootRuntimeGuest`
 * @param {{ version?: number, core_modules: Array<{ hash: string, path: string }> }} manifest
 *   the JSON emitted by `wasmcm-decompose` (already parsed).
 * @param {Map<string, WebAssembly.Module> | Record<string, WebAssembly.Module>} modulesByHash
 *   pre-compiled `WebAssembly.Module`s keyed by the hex hash from the
 *   manifest. On Cloudflare Workers, each value comes from a build-
 *   time `CompiledWasm` import; in browsers, `WebAssembly.compile` at
 *   startup is fine (this helper is opt-in — the browser path is not
 *   forced through it).
 * @param {Map<string, Uint8Array | ArrayBuffer> | Record<string, Uint8Array | ArrayBuffer>} [bytesByHash]
 *   optional raw module bytes (Data-rule import) keyed by hex hash.
 *   Required when `manifest.version >= 2` so the runtime-guest can
 *   reconstruct the stripped component at parse time.
 *
 * Idempotent per hash — the guest's registry uses replace-semantics.
 * Missing modules throw before any partial registration happens (early
 * fail is more debuggable than a mid-boot half-registered state).
 *
 * @returns {number} the number of modules registered.
 */
export function preRegisterPrecompiledModules(driver, manifest, modulesByHash, bytesByHash) {
  if (!driver || typeof driver.provideprecompiledModule !== "function") {
    throw new Error(
      "preRegisterPrecompiledModules: expected a RuntimeGuestDriver — call " +
        "bootRuntimeGuest(...) first and pass the returned `boot.driver`.",
    );
  }
  if (!manifest || !Array.isArray(manifest.core_modules)) {
    throw new Error(
      "preRegisterPrecompiledModules: manifest is missing the `core_modules` array — " +
        "did you pass a `wasmcm-decompose`-emitted manifest.json?",
    );
  }
  // Bytes are required for v2. The version field may legitimately be
  // absent on very old (pre-schema) manifests; treat missing/undefined
  // as v1.
  const manifestVersion = typeof manifest.version === "number" ? manifest.version : 1;
  const bytesRequired = manifestVersion >= 2;
  const bytesPath = bytesRequired
    && typeof driver.provideprecompiledModuleWithBytes !== "function";
  if (bytesRequired && bytesByHash === undefined) {
    throw new Error(
      "preRegisterPrecompiledModules: manifest.version >= 2 requires `bytesByHash` " +
        "(raw module bytes per hash) so the runtime-guest can reconstruct the stripped " +
        "component at parse time — pass the fourth argument.",
    );
  }
  if (bytesPath) {
    throw new Error(
      "preRegisterPrecompiledModules: runtime-guest is missing the " +
        "`wasmcm_provide_precompiled_module_with_bytes` export — rebuild the " +
        "runtime-guest wasm against wasm-cm's post-Task-95 branch to run a v2 manifest.",
    );
  }
  const lookupModule = (hash) => {
    if (modulesByHash instanceof Map) return modulesByHash.get(hash);
    if (modulesByHash && typeof modulesByHash === "object") return modulesByHash[hash];
    return undefined;
  };
  const lookupBytes = (hash) => {
    if (!bytesByHash) return undefined;
    if (bytesByHash instanceof Map) return bytesByHash.get(hash);
    if (typeof bytesByHash === "object") return bytesByHash[hash];
    return undefined;
  };
  // Fail-fast pass so we don't half-register the manifest before
  // discovering a missing module.
  for (const entry of manifest.core_modules) {
    if (typeof entry.hash !== "string" || entry.hash.length !== 64) {
      throw new Error(
        `preRegisterPrecompiledModules: manifest entry has invalid hash '${entry.hash}' ` +
          "(expected 64-char hex-encoded SHA-256)",
      );
    }
    if (!(lookupModule(entry.hash) instanceof WebAssembly.Module)) {
      throw new Error(
        `preRegisterPrecompiledModules: no WebAssembly.Module supplied for ` +
          `manifest hash ${entry.hash} (${entry.path ?? "unknown path"})`,
      );
    }
    if (bytesRequired) {
      const raw = lookupBytes(entry.hash);
      if (!(raw instanceof Uint8Array) && !(raw instanceof ArrayBuffer)) {
        throw new Error(
          `preRegisterPrecompiledModules: manifest.version=${manifestVersion} needs raw ` +
            `bytes for hash ${entry.hash} but bytesByHash[hash] is missing or of wrong ` +
            "type (expected Uint8Array or ArrayBuffer).",
        );
      }
    }
  }
  // Route through this driver's transport instance so precompiled
  // modules register in the same handle table the driver's own
  // `hostInstantiate` will consult. Falls back to the module-level
  // default when the driver predates the per-driver transport (very
  // old test paths only).
  const drvTransport = driver.transport ?? { hostRegisterPrecompiledModule };
  let count = 0;
  for (const entry of manifest.core_modules) {
    const module = lookupModule(entry.hash);
    const hostHandle = drvTransport.hostRegisterPrecompiledModule(module);
    if (bytesRequired) {
      const raw = lookupBytes(entry.hash);
      const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
      driver.provideprecompiledModuleWithBytes(hexToBytes(entry.hash), bytes, hostHandle);
    } else {
      driver.provideprecompiledModule(hexToBytes(entry.hash), hostHandle);
    }
    count += 1;
  }
  return count;
}

function hexToBytes(hex) {
  if (typeof hex !== "string" || hex.length % 2 !== 0) {
    throw new Error(`hexToBytes: expected even-length hex, got ${hex}`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    const byte = parseInt(hex.substr(i * 2, 2), 16);
    if (Number.isNaN(byte)) {
      throw new Error(`hexToBytes: bad hex nibble at offset ${i * 2}`);
    }
    out[i] = byte;
  }
  return out;
}

// -----------------------------------------------------------------
// Raw-C-ABI driver.
//
// Same shape as WasmcmRuntimeGuestLoader.java's public methods
// (parseComponent / registerHostProvider / instantiateWithImports /
// callExport) and `hosts/rust/src/lib.rs`'s equivalent.
// -----------------------------------------------------------------

export class RuntimeGuestError extends Error {
  constructor(site, tag, message, trapSubtag = 0) {
    super(`${site}: guest err tag=${tag} trap=${trapSubtag}${message ? ` msg=${message}` : ""}`);
    this.name = "RuntimeGuestError";
    this.site = site;
    this.tag = tag;
    this.rawMessage = message;
    this.trapSubtag = trapSubtag;
  }
}

class RuntimeGuestDriver {
  constructor(ex, mem, {
    jspi = false,
    asyncify = false,
    asyncifyInvoke = null,
    transport = null,
    routerRegistry = null,
  } = {}) {
    const need = [
      "wasmcm_alloc",
      "wasmcm_free",
      "wasmcm_parse_v2",
      "wasmcm_register_host_provider",
      "wasmcm_instantiate_with_imports_v2",
      "wasmcm_call_export_v2",
      "memory",
    ];
    for (const n of need) {
      if (typeof ex[n] === "undefined") {
        throw new Error(`RuntimeGuestDriver: guest missing raw export ${n}`);
      }
    }
    this.ex = ex;
    this.mem = mem;
    this.jspi = jspi;
    this.asyncify = asyncify;
    // `async` is a reserved word in strict-mode contexts. Use
    // `asyncMode` on the instance too.
    this.asyncMode = jspi || asyncify;
    // Per-driver transport instance — owns this boot's handle tables,
    // guest-memory triple, dispatch-callback singletons. `preRegisterPrecompiledModules`
    // + `onImportedResourceDrop` route through this driver's transport
    // rather than the module-level default, so multi-driver embedders
    // stay isolated. Falls back to a no-op sentinel if a caller ever
    // constructs a driver without `bootRuntimeGuest` (test paths).
    this.transport = transport;
    // Per-driver router registry — private Map<providerHandle, router>
    // scoped to this boot. Two concurrent `bootRuntimeGuest` calls
    // used to share `cb.registerRouter` / `cb.hostCall`'s module-
    // scope Map, so their per-instance provider-handle spaces (both
    // starting at 1) clobbered each other. The per-boot registry
    // fixes that; falls back to the module-scope singleton for
    // callers that skip `bootRuntimeGuest` (e.g. tests instantiating
    // a driver directly).
    this._routerRegistry = routerRegistry ?? cb;
    // In JSPI mode, the two entry exports that may re-enter the host
    // (through embedder-callbacks::host-call) get wrapped in
    // `WebAssembly.promising`. Everything else on the raw C-ABI is
    // pure guest work — no host round-trip — so we leave those alone.
    // Callers who invoke `callExport` or `instantiateWithImports` on
    // a JSPI driver receive a Promise; sync-mode callers see the
    // pre-JSPI sync return unchanged.
    if (jspi) {
      this._callExportRaw = WebAssembly.promising(ex.wasmcm_call_export_v2);
      this._instantiateWithImportsRaw = WebAssembly.promising(
        ex.wasmcm_instantiate_with_imports_v2,
      );
    } else if (asyncify) {
      // Asyncify: route through the driver's `invoke` retry-loop so
      // the export drives through any number of unwind/rewind cycles
      // that inner suspending host-calls may trigger. `asyncifyInvoke`
      // is the same closure `_driver.invoke` from boot; it wraps an
      // export in a Promise-returning callable that the async #callExportAsync
      // / #instantiateWithImportsAsync methods below can `await`.
      this._callExportRaw = asyncifyInvoke(ex.wasmcm_call_export_v2);
      this._instantiateWithImportsRaw = asyncifyInvoke(
        ex.wasmcm_instantiate_with_imports_v2,
      );
    } else {
      this._callExportRaw = ex.wasmcm_call_export_v2;
      this._instantiateWithImportsRaw = ex.wasmcm_instantiate_with_imports_v2;
    }
    // Trap-recovery hook: wasm-cm's guest-side transient state
    // (MAY_ENTER reentry guard, dispatch-scratch bump, ...) unwinds
    // via RAII/LIFO on normal return. Wasm traps and Rust panics
    // unwind the wasm stack WITHOUT running Rust destructors OR the
    // paired `wasmcm_free` pops, so every scope that was open at trap
    // time stays held forever. Subsequent calls then see stale state:
    // reentry-guard rejects with `ReentryIntoInstance`, and the
    // dispatch-scratch cursor sits at some non-zero watermark whose
    // neighbourhood accumulates stale pointer + length values that a
    // later CM dispatch reads as "value frame truncated: need N got
    // M" garbage.
    //
    // Prefer the modern `wasmcm_reset_after_trap` (recovers all of
    // reentry + scratch in one call, and returns a bitmask of what
    // was cleared). Fall back to the earlier
    // `wasmcm_reentry_release_after_trap` name for guests built
    // before the extension. `undefined` on hosts / guests that
    // predate both — the wrappers below guard on that.
    this._resetAfterTrap =
      typeof ex.wasmcm_reset_after_trap === "function"
        ? ex.wasmcm_reset_after_trap
        : (typeof ex.wasmcm_reentry_release_after_trap === "function"
             ? ex.wasmcm_reentry_release_after_trap
             : undefined);

    // Wall 28b (per-fiber heap-backed scratch): every entry-point call
    // captures a fresh region here so concurrent JSPI fibers each hold
    // their own arena — a fiber's `dispatch_alloc`/`dispatch_free` never
    // collides with another fiber's live allocations. Guests that
    // predate the Wall 28b exports fall through the no-op stubs so
    // behaviour is identical for them (single-arena LIFO discipline).
    this._scratchEnter =
      typeof ex.wasmcm_scratch_enter_call === "function"
        ? (hint) => ex.wasmcm_scratch_enter_call((hint | 0) >>> 0) >>> 0
        : (_hint) => 0;
    this._scratchExit =
      typeof ex.wasmcm_scratch_exit_call === "function"
        ? (h) => { ex.wasmcm_scratch_exit_call((h | 0) >>> 0); }
        : (_h) => {};

    // PERF (2026-09-02): the same export names ("tegmentum:vtk/
    // object-manager@0.1.0#[method]session.invoke", etc.) get re-
    // encoded on every callExport. Session.invoke alone runs this
    // 10-100k times per frame in a busy scene. Cache the encoded
    // bytes keyed by string; the Map is bounded by the number of
    // distinct exports the caller invokes (typically <20 for a
    // vtk-session workload). Never evicts — the name set is
    // effectively static per session lifetime.
    this._nameBytesCache = new Map();
  }

  // Lookup-or-encode helper for export names. Shared by
  // #callExportSync + #callExportAsync + #instantiateWithImports*.
  #encodeNameCached(name) {
    let bytes = this._nameBytesCache.get(name);
    if (bytes === undefined) {
      bytes = _TE.encode(name);
      this._nameBytesCache.set(name, bytes);
    }
    return bytes;
  }

  alloc(size, align = 4) {
    if (size === 0) return 0;
    return this.ex.wasmcm_alloc(size >>> 0, align >>> 0) >>> 0;
  }
  free(ptr, size) {
    if (ptr === 0 || size === 0) return;
    this.ex.wasmcm_free(ptr >>> 0, size >>> 0);
  }

  #checkErr(errPtr, site) {
    const dv = new DataView(this.mem.memory.buffer);
    const tag = dv.getUint32(errPtr, true);
    if (tag === HOST_OK) return;
    const msgLen = dv.getUint32(errPtr + 4, true);
    const msgPtr = dv.getUint32(errPtr + 8, true);
    const trapSub = dv.getUint32(errPtr + 12, true);
    let message = "";
    if (msgLen > 0 && msgPtr !== 0) {
      message = new TextDecoder("utf-8").decode(
        new Uint8Array(this.mem.memory.buffer, msgPtr, msgLen),
      );
      // Guest allocated the message via dispatch scratch — free it back.
      this.free(msgPtr, msgLen);
    }
    throw new RuntimeGuestError(site, tag, message, trapSub);
  }

  /**
   * Parse a raw component `.wasm` blob and register it with the
   * runtime-guest. Returns an opaque component handle for use with
   * {@link RuntimeGuestDriver#instantiateWithImports}.
   *
   * Auto-adapts to the runtime-guest's 64 KiB dispatch-scratch cap
   * (see `wasm-cm/crates/wasmcm-runtime-guest/src/allocator.rs`
   * `DISPATCH_STACK_BYTES`). The fast path — `wasmcm_alloc` — is a
   * LIFO bump allocator sized for the small argument frames the WIT
   * ABI passes back and forth. `cargo component build`-produced
   * workloads are hundreds of KB, so any real component blows through
   * the cap. When it does, `wasmcm_alloc` returns 0; we detect that
   * and fall back to `cabi_realloc` (the wit-bindgen-installed Rust
   * global allocator, which grows guest memory without a fixed cap).
   * `wasmcm_parse_v2` reads the bytes via `core::slice::from_raw_parts`
   * and does not care which allocator produced the pointer.
   *
   * @param {Uint8Array | ArrayBuffer} bytes  raw component `.wasm` blob
   * @returns {number} component handle
   */
  parseComponent(bytes) {
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    // Try dispatch-scratch first — cheap, LIFO, no memory growth. Any
    // non-trivial cargo-component-produced workload trips the 64 KiB
    // cap, in which case wasmcm_alloc returns 0 and we fall back to
    // the cabi_realloc-backed heap. The 16 B err slot always fits.
    let bytesPtr = src.length === 0
      ? 0
      : this.ex.wasmcm_alloc(src.length >>> 0, 1) >>> 0;
    let usedCabiRealloc = false;
    if (bytesPtr === 0 && src.length > 0) {
      const cabiRealloc = this.ex.cabi_realloc;
      if (typeof cabiRealloc !== "function") {
        throw new Error(
          `RuntimeGuestDriver.parseComponent: component is ${src.length} B ` +
            "which exceeds the runtime-guest dispatch-scratch cap (64 KiB), " +
            "and the runtime-guest exposes no cabi_realloc export to fall back on",
        );
      }
      bytesPtr = cabiRealloc(0, 0, 1, src.length) >>> 0;
      if (bytesPtr === 0) {
        throw new Error(
          `RuntimeGuestDriver.parseComponent: cabi_realloc failed to allocate ${src.length} B ` +
            "for component bytes",
        );
      }
      usedCabiRealloc = true;
    }
    const errPtr = this.alloc(16, 4);
    try {
      if (src.length > 0) {
        new Uint8Array(this.mem.memory.buffer, bytesPtr, src.length).set(src);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const handle = this.ex.wasmcm_parse_v2(bytesPtr, src.length, errPtr) >>> 0;
      if (handle === 0) this.#checkErr(errPtr, "wasmcm_parse_v2");
      return handle;
    } finally {
      this.free(errPtr, 16);
      if (usedCabiRealloc) {
        // cabi_realloc frees when `new_size` is zero.
        this.ex.cabi_realloc(bytesPtr, src.length, 1, 0);
      } else if (src.length > 0) {
        this.free(bytesPtr, src.length);
      }
    }
  }

  registerHostProvider(interfaceName, numFuncs) {
    const nameBytes = _TE.encode(interfaceName);
    const namePtr = this.alloc(Math.max(nameBytes.length, 1), 1);
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const handle = this.ex.wasmcm_register_host_provider(
        namePtr,
        nameBytes.length,
        numFuncs >>> 0,
        errPtr,
      ) >>> 0;
      if (handle === 0) this.#checkErr(errPtr, "wasmcm_register_host_provider");
      return handle;
    } finally {
      this.free(errPtr, 16);
      this.free(namePtr, nameBytes.length);
    }
  }

  /**
   * Register a dispatch callback for a provider handle previously
   * returned by {@link registerHostProvider}. Delegates to the
   * module-level `registerRouter` in `./embedder-callbacks-impl.mjs` —
   * exposed as a method here so tools that expect a single object
   * carrying both `registerHostProvider` and `registerRouter` (notably
   * `wit-js-bindgen --role runtime-guest`'s emitted
   * `registerHostProviders(driver, impls)`) can pass a bare driver
   * without having to wrap it in a shim.
   *
   * @param {number} providerHandle
   * @param {(funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>} router
   */
  registerRouter(providerHandle, router) {
    this._routerRegistry.registerRouter(providerHandle, router);
  }

  /**
   * Drive wasmcm_instantiate_with_imports_v2.
   *
   * In JSPI mode returns a Promise (the underlying export is wrapped in
   * `WebAssembly.promising` so any host-call reached during
   * instantiation can suspend on a Promise-returning router). In sync
   * mode returns the handle directly, unchanged from pre-JSPI callers.
   *
   * @param {number} componentHandle
   * @param {Array<{interfaceName: string, providerHandle: number}>} imports
   * @returns {number | Promise<number>}
   */
  instantiateWithImports(componentHandle, imports) {
    if (this.asyncMode) return this.#instantiateWithImportsAsync(componentHandle, imports);
    return this.#instantiateWithImportsSync(componentHandle, imports);
  }

  #instantiateWithImportsSync(componentHandle, imports) {
    if (imports.length === 0) {
      // Fast path — no imports frame allocation.
      const errPtr = this.alloc(16, 4);
      try {
        new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
        const scratchHandle = this._scratchEnter(0);
        let h;
        try {
          h = this._instantiateWithImportsRaw(
            componentHandle >>> 0, 0, 0, errPtr,
          ) >>> 0;
        } finally {
          if (scratchHandle !== 0) this._scratchExit(scratchHandle);
        }
        if (h === 0) this.#checkErr(errPtr, "wasmcm_instantiate_with_imports_v2");
        return h;
      } finally {
        this.free(errPtr, 16);
      }
    }
    const namesAllocated = [];
    // Frame: u32 count | { u32 name_ptr, u32 name_len, u32 provider_handle } * count
    const frameLen = 4 + 12 * imports.length;
    const framePtr = this.alloc(frameLen, 4);
    const errPtr = this.alloc(16, 4);
    try {
      const dv = new DataView(this.mem.memory.buffer);
      dv.setUint32(framePtr, imports.length, true);
      for (let i = 0; i < imports.length; i++) {
        const { interfaceName, providerHandle } = imports[i];
        const nameBytes = _TE.encode(interfaceName);
        const np = this.alloc(Math.max(nameBytes.length, 1), 1);
        namesAllocated.push([np, nameBytes.length]);
        new Uint8Array(this.mem.memory.buffer, np, nameBytes.length).set(nameBytes);
        const rowBase = framePtr + 4 + i * 12;
        // Fresh DataView because alloc may have grown memory.
        const dv2 = new DataView(this.mem.memory.buffer);
        dv2.setUint32(rowBase, np, true);
        dv2.setUint32(rowBase + 4, nameBytes.length, true);
        dv2.setUint32(rowBase + 8, providerHandle >>> 0, true);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const scratchHandle = this._scratchEnter(0);
      let h;
      try {
        h = this._instantiateWithImportsRaw(
          componentHandle >>> 0,
          framePtr,
          frameLen,
          errPtr,
        ) >>> 0;
      } finally {
        if (scratchHandle !== 0) this._scratchExit(scratchHandle);
      }
      if (h === 0) this.#checkErr(errPtr, "wasmcm_instantiate_with_imports_v2");
      return h;
    } finally {
      this.free(errPtr, 16);
      for (let j = namesAllocated.length - 1; j >= 0; j--) {
        const [np, nl] = namesAllocated[j];
        this.free(np, nl);
      }
      this.free(framePtr, frameLen);
    }
  }

  async #instantiateWithImportsAsync(componentHandle, imports) {
    if (imports.length === 0) {
      const errPtr = this.alloc(16, 4);
      try {
        new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
        const scratchHandle = this._scratchEnter(0);
        let raw;
        try {
          raw = await this._instantiateWithImportsRaw(
            componentHandle >>> 0, 0, 0, errPtr,
          );
        } finally {
          if (scratchHandle !== 0) this._scratchExit(scratchHandle);
        }
        const h = raw >>> 0;
        if (h === 0) this.#checkErr(errPtr, "wasmcm_instantiate_with_imports_v2");
        return h;
      } finally {
        this.free(errPtr, 16);
      }
    }
    const namesAllocated = [];
    const frameLen = 4 + 12 * imports.length;
    const framePtr = this.alloc(frameLen, 4);
    const errPtr = this.alloc(16, 4);
    try {
      const dv = new DataView(this.mem.memory.buffer);
      dv.setUint32(framePtr, imports.length, true);
      for (let i = 0; i < imports.length; i++) {
        const { interfaceName, providerHandle } = imports[i];
        const nameBytes = _TE.encode(interfaceName);
        const np = this.alloc(Math.max(nameBytes.length, 1), 1);
        namesAllocated.push([np, nameBytes.length]);
        new Uint8Array(this.mem.memory.buffer, np, nameBytes.length).set(nameBytes);
        const rowBase = framePtr + 4 + i * 12;
        const dv2 = new DataView(this.mem.memory.buffer);
        dv2.setUint32(rowBase, np, true);
        dv2.setUint32(rowBase + 4, nameBytes.length, true);
        dv2.setUint32(rowBase + 8, providerHandle >>> 0, true);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const scratchHandle = this._scratchEnter(0);
      let raw;
      try {
        raw = await this._instantiateWithImportsRaw(
          componentHandle >>> 0,
          framePtr,
          frameLen,
          errPtr,
        );
      } finally {
        if (scratchHandle !== 0) this._scratchExit(scratchHandle);
      }
      const h = raw >>> 0;
      if (h === 0) this.#checkErr(errPtr, "wasmcm_instantiate_with_imports_v2");
      return h;
    } finally {
      this.free(errPtr, 16);
      for (let j = namesAllocated.length - 1; j >= 0; j--) {
        const [np, nl] = namesAllocated[j];
        this.free(np, nl);
      }
      this.free(framePtr, frameLen);
    }
  }

  /**
   * Register a pre-compiled `WebAssembly.Module` with the runtime-guest
   * keyed by content SHA-256, satisfying future `host-compile` calls
   * for those exact bytes without ever routing through the
   * (potentially banned) `new WebAssembly.Module` primitive.
   *
   * Companion to the `wasmcm-decompose` build-time tool in wasm-cm:
   * the decomposer emits sidecar `.wasm` files keyed by SHA-256 + a
   * manifest; the host bundler compiles each sidecar to a
   * `WebAssembly.Module` at build time (e.g. Cloudflare Workers'
   * `CompiledWasm` rule) and hands each one here at boot.
   *
   * Order matters: pre-register every module in the manifest BEFORE
   * calling `instantiateWithImports` on any component that would
   * embed them. Registration is a one-liner in the JS harness:
   *
   * ```js
   * import * as t from "./transport-impl.mjs";
   * for (const entry of manifest.core_modules) {
   *   const module = precompiledModulesByHash.get(entry.hash);
   *   const hostHandle = t.hostRegisterPrecompiledModule(module);
   *   driver.provideprecompiledModule(hexToBytes(entry.hash), hostHandle);
   * }
   * ```
   *
   * The runtime-guest returns `1` on success. Any error routes through
   * the standard err-slot protocol and surfaces as `RuntimeGuestError`.
   *
   * @param {Uint8Array} hash            32-byte SHA-256 digest
   * @param {bigint | number} hostModuleHandle  opaque host module handle
   *   returned by `hostRegisterPrecompiledModule` (or any other host
   *   route that stashes a `WebAssembly.Module` in the transport's
   *   handle table).
   */
  provideprecompiledModule(hash, hostModuleHandle) {
    if (!(hash instanceof Uint8Array)) {
      throw new Error(
        "RuntimeGuestDriver.provideprecompiledModule: hash must be a Uint8Array",
      );
    }
    if (hash.length !== 32) {
      throw new Error(
        `RuntimeGuestDriver.provideprecompiledModule: hash length ${hash.length} != 32 (SHA-256)`,
      );
    }
    if (typeof this.ex.wasmcm_provide_precompiled_module !== "function") {
      throw new Error(
        "RuntimeGuestDriver.provideprecompiledModule: guest binary is missing " +
          "the `wasmcm_provide_precompiled_module` export — rebuild the " +
          "runtime-guest wasm against wasm-cm's decompose branch (post-Task-92)",
      );
    }
    const handleBig = typeof hostModuleHandle === "bigint"
      ? hostModuleHandle
      : BigInt(hostModuleHandle);
    const hashPtr = this.alloc(32, 1);
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, hashPtr, 32).set(hash);
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const rc = this.ex.wasmcm_provide_precompiled_module(
        hashPtr,
        32,
        handleBig,
        errPtr,
      ) >>> 0;
      if (rc !== 1) this.#checkErr(errPtr, "wasmcm_provide_precompiled_module");
    } finally {
      this.free(errPtr, 16);
      this.free(hashPtr, 32);
    }
  }

  /**
   * Companion to {@link RuntimeGuestDriver#provideprecompiledModule}
   * that ALSO hands the runtime-guest the module's raw bytes.
   *
   * A v2-stripped component (produced by `wasmcm-decompose` post-Task-94)
   * removes each top-level `ModuleSection` from the wire; only the
   * SHA-256 hashes survive, in the file's leading `wasmcm-decomposed-v1`
   * custom section. `wasmcm_parse_v2` reconstructs the original
   * component by splicing the pre-registered bytes back into those
   * removed slots. That reconstruction path needs the bytes here —
   * the compile-shortcut alone (just the handle) is not enough.
   *
   * @param {Uint8Array} hash            32-byte SHA-256 digest
   * @param {Uint8Array} bytes           raw core-module bytes
   * @param {bigint | number} hostModuleHandle  opaque host module handle
   *   as documented on {@link RuntimeGuestDriver#provideprecompiledModule}.
   */
  provideprecompiledModuleWithBytes(hash, bytes, hostModuleHandle) {
    if (!(hash instanceof Uint8Array)) {
      throw new Error(
        "RuntimeGuestDriver.provideprecompiledModuleWithBytes: hash must be a Uint8Array",
      );
    }
    if (hash.length !== 32) {
      throw new Error(
        `RuntimeGuestDriver.provideprecompiledModuleWithBytes: hash length ${hash.length} != 32 (SHA-256)`,
      );
    }
    if (!(bytes instanceof Uint8Array)) {
      throw new Error(
        "RuntimeGuestDriver.provideprecompiledModuleWithBytes: bytes must be a Uint8Array",
      );
    }
    if (typeof this.ex.wasmcm_provide_precompiled_module_with_bytes !== "function") {
      throw new Error(
        "RuntimeGuestDriver.provideprecompiledModuleWithBytes: guest binary is missing " +
          "the `wasmcm_provide_precompiled_module_with_bytes` export — rebuild the " +
          "runtime-guest wasm against wasm-cm's post-Task-95 branch to run a v2 manifest.",
      );
    }
    const handleBig = typeof hostModuleHandle === "bigint"
      ? hostModuleHandle
      : BigInt(hostModuleHandle);
    // Allocate hash, bytes, and err slots on the runtime-guest's
    // dispatch stack. The bytes buffer is the large one — the LIFO
    // free order is reversed at the end so nested alloc/free pairs
    // unwind cleanly.
    const hashPtr = this.alloc(32, 1);
    // The dispatch-scratch stack is 64 KiB, and any nontrivial
    // core module is bigger than that (form-recovery's is ~430 KiB).
    // Route bytes through `cabi_realloc` — the same fallback
    // `parseComponent` uses.
    let bytesPtr = 0;
    if (bytes.length > 0) {
      bytesPtr = this.alloc(bytes.length, 4);
      if (bytesPtr === 0) {
        bytesPtr = this.mem.realloc(0, 0, 4, bytes.length) >>> 0;
      }
      new Uint8Array(this.mem.memory.buffer, bytesPtr, bytes.length).set(bytes);
    }
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, hashPtr, 32).set(hash);
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const rc = this.ex.wasmcm_provide_precompiled_module_with_bytes(
        hashPtr,
        32,
        bytesPtr,
        bytes.length >>> 0,
        handleBig,
        errPtr,
      ) >>> 0;
      if (rc !== 1) this.#checkErr(errPtr, "wasmcm_provide_precompiled_module_with_bytes");
    } finally {
      this.free(errPtr, 16);
      // Only free the dispatch-scratch-owned bytes buffer. If it came
      // from cabi_realloc (fallback path), the guest now owns the
      // buffer via its Arc<[u8]> copy inside `insert_with_bytes` — but
      // the wasm-side realloc slot is unreclaimed by the wasm-side
      // allocator. Leaking it is a one-time-per-hash cost the guest
      // recycles when the isolate is torn down; freeing it via
      // `cabi_realloc(ptr, size, align, 0)` would be sound if the
      // wit-bindgen allocator supports zero-new-size shrink. The
      // dispatch-scratch path DOES need an explicit free so the LIFO
      // invariant holds for subsequent allocs in this session.
      if (bytesPtr !== 0 && bytes.length <= 65536) {
        this.free(bytesPtr, bytes.length);
      }
      this.free(hashPtr, 32);
    }
  }

  /**
   * Drive wasmcm_call_export_v2.
   *
   * In JSPI mode returns a Promise<Uint8Array>. The underlying export
   * is wrapped in `WebAssembly.promising` so a Suspending-wrapped
   * embedder-callbacks router can await async host work (ort-web
   * `session.run`, `fetch`, anything Promise-returning) mid-call and
   * resume the wasm stack once it settles. Sync mode returns the frame
   * directly, unchanged from pre-JSPI callers.
   *
   * @returns {Uint8Array | Promise<Uint8Array>} the raw result frame bytes (or empty)
   */
  callExport(instanceHandle, name, argFrame) {
    if (this.asyncMode) return this.#callExportAsync(instanceHandle, name, argFrame);
    return this.#callExportSync(instanceHandle, name, argFrame);
  }

  // Trap-recovery: reset every transient per-call scope on the
  // runtime-guest (MAY_ENTER reentry entry for this instance plus
  // any deep-trap leaks, dispatch-scratch bump watermark). Wraps
  // the raw extern in a defensive `try` — if the release path
  // itself trapped, we swallow the throw so the caller's original
  // error still propagates. Idempotent / no-op when no stale state
  // exists (soft error → Rust `?` already unwound everything) or
  // when the guest predates the recovery extern.
  //
  // Under the modern `wasmcm_reset_after_trap` the return is a
  // bitmask (bit 0 = per-instance reentry cleared, bit 1 = extra
  // reentry leak also cleared, bit 2 = scratch cursor reset). We
  // don't act on those bits here — recovery is best-effort and the
  // outer error is what the caller cares about — but they're
  // available on `this._lastResetBits` for debugging / telemetry
  // callers that want to observe whether recovery actually fired.
  #releaseReentryAfterTrap(instanceHandle) {
    if (!this._resetAfterTrap) return;
    try {
      this._lastResetBits = this._resetAfterTrap(instanceHandle >>> 0) >>> 0;
    } catch (_e) { /* swallow — recovery must not mask the outer error */ }
  }

  #callExportSync(instanceHandle, name, argFrame) {
    const args = argFrame instanceof Uint8Array ? argFrame : new Uint8Array(argFrame ?? 0);
    const nameBytes = this.#encodeNameCached(name);
    const namePtr = this.alloc(Math.max(nameBytes.length, 1), 1);
    const argsPtr = args.length > 0 ? this.alloc(args.length, 4) : 0;
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
      if (argsPtr !== 0) {
        new Uint8Array(this.mem.memory.buffer, argsPtr, args.length).set(args);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      // Wall 28b: allocate a per-fiber scratch region for the wasm side
      // so its `dispatch_alloc`/`dispatch_free` never collides with
      // another fiber's live allocations on the shared arena.
      const scratchHandle = this._scratchEnter(0);
      let resultPtr;
      try {
        try {
          resultPtr = this._callExportRaw(
            instanceHandle >>> 0,
            namePtr,
            nameBytes.length,
            argsPtr,
            args.length,
            errPtr,
          ) >>> 0;
        } catch (e) {
          // Wasm trap / Rust panic unwound the guest's Rust stack
          // without running the `_entry_ticket` Drop that would have
          // released the runtime-scoped MAY_ENTER guard. Force-release
          // here before rethrowing so the next callExport on this
          // instance is not rejected as `ReentryIntoInstance`.
          this.#releaseReentryAfterTrap(instanceHandle);
          throw e;
        }
      } finally {
        if (scratchHandle !== 0) this._scratchExit(scratchHandle);
      }
      // Even on zero resultPtr, check the err slot — the guest's
      // codec returns 0 for a genuinely-empty result frame. The
      // `checkErr` throw path corresponds to Rust returning
      // Err(...) via `?` — the ticket dropped cleanly, so recovery
      // is a no-op — but we still route through it for symmetry.
      try {
        this.#checkErr(errPtr, "wasmcm_call_export_v2");
      } catch (e) {
        this.#releaseReentryAfterTrap(instanceHandle);
        throw e;
      }
      if (resultPtr === 0) return new Uint8Array(0);
      const dv = new DataView(this.mem.memory.buffer);
      const totalBytes = dv.getUint32(resultPtr, true);
      const out = new Uint8Array(this.mem.memory.buffer, resultPtr, totalBytes).slice();
      this.free(resultPtr, totalBytes);
      return out;
    } finally {
      this.free(errPtr, 16);
      if (argsPtr !== 0) this.free(argsPtr, args.length);
      this.free(namePtr, nameBytes.length);
    }
  }

  async #callExportAsync(instanceHandle, name, argFrame) {
    const args = argFrame instanceof Uint8Array ? argFrame : new Uint8Array(argFrame ?? 0);
    const nameBytes = this.#encodeNameCached(name);
    const namePtr = this.alloc(Math.max(nameBytes.length, 1), 1);
    const argsPtr = args.length > 0 ? this.alloc(args.length, 4) : 0;
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
      if (argsPtr !== 0) {
        new Uint8Array(this.mem.memory.buffer, argsPtr, args.length).set(args);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      // Wall 28b: see the sync sibling above.
      const scratchHandle = this._scratchEnter(0);
      let raw;
      try {
        try {
          raw = await this._callExportRaw(
            instanceHandle >>> 0,
            namePtr,
            nameBytes.length,
            argsPtr,
            args.length,
            errPtr,
          );
        } catch (e) {
          // JSPI-promising rejected: the wasm stack unwound (trap /
          // Rust panic). See the sync sibling above — same reasoning,
          // release the stale entry so the next call can proceed.
          this.#releaseReentryAfterTrap(instanceHandle);
          throw e;
        }
      } finally {
        if (scratchHandle !== 0) this._scratchExit(scratchHandle);
      }
      const resultPtr = raw >>> 0;
      try {
        this.#checkErr(errPtr, "wasmcm_call_export_v2");
      } catch (e) {
        this.#releaseReentryAfterTrap(instanceHandle);
        throw e;
      }
      if (resultPtr === 0) return new Uint8Array(0);
      // Refresh DataView post-await: any host-side allocation performed
      // while the wasm stack was suspended may have grown guest memory.
      const dv = new DataView(this.mem.memory.buffer);
      const totalBytes = dv.getUint32(resultPtr, true);
      const out = new Uint8Array(this.mem.memory.buffer, resultPtr, totalBytes).slice();
      this.free(resultPtr, totalBytes);
      return out;
    } finally {
      this.free(errPtr, 16);
      if (argsPtr !== 0) this.free(argsPtr, args.length);
      this.free(namePtr, nameBytes.length);
    }
  }

  /**
   * Drive `wasmcm_stream_read`. Returns an encoded value frame
   * (same shape as `callExport`'s return) — a `Uint8Array` the
   * caller decodes via the SDK's `decodeFrame`. An empty frame
   * (0 items) means "no items ready right now"; combine with
   * `streamIsClosed` to know when to stop polling.
   *
   * Not wrapped in `WebAssembly.promising` — the underlying export
   * touches only wasm-side stream buffers, never returns to JS
   * mid-call, so no suspender is needed.
   *
   * @param {number} instanceHandle
   * @param {number} streamHandle
   * @param {number} max
   * @returns {Uint8Array} raw result frame bytes
   */
  streamRead(instanceHandle, streamHandle, max) {
    if (typeof this.ex.wasmcm_stream_read !== "function") {
      throw new Error(
        "RuntimeGuestDriver: guest missing wasmcm_stream_read export " +
          "(rebuild wasmcm-runtime-guest with Path B TAG_STREAM support)",
      );
    }
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const resultPtr = this.ex.wasmcm_stream_read(
        instanceHandle >>> 0,
        streamHandle >>> 0,
        max >>> 0,
        errPtr,
      ) >>> 0;
      this.#checkErr(errPtr, "wasmcm_stream_read");
      if (resultPtr === 0) return new Uint8Array(0);
      const dv = new DataView(this.mem.memory.buffer);
      const totalBytes = dv.getUint32(resultPtr, true);
      const out = new Uint8Array(this.mem.memory.buffer, resultPtr, totalBytes).slice();
      this.free(resultPtr, totalBytes);
      return out;
    } finally {
      this.free(errPtr, 16);
    }
  }

  /**
   * Drive `wasmcm_stream_is_closed`. Returns `true` iff the writer
   * has dropped AND no items remain in the buffer. Used by an
   * AsyncIterable poll loop to exit cleanly instead of polling
   * forever.
   */
  streamIsClosed(instanceHandle, streamHandle) {
    if (typeof this.ex.wasmcm_stream_is_closed !== "function") return false;
    return (
      this.ex.wasmcm_stream_is_closed(instanceHandle >>> 0, streamHandle >>> 0) !== 0
    );
  }

  /**
   * Drive `wasmcm_stream_new_pair_host` — allocate a host-produced
   * `stream<u8>` pair in the given instance. Returns
   * `{ writerHandle, readerHandle }`.
   *
   * Host holds `writerHandle` and pushes bytes via `streamWriteHostBytes`,
   * closes via `streamCloseWriterHost`. `readerHandle` is destined for
   * the guest — return it from a host-provider router as
   * `TAG_STREAM(readerHandle)` and the guest consumes bytes through
   * the canonical `stream.read` intrinsic.
   *
   * Throws if the runtime-guest doesn't export the API (older bundled
   * versions predate the host-produced-stream feature).
   *
   * @param {number} instanceHandle
   * @returns {{ writerHandle: number, readerHandle: number }}
   */
  streamNewPairHost(instanceHandle) {
    if (typeof this.ex.wasmcm_stream_new_pair_host !== "function") {
      throw new Error(
        "RuntimeGuestDriver: bundled runtime-guest predates host-produced " +
          "streams (missing wasmcm_stream_new_pair_host export)."
      );
    }
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const packed = this.ex.wasmcm_stream_new_pair_host(
        instanceHandle >>> 0,
        errPtr >>> 0
      );
      this.#checkErr(errPtr, "wasmcm_stream_new_pair_host");
      // packed = (writer << 32) | reader. BigInt because JS numbers
      // lose precision past 32 bits when shifted.
      const packedBig = typeof packed === "bigint" ? packed : BigInt(packed);
      const writerHandle = Number((packedBig >> 32n) & 0xffffffffn);
      const readerHandle = Number(packedBig & 0xffffffffn);
      return { writerHandle, readerHandle };
    } finally {
      this.free(errPtr, 16);
    }
  }

  /**
   * Drive `wasmcm_stream_write_host_bytes` — push raw bytes onto a
   * host-produced stream via its writer handle. Returns the number of
   * bytes actually accepted (may be `< bytes.length` under back-pressure;
   * the caller can retry with the leftover slice).
   *
   * @param {number} instanceHandle
   * @param {number} writerHandle
   * @param {Uint8Array} bytes
   * @returns {number}
   */
  streamWriteHostBytes(instanceHandle, writerHandle, bytes) {
    if (typeof this.ex.wasmcm_stream_write_host_bytes !== "function") {
      throw new Error(
        "RuntimeGuestDriver: missing wasmcm_stream_write_host_bytes export."
      );
    }
    const errPtr = this.alloc(16, 4);
    let bytesPtr = 0;
    try {
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      if (bytes.length > 0) {
        bytesPtr = this.alloc(bytes.length, 1);
        const mem = new Uint8Array(this.mem.memory.buffer);
        mem.set(bytes, bytesPtr);
      }
      const accepted = this.ex.wasmcm_stream_write_host_bytes(
        instanceHandle >>> 0,
        writerHandle >>> 0,
        bytesPtr >>> 0,
        bytes.length >>> 0,
        errPtr >>> 0
      );
      this.#checkErr(errPtr, "wasmcm_stream_write_host_bytes");
      return accepted >>> 0;
    } finally {
      if (bytesPtr !== 0) this.free(bytesPtr, bytes.length);
      this.free(errPtr, 16);
    }
  }

  /**
   * Drive `wasmcm_stream_write_host_items` — push a batch of typed
   * ComponentValues (encoded as a value-frame via
   * `@tegmentum/wasmos-host-js`'s tagged-wire codec) onto a
   * host-produced stream. Generalises `streamWriteHostBytes` — bytes
   * work for `stream<u8>` but `stream<frame>` (e.g. websocket-async's
   * frame stream) needs typed variant items.
   *
   * @param {number} instanceHandle
   * @param {number} writerHandle
   * @param {Uint8Array} frameBytes  wire-encoded `[u32 total | u32 count | value*]`
   * @returns {number} items accepted
   */
  streamWriteHostItems(instanceHandle, writerHandle, frameBytes) {
    if (typeof this.ex.wasmcm_stream_write_host_items !== "function") {
      throw new Error(
        "RuntimeGuestDriver: missing wasmcm_stream_write_host_items export."
      );
    }
    const errPtr = this.alloc(16, 4);
    let framePtr = 0;
    try {
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      if (frameBytes.length > 0) {
        framePtr = this.alloc(frameBytes.length, 1);
        const mem = new Uint8Array(this.mem.memory.buffer);
        mem.set(frameBytes, framePtr);
      }
      const accepted = this.ex.wasmcm_stream_write_host_items(
        instanceHandle >>> 0,
        writerHandle >>> 0,
        framePtr >>> 0,
        frameBytes.length >>> 0,
        errPtr >>> 0
      );
      this.#checkErr(errPtr, "wasmcm_stream_write_host_items");
      return accepted >>> 0;
    } finally {
      if (framePtr !== 0) this.free(framePtr, frameBytes.length);
      this.free(errPtr, 16);
    }
  }

  /**
   * Drive `wasmcm_stream_close_writer_host` — signal end-of-stream
   * on a host-produced stream. Items already buffered remain
   * readable; only new writes are refused.
   *
   * @param {number} instanceHandle
   * @param {number} writerHandle
   */
  streamCloseWriterHost(instanceHandle, writerHandle) {
    if (typeof this.ex.wasmcm_stream_close_writer_host !== "function") {
      throw new Error(
        "RuntimeGuestDriver: missing wasmcm_stream_close_writer_host export."
      );
    }
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      this.ex.wasmcm_stream_close_writer_host(
        instanceHandle >>> 0,
        writerHandle >>> 0,
        errPtr >>> 0
      );
      this.#checkErr(errPtr, "wasmcm_stream_close_writer_host");
    } finally {
      this.free(errPtr, 16);
    }
  }

  /**
   * nm3 (F2 landing) — register a host-side observer that fires on
   * every guest-issued (or host-driven) canonical drop of the
   * resource named by `typeIdx` on the instance named by
   * `instanceHandle`. The observer receives the reclaimed handle as a
   * single `number` argument.
   *
   * Pairs with `wasmcm-runtime`'s new
   * `RuntimeInstance::set_imported_resource_drop_observer` API
   * (invoked via the raw export
   * `wasmcm_set_imported_resource_drop_observer`). This closes the
   * loop the F2-era `@wasmos/runtime-guest-bridge` scaffold's
   * `dropDispatchers` map was waiting on:
   *
   *   ```js
   *   const { impls, dropDispatchers } = await buildWasiImpls(polyfill, [...]);
   *   for (const [iface, perRes] of Object.entries(dropDispatchers)) {
   *     for (const [res, dropFn] of Object.entries(perRes)) {
   *       driver.onImportedResourceDrop(
   *         instanceHandle,
   *         typeIdxOfResource(introspectJson, iface, res),
   *         (handle) => dropFn(handle),
   *       );
   *     }
   *   }
   *   ```
   *
   * The `typeIdx` argument is the component-level type index of the
   * resource type in this instance's component (surfaced via
   * `wasmcm_instance_introspect`'s JSON body — that mapping layer
   * lives in the consumer / bridge, not in this driver). Passing an
   * unknown `typeIdx` throws {@link RuntimeGuestError} with the
   * runtime-guest's diagnostic.
   *
   * Passing `cb === null` unregisters any previously registered
   * observer for the same `(instanceHandle, typeIdx)` tuple. Passing
   * a fresh `cb` replaces any prior registration.
   *
   * The observer is fire-and-forget — its return value is ignored
   * and any error it throws is swallowed by the runtime (the guest's
   * `canon.resource.drop` proceeds regardless). Callers that want
   * per-drop error surfacing should implement their own try/catch
   * inside the callback.
   *
   * Throws {@link RuntimeGuestError} if the runtime-guest predates
   * the F2 landing (no
   * `wasmcm_set_imported_resource_drop_observer` export) so the
   * caller can either fall back to
   * `disposeAllImportedResources`-at-teardown behaviour or force a
   * rebuild.
   *
   * @param {number} instanceHandle
   * @param {number} typeIdx
   * @param {((handle: number) => void) | null} cb
   */
  onImportedResourceDrop(instanceHandle, typeIdx, cb) {
    if (typeof this.ex.wasmcm_set_imported_resource_drop_observer !== "function") {
      throw new Error(
        "RuntimeGuestDriver.onImportedResourceDrop: runtime-guest is missing " +
          "the `wasmcm_set_imported_resource_drop_observer` export — rebuild " +
          "the runtime-guest wasm against wasm-cm's nm3 branch (F2 landing).",
      );
    }
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      // A null / undefined cb is the "unregister" sentinel — the
      // guest export interprets a zero func_handle as remove.
      let funcHandleBig;
      if (cb === null || cb === undefined) {
        funcHandleBig = 0n;
      } else if (typeof cb !== "function") {
        throw new Error(
          "RuntimeGuestDriver.onImportedResourceDrop: cb must be a function or null",
        );
      } else {
        // Register a JS callable and encode its FuncHandle as u64.
        // `hostRegisterCallable` (via `HandleTable.insert`) returns a
        // `bigint` handle already — the ABI carries a `u64`; keep the
        // BigInt as-is (masking to u64 defensively so overflow of
        // extremely long-lived tables can't push a bit past the ABI
        // boundary and trap on the wasm-side i64 receive).
        // Multi-driver isolation: register on THIS driver's transport
        // so the funcHandle is looked up against the same funcs table
        // when the runtime-guest later invokes it via `host_call`.
        const funcHandle = this.transport.hostRegisterCallable(
          (h) => cb(h >>> 0),
          [HOST_VT_I32],
          [],
        );
        funcHandleBig = BigInt.asUintN(64, funcHandle);
      }
      const rc = this.ex.wasmcm_set_imported_resource_drop_observer(
        instanceHandle >>> 0,
        typeIdx >>> 0,
        funcHandleBig,
        errPtr,
      ) >>> 0;
      if (rc !== 1) {
        this.#checkErr(errPtr, "wasmcm_set_imported_resource_drop_observer");
      }
    } finally {
      this.free(errPtr, 16);
    }
  }

  /**
   * FU-1 (2026-08-15) — introspect the parsed component behind
   * `instanceHandle` and return its WIT manifest as a JS object.
   *
   * Wraps the two-call length-probe discipline of the raw
   * `wasmcm_instance_introspect` export:
   *   * first call: `out_ptr = out_cap = 0` → returns the byte length
   *     of the rendered JSON.
   *   * second call: allocate a scratch buffer sized to that length,
   *     pass it in, and copy the bytes out.
   *
   * The returned object mirrors the JSON emitted by
   * `wasmcm_tools_core::component_json::emit_json` (see the type
   * declaration `ComponentIntrospection` in the sibling `.d.mts`):
   *
   *   {
   *     "world": string,
   *     "package": string,
   *     "imports": [
   *       {
   *         "name": string,
   *         "kind": "instance" | "func" | "type" | ...,
   *         "signature": string,
   *         "resources"?: [{ "name": string, "typeIdx": number }, ...]
   *       },
   *       ...
   *     ],
   *     "exports": [ ...same shape... ]
   *   }
   *
   * The `resources` field is present only on `kind: "instance"` imports
   * whose interface contributes imported-resource types to the outer
   * component's type-index space. Consumers use those `typeIdx` values
   * to drive per-resource observer registration via
   * {@link RuntimeGuestDriver#onImportedResourceDrop}.
   *
   * Throws a plain `Error` if:
   *   * `instanceHandle` names no live instance (raw export returns 0),
   *   * the JSON body fails to parse (would indicate a wasm-cm
   *     regression — surfaced verbatim so the caller can log it).
   *
   * Pure guest work — identical shape on both sync and JSPI drivers,
   * NOT `WebAssembly.promising`-wrapped.
   *
   * @param {number} instanceHandle
   * @returns {object} parsed manifest JSON (see JSDoc / `.d.mts`).
   */
  introspect(instanceHandle) {
    if (typeof this.ex.wasmcm_instance_introspect !== "function") {
      throw new Error(
        "RuntimeGuestDriver.introspect: runtime-guest is missing the " +
          "`wasmcm_instance_introspect` export — rebuild the runtime-guest " +
          "wasm against a wasm-cm build that ships the introspect FFI.",
      );
    }
    const handle = instanceHandle >>> 0;
    // Probe: out_ptr=0, out_cap=0 → returns needed byte count.
    // A zero return means an unknown / stale instance handle.
    const needed = this.ex.wasmcm_instance_introspect(handle, 0, 0) >>> 0;
    if (needed === 0) {
      throw new Error(
        `RuntimeGuestDriver.introspect: unknown instance handle ${handle}`,
      );
    }
    // Prefer dispatch-scratch for the copy buffer; on payloads bigger
    // than the 64 KiB cap fall through to cabi_realloc — the introspect
    // JSON for real-world components (`wasi:io/streams`, `wasi:cli/*`,
    // `wasi:filesystem/*`, etc.) is a few KiB, well within the cap,
    // but a maximally-imported component could conceivably exceed it.
    let bufPtr = this.ex.wasmcm_alloc(needed, 1) >>> 0;
    let usedCabiRealloc = false;
    if (bufPtr === 0) {
      const cabiRealloc = this.ex.cabi_realloc;
      if (typeof cabiRealloc !== "function") {
        throw new Error(
          `RuntimeGuestDriver.introspect: introspect JSON is ${needed} B ` +
            "which exceeds the runtime-guest dispatch-scratch cap (64 KiB), " +
            "and the runtime-guest exposes no cabi_realloc export to fall back on",
        );
      }
      bufPtr = cabiRealloc(0, 0, 1, needed) >>> 0;
      if (bufPtr === 0) {
        throw new Error(
          `RuntimeGuestDriver.introspect: cabi_realloc failed to allocate ${needed} B ` +
            "for introspect JSON buffer",
        );
      }
      usedCabiRealloc = true;
    }
    try {
      const written = this.ex.wasmcm_instance_introspect(handle, bufPtr, needed) >>> 0;
      if (written !== needed) {
        throw new Error(
          `RuntimeGuestDriver.introspect: short write — wanted ${needed} B, got ${written} B`,
        );
      }
      const text = this.mem.readString(bufPtr, needed);
      try {
        return JSON.parse(text);
      } catch (parseErr) {
        // Preserve the raw text on the error object so a caller can log
        // it — a malformed JSON body would indicate a wasm-cm emitter
        // regression rather than a runtime concern.
        const wrapped = new Error(
          `RuntimeGuestDriver.introspect: JSON.parse failed for ` +
            `wasmcm_instance_introspect output (${needed} bytes): ` +
            String(parseErr && parseErr.message ? parseErr.message : parseErr),
        );
        wrapped.cause = parseErr;
        wrapped.rawText = text;
        throw wrapped;
      }
    } finally {
      if (usedCabiRealloc) {
        // cabi_realloc frees when `new_size` is zero.
        this.ex.cabi_realloc(bufPtr, needed, 1, 0);
      } else {
        this.free(bufPtr, needed);
      }
    }
  }

  /**
   * Introspect a parsed component BEFORE instantiate. Sister to
   * {@link introspect} but keyed by a component handle from
   * {@link parseComponent}. Same JSON body shape.
   *
   * Consumers use this to build a `funcIdx → name` map to pass as
   * `resolveFuncNames` to `registerHostProviders` — the runtime's
   * import walk order does not match wit-js-bindgen's `_positional`
   * fallback for components that have been through a
   * wit-bindgen emit + re-parse round-trip (see the export's JSDoc in
   * wasm-cm and bytecodealliance/wasm-tools#2618). Wiring the resolver
   * to this manifest keeps host callback dispatch correct without
   * requiring an already-instantiated instance handle.
   *
   * Throws if the runtime-guest wasm lacks `wasmcm_component_introspect`
   * (older wasm-cm builds).
   *
   * @param {number} componentHandle
   * @returns {object} parsed manifest JSON — same schema as {@link introspect}.
   */
  introspectComponent(componentHandle) {
    if (typeof this.ex.wasmcm_component_introspect !== "function") {
      throw new Error(
        "RuntimeGuestDriver.introspectComponent: runtime-guest is missing " +
          "the `wasmcm_component_introspect` export — rebuild the runtime-guest " +
          "wasm against a wasm-cm build that ships the component-level introspect FFI.",
      );
    }
    const handle = componentHandle >>> 0;
    const needed = this.ex.wasmcm_component_introspect(handle, 0, 0) >>> 0;
    if (needed === 0) {
      throw new Error(
        `RuntimeGuestDriver.introspectComponent: unknown component handle ${handle}`,
      );
    }
    let bufPtr = this.ex.wasmcm_alloc(needed, 1) >>> 0;
    let usedCabiRealloc = false;
    if (bufPtr === 0) {
      const cabiRealloc = this.ex.cabi_realloc;
      if (typeof cabiRealloc !== "function") {
        throw new Error(
          `RuntimeGuestDriver.introspectComponent: manifest is ${needed} B ` +
            "which exceeds the runtime-guest dispatch-scratch cap (64 KiB), " +
            "and the runtime-guest exposes no cabi_realloc export to fall back on",
        );
      }
      bufPtr = cabiRealloc(0, 0, 1, needed) >>> 0;
      if (bufPtr === 0) {
        throw new Error(
          `RuntimeGuestDriver.introspectComponent: cabi_realloc failed to allocate ${needed} B`,
        );
      }
      usedCabiRealloc = true;
    }
    try {
      const written = this.ex.wasmcm_component_introspect(handle, bufPtr, needed) >>> 0;
      if (written !== needed) {
        throw new Error(
          `RuntimeGuestDriver.introspectComponent: short write — wanted ${needed} B, got ${written} B`,
        );
      }
      const text = this.mem.readString(bufPtr, needed);
      try {
        return JSON.parse(text);
      } catch (parseErr) {
        const wrapped = new Error(
          `RuntimeGuestDriver.introspectComponent: JSON.parse failed for ` +
            `wasmcm_component_introspect output (${needed} bytes): ` +
            String(parseErr && parseErr.message ? parseErr.message : parseErr),
        );
        wrapped.cause = parseErr;
        wrapped.rawText = text;
        throw wrapped;
      }
    } finally {
      if (usedCabiRealloc) {
        this.ex.cabi_realloc(bufPtr, needed, 1, 0);
      } else {
        this.free(bufPtr, needed);
      }
    }
  }
}
