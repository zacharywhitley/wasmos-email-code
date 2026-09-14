// Browser-lane implementation of `wasmos:host/transport@0.1.0`
// (ADR-010 Phase 2A). Real bodies for the 40 primitives, backed by
// the browser's built-in `WebAssembly.*` API. This file is a
// verbatim copy of `examples/wasmos-embedder/src/transport-impl.mjs`
// — the Node lane uses the same code because every dependency here
// (WebAssembly, TextEncoder/TextDecoder, DataView, BigInt) is a
// cross-runtime standard. If you find a browser-vs-Node divergence,
// keep both files in sync; the transport shape is the same on every
// runtime.
//
// Parallels `~/git/wasm-cm/hosts/rust/src/primitives.rs` (wasmtime
// lane, Task 52) and `WasmcmRuntimeGuestLoader.java` (Endive/JVM
// lane, Task 50).
//
// # Consumer contract (raw core-Wasm)
//
// The Node loader in `wasmcm-runtime-guest-loader.mjs` loads the RAW
// `wasmcm_runtime_guest.wasm` core module (not the componentized
// blob) via Node's built-in `WebAssembly.instantiate`. Each function
// exported from this module operates on *JS-native* lifted values
// (`Uint8Array` for `list<u8>`, `bigint` for `u64`, JS `string` for
// `string`). The loader is what walks the Canonical ABI on the
// core-Wasm boundary: it decodes each core `(ptr, len)` pair into a
// `Uint8Array` before calling in, and lowers our returns / thrown
// error records back into guest memory (using `cabi_realloc`) after.
//
// This is the same shape as `hosts/rust/src/primitives.rs` binding
// `wasmos:host/transport@0.1.0::host-*` via `wasmtime::Linker::func_wrap`
// and the JVM lane's `WasmcmRuntimeGuestLoader.buildTransportImportHandlers`.
// jco is not used — jco specialises a component into bespoke JS per
// component, which is exactly what wasmcm-runtime-guest replaces on
// the JS side.
//
// Errors are thrown as `{ tag, message, trapSubtag }` records; the
// loader lowers them into the WIT `error` record wire (`u32 tag |
// u32 message_ptr | u32 message_len | u32 trap_subtag`).
//
// # Guest-memory access
//
// The loader calls `setGuestMemory(memory, realloc, dispatchHostFunc)`
// once at attach time so this module can peek/poke guest memory when
// the `host-create-host-func` trampoline needs to route back through
// `wasmcm_dispatch_host_func`. After Task-61B the CM-native
// dispatch-host-callback path is preferred (registered via
// `registerDispatchHostCallback`) and the raw-extern fallback is a
// defence-in-depth path only.
//
// # Handles
//
// The wire treats each `*-handle` as an opaque `u64` (surfaces to us
// as `bigint` — Node's WebAssembly maps i64 params/results to bigint
// under the standard i64-integer-conversion opt-in). We allocate
// handles as `slot + 1` (skip zero — zero is the guest-visible
// sentinel for "no handle" per `HostError`). Each kind has its own
// map (module/instance/func/memory/table/global).
//
// # Errors
//
// Every fallible primitive throws `{ tag, message, trapSubtag }`. The
// numeric tags mirror `HOST_ERR_*` from
// `~/git/wasm-cm/hosts/rust/src/errors.rs`: 1=malformed, 2=invalid,
// 3=unlinkable, 4=uninstantiable, 5=compile, 6=trap, 7=unsupported,
// 8=invalid-handle, 9=io. `trapSubtag` is only meaningful when
// `tag === 6`.

// -----------------------------------------------------------------
// Error constants (mirror errors.rs).
// -----------------------------------------------------------------

const HOST_ERR_MALFORMED = 1;
const HOST_ERR_INVALID = 2;
const HOST_ERR_UNLINKABLE = 3;
const HOST_ERR_UNINSTANTIABLE = 4;
const HOST_ERR_COMPILE = 5;
const HOST_ERR_TRAP = 6;
const HOST_ERR_UNSUPPORTED = 7;
const HOST_ERR_INVALID_HANDLE = 8;
const HOST_ERR_IO = 9;

const HOST_TRAP_OTHER = 11;

const HOST_VT_I32 = 0;
const HOST_VT_I64 = 1;
const HOST_VT_F32 = 2;
const HOST_VT_F64 = 3;
const HOST_VT_V128 = 4;
const HOST_VT_FUNCREF = 5;
const HOST_VT_EXTERNREF = 6;

// Binding-kind tags from `HOST_EBK_*` in
// `crates/wasmcm-runtime-guest/src/host_imports.rs`.
const HOST_EBK_CORE_FUNC = 1;
const HOST_EBK_MEMORY = 2;
const HOST_EBK_TABLE = 3;
const HOST_EBK_GLOBAL = 4;

// -----------------------------------------------------------------
// Debug print gate.
//
// The transport lane sits on the CM-internal callable trampoline hot
// path — every `callExport` traversal reaches `hostCall` /
// `invokeViaRawDispatch`. Unconditional `console.error` in that path
// costs 5-10 µs per crossing on V8 (host-console format-string cost
// dominates because every printed frame allocates a formatted string
// even when the console sink is muted). Gate the debug prints behind
// an opt-in flag so consumers pay zero cost by default; investigators
// set `WASMOS_BROWSER_DEBUG=1` in env (Node) or
// `globalThis.WASMOS_BROWSER_DEBUG = true` (browsers) to re-enable.
//
// The flag is captured once at module load — the hot-path check is a
// single `if (DEBUG)` V8 can hoist / inline as a dead-code branch when
// unset, matching the "no-op when muted" contract the mitigation plan
// (`docs/perf-mitigation-plan.md` QW-GATE) budgets against.
const DEBUG = (typeof globalThis !== "undefined"
  && globalThis.process
  && globalThis.process.env
  && globalThis.process.env.WASMOS_BROWSER_DEBUG === "1")
  || (typeof globalThis !== "undefined"
    && globalThis.WASMOS_BROWSER_DEBUG === true);

// Bitmask matching wasmtime + Endive lanes: multi-value + ref-types +
// bulk-memory (Node's WebAssembly always supports all three).
const ENGINE_CAPABILITIES = 0b111n;

// -----------------------------------------------------------------
// Handle table.
// -----------------------------------------------------------------

/**
 * Simple slot table keyed by `bigint`. Slot 0 is reserved as the
 * "no-handle" sentinel; we return `BigInt(slot + 1)`. `release` drops
 * the entry and reuses the slot on the next insert.
 */
class HandleTable {
  #slots = [];
  #free = [];

  insert(value) {
    if (this.#free.length > 0) {
      const idx = this.#free.pop();
      this.#slots[idx] = value;
      return BigInt(idx + 1);
    }
    const idx = this.#slots.length;
    this.#slots.push(value);
    return BigInt(idx + 1);
  }

