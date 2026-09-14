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
import * as t from "./transport-impl.mjs";
import * as cb from "./embedder-callbacks-impl.mjs";

// Re-export the transport's host-side pre-registration helper so
// consumers can register a WebAssembly.Module via the loader's public
// surface. See `preRegisterPrecompiledModules` below.
export { hostRegisterPrecompiledModule } from "./transport-impl.mjs";

// -----------------------------------------------------------------
// Error / capability constants (kept in sync with
// `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/host_imports.rs`).
// -----------------------------------------------------------------

const HOST_OK = 0;
const HOST_ERR_INVALID = 2;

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
    return this.u8().slice(ptr, ptr + len);
  }
  readString(ptr, len) {
    if (len === 0) return "";
    return new TextDecoder("utf-8").decode(this.u8().subarray(ptr, ptr + len));
  }
  writeBytes(ptr, src) {
    this.u8().set(src, ptr);
  }
  writeString(str) {
    const bytes = new TextEncoder().encode(str);
    if (bytes.length === 0) return [0, 0];
    const ptr = this.realloc(0, 0, 1, bytes.length);
    this.writeBytes(ptr, bytes);
    return [ptr, bytes.length];
  }
  /** Allocate `len` bytes inside the guest and copy `src` in. Returns ptr. */
  copyIntoGuest(src, align = 1) {
    if (src.length === 0) return 0;
    const ptr = this.realloc(0, 0, align, src.length);
    this.writeBytes(ptr, src);
    return ptr;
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

// result<u64, error> at ret_ptr (24 bytes)
function writeResultU64(mem, retPtr, fn) {
  try {
    const value = fn();
    writeOkDisc(mem, retPtr);
    mem.view().setBigUint64(retPtr + 8, BigInt.asUintN(64, value), true);
  } catch (err) {
    writeErrDisc(mem, retPtr, 8, err);
  }
}

// result<_, error> at ret_ptr (20 bytes) — used by release-* + memory-write
function writeResultUnit(mem, retPtr, fn) {
  try {
    fn();
    writeOkDisc(mem, retPtr);
  } catch (err) {
    writeErrDisc(mem, retPtr, 4, err);
  }
}

// result<list<u8>, error> at ret_ptr (20 bytes)
function writeResultListU8(mem, retPtr, fn) {
  try {
    const bytes = fn();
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
    const bytes = fn();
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

/**
 * One-shot convenience — fetch the raw runtime-guest bytes from `url`
 * and then boot the guest. Returns the same bundle as
 * `bootRuntimeGuest(rawBytes)`.
 *
 * @param {string | URL} url
 * @returns {Promise<Awaited<ReturnType<typeof bootRuntimeGuest>>>}
 */
export async function bootRuntimeGuestFromUrl(url) {
  const bytes = await readRuntimeGuestBytes(url);
  return await bootRuntimeGuest(bytes);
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
 * Accepts either raw bytes (Uint8Array / ArrayBuffer) or an
 * already-compiled `WebAssembly.Module`. The Module branch is what
 * the Cloudflare Workers lane uses: Wrangler's `CompiledWasm` bundler
 * rule turns `import mod from "./x.wasm"` into a `WebAssembly.Module`
 * directly, so there is no compile step to perform.
 */
export async function bootRuntimeGuest(bytesOrModule) {
  const module = bytesOrModule instanceof WebAssembly.Module
    ? bytesOrModule
    : await WebAssembly.compile(bytesOrModule);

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
    "host-memory-read-u8": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(t.hostMemoryReadU8(mh, offset)));
    },
    "host-memory-read-u16": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(t.hostMemoryReadU16(mh, offset)));
    },
    "host-memory-read-u32": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(t.hostMemoryReadU32(mh, offset)));
    },
    "host-memory-read-u64": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => t.hostMemoryReadU64(mh, offset));
    },
    "host-memory-read-f32": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const v = t.hostMemoryReadF32(mh, offset);
        const ab = new ArrayBuffer(4);
        new DataView(ab).setFloat32(0, v, true);
        return BigInt(new DataView(ab).getUint32(0, true));
      });
    },
    "host-memory-read-f64": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const v = t.hostMemoryReadF64(mh, offset);
        const ab = new ArrayBuffer(8);
        new DataView(ab).setFloat64(0, v, true);
        return new DataView(ab).getBigUint64(0, true);
      });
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
    "host-memory-write-f32": (mh, offset, vBits, retPtr) => {
      writeResultUnit(mem, retPtr, () => {
        const ab = new ArrayBuffer(4);
        new DataView(ab).setUint32(0, vBits >>> 0, true);
        t.hostMemoryWriteF32(mh, offset, new DataView(ab).getFloat32(0, true));
      });
    },
    "host-memory-write-f64": (mh, offset, vBits, retPtr) => {
      writeResultUnit(mem, retPtr, () => {
        const ab = new ArrayBuffer(8);
        new DataView(ab).setBigUint64(0, BigInt.asUintN(64, vBits), true);
        t.hostMemoryWriteF64(mh, offset, new DataView(ab).getFloat64(0, true));
      });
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
      writeResultU64(mem, retPtr, () => BigInt(t.hostTableGrow(th, delta, initTag, initLo, initHi)));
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

  // --------- wasmos:host/embedder-callbacks@0.1.0 --------
  const embedderCallbacks = {
    // host-call: func(provider: u32, func: u32, args: list<u8>)
    //   -> result<list<u8>, string>
    // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr) — 12B ret
    "host-call": (providerHandle, funcIdx, argsPtr, argsLen, retPtr) => {
      writeResultListU8OrString(mem, retPtr, () => {
        const argBytes = mem.readBytes(argsPtr, argsLen >>> 0);
        return cb.hostCall(providerHandle >>> 0, funcIdx >>> 0, argBytes);
      });
    },
  };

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
    const rawFn = ex[dispatchCallbackName];
    const postFn = typeof ex[dispatchCallbackPostName] === "function"
      ? ex[dispatchCallbackPostName]
      : null;
    t.registerDispatchHostCallback((callbackId, argsFrame) => {
      const argsPtr = argsFrame.length === 0
        ? 0
        : mem.copyIntoGuest(argsFrame, 4);
      const retPtr = rawFn(
        BigInt.asUintN(64, callbackId),
        argsPtr,
        argsFrame.length,
      ) >>> 0;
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
    });
  }

  return {
    module,
    instance,
    memory,
    ex,
    driver: new RuntimeGuestDriver(ex, mem),
  };
}

