// Node-lane loader for the RAW `wasmcm_runtime_guest.wasm` core module.
//
// # Shape parity with existing lanes
//
// This is the Node analog of three existing loaders:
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

import { readFile } from "node:fs/promises";
import * as t from "./transport-impl.mjs";
import * as cb from "./embedder-callbacks-impl.mjs";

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
 * Load the raw wasmcm_runtime_guest.wasm blob from disk.
 * @param {string} path
 * @returns {Promise<Uint8Array>}
 */
export async function readRuntimeGuestBytes(path) {
  return await readFile(path);
}

/**
 * Instantiate a raw runtime-guest module with the WasmCM host-side
 * WIT imports satisfied by the closures in `transport-impl.mjs` /
 * `embedder-callbacks-impl.mjs`. Returns a driver bundle:
 *
 *   { instance, memory, ex, driver }
 *
 * where `driver` carries the raw-C-ABI helpers the harness uses.
 */
export async function bootRuntimeGuest(rawBytes) {
  const module = await WebAssembly.compile(rawBytes);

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

  parseComponent(bytes) {
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const bytesPtr = this.alloc(Math.max(src.length, 1), 1);
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, bytesPtr, src.length).set(src);
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const handle = this.ex.wasmcm_parse_v2(bytesPtr, src.length, errPtr) >>> 0;
      if (handle === 0) this.#checkErr(errPtr, "wasmcm_parse_v2");
      return handle;
    } finally {
      this.free(errPtr, 16);
      this.free(bytesPtr, src.length);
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