  get(handle) {
    if (typeof handle !== "bigint" || handle <= 0n) return undefined;
    const idx = Number(handle - 1n);
    if (idx < 0 || idx >= this.#slots.length) return undefined;
    const v = this.#slots[idx];
    return v === undefined ? undefined : v;
  }

  release(handle) {
    if (typeof handle !== "bigint" || handle <= 0n) return false;
    const idx = Number(handle - 1n);
    if (idx < 0 || idx >= this.#slots.length) return false;
    if (this.#slots[idx] === undefined) return false;
    this.#slots[idx] = undefined;
    this.#free.push(idx);
    return true;
  }
}

// -----------------------------------------------------------------
// Multi-driver isolation.
//
// All the mutable state below (handle tables + guest-memory triple +
// jspi/instrument/instantiate flags + dispatch-host-callback singletons)
// used to live at module scope, forcing every consumer of this module
// to share one driver-worth of state. Embedders that host more than
// one `bootRuntimeGuest` on a page (girder's per-loop-actor isolation
// to avoid shadow-stack overlap on concurrent JSPI stacks — see
// `girder/memory/loop-recv-reply-shadow-stack.md`) would collide on
// `setGuestMemory` / `registerDispatchHostCallback*`, and the mint-
// time-capture fix in `createHostFuncCommon` (companion commit) was a
// per-callable workaround for the underlying shared state.
//
// The state + functions are now scoped inside `_createImpl`; the module
// exports below (unchanged names, unchanged signatures) delegate to a
// default instance for backwards compat, and `createTransport()`
// hands the caller a fresh, isolated instance to hook up as its own
// driver's transport. See `wasmcm-runtime-guest-loader.mjs`'s
// `bootRuntimeGuest` which now calls `createTransport()` per boot.
function _createImpl() {
const modules = new HandleTable();
const instances = new HandleTable();
const funcs = new HandleTable();
const memories = new HandleTable();
const tables = new HandleTable();
const globals = new HandleTable();

/**
 * Guest-side handle -> registered host callback. Populated by
 * `hostCreateHostFunc`; consulted by the JS trampoline that the
 * synthesised func mints for `hostInstantiateWithImports`. The
 * dispatch reaches back into the runtime-guest via
 * `wasmcm_dispatch_host_func` — see `#dispatchToGuest` below.
 */
const funcRecs = new Map(); // funcHandle -> { callbackId, paramTags, resultTags, name?, instanceHandle?, kind }

// -----------------------------------------------------------------
// Guest-memory wiring.
//
// The Node loader in `wasmcm-runtime-guest-loader.mjs` owns the
// raw `WebAssembly.instantiate` call and hands us the resulting
// `memory` + `cabi_realloc` + `wasmcm_dispatch_host_func` exports
// via `setGuestMemory`. Same shape as the Rust `HostState` slot
// captured in `hosts/rust/src/primitives.rs::instantiate_runtime_guest`
// and the JVM lane's `WasmcmRuntimeGuestLoader.memory` field.
// -----------------------------------------------------------------

let guestMemory = null;
let guestRealloc = null;
let guestDispatchHostFunc = null;

/**
 * Wire the runtime-guest core-instance exports the transport lane
 * needs. Called once at attach time from the loader.
 *
 * @param {WebAssembly.Memory} memory
 * @param {(oldPtr:number, oldLen:number, align:number, newLen:number)=>number} realloc
 * @param {((cbId: bigint, argsPtr:number, argsLen:number, outPtr:number, outLen:number, outErr:number)=>number)|null} dispatchHostFunc
 */
// JSPI-mode flag toggled by the loader via `setJspiMode(true/false)`.
// Defaults to false so consumers that never opt into JSPI don't pay
// the promising-wrapper cost — and, more importantly, don't hit the
// sync-caller-vs-promise-callable mismatch documented on
// `hostInstanceExportFunc` below. When jspi is on, wasm exports get
// wrapped in `WebAssembly.promising` so any nested
// `WebAssembly.Suspending` host-call can suspend the guest stack.
let _jspiMode = false;

function setJspiMode(enabled) {
  _jspiMode = !!enabled;
}

// Optional embedder hooks that intercept every workload core-module
// compile + instantiate. Both default to null (pass-through). Set via
// `setInstrumentCore` / `setInstantiateCore`, which the loader wires
// from `bootRuntimeGuest({ instrumentCore, instantiateCore })`.
//
// `instrumentCore(bytes)` runs before compilation and may rewrite the
// raw core-Wasm bytes — e.g. `wasm-opt --log-execution` inserting
// `env.log_execution` calls at loop headers so a runaway workload can
// be preempted from JS. Return the transformed bytes (Uint8Array). On
// the async compile path it may return `Promise<Uint8Array>`; on the
// sync path a Promise return throws.
//
// `instantiateCore(module, imports)` replaces the default
// `new WebAssembly.Instance(module, imports)` / `WebAssembly.instantiate`
// call, giving the embedder a chance to merge extra bindings into the
// imports object (e.g. supplying `env.log_execution` as a JSPI
// `WebAssembly.Suspending` hook for the auto-instrumented core module).
// Return a `WebAssembly.Instance` (sync path) or
// `Promise<WebAssembly.Instance>` (async path — the async instantiate
// site awaits).
//
// Shape parity with `@tegmentum/wasi-polyfill`'s `instrumentCore` +
// `instantiateCore` hooks — the same seam, ported to the runtime-guest
// pattern instead of jco.
let _instrumentCore = null;
let _instantiateCore = null;

function setInstrumentCore(fn) {
  _instrumentCore = typeof fn === "function" ? fn : null;
}

function setInstantiateCore(fn) {
  _instantiateCore = typeof fn === "function" ? fn : null;
}

function setGuestMemory(memory, realloc, dispatchHostFunc = null) {
  guestMemory = memory;
  guestRealloc = realloc;
  guestDispatchHostFunc = dispatchHostFunc;
}

// -----------------------------------------------------------------
// Small helpers.
// -----------------------------------------------------------------

function err(tag, message, trapSubtag = 0) {
  // Throw an object matching the WIT `error` record. The loader's
  // canonical-ABI wrapper lowers the fields into the WIT wire
  // (`u32 tag | u32 msg_ptr | u32 msg_len | u32 trap_subtag`).
  return { tag, message, trapSubtag };
}

function guestBuf() {
  if (!guestMemory) {
    throw err(
      HOST_ERR_IO,
      "guest memory not captured — WebAssembly.instantiate wrapper may have been bypassed",
    );
  }
  return new Uint8Array(guestMemory.buffer);
}

function guestView() {
  if (!guestMemory) {
    throw err(
      HOST_ERR_IO,
      "guest memory not captured — WebAssembly.instantiate wrapper may have been bypassed",
    );
  }
  return new DataView(guestMemory.buffer);
}

function guestRead(ptr, len) {
  const buf = guestBuf();
  if (ptr + len > buf.length) {
    throw err(HOST_ERR_INVALID, `guest read out of bounds ptr=${ptr} len=${len}`);
  }
  // Copy so caller has a stable snapshot even if guest memory grows.
  return buf.slice(ptr, ptr + len);
}

function guestReadString(ptr, len) {
  if (len === 0) return "";
  const bytes = guestRead(ptr, len);
  return new TextDecoder("utf-8").decode(bytes);
}

// Convert a Node `WebAssembly.Module.imports/exports` type descriptor
// into the runtime's tag numbering.
function tagForWasmValType(kind) {
  switch (kind) {
    case "i32":
      return HOST_VT_I32;
    case "i64":
      return HOST_VT_I64;
    case "f32":
      return HOST_VT_F32;
    case "f64":
      return HOST_VT_F64;
    case "v128":
      return HOST_VT_V128;
    case "funcref":
    case "anyfunc":
      return HOST_VT_FUNCREF;
    case "externref":
      return HOST_VT_EXTERNREF;
    default:
      return HOST_VT_I32;
  }
}

// -----------------------------------------------------------------
// Value-frame codec.
//
// Wire: `u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count`.
// Matches `host_call` in the wasmtime + Endive lanes verbatim.
// -----------------------------------------------------------------

function decodeValueFrame(bytes) {
  if (bytes.length === 0) return [];
  if (bytes.length < 4) {
    throw err(HOST_ERR_INVALID, "value frame too short for count header");
  }
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = dv.getUint32(0, true);
  const need = 4 + count * 24;
  if (bytes.length < need) {
    throw err(HOST_ERR_INVALID, `value frame truncated: need ${need} got ${bytes.length}`);
  }
  const out = new Array(count);
  for (let i = 0; i < count; i++) {
    const base = 4 + i * 24;
    const tag = dv.getUint32(base, true);
    const lo = dv.getBigUint64(base + 8, true);
    out[i] = { tag, lo };
  }
  return out;
}

function encodeValueFrame(values) {
  const buf = new Uint8Array(4 + values.length * 24);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, values.length, true);
  for (let i = 0; i < values.length; i++) {
    const base = 4 + i * 24;
    dv.setUint32(base, values[i].tag, true);
    dv.setUint32(base + 4, 0, true);
    dv.setBigUint64(base + 8, values[i].lo, true);
    dv.setBigUint64(base + 16, 0n, true);
  }
  return buf;
}

// Convert a wasm return value (Number for i32/f32/f64, BigInt for i64)
// into the frame-shape `{ tag, lo }`.
function jsValueToFrameSlot(val, tag) {
  switch (tag) {
    case HOST_VT_I32: {
      // i32 signed range coerced through Uint32 for bit-exact carry.
      const u = (val | 0) >>> 0;
      return { tag, lo: BigInt(u) };
    }
    case HOST_VT_I64: {
      const b = typeof val === "bigint" ? val : BigInt(val);
      return { tag, lo: BigInt.asUintN(64, b) };
    }
    case HOST_VT_F32: {
      const ab = new ArrayBuffer(4);
      new DataView(ab).setFloat32(0, val, true);
      return { tag, lo: BigInt(new DataView(ab).getUint32(0, true)) };
    }
    case HOST_VT_F64: {
      const ab = new ArrayBuffer(8);
      new DataView(ab).setFloat64(0, val, true);
      return { tag, lo: new DataView(ab).getBigUint64(0, true) };
    }
    default:
      return { tag, lo: 0n };
  }
}

// Convert a frame-shape `{tag, lo}` into a wasm-callable JS value.
function frameSlotToJsValue({ tag, lo }) {
  switch (tag) {
    case HOST_VT_I32:
      return Number(BigInt.asIntN(32, BigInt.asIntN(64, lo)));
    case HOST_VT_I64:
      return BigInt.asIntN(64, lo);
    case HOST_VT_F32: {
      const ab = new ArrayBuffer(4);
      new DataView(ab).setUint32(0, Number(lo & 0xffff_ffffn), true);
      return new DataView(ab).getFloat32(0, true);
    }
    case HOST_VT_F64: {
      const ab = new ArrayBuffer(8);
      new DataView(ab).setBigUint64(0, BigInt.asUintN(64, lo), true);
      return new DataView(ab).getFloat64(0, true);
    }
    default:
      return 0;
  }
}

// -----------------------------------------------------------------
// Modules.
// -----------------------------------------------------------------

function hostEngineCapabilities() {
  return ENGINE_CAPABILITIES;
}

function hostCompile(bytes) {
  let src = bytes;
  if (_instrumentCore) {
    const out = _instrumentCore(bytes);
    if (out && typeof out.then === "function") {
      throw err(
        HOST_ERR_COMPILE,
        "host-compile: instrumentCore returned a Promise but this is the " +
          "sync compile path. Boot with `{ jspi: true }` (or `\"auto\"` " +
          "where JSPI is present) so the async compile route is used and " +
          "the hook can await.",
      );
    }
    src = out;
  }
  let mod;
  try {
    mod = new WebAssembly.Module(src);
  } catch (e) {
    // Both LinkError-adjacent and CompileError funnel here on Node.
    const msg = e && e.message ? String(e.message) : String(e);
    // Wall A diagnostic: V8 caps main-thread sync compilation at 8 MB
    // (`WebAssembly.Compile is disallowed on the main thread, if the
    // buffer size is larger than 8MB`). Any component with a large core
    // sub-module (DuckLink's 42.5 MB `ducklink_core.wasm`, MuPDF,
    // PDFium, ffmpeg — every real-world browser workload of note) trips
    // this. The Suspending-wrapped async `hostCompileAsync` route
    // exists precisely for this — surface the fix instead of parroting
    // V8's opaque line back to the caller.
    const isWallA = /disallowed on the main thread/i.test(msg)
      || (typeof RangeError !== "undefined" && e instanceof RangeError
          && /8\s*MB/i.test(msg));
    if (isWallA) {
      const bytesLen = src && typeof src.byteLength === "number"
        ? src.byteLength
        : (src && typeof src.length === "number" ? src.length : -1);
      throw err(
        HOST_ERR_COMPILE,
        "host-compile: " + msg + " (module is " +
          (bytesLen >= 0 ? bytesLen + " B" : "of unknown size") +
          "). This is Wall A — V8's 8 MB main-thread sync-compile cap. " +
          "Boot the runtime-guest with `{ jspi: \"auto\" }` (the default " +
          "on modern browsers / Node 26+) so `host-compile` routes " +
          "through the async `WebAssembly.compile` path via " +
          "`WebAssembly.Suspending`, or precompile the core module at " +
          "build time and register it with `hostRegisterPrecompiledModule` " +
          "+ `driver.provideprecompiledModule` before parseComponent runs.",
      );
    }
    throw err(HOST_ERR_COMPILE, `host-compile: ${msg}`);
  }
  const imports = WebAssembly.Module.imports(mod);
  const exports = WebAssembly.Module.exports(mod);
  return modules.insert({ module: mod, imports, exports });
}

/**
 * Async variant of {@link hostCompile} — uses `WebAssembly.compile()`
 * instead of `new WebAssembly.Module()`. The sync path throws
 * `RangeError: WebAssembly.Compile is disallowed on the main thread`
 * on V8 (Chrome, Node) for modules ≥ 8 MB; the async path has no such
 * cap. Wired into the runtime-guest transport table as a
 * `WebAssembly.Suspending` wrapper in `bootRuntimeGuest`'s JSPI branch
 * so the guest can suspend across the compile promise; the sync
 * `hostCompile` stays in place for the non-JSPI path (Node's sync
 * `new WebAssembly.Module` has no 8 MB cap; older browsers without
 * JSPI trip on it but that's the same as today).
 *
 * @param {Uint8Array} bytes
 * @returns {Promise<bigint>} host module handle
 */
async function hostCompileAsync(bytes) {
  const src = _instrumentCore ? await _instrumentCore(bytes) : bytes;
  let mod;
  try {
    mod = await WebAssembly.compile(src);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_COMPILE, `host-compile: ${msg}`);
  }
  const imports = WebAssembly.Module.imports(mod);
  const exports = WebAssembly.Module.exports(mod);
  return modules.insert({ module: mod, imports, exports });
}

/**
 * Register an already-compiled `WebAssembly.Module` in the same handle
 * table `hostCompile` populates, returning a host module handle in the
 * shape `HostEngineWasm::compile` speaks to on the guest side. Same
 * `u64` opaque shape as any other module handle.
 *
 * The distinguishing point vs `hostCompile`: this function does NOT
 * call `new WebAssembly.Module(bytes)`. It accepts a Module that was
 * compiled at build time (via a bundler's CompiledWasm rule, a
 * `WebAssembly.compile` earlier in the isolate's lifecycle, etc.) and
 * shelves it. Motivating case: hosts that ban dynamic Wasm compilation
 * at runtime (Cloudflare Workers throws
 * "Wasm code generation disallowed by embedder" on any
 * `new WebAssembly.Module` in the request path) can still use the
 * runtime-guest by build-time-bundling each core module + calling this
 * once per module at boot, then wiring the resulting handle into the
 * runtime-guest's `wasmcm_provide_precompiled_module` export keyed by
 * SHA-256. See `wasmcm-decompose` (in wasm-cm) for the build-time half
 * of this contract.
 *
 * `hostInstantiate*` / `hostModuleImports*` / `hostModuleExports*` all
 * consume any handle in the table interchangeably — this route only
 * differs in that the caller supplied the `WebAssembly.Module` rather
 * than the loader compiling one.
 *
 * @param {WebAssembly.Module} module  a Module the host has already compiled
 * @returns {bigint} host module handle
 */
function hostRegisterPrecompiledModule(module) {
  if (!(module instanceof WebAssembly.Module)) {
    throw err(
      HOST_ERR_INVALID,
      "hostRegisterPrecompiledModule: expected a WebAssembly.Module",
    );
  }
  const imports = WebAssembly.Module.imports(module);
  const exports = WebAssembly.Module.exports(module);
  return modules.insert({ module, imports, exports });
}

// -----------------------------------------------------------------
// Instances.
// -----------------------------------------------------------------

function hostInstantiate(moduleHandle) {
  const rec = modules.get(moduleHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instantiate: invalid module handle");
  if (rec.imports.length > 0 && !_instantiateCore) {
    // Node's `WebAssembly.Instance(module, {})` fatally fails on a
    // core module that declares imports. The runtime should have
    // routed this via `host-instantiate-with-imports` — that it did
    // not is the `NODE_LANE_CM_RUNTIME_HOST_IMPORT_LOWERING_GAP`
    // receipt (analog of the Rust CM lane's
    // `PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP` — different
    // stratum of the stack but the same "the CM-to-core canon-lower
    // ⇒ core-import binding chain is not wired" wall).
    const importList = rec.imports.map((i) => `(${i.module}, ${i.name})`).join(", ");
    throw err(
      HOST_ERR_UNLINKABLE,
      `NODE_LANE_CM_RUNTIME_HOST_IMPORT_LOWERING_GAP host-instantiate: ` +
        `module declares ${rec.imports.length} core-level import(s) ${importList} ` +
        `but the wasmcm-runtime called the no-imports fast path; expected ` +
        `host-instantiate-with-imports with a frame binding each import to a ` +
        `handle from host-create-host-func / host-instance-export-*. See ` +
        `src/transport-impl.mjs § "CM runtime ceiling" for the receipt.`,
    );
  }
  let inst;
  try {
    if (_instantiateCore) {
      const out = _instantiateCore(rec.module, {});
      if (out && typeof out.then === "function") {
        throw err(
          HOST_ERR_UNINSTANTIABLE,
          "host-instantiate: instantiateCore returned a Promise but this " +
            "is the sync instantiate path. Boot with `{ jspi: true }` so " +
            "the async instantiate route is used and the hook can await.",
        );
      }
      inst = out;
    } else {
      inst = new WebAssembly.Instance(rec.module, {});
    }
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    const tag = e instanceof WebAssembly.LinkError
      ? HOST_ERR_UNLINKABLE
      : HOST_ERR_UNINSTANTIABLE;
    throw err(tag, `host-instantiate: ${msg}`);
  }
  return instances.insert({ instance: inst, module: rec.module });
}

// Shared frame-decode step for the sync + async instantiate variants.
// Returns `{ rec, importObject, count }` — the caller decides whether
// to construct the instance via `new WebAssembly.Instance` (sync — 8 MB
// main-thread cap in browsers) or `await WebAssembly.instantiate`
// (async — no cap).
function decodeInstantiateFrame(moduleHandle, importsFrame) {
  const rec = modules.get(moduleHandle);
  if (!rec) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-instantiate-with-imports: invalid module handle");
  }
  const frame = importsFrame instanceof Uint8Array
    ? importsFrame
    : new Uint8Array(importsFrame);
  if (frame.length === 0) return { rec, importObject: null, count: 0 };
  if (frame.length < 4) {
    throw err(HOST_ERR_INVALID, "imports frame too short for count header");
  }
  const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  const count = dv.getUint32(0, true);
  const rowLen = 32;
  const rowsEnd = 4 + count * rowLen;
  if (frame.length < rowsEnd) {
    throw err(HOST_ERR_INVALID, `imports frame truncated: need ${rowsEnd} got ${frame.length}`);
  }
  const decoder = new TextDecoder("utf-8");
  let tailOff = rowsEnd;
  const importObject = {};
  for (let i = 0; i < count; i++) {
    const rowBase = 4 + i * rowLen;
    const modLen = dv.getUint32(rowBase + 4, true);
    const nameLen = dv.getUint32(rowBase + 12, true);
    const kind = dv.getUint32(rowBase + 16, true);
    const handleLo = dv.getBigUint64(rowBase + 24, true);
    if (tailOff + modLen + nameLen > frame.length) {
      throw err(
        HOST_ERR_INVALID,
        `imports frame inline-strings tail truncated at row ${i}: need ${tailOff + modLen + nameLen}, have ${frame.length}`,
      );
    }
    const module = modLen === 0
      ? ""
      : decoder.decode(frame.subarray(tailOff, tailOff + modLen));
    tailOff += modLen;
    const name = nameLen === 0
      ? ""
      : decoder.decode(frame.subarray(tailOff, tailOff + nameLen));
    tailOff += nameLen;
    let binding;
    switch (kind) {
      case HOST_EBK_CORE_FUNC: {
        const frec = funcs.get(handleLo);
        if (!frec) {
          throw err(
            HOST_ERR_INVALID_HANDLE,
            `imports frame references unknown func handle ${handleLo} for (${module}, ${name})`,
          );
        }
        // Wall-27f fix: `WebAssembly.Suspending` requires the wasm caller
        // to be inside a `WebAssembly.promising` frame — V8 throws
        // `SuspendError: trying to suspend without WebAssembly.promising`
        // at the Suspending call site even when the wrapped JS function
        // returns a synchronous value. In sync mode the callable minted
        // by `hostCreateHostFuncSuspending` returns concrete values (the
        // dispatch chain uses the sync `dispatchHostCallbackCm` entry,
        // never a promising-wrapped one), so wrapping in Suspending is
        // both unnecessary AND fatal on hosts that expose
        // `WebAssembly.Suspending` (Node 26+, Chrome 137+) but where the
        // caller opted out of JSPI. Gate on `_jspiMode`.
        if (_jspiMode && frec.suspending === true && typeof WebAssembly.Suspending === "function") {
          binding = new WebAssembly.Suspending(frec.callable);
        } else {
          binding = frec.callable;
        }
        break;
      }
      case HOST_EBK_MEMORY: {
        const mrec = memories.get(handleLo);
        if (!mrec) {
          throw err(
            HOST_ERR_INVALID_HANDLE,
            `imports frame references unknown memory handle ${handleLo} for (${module}, ${name})`,
          );
        }
        binding = mrec.memory;
        break;
      }
      case HOST_EBK_TABLE: {
        const trec = tables.get(handleLo);
        if (!trec) {
          throw err(HOST_ERR_INVALID_HANDLE, `unknown table handle ${handleLo}`);
        }
        binding = trec.table;
        break;
      }
      case HOST_EBK_GLOBAL: {
        const grec = globals.get(handleLo);
        if (!grec) {
          throw err(HOST_ERR_INVALID_HANDLE, `unknown global handle ${handleLo}`);
        }
        binding = grec.global;
        break;
      }
      default:
        throw err(HOST_ERR_INVALID, `unknown binding kind ${kind}`);
    }
    if (!importObject[module]) importObject[module] = {};
    importObject[module][name] = binding;
  }
  return { rec, importObject, count };
}

// Translate an Instance-construction failure into a host-error record.
// Split out so both the sync and async variants can share the
// under-sized-frame diagnostic path.
function classifyInstantiateError(rec, count, e) {
  const msg = e && e.message ? String(e.message) : String(e);
  const tag = e instanceof WebAssembly.LinkError
    ? HOST_ERR_UNLINKABLE
    : HOST_ERR_UNINSTANTIABLE;
  if (count < rec.imports.length) {
    const declaredList = rec.imports.map((i) => `(${i.module}, ${i.name})`).join(", ");
    return err(
      tag,
      `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP ` +
        `host-instantiate-with-imports: ` +
        `frame supplied ${count} binding(s) but module declares ` +
        `${rec.imports.length} core-level import(s) ${declaredList}. ` +
        `underlying: ${msg}`,
    );
  }
  return err(tag, `host-instantiate-with-imports: ${msg}`);
}

// Async companion to `hostInstantiateWithImports`. Browsers cap
// sync `new WebAssembly.Instance` at 8 MB on the main thread; this
// path uses `await WebAssembly.instantiate` which has no cap. The
// runtime-guest loader installs this behind a `WebAssembly.Suspending`
// wrapper in JSPI mode.
async function hostInstantiateWithImportsAsync(moduleHandle, importsFrame) {
  const decoded = decodeInstantiateFrame(moduleHandle, importsFrame);
  const { rec, importObject, count } = decoded;
  if (importObject === null) return hostInstantiate(moduleHandle);
  let result;
  try {
    result = _instantiateCore
      ? await _instantiateCore(rec.module, importObject)
      : await WebAssembly.instantiate(rec.module, importObject);
  } catch (e) {
    throw classifyInstantiateError(rec, count, e);
  }
  return instances.insert({ instance: result, module: rec.module });
}

function hostInstantiateWithImports(moduleHandle, importsFrame) {
  const rec = modules.get(moduleHandle);
  if (!rec) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-instantiate-with-imports: invalid module handle");
  }
  const frame = importsFrame instanceof Uint8Array
    ? importsFrame
    : new Uint8Array(importsFrame);

  if (frame.length === 0) {
    return hostInstantiate(moduleHandle);
  }
  if (frame.length < 4) {
    throw err(HOST_ERR_INVALID, "imports frame too short for count header");
  }
  const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  const count = dv.getUint32(0, true);
  const rowLen = 32;
  const rowsEnd = 4 + count * rowLen;
  if (frame.length < rowsEnd) {
    throw err(HOST_ERR_INVALID, `imports frame truncated: need ${rowsEnd} got ${frame.length}`);
  }

  // Task-61A wire: the guest inlines each row's module + name UTF-8
  // bytes at the tail of the frame, immediately after the last row.
  // The `mod_ptr / name_ptr` fields in each row are absolute guest-
  // memory addresses (`frame_ptr + tail_offset`) — meaningful only to
  // the raw-extern lane that shares linear memory with the guest. On
  // the WIT-native lane the whole frame (including the inlined tail)
  // is copied across the Canonical ABI, so we walk the tail via a
  // running offset (starting at `rowsEnd`) and ignore the ptr fields.
  // See the raw-extern decoder in WasmcmRuntimeGuestLoader.java and
  // the WIT-native JVM decoder in JvmTransportPrimitives.java for the
  // sibling consumers.
  const decoder = new TextDecoder("utf-8");
  let tailOff = rowsEnd;
  const importObject = {};
  for (let i = 0; i < count; i++) {
    const rowBase = 4 + i * rowLen;
    const modLen = dv.getUint32(rowBase + 4, true);
    const nameLen = dv.getUint32(rowBase + 12, true);
    const kind = dv.getUint32(rowBase + 16, true);
    // 4 bytes pad at rowBase + 20
    const handleLo = dv.getBigUint64(rowBase + 24, true);
    if (tailOff + modLen + nameLen > frame.length) {
      throw err(
        HOST_ERR_INVALID,
        `imports frame inline-strings tail truncated at row ${i}: need ${tailOff + modLen + nameLen}, have ${frame.length}`,
      );
    }
    const module = modLen === 0
      ? ""
      : decoder.decode(frame.subarray(tailOff, tailOff + modLen));
    tailOff += modLen;
    const name = nameLen === 0
      ? ""
      : decoder.decode(frame.subarray(tailOff, tailOff + nameLen));
    tailOff += nameLen;
    let binding;
    switch (kind) {
      case HOST_EBK_CORE_FUNC: {
        const frec = funcs.get(handleLo);
        if (!frec) {
          throw err(
            HOST_ERR_INVALID_HANDLE,
            `imports frame references unknown func handle ${handleLo} for (${module}, ${name})`,
          );
        }
        // Wall-27e fix: when the callable was minted via
        // `hostCreateHostFuncSuspending` (i.e. `frec.suspending === true`),
        // its body returns a Promise. V8 would otherwise coerce
        // `Number(Promise) → NaN → ToInt32(NaN) = 0` for a scalar
        // wasm import expecting `i32`, silently corrupting the wasm's
        // observed return value. Wrap in `WebAssembly.Suspending` so
        // the wasm frame suspends across the async chain and resumes
        // with the resolved value. Non-suspending callables (from
        // `hostCreateHostFunc`) return concrete values synchronously
        // and use the plain callable as before.
        //
        // Wall-27f fix: also gate on `_jspiMode`. Even in sync mode the
        // runtime-guest mints canon-lower trampoline callbacks via the
        // `suspending` variant (wasm-cm `mint_host_callback_handle_*`
        // unconditionally picks `create_host_func_suspending`). In that
        // sync-mode case the callable returns concrete values (dispatch
        // routes through the sync `dispatchHostCallbackCm` entry), so
        // wrapping in Suspending is unnecessary — AND, on hosts that
        // expose `WebAssembly.Suspending` but where the caller opted
        // out of JSPI (Node 26+ default, Chrome 137+), V8 throws at the
        // Suspending call site with `SuspendError: trying to suspend
        // without WebAssembly.promising`, blocking any WASI-touching
        // sub-instance import (e.g. componentize-js reactor's
        // `clock_time_get` reaching `wasi:clocks/wall-clock#now`).
        if (_jspiMode && frec.suspending === true && typeof WebAssembly.Suspending === "function") {
          binding = new WebAssembly.Suspending(frec.callable);
        } else {
          binding = frec.callable;
        }
        break;
      }
      case HOST_EBK_MEMORY: {
        const mrec = memories.get(handleLo);
        if (!mrec) {
          throw err(
            HOST_ERR_INVALID_HANDLE,
            `imports frame references unknown memory handle ${handleLo} for (${module}, ${name})`,
          );
        }
        binding = mrec.memory;
        break;
      }
      case HOST_EBK_TABLE: {
        const trec = tables.get(handleLo);
        if (!trec) {
          throw err(HOST_ERR_INVALID_HANDLE, `unknown table handle ${handleLo}`);
        }
        binding = trec.table;
        break;
      }
      case HOST_EBK_GLOBAL: {
        const grec = globals.get(handleLo);
        if (!grec) {
          throw err(HOST_ERR_INVALID_HANDLE, `unknown global handle ${handleLo}`);
        }
        binding = grec.global;
        break;
      }
      default:
        throw err(HOST_ERR_INVALID, `unknown binding kind ${kind}`);
    }
    if (!importObject[module]) importObject[module] = {};
    importObject[module][name] = binding;
  }

  let inst;
  try {
    if (_instantiateCore) {
      const out = _instantiateCore(rec.module, importObject);
      if (out && typeof out.then === "function") {
        throw err(
          HOST_ERR_UNINSTANTIABLE,
          "host-instantiate-with-imports: instantiateCore returned a " +
            "Promise but this is the sync instantiate path. Boot with " +
            "`{ jspi: true }` so the async instantiate route is used and " +
            "the hook can await.",
        );
      }
      inst = out;
    } else {
      inst = new WebAssembly.Instance(rec.module, importObject);
    }
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    // Diagnostic: if the frame supplied fewer bindings than the module
    // declared imports, surface the runtime-side gap explicitly. This
    // is Node's analog of the Rust-CM `TASK53_UPSTREAM_BLOCKED` /
    // JVM-lane empty-imports receipt: the wasmcm-runtime crate reached
    // us via the `host-instantiate-with-imports` path (post-Task-61A
    // dispatch decision) but populated the frame with zero rows even
    // though the module declares imports the args chain should have
    // satisfied. See `crates/wasmcm-runtime/src/lib.rs` — the
    // `args.is_empty()` fast path (line ~822) short-circuits before
    // the ext_imports builder runs.
    if (count < rec.imports.length) {
      const tag = e instanceof WebAssembly.LinkError
        ? HOST_ERR_UNLINKABLE
        : HOST_ERR_UNINSTANTIABLE;
      const declaredList = rec.imports
        .map((i) => `(${i.module}, ${i.name})`)
        .join(", ");
      throw err(
        tag,
        `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP ` +
          `host-instantiate-with-imports: ` +
          `frame supplied ${count} binding(s) but module declares ` +
          `${rec.imports.length} core-level import(s) ${declaredList}. ` +
          `wasmcm-runtime crate populated an under-sized ExternImport ` +
          `list before calling engine.instantiate — the canon-lower ⇒ ` +
          `core-import ExternBinding chain in wasmcm_runtime::lib.rs ` +
          `(around the args.is_empty() branch at ~L822) did not fire ` +
          `for this shape. Wall is upstream of the transport surface. ` +
          `underlying: ${msg}`,
      );
    }
    const tag = e instanceof WebAssembly.LinkError
      ? HOST_ERR_UNLINKABLE
      : HOST_ERR_UNINSTANTIABLE;
    throw err(tag, `host-instantiate-with-imports: ${msg}`);
  }
  return instances.insert({ instance: inst, module: rec.module });
}

// -----------------------------------------------------------------
// Instance export lookups.
// -----------------------------------------------------------------

function hostInstanceExportFunc(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-func: invalid handle");
  const fn = rec.instance.exports[name];
  if (typeof fn !== "function") {
    return 0n; // matches the raw-extern semantics: missing → handle 0
  }
  // Type introspection: WebAssembly.Module.exports() gives us the kind
  // but not param/result types. We can't extract full types on Node
  // without extra tooling, but we CAN grab type-info if the export was
  // originally minted via host-create-host-func (we stashed tags on
  // creation) OR by inspecting `WebAssembly.Function.type()` on nightly.
  // Fallback: no tags — host-call decoders will emit whatever tags the
  // args frame carries and coerce them.
  let paramTags = [];
  let resultTags = [];
  if (typeof WebAssembly.Function === "function" && typeof fn.type === "function") {
    try {
      const t = fn.type();
      paramTags = (t.parameters || []).map(tagForWasmValType);
      resultTags = (t.results || []).map(tagForWasmValType);
    } catch (_) { /* best-effort */ }
  }
  // Wall-27f fix: under JSPI, wrap the wasm export in
  // `WebAssembly.promising` so nested `WebAssembly.Suspending` host-
  // calls (fs-preopen-count, etc. minted via
  // hostCreateHostFuncSuspending) can suspend to this outer boundary.
  // Without this, a suspending host-call inside the export's execution
  // trips "trying to suspend JS frames" because `Module.hostCall` at
  // line 742 is a plain JS frame — WebAssembly.Suspending's suspend
  // can only walk back to the nearest WebAssembly.promising boundary,
  // and if the intermediate JS frame isn't one, suspend fails.
  //
  // But: `WebAssembly.promising(fn)` returns a JS function whose CALL
  // yields a Promise regardless of whether the wrapped body actually
  // suspends. In SYNC mode the caller (`Module.hostCall`) awaits the
  // Promise inline and re-emits its `encodeResult(result)` on the
  // `.then` branch — that returns a Promise too. The sync host-call
  // extern binding in the loader (`writeResultListU8OrString`) then
  // gets a Promise from `t.hostCall(...)` where it expected a
  // Uint8Array, coerces it to a 0-length array via
  // `new Uint8Array(Promise ?? 0)`, and the guest sees an empty
  // result — which surfaces upstream as e.g. "cabi_realloc returned
  // [], expected one i32" from wasm-cm's canon-lower memfull path.
  //
  // Gate the wrap on JSPI mode. In sync mode we keep the raw fn so
  // its native i32 return survives `Module.hostCall` intact.
  let callable = fn;
  if (_jspiMode && typeof WebAssembly.promising === "function") {
    try {
      callable = WebAssembly.promising(fn);
    } catch (_) {
      // Some wasm signatures may refuse promising (i64 return, v128, ...).
      // Fall back to the raw fn — wall-27f only bites shapes that reach a
      // Suspending inner op, and those shapes are all promising-safe.
      callable = fn;
    }
  }
  const funcRec = {
    kind: "core",
    callable,
    instanceHandle,
    name,
    paramTags,
    resultTags,
  };
  const handle = funcs.insert(funcRec);
  funcRecs.set(handle, funcRec);
  return handle;
}

function hostInstanceExportMemory(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-memory: invalid handle");
  const mem = rec.instance.exports[name];
  if (!(mem instanceof WebAssembly.Memory)) return 0n;
  return memories.insert({ memory: mem });
}

function hostInstanceExportTable(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-table: invalid handle");
  const tbl = rec.instance.exports[name];
  if (!(tbl instanceof WebAssembly.Table)) return 0n;
  return tables.insert({ table: tbl });
}

function hostInstanceExportGlobal(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-global: invalid handle");
  const g = rec.instance.exports[name];
  if (!(g instanceof WebAssembly.Global)) return 0n;
  return globals.insert({ global: g });
}

// -----------------------------------------------------------------
// Function type reflection.
//
// Wire: `u32 params_len | u32 results_len | u8[params_len] | u8[results_len]`.
// -----------------------------------------------------------------

function hostFuncTypeOf(funcHandle) {
  const rec = funcs.get(funcHandle);
  if (!rec) return new Uint8Array();
  const need = 8 + rec.paramTags.length + rec.resultTags.length;
  const buf = new Uint8Array(need);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, rec.paramTags.length, true);
  dv.setUint32(4, rec.resultTags.length, true);
  let off = 8;
  for (const t of rec.paramTags) buf[off++] = t & 0xff;
  for (const t of rec.resultTags) buf[off++] = t & 0xff;
  return buf;
}