// -----------------------------------------------------------------
// Manifest-driven pre-registration of build-time-compiled core modules.
//
// Solves the "Wasm code generation disallowed by embedder" wall on
// Cloudflare Workers (and any host that bans dynamic Wasm
// compilation). Companion to the `wasmcm-decompose` build-time tool in
// wasm-cm: the decomposer emits a manifest listing every core module
// keyed by SHA-256; the Wrangler bundler build-time-compiles each
// sidecar into a `WebAssembly.Module` via the `CompiledWasm` rule; and
// this helper stitches them together at boot, before the first
// `instantiateWithImports` call.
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
 * removed `ModuleSection`s before parsing.
 *
 * If `manifest.version === 2` but `bytesByHash` is omitted, this
 * helper throws.
 *
 * # v3 compression (manifest.version === 3, manifest.compression set)
 *
 * A v3 manifest with `compression: "brotli"` (or `"gzip"`) tells the
 * loader that the values in `bytesByHash` are the COMPRESSED bytes
 * from `entry.compressed_bytes_path`. The loader detects this via
 * the manifest and decompresses each entry once via the platform's
 * `DecompressionStream` before handing raw bytes to the runtime-guest.
 *
 * The COMPRESSED bytes are what the demo's Cloudflare Workers bundle
 * ships (that's the size win); decompression happens once, at boot,
 * so the runtime-guest sees the same raw bytes v2 did.
 *
 * A v3 manifest with `compression: null` (or absent) is treated as
 * v2 — the values in `bytesByHash` are raw bytes.
 *
 * If the caller instead already decompressed on their end, they can
 * pass `assumeRaw: true` in the fifth arg to skip the built-in
 * decompression pass. That's the escape hatch for a bundler that
 * runs its own decompression at build time.
 *
 * @param {RuntimeGuestDriver} driver the driver returned from `bootRuntimeGuest`
 * @param {{ version?: number, compression?: string | null, core_modules: Array<{ hash: string, path?: string }> }} manifest
 *   the JSON emitted by `wasmcm-decompose` (already parsed).
 * @param {Map<string, WebAssembly.Module> | Record<string, WebAssembly.Module>} modulesByHash
 *   pre-compiled `WebAssembly.Module`s keyed by the hex hash from the
 *   manifest. On Cloudflare Workers, each value comes from a build-
 *   time `CompiledWasm` import.
 * @param {Map<string, Uint8Array | ArrayBuffer> | Record<string, Uint8Array | ArrayBuffer>} [bytesByHash]
 *   raw OR compressed module bytes per hex hash — required when
 *   `manifest.version >= 2`. Compression flavor is determined by
 *   `manifest.compression`; see the v3 note above.
 * @param {{ assumeRaw?: boolean }} [opts]
 *   `assumeRaw: true` skips the loader's built-in decompression pass
 *   even if the manifest says compression is enabled. Used when the
 *   caller decompresses on their end.
 *
 * Idempotent per hash — the guest's registry uses replace-semantics.
 * Missing modules throw before any partial registration happens (early
 * fail is more debuggable than a mid-boot half-registered state).
 *
 * @returns {Promise<number>} the number of modules registered.
 *   Returns a promise because v3 decompression uses the async
 *   `DecompressionStream` — v2 callers awaiting the result see zero
 *   observable difference.
 */
export async function preRegisterPrecompiledModules(driver, manifest, modulesByHash, bytesByHash, opts) {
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
  const manifestVersion = typeof manifest.version === "number" ? manifest.version : 1;
  const bytesRequired = manifestVersion >= 2;
  if (bytesRequired && bytesByHash === undefined) {
    throw new Error(
      "preRegisterPrecompiledModules: manifest.version >= 2 requires `bytesByHash` " +
        "(raw module bytes per hash) so the runtime-guest can reconstruct the stripped " +
        "component at parse time — pass the fourth argument.",
    );
  }
  if (bytesRequired
      && typeof driver.provideprecompiledModuleWithBytes !== "function") {
    throw new Error(
      "preRegisterPrecompiledModules: runtime-guest is missing the " +
        "`wasmcm_provide_precompiled_module_with_bytes` export — rebuild the " +
        "runtime-guest wasm against wasm-cm's post-Task-95 branch to run a v2 manifest.",
    );
  }
  // v3 compression detection. `compression` is a top-level string
  // ("brotli" | "gzip") when the decomposer emitted compressed
  // sidecars, `null` / undefined otherwise. `assumeRaw` overrides
  // this — for callers that decompressed on their end.
  const compressionAlgo = normalizeCompression(manifest.compression);
  const assumeRaw = opts && opts.assumeRaw === true;
  const needsDecompression = compressionAlgo !== null && !assumeRaw;
  if (needsDecompression) {
    assertDecompressionStreamSupports(compressionAlgo);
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
          `preRegisterPrecompiledModules: manifest.version=${manifestVersion} needs ` +
            (needsDecompression ? "compressed" : "raw") +
            ` bytes for hash ${entry.hash} but bytesByHash[hash] is missing or of wrong ` +
            "type (expected Uint8Array or ArrayBuffer).",
        );
      }
    }
  }
  let count = 0;
  for (const entry of manifest.core_modules) {
    const module = lookupModule(entry.hash);
    const hostHandle = t.hostRegisterPrecompiledModule(module);
    if (bytesRequired) {
      const raw = lookupBytes(entry.hash);
      let bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
      if (needsDecompression) {
        // Async decompress. Serial across entries — parallelism only
        // saves wall clock if there are many core modules AND the host
        // has a warm CPU pool, which Workers doesn't. Serial keeps the
        // memory pressure profile flat.
        // eslint-disable-next-line no-await-in-loop
        bytes = await decompressWithStream(bytes, compressionAlgo);
      }
      driver.provideprecompiledModuleWithBytes(hexToBytes(entry.hash), bytes, hostHandle);
    } else {
      driver.provideprecompiledModule(hexToBytes(entry.hash), hostHandle);
    }
    count += 1;
  }
  return count;
}