function hostFuncTypeSize(funcHandle) {
  const rec = funcs.get(funcHandle);
  if (!rec) return 0;
  return 8 + rec.paramTags.length + rec.resultTags.length;
}

// -----------------------------------------------------------------
// host-call.
// -----------------------------------------------------------------

function hostCall(funcHandle, argsFrame) {
  const rec = funcs.get(funcHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-call: invalid func handle");
  if (DEBUG) console.error(`[JS hostCall] fh=${funcHandle} kind=${rec.kind} cbId=${rec.callbackId} name=${rec.name ?? '(?)'} argsLen=${argsFrame?.length} bytes=[${argsFrame ? Array.from(argsFrame).slice(0, 64).map((b)=>b.toString(16).padStart(2,'0')).join(' ') : ''}]`);
  const args = decodeValueFrame(
    argsFrame instanceof Uint8Array ? argsFrame : new Uint8Array(argsFrame),
  );
  // If we cached paramTags, coerce; otherwise use the args' own tags.
  const jsArgs = args.map((a, i) => {
    const tag = rec.paramTags[i] ?? a.tag;
    return frameSlotToJsValue({ tag, lo: a.lo });
  });
  // Normalise raw callable return into an encoded value frame. Extracted
  // so both the sync and JSPI-async paths lower results identically.
  const encodeResult = (result) => {
    let resultArr;
    if (result === undefined) resultArr = [];
    else if (Array.isArray(result)) resultArr = result;
    else resultArr = [result];
    // Fallback tag inference: when `rec.resultTags` is empty (the
    // wasm-type-reflection API to introspect a core-Wasm export's
    // signature at rest may not be present), infer from the JS value
    // type. Same fallback used on the JVM lane's typeless-instance-
    // export path.
    const slots = resultArr.map((v, i) => {
      const tag = rec.resultTags[i] ?? inferValTagFromJs(v);
      return jsValueToFrameSlot(v, tag);
    });
    return encodeValueFrame(slots);
  };
  const wrapCallError = (e) => {
    if (e && typeof e === "object" && "tag" in e && "message" in e) return e;
    const msg = e && e.message ? String(e.message) : String(e);
    // Bake the trap's JS stack into the wrapped message so the runtime-
    // guest's diagnostic uplift (`err_of_runtime`) can surface a wasm
    // frame or wit-bindgen callsite through to the caller instead of
    // opaque "unreachable". The stack is often several kilobytes; the
    // truncation floor here matches the runtime-guest's err_msg
    // capacity to avoid mid-frame cutoffs, and the marker delimits
    // the boundary so downstream parsers can peel it off.
    const stack = e && e.stack ? String(e.stack).slice(0, 4096) : "";
    const detail = stack ? `${msg}\n--- js stack ---\n${stack}` : msg;
    return err(HOST_ERR_TRAP, `host-call: ${detail}`, HOST_TRAP_OTHER);
  };
  let result;
  try {
    result = rec.callable(...jsArgs);
  } catch (e) {
    if (DEBUG) {
      console.error(`[JS hostCall] fh=${funcHandle} callable threw:`, e);
      if (e && e.stack) console.error(e.stack);
    }
    throw wrapCallError(e);
  }
  if (DEBUG) console.error(`[JS hostCall] fh=${funcHandle} callable returned:`, typeof result, result instanceof Promise ? '(Promise)' : result);
  // JSPI path: `rec.callable` (the shim minted by `hostCreateHostFunc`)
  // routes through the promising-wrapped CM `dispatch-host-callback`
  // and therefore returns a `Promise<...>`. Await it and encode when it
  // settles. Sync-mode `callable`s return a concrete value here; we
  // preserve the pre-JSPI sync return path so consumers that never
  // enable JSPI see identical behaviour.
  if (result && typeof result.then === "function") {
    return result.then(encodeResult, (e) => { throw wrapCallError(e); });
  }
  return encodeResult(result);
}

function inferValTagFromJs(v) {
  if (typeof v === "bigint") return HOST_VT_I64;
  if (typeof v === "number") {
    if (Number.isInteger(v)) return HOST_VT_I32;
    return HOST_VT_F64;
  }
  return HOST_VT_I32;
}

// -----------------------------------------------------------------
// host-create-host-func.
//
// The synthesised func's trampoline routes calls back into the guest
// via one of two channels:
//
//   * CM-native (preferred): `wasmos:host/embedder-api@0.1.0`'s new
//     `dispatch-host-callback(callback-id: u64, args-frame: list<u8>)
//     -> result<list<u8>, error>` WIT export (Task 61B, wasm-cm commit
//     `ffc8b9c`). The Node loader wraps the raw core-Wasm export with
//     a Canonical-ABI adapter that lifts/lowers the two `list<u8>` /
//     `error` boundaries and registers the wrapped closure via
//     `registerDispatchHostCallback` below. This is the channel
//     WIT-native embedders (JVM's `JvmTransportPrimitives`, the Rust
//     CM host) also route through.
//
//   * Raw-extern (fallback): the inner core-module export
//     `wasmcm_dispatch_host_func`, captured at `WebAssembly.instantiate`
//     time. Node uniquely can reach this because its
//     `WebAssembly.Instance` exposes every core export directly, but
//     the fallback exists only for defence-in-depth — the CM-native
//     path is the architecturally sanctioned route.
//
// Both wires share the exact same value-frame codec (Task 61B guest-
// side impl mirrors `wasmcm_dispatch_host_func` verbatim) and the
// same `host_func_registry` singleton on the guest side.
// -----------------------------------------------------------------

// wasmcm_dispatch_host_func signature per the runtime-guest:
//   (i64 callback_id, i32 args_frame_ptr, i32 args_frame_len,
//    i32 out_result_ptr_slot, i32 out_result_len_slot,
//    i32 out_err_ptr) -> i32
//
// Returned i32 is unused when the err slot is non-zero; the guest
// signals success by leaving the err slot's tag at HOST_OK (0). The
// result frame lives at (*out_result_ptr_slot, *out_result_len_slot).

function decodeFuncType(ty) {
  const bytes = ty instanceof Uint8Array ? ty : new Uint8Array(ty);
  if (bytes.length < 8) {
    throw err(HOST_ERR_INVALID, "host-create-host-func: type buffer too short");
  }
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const nParams = dv.getUint32(0, true);
  const nResults = dv.getUint32(4, true);
  if (bytes.length < 8 + nParams + nResults) {
    throw err(HOST_ERR_INVALID, "host-create-host-func: type buffer truncated");
  }
  const paramTags = Array.from(bytes.subarray(8, 8 + nParams));
  const resultTags = Array.from(bytes.subarray(8 + nParams, 8 + nParams + nResults));
  return { paramTags, resultTags };
}

/**
 * CM-native re-entry hook. Populated by the loader once the raw
 * runtime-guest module has been instantiated. The loader wraps the
 * raw core-Wasm export
 *   wasmos:host/embedder-api@0.1.0#dispatch-host-callback
 * with a Canonical-ABI adapter that lifts the `list<u8>` return and
 * lowers `list<u8>` params, so the closure passed to this function
 * speaks the same shape as the WIT free function:
 *
 *   (callbackId: bigint, argsFrame: Uint8Array) -> Uint8Array
 * throws an Error whose `.message` carries the WIT `error.message`
 * on the `Err` branch.
 */
let dispatchHostCallbackCm = null;
function registerDispatchHostCallback(fn) {
  if (typeof fn !== "function") {
    throw new Error(
      "registerDispatchHostCallback: expected the wrapped " +
        "wasmos:host/embedder-api@0.1.0#dispatch-host-callback closure",
    );
  }
  dispatchHostCallbackCm = fn;
}

// Wall-27b two-tier dispatch: suspending variant. The loader wires
// this to a `WebAssembly.promising`-wrapped dispatch entry so a wasm
// frame reaching a Suspending-flagged host-call can yield. The sync
// variant above stays untouched — scalar canon ops
// (`[context-get-0]`, canon-resource trampolines) coerce their sync
// i32 returns correctly through the sync export.
let dispatchHostCallbackCmSuspending = null;
function registerDispatchHostCallbackSuspending(fn) {
  if (typeof fn !== "function") {
    throw new Error(
      "registerDispatchHostCallbackSuspending: expected the " +
        "WebAssembly.promising-wrapped dispatch-host-callback closure",
    );
  }
  dispatchHostCallbackCmSuspending = fn;
}

// Multi-driver isolation: getters for save/restore. Embedders hosting
// multiple `bootRuntimeGuest` instances on one page can snapshot these
// singletons before booting a second driver and restore them after, so
// subsequent `hostCreateHostFunc*` mints intended for the first driver
// capture the correct state. Callables minted during the second boot
// capture the second driver's state directly at mint time (see
// `createHostFuncCommon`).
function getDispatchHostCallback() {
  return dispatchHostCallbackCm;
}
function getDispatchHostCallbackSuspending() {
  return dispatchHostCallbackCmSuspending;
}
function getGuestState() {
  return {
    memory: guestMemory,
    realloc: guestRealloc,
    dispatchHostFunc: guestDispatchHostFunc,
  };
}

function invokeViaCmDispatch(callbackId, argsFrame, paramTags, resultTags) {
  return invokeViaCmDispatchInner(
    dispatchHostCallbackCm,
    callbackId,
    argsFrame,
    paramTags,
    resultTags,
  );
}

function invokeViaCmDispatchSuspending(callbackId, argsFrame, paramTags, resultTags) {
  // Fall back to the sync entry when the loader has not registered a
  // suspending variant (non-JSPI hosts, or embedders that ship a
  // single dispatch channel). Behaviour is equivalent because the
  // wasm frame doesn't yield in the first place.
  const fn = dispatchHostCallbackCmSuspending ?? dispatchHostCallbackCm;
  return invokeViaCmDispatchInner(fn, callbackId, argsFrame, paramTags, resultTags);
}

function invokeViaCmDispatchInner(fn, callbackId, argsFrame, paramTags, resultTags) {
  // The loader's Canonical-ABI wrapper surfaces the WIT `error`
  // record on `.payload` (best-effort). Normalise to a legible Error
  // carrying `code` + `message`.
  const wrapDispatchError = (e) => {
    const payload = e && e.payload ? e.payload : e;
    const code = payload && payload.code ? payload.code : "other";
    const msg = payload && payload.message ? payload.message : String(payload);
    return new Error(
      `host-create-host-func trampoline (CM dispatch): ${code}: ${msg}`,
    );
  };
  const decodeResult = (resultBytes) => {
    const bytes =
      resultBytes instanceof Uint8Array ? resultBytes : new Uint8Array(resultBytes);
    if (bytes.length === 0) return undefined;
    const results = decodeValueFrame(bytes);
    const jsResults = results.map((s, i) =>
      frameSlotToJsValue({ tag: resultTags[i] ?? s.tag, lo: s.lo }),
    );
    if (jsResults.length === 0) return undefined;
    if (jsResults.length === 1) return jsResults[0];
    return jsResults;
  };
  let resultBytes;
  try {
    resultBytes = fn(BigInt.asUintN(64, callbackId), argsFrame);
  } catch (e) {
    throw wrapDispatchError(e);
  }
  // JSPI-mode: the loader wraps the raw `dispatch-host-callback`
  // export in `WebAssembly.promising` and installs an async closure
  // that returns `Promise<Uint8Array>`. Propagate the Promise so the
  // whole trampoline chain — `funcRec.callable` → transport::host-call
  // (Suspending-wrapped in the loader) — participates in JSPI
  // suspension. Sync-mode consumers see the pre-JSPI concrete return.
  if (resultBytes && typeof resultBytes.then === "function") {
    return resultBytes.then(decodeResult, (e) => { throw wrapDispatchError(e); });
  }
  return decodeResult(resultBytes);
}

function invokeViaRawDispatch(callbackId, argsFrame, resultTags) {
  return invokeViaRawDispatchWith(
    guestDispatchHostFunc,
    guestRealloc,
    guestMemory,
    callbackId,
    argsFrame,
    resultTags,
  );
}

// Multi-driver isolation variant: takes an explicit dispatch/realloc/memory
// triple rather than reading the module-level singletons. Called from
// callables minted by `createHostFuncCommon` that captured their driver's
// values at mint time. See the multi-driver isolation comment in
// `createHostFuncCommon` for why capture-at-mint is required.
function invokeViaRawDispatchWith(
  dispatchHostFunc,
  realloc,
  memory,
  callbackId,
  argsFrame,
  resultTags,
) {
  if (!dispatchHostFunc || !realloc || !memory) {
    throw new Error(
      "host-create-host-func trampoline: no dispatch channel available — " +
        "neither the CM-native dispatch-host-callback (loader should call " +
        "registerDispatchHostCallback at attach time) nor the raw-extern " +
        "wasmcm_dispatch_host_func export (loader wires via setGuestMemory) " +
        "is bound",
    );
  }
  const argsLen = argsFrame.length;
  const argsPtr = argsLen === 0 ? 0 : realloc(0, 0, 8, argsLen);
  if (argsLen !== 0 && argsPtr === 0) {
    throw new Error("host-create-host-func trampoline: guest cabi_realloc failed");
  }
  if (argsLen !== 0) {
    new Uint8Array(memory.buffer).set(argsFrame, argsPtr);
  }
  // Contiguous scratch: [4 result_ptr | 4 result_len | 16 err].
  const scratchLen = 4 + 4 + 16;
  const scratchPtr = realloc(0, 0, 4, scratchLen);
  if (scratchPtr === 0) {
    throw new Error(
      "host-create-host-func trampoline: guest cabi_realloc failed for scratch slots",
    );
  }
  new Uint8Array(memory.buffer, scratchPtr, scratchLen).fill(0);
  const outResultPtrSlot = scratchPtr;
  const outResultLenSlot = scratchPtr + 4;
  const outErrPtr = scratchPtr + 8;
  if (DEBUG) console.error(`[JS invokeViaRawDispatch] cbId=${callbackId} argsLen=${argsLen}`);
  try {
    dispatchHostFunc(
      BigInt.asUintN(64, callbackId),
      argsPtr,
      argsLen,
      outResultPtrSlot,
      outResultLenSlot,
      outErrPtr,
    );
    if (DEBUG) console.error(`[JS invokeViaRawDispatch] cbId=${callbackId} dispatchHostFunc returned`);
  } catch (e) {
    if (DEBUG) console.error(`[JS invokeViaRawDispatch] cbId=${callbackId} dispatchHostFunc threw:`, e);
    throw new Error(
      `host-create-host-func trampoline: wasmcm_dispatch_host_func trap: ${e && e.message ? e.message : e}`,
    );
  }
  const guestDv = new DataView(memory.buffer);
  const errTag = guestDv.getUint32(outErrPtr, true);
  if (errTag !== 0) {
    const msgPtr = guestDv.getUint32(outErrPtr + 4, true);
    const msgLen = guestDv.getUint32(outErrPtr + 8, true);
    const trapSub = guestDv.getUint32(outErrPtr + 12, true);
    // Use module-level guestReadString when memory matches; otherwise
    // decode inline from the passed memory buffer.
    const msg = msgLen === 0
      ? ""
      : new TextDecoder("utf-8").decode(
          new Uint8Array(memory.buffer, msgPtr, msgLen),
        );
    throw new Error(
      `host-create-host-func trampoline: guest returned err tag=${errTag} trap=${trapSub} msg=${msg}`,
    );
  }
  const resPtr = guestDv.getUint32(outResultPtrSlot, true);
  const resLen = guestDv.getUint32(outResultLenSlot, true);
  if (resLen === 0) return undefined;
  const bytes = new Uint8Array(memory.buffer, resPtr, resLen).slice();
  const results = decodeValueFrame(bytes);
  const jsResults = results.map((s, i) =>
    frameSlotToJsValue({ tag: resultTags[i] ?? s.tag, lo: s.lo }),
  );
  if (jsResults.length === 0) return undefined;
  if (jsResults.length === 1) return jsResults[0];
  return jsResults;
}

function hostCreateHostFunc(callbackId, ty) {
  return createHostFuncCommon(callbackId, ty, /* suspending: */ false);
}

// -----------------------------------------------------------------
// nm3 (F2 landing) — JS-side callable registration.
//
// Companion to `hostCreateHostFunc` for the OPPOSITE direction: this
// mints a `FuncHandle` whose `callable` body is a *JS closure* that
// the Rust runtime can invoke via `HostEngine::call(func_handle, args)`.
// The dispatch path re-uses `hostCall` — same funcRec shape, same
// arg-frame codec — so no new extern surface is required on the
// wasm side beyond the pre-existing `host_call` primitive.
//
// Consumers (`driver.onImportedResourceDrop`, and any similar
// caller-driven "Rust runtime notifies JS" hook) call this to obtain
// a `funcHandle`, then hand that handle to the runtime-guest export
// that will store it as an observer (or equivalent) and later invoke
// it via `HostEngine::call`.
//
// `paramTags` / `resultTags` describe the callable's signature the
// same way `hostCreateHostFunc` decodes its `ty` buffer (as arrays of
// `HOST_VT_*` constants). Signature drift between the registered
// callable and the runtime-side caller is on the caller — the
// dispatch loop will coerce as best it can via the per-slot tag
// fallback in `hostCall`.
// -----------------------------------------------------------------

/**
 * Register a JS callback as a host-owned callable and return an opaque
 * `FuncHandle` the runtime-guest can pass to
 * `HostEngine::call(funcHandle, args)`. See the block comment above
 * for the seam and the observer surface it plugs into.
 *
 * @param {(...args: unknown[]) => unknown} callable
 * @param {number[]} [paramTags] `HOST_VT_*` per param (default: empty)
 * @param {number[]} [resultTags] `HOST_VT_*` per result (default: empty)
 * @returns {number} funcHandle
 */
function hostRegisterCallable(callable, paramTags = [], resultTags = []) {
  if (typeof callable !== "function") {
    throw err(HOST_ERR_INVALID, "hostRegisterCallable: callable must be a function");
  }
  const funcRec = {
    kind: "js-callable",
    callable,
    paramTags: paramTags.slice(),
    resultTags: resultTags.slice(),
    callbackId: 0n,
    suspending: false,
  };
  const handle = funcs.insert(funcRec);
  funcRecs.set(handle, funcRec);
  return handle;
}

/**
 * Release a callable previously registered with
 * {@link hostRegisterCallable}. Returns `true` iff the handle was
 * live prior to this call.
 *
 * @param {number} funcHandle
 * @returns {boolean}
 */
function hostUnregisterCallable(funcHandle) {
  const rec = funcs.get(funcHandle);
  if (!rec) return false;
  funcs.release(funcHandle);
  funcRecs.delete(funcHandle);
  return true;
}

// Wall-27b two-tier dispatch: suspending sibling of
// `hostCreateHostFunc`. The synthesised `callable` routes through the
// promising-wrapped dispatch entry so a wasm caller reaching the
// callback body can yield across a Suspending-flagged inner host-call
// (transport::host-call, future.read, stream.read). Sync canon ops
// (`[context-get-0]`, canon-resource trampolines) stay on
// `hostCreateHostFunc` so their scalar returns coerce to i32
// correctly (see loader's §15.9 note).
function hostCreateHostFuncSuspending(callbackId, ty) {
  return createHostFuncCommon(callbackId, ty, /* suspending: */ true);
}

function createHostFuncCommon(callbackId, ty, suspending) {
  const { paramTags, resultTags } = decodeFuncType(ty);
  // Multi-driver isolation: capture the CURRENT dispatch fns + raw-dispatch
  // state at mint time so a subsequent `bootRuntimeGuest` on the same
  // page (which overwrites these module-level singletons via
  // `registerDispatchHostCallback*` / `setGuestMemory`) does not reroute
  // callables minted for a prior driver into the new driver's export
  // surface. The new driver's callbacks were never registered in the
  // prior driver's `host_func_registry` — the mis-routing surfaces as
  // `"dispatch-host-callback: unknown callback id N"`.
  //
  // This lets girder (or any embedder) host multiple runtime-guest
  // instances on one page and have each instance's actor callbacks
  // route back to its own dispatch chain.
  const mintedCmDispatch = dispatchHostCallbackCm;
  const mintedCmDispatchSuspending = dispatchHostCallbackCmSuspending;
  const mintedRawDispatch = guestDispatchHostFunc;
  const mintedRawRealloc = guestRealloc;
  const mintedRawMemory = guestMemory;
  const callable = (...args) => {
    // Encode args frame — shape matches the guest-side decoder in
    // `crates/wasmcm-runtime-guest/src/exports.rs::decode_value_frame`
    // (raw wire) and `wit_bindings.rs::Guest::dispatch_host_callback`
    // (CM wire — same 24-byte-stride layout).
    const slots = args.map((v, i) =>
      jsValueToFrameSlot(v, paramTags[i] ?? HOST_VT_I32),
    );
    const argsFrame = encodeValueFrame(slots);
    // JSPI note: the suspending variant's dispatch call returns a
    // `Promise<...>` because the underlying CM dispatch-host-callback
    // export is wrapped in `WebAssembly.promising`. Propagating that
    // Promise here (rather than eagerly awaiting) lets the outer
    // `t.hostCall` await it and the transport::host-call binding
    // (Suspending-wrapped in the loader) suspend the guest wasm frame
    // until the async chain settles. Sync-mode consumers get a
    // concrete result — identical to the pre-JSPI behaviour.
    if (mintedCmDispatch !== null || mintedCmDispatchSuspending !== null) {
      const fn = suspending
        ? (mintedCmDispatchSuspending ?? mintedCmDispatch)
        : mintedCmDispatch;
      return invokeViaCmDispatchInner(fn, callbackId, argsFrame, paramTags, resultTags);
    }
    return invokeViaRawDispatchWith(
      mintedRawDispatch,
      mintedRawRealloc,
      mintedRawMemory,
      callbackId,
      argsFrame,
      resultTags,
    );
  };
  const funcRec = {
    kind: "callback",
    callable,
    paramTags,
    resultTags,
    callbackId,
    suspending,
  };
  const handle = funcs.insert(funcRec);
  funcRecs.set(handle, funcRec);
  return handle;
}

// -----------------------------------------------------------------
// Memory ops.
// -----------------------------------------------------------------

/**
 * Encode a WebAssembly.Memory descriptor per the wire:
 *   u64 min | u64 max | u8 has_max | u8 shared | u8 is64 | 5 pad
 * (24 bytes).
 */
function hostMemoryTypeOf(memoryHandle) {
  const rec = memories.get(memoryHandle);
  if (!rec) return new Uint8Array();
  const buf = new Uint8Array(24);
  const dv = new DataView(buf.buffer);
  // Node's WebAssembly.Memory doesn't expose declared min/max via any
  // API; the runtime .buffer.byteLength gives current size. For
  // guest-supplied memories we can only report the current page count
  // as `min`. `shared` is inferred from `SharedArrayBuffer`.
  const pages = BigInt(rec.memory.buffer.byteLength / 65536);
  dv.setBigUint64(0, pages, true);
  dv.setBigUint64(8, 0n, true); // max unknown
  buf[16] = 0; // has_max
  buf[17] = typeof SharedArrayBuffer !== "undefined" &&
    rec.memory.buffer instanceof SharedArrayBuffer
    ? 1
    : 0;
  buf[18] = 0; // is64 — Node doesn't yet distinguish memory64 on the base API
  return buf;
}

function hostMemorySizePages(memoryHandle) {
  const rec = memories.get(memoryHandle);
  if (!rec) return 0n;
  return BigInt(rec.memory.buffer.byteLength / 65536);
}

function hostMemoryGrow(memoryHandle, deltaPages) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-grow: invalid handle");
  try {
    const prev = rec.memory.grow(Number(deltaPages));
    return BigInt(prev);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_IO, `host-memory-grow: ${msg}`);
  }
}

function hostMemoryRead(memoryHandle, offset, length) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-read: invalid handle");
  const off = Number(offset);
  const len = Number(length);
  const buf = new Uint8Array(rec.memory.buffer);
  if (off < 0 || off + len > buf.length) {
    throw err(HOST_ERR_INVALID, `host-memory-read: out of bounds off=${off} len=${len}`);
  }
  return buf.slice(off, off + len);
}

function hostMemoryWrite(memoryHandle, offset, src) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-write: invalid handle");
  const off = Number(offset);
  const bytes = src instanceof Uint8Array ? src : new Uint8Array(src);
  const buf = new Uint8Array(rec.memory.buffer);
  if (off < 0 || off + bytes.length > buf.length) {
    throw err(HOST_ERR_INVALID, `host-memory-write: out of bounds off=${off} len=${bytes.length}`);
  }
  buf.set(bytes, off);
}

function memRead(memoryHandle, offset, size) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-read-*: invalid handle");
  const off = Number(offset);
  const buf = rec.memory.buffer;
  if (off < 0 || off + size > buf.byteLength) {
    throw err(HOST_ERR_INVALID, `host-memory-read-*: out of bounds off=${off}`);
  }
  return new DataView(buf, off, size);
}
function memWrite(memoryHandle, offset, size) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-write-*: invalid handle");
  const off = Number(offset);
  const buf = rec.memory.buffer;
  if (off < 0 || off + size > buf.byteLength) {
    throw err(HOST_ERR_INVALID, `host-memory-write-*: out of bounds off=${off}`);
  }
  return new DataView(buf, off, size);
}