// -----------------------------------------------------------------
// v3 compression helpers.
//
// The Streams-API `DecompressionStream` is native in every host lane
// this loader targets (Cloudflare Workers, browsers, Node 18+). The
// codecs the spec defines are `'gzip'` and `'deflate'`; workerd
// added `'deflate-raw'` in mid-2023 and `'br'` (brotli) support
// followed later. `assertDecompressionStreamSupports` probes for the
// codec once, up front, so the failure mode on an unsupported codec
// is a boot-time error rather than a mid-request throw.
// -----------------------------------------------------------------

/** Map manifest `compression` string values to Streams-API codec names. */
const COMPRESSION_TO_STREAMS_NAME = {
  brotli: "br",
  br: "br",
  gzip: "gzip",
  gz: "gzip",
  deflate: "deflate",
};

/** Return the manifest compression as a canonical algorithm name, or `null`. */
function normalizeCompression(v) {
  if (v === null || v === undefined) return null;
  if (typeof v !== "string") return null;
  const lower = v.toLowerCase();
  if (lower === "brotli" || lower === "br") return "brotli";
  if (lower === "gzip" || lower === "gz") return "gzip";
  return null;
}

/**
 * Probe support for the requested `DecompressionStream` codec. Throws
 * a friendly error on unsupported codecs so consumers can either fall
 * back to `--compress gzip` at build time or set `assumeRaw: true`
 * and decompress on their end.
 *
 * Special case: brotli isn't in workerd's `DecompressionStream` today
 * (spec-optional, most runtimes only ship gzip/deflate). This loader
 * has a pure-JS brotli fallback via the `brotli` npm package, so we
 * report brotli as supported iff EITHER `DecompressionStream('br')`
 * exists OR the fallback is importable. Same probe returns the same
 * decision as the actual decode path uses.
 */