function hostMemoryReadU8(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 1).getUint8(0);
}
function hostMemoryReadU16(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 2).getUint16(0, true);
}
function hostMemoryReadU32(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 4).getUint32(0, true);
}
function hostMemoryReadU64(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 8).getBigUint64(0, true);
}
function hostMemoryReadF32(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 4).getFloat32(0, true);
}
function hostMemoryReadF64(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 8).getFloat64(0, true);
}
function hostMemoryWriteU8(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 1).setUint8(0, v & 0xff);
}
function hostMemoryWriteU16(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 2).setUint16(0, v & 0xffff, true);
}
function hostMemoryWriteU32(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 4).setUint32(0, v >>> 0, true);
}
function hostMemoryWriteU64(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 8).setBigUint64(0, BigInt.asUintN(64, v), true);
}
function hostMemoryWriteF32(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 4).setFloat32(0, v, true);
}
function hostMemoryWriteF64(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 8).setFloat64(0, v, true);
}

// -----------------------------------------------------------------
// Tables.
//
// Wire for type-of:
//   u8 element | u8 has_max | 2 pad | u32 min | u32 max
// (12 bytes).
// -----------------------------------------------------------------

function hostTableTypeOf(tableHandle) {
  const rec = tables.get(tableHandle);
  if (!rec) return new Uint8Array();
  const buf = new Uint8Array(12);
  const dv = new DataView(buf.buffer);
  // Node exposes only .length and .grow — no element-type or max.
  buf[0] = HOST_VT_FUNCREF; // best-effort default
  buf[1] = 0; // has_max
  dv.setUint32(4, rec.table.length >>> 0, true);
  dv.setUint32(8, 0, true);
  return buf;
}

function hostTableSize(tableHandle) {
  const rec = tables.get(tableHandle);
  if (!rec) return 0;
  return rec.table.length >>> 0;
}

function hostTableGrow(tableHandle, delta, initTag, _lo, _hi) {
  const rec = tables.get(tableHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-table-grow: invalid handle");
  try {
    const prev = rec.table.grow(delta >>> 0, null);
    return prev >>> 0;
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_IO, `host-table-grow: ${msg}`);
  }
}

function hostTableGet(tableHandle, index) {
  const rec = tables.get(tableHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-table-get: invalid handle");
  try {
    const el = rec.table.get(index >>> 0);
    // Encode as a single value-frame entry: (funcref, host handle 0 if unknown).
    const slot = { tag: HOST_VT_FUNCREF, lo: el ? 0n : 0n };
    return encodeValueFrame([slot]);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_INVALID, `host-table-get: ${msg}`);
  }
}

function hostTableSet(tableHandle, index, valTag, valLo, _valHi) {
  const rec = tables.get(tableHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-table-set: invalid handle");
  if (valTag !== HOST_VT_FUNCREF && valTag !== HOST_VT_EXTERNREF) {
    // Only ref values are meaningful for a table.set on Node's API.
    throw err(HOST_ERR_UNSUPPORTED, "host-table-set: value tag not supported");
  }
  const rec2 = funcs.get(valLo);
  const cell = rec2 ? rec2.callable : null;
  try {
    rec.table.set(index >>> 0, cell);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_INVALID, `host-table-set: ${msg}`);
  }
}