function assertDecompressionStreamSupports(algo) {
  if (typeof DecompressionStream !== "function") {
    throw new Error(
      "preRegisterPrecompiledModules: this host lane does not expose " +
        "`DecompressionStream`; either rebuild the decomposer output with " +
        "`--compress none` or feed decompressed bytes with `assumeRaw: true`.",
    );
  }
  const streamName = COMPRESSION_TO_STREAMS_NAME[algo];
  if (!streamName) {
    throw new Error(
      `preRegisterPrecompiledModules: unknown compression '${algo}'; expected ` +
        "brotli, gzip, or absent.",
    );
  }
  try {
    // eslint-disable-next-line no-new
    new DecompressionStream(streamName);
  } catch (e) {
    // Brotli special case: the pure-JS fallback covers workerd + any
    // other runtime whose DecompressionStream doesn't advertise 'br'.
    // We defer the actual import to decode-time (avoids requiring the
    // `brotli` package when it isn't going to be used).
    if (streamName === "br") return;
    throw new Error(
      `preRegisterPrecompiledModules: DecompressionStream does not support ` +
        `'${streamName}' on this host (${(e && e.message) || e}). ` +
        `Regenerate the decomposer output with \`--compress gzip\` (widely supported) ` +
        `or \`--compress none\`, or set \`assumeRaw: true\` and decompress before boot.`,
    );
  }
}

/**
 * Cached pure-JS brotli decoder. Lazily imported on first brotli
 * request so hosts that only ever see gzip don't pay the import cost.
 * The `brotli` npm package is pure JS (no runtime WebAssembly.compile)
 * so it's safe on workerd, which forbids dynamic Wasm compilation.
 */
let brotliDecompressFn = null;

async function loadBrotliDecompress() {
  if (brotliDecompressFn !== null) return brotliDecompressFn;
  const mod = await import("brotli/decompress.js");
  // The package exports a default function `(bytes) => Uint8Array`.
  const fn = typeof mod.default === "function" ? mod.default : mod;
  if (typeof fn !== "function") {
    throw new Error(
      "brotli-fallback: `brotli/decompress.js` did not export a function",
    );
  }
  brotliDecompressFn = fn;
  return fn;
}

/**
 * Decompress `input` via `DecompressionStream(streamName)`. Reads the
 * whole payload into memory — appropriate for the wasm sidecar case
 * (single-digit MB at most). For gigabyte payloads a caller should
 * pipe directly.
 */
export async function decompressWithStream(input, algo) {
  const streamName = COMPRESSION_TO_STREAMS_NAME[normalizeCompression(algo) ?? algo];
  if (!streamName) {
    throw new Error(`decompressWithStream: unknown compression '${algo}'`);
  }
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);

  // Fast path: native DecompressionStream if the host advertises the
  // codec. Try/catch because probing via `new DecompressionStream` is
  // the only way to know for sure (spec doesn't give us a feature
  // detection). Fall back to the pure-JS brotli path on failure.
  try {
    const src = new ReadableStream({
      start(controller) {
        controller.enqueue(bytes);
        controller.close();
      },
    });
    const decompressed = src.pipeThrough(new DecompressionStream(streamName));
    const buffer = await new Response(decompressed).arrayBuffer();
    return new Uint8Array(buffer);
  } catch (e) {
    if (streamName !== "br") throw e;
    // Brotli fallback via pure-JS decoder. Workerd doesn't ship 'br';
    // this path is what makes brotli sidecars viable in Workers.
    const fn = await loadBrotliDecompress();
    const out = fn(bytes);
    if (!(out instanceof Uint8Array)) {
      throw new Error(
        `brotli-fallback: decode returned non-Uint8Array (got ${typeof out})`,
      );
    }
    return out;
  }
}