// -----------------------------------------------------------------
// Globals.
// -----------------------------------------------------------------

function hostGlobalTypeOf(globalHandle) {
  const rec = globals.get(globalHandle);
  if (!rec) return 0n;
  // Encode `(mutable << 8) | valtype_tag` in the low bytes.
  // Node's WebAssembly.Global does not expose declared type; introspect
  // via the `.value` typeof.
  const v = rec.global.value;
  let tag = HOST_VT_I32;
  if (typeof v === "bigint") tag = HOST_VT_I64;
  else if (typeof v === "number" && !Number.isInteger(v)) tag = HOST_VT_F64;
  // Mutability unavailable → 0.
  return BigInt(tag);
}

function hostGlobalGet(globalHandle) {
  const rec = globals.get(globalHandle);
  if (!rec) return new Uint8Array();
  const v = rec.global.value;
  let tag = HOST_VT_I32;
  if (typeof v === "bigint") tag = HOST_VT_I64;
  else if (typeof v === "number" && !Number.isInteger(v)) tag = HOST_VT_F64;
  return encodeValueFrame([jsValueToFrameSlot(v, tag)]);
}

function hostGlobalSet(globalHandle, valTag, valLo, _hi) {
  const rec = globals.get(globalHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-global-set: invalid handle");
  try {
    rec.global.value = frameSlotToJsValue({ tag: valTag, lo: valLo });
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_INVALID, `host-global-set: ${msg}`);
  }
}

// -----------------------------------------------------------------
// Resource release.
// -----------------------------------------------------------------

function hostReleaseModule(h) {
  if (!modules.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-module: invalid handle");
  }
}
function hostReleaseInstance(h) {
  if (!instances.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-instance: invalid handle");
  }
}
function hostReleaseFunc(h) {
  funcRecs.delete(h);
  if (!funcs.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-func: invalid handle");
  }
}
function hostReleaseMemory(h) {
  if (!memories.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-memory: invalid handle");
  }
}
function hostReleaseTable(h) {
  if (!tables.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-table: invalid handle");
  }
}
function hostReleaseGlobal(h) {
  if (!globals.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-global: invalid handle");
  }
}

// -----------------------------------------------------------------
// Module introspection.
// -----------------------------------------------------------------

function hostModuleImportsCount(moduleHandle) {
  const rec = modules.get(moduleHandle);
  if (!rec) return 0;
  return rec.imports.length >>> 0;
}

function hostModuleExportsCount(moduleHandle) {
  const rec = modules.get(moduleHandle);
  if (!rec) return 0;
  return rec.exports.length >>> 0;
}

function encodeDescriptor(mod, name, kindTag) {
  const modBytes = new TextEncoder().encode(mod);
  const nameBytes = new TextEncoder().encode(name);
  const total = 16 + modBytes.length + nameBytes.length;
  const buf = new Uint8Array(total);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, modBytes.length, true);
  dv.setUint32(4, nameBytes.length, true);
  dv.setUint32(8, kindTag, true);
  dv.setUint32(12, 0, true);
  buf.set(modBytes, 16);
  buf.set(nameBytes, 16 + modBytes.length);
  return buf;
}

const KIND_TAG = { function: 0, memory: 1, table: 2, global: 3, tag: 4 };

function hostModuleImportAt(moduleHandle, index) {
  const rec = modules.get(moduleHandle);
  if (!rec) return new Uint8Array();
  const imp = rec.imports[index];
  if (!imp) return new Uint8Array();
  return encodeDescriptor(imp.module, imp.name, KIND_TAG[imp.kind] ?? 0);
}

function hostModuleExportAt(moduleHandle, index) {
  const rec = modules.get(moduleHandle);
  if (!rec) return new Uint8Array();
  const exp = rec.exports[index];
  if (!exp) return new Uint8Array();
  // Exports have no `module` field; leave empty.
  return encodeDescriptor("", exp.name, KIND_TAG[exp.kind] ?? 0);
}

// Return-object for `_createImpl` — the per-driver transport surface.
// Every module-level export re-exposes this via the default instance
// below.
return {
  getDispatchHostCallback,
  getDispatchHostCallbackSuspending,
  getGuestState,
  hostCall,
  hostCompile,
  hostCompileAsync,
  hostCreateHostFunc,
  hostCreateHostFuncSuspending,
  hostEngineCapabilities,
  hostFuncTypeOf,
  hostFuncTypeSize,
  hostGlobalGet,
  hostGlobalSet,
  hostGlobalTypeOf,
  hostInstanceExportFunc,
  hostInstanceExportGlobal,
  hostInstanceExportMemory,
  hostInstanceExportTable,
  hostInstantiate,
  hostInstantiateWithImports,
  hostInstantiateWithImportsAsync,
  hostMemoryGrow,
  hostMemoryRead,
  hostMemoryReadF32,
  hostMemoryReadF64,
  hostMemoryReadU16,
  hostMemoryReadU32,
  hostMemoryReadU64,
  hostMemoryReadU8,
  hostMemorySizePages,
  hostMemoryTypeOf,
  hostMemoryWrite,
  hostMemoryWriteF32,
  hostMemoryWriteF64,
  hostMemoryWriteU16,
  hostMemoryWriteU32,
  hostMemoryWriteU64,
  hostMemoryWriteU8,
  hostModuleExportAt,
  hostModuleExportsCount,
  hostModuleImportAt,
  hostModuleImportsCount,
  hostRegisterCallable,
  hostRegisterPrecompiledModule,
  hostReleaseFunc,
  hostReleaseGlobal,
  hostReleaseInstance,
  hostReleaseMemory,
  hostReleaseModule,
  hostReleaseTable,
  hostTableGet,
  hostTableGrow,
  hostTableSet,
  hostTableSize,
  hostTableTypeOf,
  hostUnregisterCallable,
  registerDispatchHostCallback,
  registerDispatchHostCallbackSuspending,
  setGuestMemory,
  setInstantiateCore,
  setInstrumentCore,
  setJspiMode,
};
} // end _createImpl

// -----------------------------------------------------------------
// Default singleton — backwards-compat for consumers that import the
// module-level exports directly. New embedders that want per-driver
// isolation should call `createTransport()` per boot.
// -----------------------------------------------------------------
const _default = _createImpl();

/**
 * Create a fresh, isolated transport instance. Each returned object
 * owns its own handle tables, guest-memory triple, dispatch-callback
 * singletons, and jspi/instrument/instantiate flags — no state is
 * shared with other instances.
 *
 * The wasmos-browser loader calls this per `bootRuntimeGuest` so each
 * boot's runtime-guest hosts its callbacks on a private transport;
 * subsequent boots don't clobber earlier drivers' registrations. See
 * `girder/memory/loop-recv-reply-shadow-stack.md` for the concrete
 * embedder use case.
 */
export function createTransport() {
  return _createImpl();
}

// Delegating exports — every function below routes through the default
// singleton, so existing callers of the module-level API see no
// behavioural change.
export const getDispatchHostCallback = _default.getDispatchHostCallback;
export const getDispatchHostCallbackSuspending = _default.getDispatchHostCallbackSuspending;
export const getGuestState = _default.getGuestState;
export const hostCall = _default.hostCall;
export const hostCompile = _default.hostCompile;
export const hostCompileAsync = _default.hostCompileAsync;
export const hostCreateHostFunc = _default.hostCreateHostFunc;
export const hostCreateHostFuncSuspending = _default.hostCreateHostFuncSuspending;
export const hostEngineCapabilities = _default.hostEngineCapabilities;
export const hostFuncTypeOf = _default.hostFuncTypeOf;
export const hostFuncTypeSize = _default.hostFuncTypeSize;
export const hostGlobalGet = _default.hostGlobalGet;
export const hostGlobalSet = _default.hostGlobalSet;
export const hostGlobalTypeOf = _default.hostGlobalTypeOf;
export const hostInstanceExportFunc = _default.hostInstanceExportFunc;
export const hostInstanceExportGlobal = _default.hostInstanceExportGlobal;
export const hostInstanceExportMemory = _default.hostInstanceExportMemory;
export const hostInstanceExportTable = _default.hostInstanceExportTable;
export const hostInstantiate = _default.hostInstantiate;
export const hostInstantiateWithImports = _default.hostInstantiateWithImports;
export const hostInstantiateWithImportsAsync = _default.hostInstantiateWithImportsAsync;
export const hostMemoryGrow = _default.hostMemoryGrow;
export const hostMemoryRead = _default.hostMemoryRead;
export const hostMemoryReadF32 = _default.hostMemoryReadF32;
export const hostMemoryReadF64 = _default.hostMemoryReadF64;
export const hostMemoryReadU16 = _default.hostMemoryReadU16;
export const hostMemoryReadU32 = _default.hostMemoryReadU32;
export const hostMemoryReadU64 = _default.hostMemoryReadU64;
export const hostMemoryReadU8 = _default.hostMemoryReadU8;
export const hostMemorySizePages = _default.hostMemorySizePages;
export const hostMemoryTypeOf = _default.hostMemoryTypeOf;
export const hostMemoryWrite = _default.hostMemoryWrite;
export const hostMemoryWriteF32 = _default.hostMemoryWriteF32;
export const hostMemoryWriteF64 = _default.hostMemoryWriteF64;
export const hostMemoryWriteU16 = _default.hostMemoryWriteU16;
export const hostMemoryWriteU32 = _default.hostMemoryWriteU32;
export const hostMemoryWriteU64 = _default.hostMemoryWriteU64;
export const hostMemoryWriteU8 = _default.hostMemoryWriteU8;
export const hostModuleExportAt = _default.hostModuleExportAt;
export const hostModuleExportsCount = _default.hostModuleExportsCount;
export const hostModuleImportAt = _default.hostModuleImportAt;
export const hostModuleImportsCount = _default.hostModuleImportsCount;
export const hostRegisterCallable = _default.hostRegisterCallable;
export const hostRegisterPrecompiledModule = _default.hostRegisterPrecompiledModule;
export const hostReleaseFunc = _default.hostReleaseFunc;
export const hostReleaseGlobal = _default.hostReleaseGlobal;
export const hostReleaseInstance = _default.hostReleaseInstance;
export const hostReleaseMemory = _default.hostReleaseMemory;
export const hostReleaseModule = _default.hostReleaseModule;
export const hostReleaseTable = _default.hostReleaseTable;
export const hostTableGet = _default.hostTableGet;
export const hostTableGrow = _default.hostTableGrow;
export const hostTableSet = _default.hostTableSet;
export const hostTableSize = _default.hostTableSize;
export const hostTableTypeOf = _default.hostTableTypeOf;
export const hostUnregisterCallable = _default.hostUnregisterCallable;
export const registerDispatchHostCallback = _default.registerDispatchHostCallback;
export const registerDispatchHostCallbackSuspending = _default.registerDispatchHostCallbackSuspending;
export const setGuestMemory = _default.setGuestMemory;
export const setInstantiateCore = _default.setInstantiateCore;
export const setInstrumentCore = _default.setInstrumentCore;
export const setJspiMode = _default.setJspiMode;

// Kept for legacy import shape compatibility (some callers may check).
export const NODE_TRANSPORT_NOT_IMPLEMENTED_TAG = "NODE_TRANSPORT_NOT_IMPLEMENTED";