/**
 * Decompress a `component-stripped.wasmbin.<ext>` payload using the
 * manifest's `compression` field. Consumers pass the compressed
 * bytes they received from their bundler (e.g. Cloudflare Workers'
 * Data rule on a `.wasmbin.br` import) alongside the manifest and
 * receive the raw stripped bytes back — ready to feed to
 * `driver.parseComponent`.
 *
 * If the manifest has no `compression` field (or it is `null`), the
 * input is assumed to be raw and returned as-is. Same helper works
 * whether the caller inlined the compressed variant or the raw one.
 *
 * @param {Uint8Array | ArrayBuffer} bytes
 * @param {{ compression?: string | null }} manifest
 * @returns {Promise<Uint8Array>}
 */
export async function decompressStrippedWithManifest(bytes, manifest) {
  const algo = normalizeCompression(manifest && manifest.compression);
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (algo === null) return src;
  return await decompressWithStream(src, algo);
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
  constructor(ex, mem) {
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
    const nameBytes = new TextEncoder().encode(interfaceName);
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
   * Drive wasmcm_instantiate_with_imports_v2.
   *
   * @param {number} componentHandle
   * @param {Array<{interfaceName: string, providerHandle: number}>} imports
   */
  instantiateWithImports(componentHandle, imports) {
    if (imports.length === 0) {
      // Fast path — no imports frame allocation.
      const errPtr = this.alloc(16, 4);
      try {
        new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
        const h = this.ex.wasmcm_instantiate_with_imports_v2(
          componentHandle >>> 0, 0, 0, errPtr,
        ) >>> 0;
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
        const nameBytes = new TextEncoder().encode(interfaceName);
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
      const h = this.ex.wasmcm_instantiate_with_imports_v2(
        componentHandle >>> 0,
        framePtr,
        frameLen,
        errPtr,
      ) >>> 0;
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
   * Companion to the `wasmcm-decompose` build-time tool in wasm-cm.
   * See the top-of-file `preRegisterPrecompiledModules` helper for the
   * intended manifest-driven usage.
   *
   * @param {Uint8Array} hash            32-byte SHA-256 digest
   * @param {bigint | number} hostModuleHandle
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
   * A v2-stripped component removes each top-level `ModuleSection`
   * from the wire, leaving only a `wasmcm-decomposed-v1` marker with
   * ordered hashes. `wasmcm_parse_v2` reconstructs the original
   * component by splicing the pre-registered bytes back into those
   * removed slots at parse time — which is why v2 needs bytes here,
   * not just a compiled handle.
   *
   * @param {Uint8Array} hash            32-byte SHA-256 digest
   * @param {Uint8Array} bytes           raw core-module bytes
   * @param {bigint | number} hostModuleHandle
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
    // The dispatch-scratch stack is 64 KiB; real modules blow past it.
    // Route the large bytes buffer through `cabi_realloc` — the same
    // fallback `parseComponent` uses. See parseComponent's JSDoc for
    // the mechanic.
    const hashPtr = this.alloc(32, 1);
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
      // Only free the dispatch-scratch bytes buffer. cabi_realloc'd
      // allocations for oversize modules are one-time-per-hash and
      // survive until isolate teardown — the guest holds them behind
      // an Arc<[u8]> via `insert_with_bytes` anyway.
      if (bytesPtr !== 0 && bytes.length <= 65536) {
        this.free(bytesPtr, bytes.length);
      }
      this.free(hashPtr, 32);
    }
  }

  /**
   * Drive wasmcm_call_export_v2.
   *
   * @returns {Uint8Array} the raw result frame bytes (or empty)
   */
  callExport(instanceHandle, name, argFrame) {
    const args = argFrame instanceof Uint8Array ? argFrame : new Uint8Array(argFrame ?? 0);
    const nameBytes = new TextEncoder().encode(name);
    const namePtr = this.alloc(Math.max(nameBytes.length, 1), 1);
    const argsPtr = args.length > 0 ? this.alloc(args.length, 4) : 0;
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
      if (argsPtr !== 0) {
        new Uint8Array(this.mem.memory.buffer, argsPtr, args.length).set(args);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const resultPtr = this.ex.wasmcm_call_export_v2(
        instanceHandle >>> 0,
        namePtr,
        nameBytes.length,
        argsPtr,
        args.length,
        errPtr,
      ) >>> 0;
      // Even on zero resultPtr, check the err slot — the guest's
      // codec returns 0 for a genuinely-empty result frame.
      this.#checkErr(errPtr, "wasmcm_call_export_v2");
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
}
