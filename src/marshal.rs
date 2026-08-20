//! Canonical-ABI runtime helpers, inlined into every generated `.mjs`.
//!
//! Kept as one string constant so the emitted output is self-contained —
//! no companion npm package to install. When wit-js-bindgen grows a
//! runtime crate, this string moves out; the surface stays the same.

pub const JS_RUNTIME: &str = r#"const _te = new TextEncoder();
const _td = new TextDecoder("utf-8", { fatal: true });

function _dv(mem) { return new DataView(mem.buffer); }
function _u8(mem)  { return new Uint8Array(mem.buffer); }

function _readU8(m, p)  { return _dv(m).getUint8(p); }
function _readS8(m, p)  { return _dv(m).getInt8(p); }
function _readU16(m, p) { return _dv(m).getUint16(p, true); }
function _readS16(m, p) { return _dv(m).getInt16(p, true); }
function _readU32(m, p) { return _dv(m).getUint32(p, true); }
function _readS32(m, p) { return _dv(m).getInt32(p, true); }
function _readU64(m, p) { return _dv(m).getBigUint64(p, true); }
function _readS64(m, p) { return _dv(m).getBigInt64(p, true); }
function _readF32(m, p) { return _dv(m).getFloat32(p, true); }
function _readF64(m, p) { return _dv(m).getFloat64(p, true); }
function _writeU8(m, p, v)  { _dv(m).setUint8(p, v); }
function _writeS8(m, p, v)  { _dv(m).setInt8(p, v); }
function _writeU16(m, p, v) { _dv(m).setUint16(p, v, true); }
function _writeS16(m, p, v) { _dv(m).setInt16(p, v, true); }
function _writeU32(m, p, v) { _dv(m).setUint32(p, v, true); }
function _writeS32(m, p, v) { _dv(m).setInt32(p, v, true); }
function _writeU64(m, p, v) { _dv(m).setBigUint64(p, BigInt(v), true); }
function _writeS64(m, p, v) { _dv(m).setBigInt64(p, BigInt(v), true); }
function _writeF32(m, p, v) { _dv(m).setFloat32(p, v, true); }
function _writeF64(m, p, v) { _dv(m).setFloat64(p, v, true); }

function _readChar(m, p) { return String.fromCodePoint(_readU32(m, p)); }
function _writeChar(m, p, c) { _writeU32(m, p, c.codePointAt(0)); }

function _readString(m, p, len) {
    return _td.decode(new Uint8Array(m.buffer, p, len));
}
function _writeString(m, realloc, s) {
    const bytes = _te.encode(s);
    if (bytes.length === 0) return [0, 0];
    const ptr = realloc(0, 0, 1, bytes.length);
    _u8(m).set(bytes, ptr);
    return [ptr, bytes.length];
}

function _readList(m, p, len, size, align, readElem) {
    const out = new Array(len);
    for (let i = 0; i < len; i++) {
        out[i] = readElem(m, p + i * size);
    }
    return out;
}
function _writeList(m, realloc, items, size, align, writeElem) {
    const len = items.length;
    if (len === 0) return [0, 0];
    const ptr = realloc(0, 0, align, len * size);
    for (let i = 0; i < len; i++) {
        writeElem(m, realloc, ptr + i * size, items[i]);
    }
    return [ptr, len];
}

function _flagsToObj(names, bits) {
    const out = {};
    for (let i = 0; i < names.length; i++) {
        out[names[i]] = (bits & (1 << i)) !== 0;
    }
    return out;
}
function _flagsFromObj(names, obj) {
    let bits = 0;
    for (let i = 0; i < names.length; i++) {
        if (obj[names[i]]) bits |= (1 << i);
    }
    return bits;
}

function _resolveModule(module) {
    if (module instanceof WebAssembly.Module) return module;
    if (module && typeof module.then === "function") return module;
    throw new Error("instantiate: first arg must be a WebAssembly.Module or a Promise<Module>");
}

function _makeHandleTable() {
    const slots = [null];
    const free = [];
    return {
        insert(v) {
            if (free.length > 0) { const i = free.pop(); slots[i] = v; return i; }
            slots.push(v);
            return slots.length - 1;
        },
        get(i) {
            const v = slots[i];
            if (v === null || v === undefined) throw new Error("handle " + i + " not found");
            return v;
        },
        remove(i) {
            const v = slots[i];
            if (v === null || v === undefined) throw new Error("handle " + i + " not found");
            slots[i] = null;
            free.push(i);
            return v;
        },
    };
}

function _dropHandle(inst) {
    if (!inst) return;
    if (typeof inst[Symbol.dispose] === "function") inst[Symbol.dispose]();
    else if (typeof inst.drop === "function") inst.drop();
}

const _futureTable = _makeHandleTable();
const _streamTable = _makeHandleTable();
const _errCtxTable = _makeHandleTable();

class ErrorContext extends Error {
    constructor(message) { super(message ?? ""); this.name = "ErrorContext"; }
    debugMessage() { return this.message; }
}

function _liftErrorContext(handle) {
    if (handle === 0) return new ErrorContext("");
    try { return _errCtxTable.get(handle); }
    catch { return new ErrorContext("errctx#" + handle); }
}
function _lowerErrorContext(err) {
    if (err == null) return 0;
    const e = err instanceof ErrorContext ? err : new ErrorContext(String(err?.message ?? err));
    return _errCtxTable.insert(e);
}

function _liftFuture(handle) {
    if (handle === 0) return Promise.resolve(undefined);
    try { return _futureTable.get(handle); }
    catch { return Promise.reject(new Error("future#" + handle + " not registered")); }
}
function _lowerFuture(p) {
    const promise = (p && typeof p.then === "function") ? p : Promise.resolve(p);
    return _futureTable.insert(promise);
}

function _liftStream(handle) {
    if (handle === 0) return (async function* () {})();
    try { return _streamTable.get(handle); }
    catch { return (async function* () { throw new Error("stream#" + handle + " not registered"); })(); }
}
function _lowerStream(iter) {
    const it = iter && typeof iter[Symbol.asyncIterator] === "function"
        ? iter
        : (async function* () { for (const v of (iter ?? [])) yield v; })();
    return _streamTable.insert(it);
}

// Option E Phase 2d — packed resource-table primitive.
//
// Runs parallel to _makeHandleTable (single-module lane, no own/borrow).
// Used only by the per-component transpile emitter (Phase 2c+ will wire).
//
// Semantic contract this primitive fulfills, per canonical ABI:
//   - own vs borrow distinction: owned handles must be dropped by the
//     scope that created them; borrowed handles must not. Wrong flag
//     is silent use-after-free — the primitive stores the flag; caller
//     must consult it before dropping.
//   - scope-index registration: every table registers itself in
//     HANDLE_TABLES[scopeIndex] so cross-scope machinery (Phase 2c
//     cross-module wiring) can resolve tables by scope index.
//   - JS-side identity preservation: a rep passed to guest and
//     returned yields the same JS wrapper via captureTable (rep <->
//     wrapper bidirectional lookup).
//
// T_FLAG is exposed as a module-scope constant so future emitter
// wiring that stores/loads packed rep-with-flag values through wasm
// memory can share the bit convention with the runtime primitive.
const T_FLAG = 1 << 30;

const HANDLE_TABLES = [];

function _makeResourceTable(scopeIndex) {
    if (typeof scopeIndex !== "number" || scopeIndex < 0 || (scopeIndex | 0) !== scopeIndex) {
        throw new Error("_makeResourceTable: scopeIndex must be a non-negative integer");
    }
    const t = {
        scopeIndex,
        slots: [null], // slot 0 reserved (handle 0 is invalid)
        free: [],
        repToWrapper: new Map(),
        wrapperToRep: new Map(),
    };
    HANDLE_TABLES[scopeIndex] = t;
    return t;
}

function _rscTableCreate(t, rep, owned) {
    const entry = { rep, owned: !!owned };
    if (t.free.length > 0) {
        const h = t.free.pop();
        t.slots[h] = entry;
        return h;
    }
    t.slots.push(entry);
    return t.slots.length - 1;
}

function _rscTableCreateOwn(t, rep)    { return _rscTableCreate(t, rep, true); }
function _rscTableCreateBorrow(t, rep) { return _rscTableCreate(t, rep, false); }

function _rscTableGet(t, handle) {
    if (handle === 0) throw new Error("resource handle 0 is reserved");
    const e = t.slots[handle];
    if (e == null) {
        throw new Error("resource handle " + handle + " not present in scope " + t.scopeIndex + " (freed or out-of-range)");
    }
    return e;
}

function _rscTableRemove(t, handle) {
    if (handle === 0) throw new Error("resource handle 0 is reserved");
    const e = t.slots[handle];
    if (e == null) {
        throw new Error("resource handle " + handle + " not present in scope " + t.scopeIndex + " (freed or out-of-range)");
    }
    t.slots[handle] = null;
    t.free.push(handle);
    return e;
}

function _rscCaptureSet(t, rep, wrapper) {
    t.repToWrapper.set(rep, wrapper);
    t.wrapperToRep.set(wrapper, rep);
    return wrapper;
}
function _rscCaptureGetWrapper(t, rep)    { return t.repToWrapper.get(rep); }
function _rscCaptureGetRep(t, wrapper)    { return t.wrapperToRep.get(wrapper); }
function _rscCaptureDelete(t, rep) {
    const w = t.repToWrapper.get(rep);
    if (w !== undefined) {
        t.repToWrapper.delete(rep);
        t.wrapperToRep.delete(w);
    }
}

// Option E Phase 2h — cross-scope memory translation helpers.
//
// A cross-scope call between two composed sub-components carries
// canonical-ABI pointers in the CALLER's memory. The callee, running
// against its own linear memory, cannot dereference those pointers
// directly — silent corruption on strings, lists, records, and handles.
// The per-boundary trampolines the emitter generates for non-scalar
// signatures use these helpers to copy bytes across memories using each
// side's own realloc, and to translate resource handles between
// scope-indexed handle tables.
//
// _copyBytes: memcpy across two WebAssembly.Memory buffers. Both sides
// hold their own Uint8Array views over the shared buffer, so a slice
// from source pasted into destination is the correct semantic move.
function _copyBytes(srcMem, srcOff, dstMem, dstOff, len) {
    if (len === 0) return;
    const s = new Uint8Array(srcMem.buffer, srcOff, len);
    new Uint8Array(dstMem.buffer, dstOff, len).set(s);
}

// _translateHandle: given a handle in the source scope's table, look up
// its rep and mint a fresh handle in the destination scope's table. The
// own/borrow flag propagates — an owned handle stays owned on the other
// side (the caller relinquished ownership), a borrow stays a borrow.
// Returns the destination-scope handle.
//
// P2h.2 correctness gate. Getting own/borrow wrong = use-after-free.
//
// Phase 2ℓ.5 fallback: the sig-typed boundary extractor doesn't yet
// carry accurate `resource_scope_idx` values for handles inside
// wac-plug composed nested boundaries (Handle{resource_scope_idx: 0}
// is a placeholder that only matches when scope 0's table happens
// to hold the referenced resource). Under wac-plug the exporter's
// inline resource table is shared with importers via the type-alias
// linking discipline, so the "correct" behavior when we cannot find
// the handle in the caller-provided scope is to search every
// HANDLE_TABLES entry and return the handle from whichever table
// actually holds it. If the search finds the entry in one table AND
// the destination scope specifies the same table, the returned
// handle is the original (no re-mint needed). If the destination
// specifies a DIFFERENT table, we still copy into it — preserving
// the original translate semantics for genuinely cross-table cases.
function _translateHandle(srcScopeIndex, dstScopeIndex, handle, borrowOverride) {
    let srcTable = HANDLE_TABLES[srcScopeIndex];
    const dstTable = HANDLE_TABLES[dstScopeIndex];
    if (!dstTable) throw new Error("_translateHandle: no destination handle table for scope " + dstScopeIndex);
    let entry = null;
    if (srcTable) {
        const found = srcTable.slots[handle];
        if (found != null && handle !== 0) {
            entry = found;
        }
    }
    if (entry === null) {
        // Fallback: scan all HANDLE_TABLES for a live entry at this
        // handle number. Under wac-plug's shared-table discipline the
        // right table is whichever scope originally created the entry.
        for (let i = 0; i < HANDLE_TABLES.length; i++) {
            const t = HANDLE_TABLES[i];
            if (!t) continue;
            const slot = t.slots[handle];
            if (slot != null && handle !== 0) {
                entry = slot;
                srcTable = t;
                break;
            }
        }
    }
    if (entry === null) {
        throw new Error("resource handle " + handle + " not present in scope " + srcScopeIndex + " (freed or out-of-range)");
    }
    // The borrowOverride parameter lets the WIT-declared borrow/own
    // discipline dictate the resulting flag regardless of the src
    // entry's flag — a borrow<T> arg is always borrowed on both sides
    // even if the caller happened to own the source-scope handle.
    const owned = (typeof borrowOverride === "boolean") ? !borrowOverride : !!entry.owned;
    // Same table on both sides: the handle already refers to the
    // desired entry — no re-mint needed. This preserves handle
    // identity across the wac-plug boundary and avoids leaking
    // per-call handle-table entries in shared-table setups.
    if (srcTable === dstTable) {
        return handle;
    }
    return _rscTableCreate(dstTable, entry.rep, owned);
}

// Option E Phase 2ℓ.12 — rep-as-handle importer method dispatch (V7).
//
// wit-bindgen 0.36+ emits exporter core modules that use *rep-as-handle*
// for their exported resources: the module imports `[resource-new]X` and
// `[resource-drop]X` from the component runtime but does NOT import
// `[resource-rep]X` — the compiler dead-code-eliminated the lookup because
// its method implementations dereference the incoming handle *directly* as
// the `*mut _XRep<T>` pointer (see wit-bindgen-rust v0.36.0
// `src/interface.rs:207-248`). Under this convention the "handle" that
// crosses the wasm ABI boundary IS the rep pointer.
//
// wit-js-bindgen's own runtime wires `[resource-new]X = (rep) =>
// _rscTableCreateOwn(tbl, rep)` — that returns a JS-side slot index (a
// small integer). The exporter (built with wit-bindgen 0.36+) then treats
// that slot index as a pointer, reads unmapped low memory, and observes
// zero-fill — the on-shelf reason its methods silently returned "Closed"
// / "Stdin"-shaped garbage in Phase 2ℓ.11.
//
// `_lookupRep(handle)` reverses the slot-allocation step: given a JS-side
// slot index, it finds the resource-table entry that owns it and returns
// the raw rep pointer. The cross-scope method trampoline emitter uses this
// at boundaries that target a rep-as-handle exporter, replacing the
// `_translateHandle(...)` call it would otherwise emit — because the
// exporter never asked for a re-minted destination-scope handle; it needs
// the rep.
//
// The scan matches _translateHandle's fallback scan discipline: under
// wac-plug's shared-table linking the caller may not know which specific
// HANDLE_TABLES entry the handle lives in. Scanning is O(#scopes) which
// is small (adopt-lane composed components have <10 tables). A miss
// throws — silent-corruption discipline; a rep pointer of 0 would let the
// exporter dereference null.
function _lookupRep(handle) {
    if (handle === 0) throw new Error("_lookupRep: resource handle 0 is reserved");
    for (let i = 0; i < HANDLE_TABLES.length; i++) {
        const t = HANDLE_TABLES[i];
        if (!t) continue;
        const e = t.slots[handle];
        if (e != null) return e.rep;
    }
    throw new Error("_lookupRep: resource handle " + handle + " not found in any live table");
}
"#;

/// Suspension backend registry — inlined into the emitted `.mjs` only
/// when `--async-imports` is non-empty (guarded at emit time in
/// `src/emit/js.rs::emit_with_options` and
/// `src/emit/transpile.rs::emit_with_options`).
///
/// Provides the `_suspend` / `_invoke` primitives that
/// `suspending_wrap` and `emit_deferred_starts` reference. Ships the
/// JSPI backend registered when `WebAssembly.Suspending` +
/// `.promising` are present; the Asyncify slot is populated by
/// `JS_ASYNCIFY_DRIVER` when the emitter opts into the Asyncify
/// fallback (`--async-fallback=asyncify` / `dual`). On hosts with
/// neither backend the `"none"` backend loads without throwing — but
/// any actual suspending call throws a clear per-call error, matching
/// the "lazy per-call error at suspend time" contract chosen in
/// `docs/design-async-phase-b.md`.
///
/// The JSPI backend's `invoke` deliberately does not gate on
/// `WebAssembly.Function` existing (per amendments log §1.3 — some
/// engines ship JSPI without the Function constructor and
/// `WebAssembly.promising` accepts a raw wasm export regardless).
/// A structural test detects JS-authored closures (which have a
/// `.prototype` own property) and passes those through unchanged so a
/// JS shim we synthesised at emit time can still be awaited normally.
pub const JS_SUSPENSION_REGISTRY: &str = r#"
// Suspension backend registry. Populated at module load. Backend
// selection happens at every `_suspend` / `_invoke` call via
// `_selectSuspensionBackend`; the registry itself is module-scope
// and the JSPI backend is instance-agnostic in PR 1.
const _SUSPENSION_BACKENDS = { jspi: null, asyncify: null };

// JSPI backend. Instance-agnostic (`WebAssembly.Suspending` doesn't need
// an instance handle; `WebAssembly.promising` binds one export at a time).
if (typeof WebAssembly !== "undefined"
    && typeof WebAssembly.Suspending === "function"
    && typeof WebAssembly.promising === "function") {
    _SUSPENSION_BACKENDS.jspi = {
        isAvailable: (_instance) => true,
        bindInstance: (_instance) => ({
            suspend: (asyncFn) => new WebAssembly.Suspending(asyncFn),
            invoke: (exportFn) => {
                if (typeof exportFn !== "function") return exportFn;
                // A JS-authored function has an own `.prototype`
                // property; raw wasm exports do not. Pass JS closures
                // through unchanged (the caller can already `await`
                // their Promise). Everything else goes through
                // `WebAssembly.promising` — with a try/catch fallback
                // in case the engine rejects the wrap for shape
                // reasons we did not anticipate.
                if (Object.prototype.hasOwnProperty.call(exportFn, "prototype")) {
                    return exportFn;
                }
                try {
                    return WebAssembly.promising(exportFn);
                } catch {
                    return exportFn;
                }
            },
        }),
    };
}

// Per-instance backend selection. JSPI first, Asyncify second, "none"
// last. Do not alphabetise — the source order is load-bearing.
function _selectSuspensionBackend(instance) {
    if (_SUSPENSION_BACKENDS.jspi
        && _SUSPENSION_BACKENDS.jspi.isAvailable(instance)) return "jspi";
    if (_SUSPENSION_BACKENDS.asyncify
        && _SUSPENSION_BACKENDS.asyncify.isAvailable(instance)) return "asyncify";
    return "none";
}

// Top-level primitives every `_suspend(...)` / `_invoke(...)` emit
// site dispatches through. The `"none"` backend does NOT silently
// pass an async import through to wasm — a returned Promise would be
// lowered as garbage and the wasm caller would see corruption. Match
// the "lazy per-call error at suspend time" contract: the module
// loads fine on non-JSPI hosts, but the first actual suspending call
// throws a message pointing at JSPI / --async-fallback=asyncify.
function _suspend(asyncFn) {
    const backend = _selectSuspensionBackend(null);
    if (backend === "none") {
        return function witBindgenSuspendUnsupported() {
            throw new Error(
                "wit-js-bindgen: this build declared suspending imports, "
                + "but the host has no JSPI (WebAssembly.Suspending / "
                + "promising) and no Asyncify fallback was bundled. "
                + "Either use a JSPI-capable host (Chrome, Node >= 22), "
                + "or regenerate with --async-fallback=asyncify."
            );
        };
    }
    return _SUSPENSION_BACKENDS[backend].bindInstance(null).suspend(asyncFn);
}

// `_invoke` wraps a wasm export the caller wants to `await`. On JSPI
// hosts, `_SUSPENSION_BACKENDS.jspi.invoke(...)` routes through
// `WebAssembly.promising` (returns a callable that returns a Promise
// when invoked); on non-JSPI hosts it returns the export unchanged (a
// sync export that never suspends works fine, and any suspending
// import it transitively reaches would throw via `_suspend`'s
// lazy-error path above). The Asyncify backend's `invoke(exportFn,
// args)` is async and returns a Promise directly, taking `args` as its
// SECOND parameter — chaining `_invoke(fn)(args)` off a naked
// `bindInstance(null).invoke(fn)` return would call `(args)` on that
// Promise. Wrap the Asyncify branch in a callable that forwards
// `arguments` as the SECOND parameter, mirroring the per-instance
// driver façade shape in `emit_instantiate` (see
// `src/emit/js.rs::emit_instantiate` PR3.5a Fix B).
function _invoke(exportFn) {
    const backend = _selectSuspensionBackend(null);
    if (backend === "none") return exportFn;
    if (backend === "jspi") return _SUSPENSION_BACKENDS.jspi.bindInstance(null).invoke(exportFn);
    return function () { return _SUSPENSION_BACKENDS[backend].bindInstance(null).invoke(exportFn, arguments); };
}
"#;

pub const JS_ASYNCIFY_DRIVER: &str = r#"_SUSPENSION_BACKENDS.asyncify = (() => {
    // Binaryen Asyncify state enum — matches
    // https://github.com/WebAssembly/binaryen/blob/main/src/passes/Asyncify.cpp
    const State = { None: 0, Unwinding: 1, Rewinding: 2 };

    // Wasm32-only descriptor layout (amendments §1.5). Two i32s =
    // 8 bytes for [current_ptr, end_ptr]; the emit integration
    // rejects wasm64 modules upstream so this is safe. The task
    // prompt's \"16-byte header\" phrasing is the wasm64 shape and
    // is deliberately not implemented here.
    const DESC_HDR_BYTES = 8;
    const DEFAULT_STACK_SIZE = 16 * 1024; // design-b L167

    // Per-instance availability probe (amendments §1.4).
    // Composed components (wiring.total_ci > 1) can have only some
    // core instances instrumented by wasm-opt; a single global probe
    // would false-positive a sibling instance whose exports Binaryen
    // never touched, then trap at first suspend when the asyncify
    // exports turn out to be missing on the routed instance.
    function isAvailable(instance) {
        const ex = instance && instance.exports;
        if (!ex) return false;
        return typeof ex.asyncify_get_state === "function"
            && typeof ex.asyncify_start_unwind === "function"
            && typeof ex.asyncify_stop_unwind === "function"
            && typeof ex.asyncify_start_rewind === "function"
            && typeof ex.asyncify_stop_rewind === "function";
    }

    // Bind a driver to one instance.
    //
    // memoryName / reallocName come from the emitter's per-core-
    // instance scan; guests do not always use `memory` /
    // `cabi_realloc` (some export `linear_memory`,
    // `component_realloc`, `wasm_realloc`, …), so hardcoding would
    // break those modules. Amendments §1.7 / design-b L293–L297.
    function bindInstance(instance, memoryName, reallocName, stackSize) {
        const ex = instance.exports;
        const mem = ex[memoryName];
        // WebAssembly.Memory has a `.buffer` object property; a raw
        // exported function that happens to share the memory-slot
        // name would not. Distinguishing here catches emitter bugs
        // early with a clear per-instance error rather than a later
        // NaN write into detached storage.
        if (!mem || typeof mem !== "object" || typeof mem.buffer !== "object") {
            throw new Error(
                "asyncify driver: instance is missing memory export \"" +
                memoryName + "\" (or export is not a WebAssembly.Memory)"
            );
        }
        const realloc = ex[reallocName];
        if (typeof realloc !== "function") {
            throw new Error(
                "asyncify driver: instance is missing realloc export \"" +
                reallocName + "\""
            );
        }
        const getState = ex.asyncify_get_state;
        const startUnwind = ex.asyncify_start_unwind;
        const stopUnwind = ex.asyncify_stop_unwind;
        const startRewind = ex.asyncify_start_rewind;
        const stopRewind = ex.asyncify_stop_rewind;

        const STACK_SIZE = (stackSize | 0) || DEFAULT_STACK_SIZE;

        // cabi_realloc shape: (old_ptr=0, old_size=0, align=4, new_size).
        // align=4 matches design-b line 340 — the earlier v1 doc's
        // \"align 8\" is a mis-write called out by critique §1.7.
        const DATA_ADDR = realloc(0, 0, 4, DESC_HDR_BYTES + STACK_SIZE);
        const STACK_BASE = DATA_ADDR + DESC_HDR_BYTES;
        const STACK_END = STACK_BASE + STACK_SIZE;

        // `memory.grow` on the underlying WebAssembly.Memory detaches
        // any cached buffer view (design-b L341–L343). Recompute the
        // DataView on every touch — a cached view would either throw
        // TypeError on access or, worse, silently write into detached
        // storage on some engines.
        function view() { return new DataView(mem.buffer); }

        // Write [current_ptr, end_ptr] into the descriptor header.
        // Called at bind time AND on every abort — `asyncify_stop_unwind`
        // clears state but leaves current_ptr where the aborted unwind
        // stopped writing (amendments §1.2, design-b L286–L290,
        // L596–L603). Without the reset, the N-th suspending call
        // after an abort trips `RuntimeError: unreachable` when the
        // leftover current_ptr runs past end_ptr on a fresh unwind.
        function initDescriptor() {
            const dv = view();
            dv.setInt32(DATA_ADDR + 0, STACK_BASE, true);
            dv.setInt32(DATA_ADDR + 4, STACK_END, true);
        }
        initDescriptor();

        // JS-side reentrancy guard (amendments §1.1). During
        // `await pending` the wasm state is None and yet the driver
        // is not idle — a microtask, .then callback, or DOM event
        // that re-enters the module during that window would pass a
        // naive state==None check and clobber the shared descriptor's
        // spilled frames. `inFlight` closes that window.
        let inFlight = false;

        // Single-flight driver scope: inFlight enforces one
        // outstanding suspension per driver, so ONE pending/resolved/
        // rejected cell is sufficient regardless of how many
        // suspend()-wrapped imports the emitter attaches (design-b
        // L437). Every wrapper reads/writes the same cell.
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

        // Wrap one async host import. Emit sites call
        // `suspending_wrap = driver.suspend(hostFn)` at bind time and
        // install `suspending_wrap` in the imports object. Wasm calls
        // it TWICE per suspension: first-entry (wasm-side call) and
        // second-entry (rewind after JS awaited the value).
        //
        // Sync-return fast path (design-b L405–L411): if the host
        // returned a non-thenable, return it directly with no unwind.
        // Zero cost for the common \"async import that happens to be
        // synchronous\" case.
        function suspend(asyncFn) {
            return function suspending_wrap() {
                const state = getState();
                if (state === State.Rewinding) {
                    // Second-entry: unwind finished, JS awaited, now
                    // wasm is being rewound and calls us again to
                    // collect the resolved (or rejected) value.
                    stopRewind();
                    if (rejected !== undefined) {
                        const err = rejected;
                        rejected = undefined;
                        pending = null;
                        throw err;
                    }
                    const v = resolved;
                    resolved = undefined;
                    pending = null;
                    return v;
                }
                // First-entry.
                if (inFlight) {
                    throw new Error(
                        "asyncify driver: reentrant suspending call detected. " +
                        "Use JSPI, or a separate component instance, for " +
                        "concurrent async work."
                    );
                }
                const ret = asyncFn.apply(null, arguments);
                if (
                    ret === null ||
                    (typeof ret !== "object" && typeof ret !== "function") ||
                    typeof ret.then !== "function"
                ) {
                    // Sync fast path — no unwind, no stash.
                    return ret;
                }
                // Async path: stash the promise and start unwind.
                // Return value is ignored — wasm unwinds on return.
                pending = ret;
                startUnwind(DATA_ADDR);
                return 0;
            };
        }

        // Drive an instrumented export to completion across any
        // number of suspend/await/rewind cycles (design-b L419–L458).
        //
        // State machine:
        //   1. Call the export.
        //   2. If state == Unwinding: stop the unwind, await the
        //      pending promise, start the rewind, call the export
        //      again to resume.
        //   3. Loop until state == None (fully unwound + returned).
        //
        // `inFlight` is set BEFORE stopUnwind (so a re-entrant
        // callback during `await` is caught) and cleared only when
        // the loop exits successfully or `abortAndReset` fires.
        async function invoke(exportFn, args) {
            let ret = exportFn.apply(null, args || []);
            while (getState() === State.Unwinding) {
                inFlight = true;
                stopUnwind();
                if (pending === null) {
                    // Emitter contract violation: state == Unwinding
                    // implies a suspending_wrap set `pending`.
                    abortAndReset();
                    throw new Error(
                        "asyncify driver: unwinding with no pending promise"
                    );
                }
                const p = pending;
                try {
                    resolved = await p;
                    rejected = undefined;
                } catch (e) {
                    resolved = undefined;
                    // Amendments §1.6: no errored cell — deliver the
                    // rejection by throwing at rewind stopRewind time.
                    // Convert an `undefined` rejection into a synthetic
                    // Error so the resolved/rejected discriminator
                    // (`rejected !== undefined`) stays unambiguous.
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

        return {
            invoke: invoke,
            suspend: suspend,
            abortAndReset: abortAndReset,
        };
    }

    return { isAvailable: isAvailable, bindInstance: bindInstance };
})();
"#;

/// PR 4 — pre-compile blob-picker for `--async-fallback=dual`. The
/// emitted `.mjs` inlines this snippet ONLY under Dual (transpile
/// role): [`crate::emit::AsyncFallback::ships_both_module_variants`]
/// gates the inline site. On the JSPI-capable host the picker returns
/// `"jspi"` so the compile loop feeds the pristine blob to
/// `WebAssembly.compile`; on hosts without JSPI it returns
/// `"asyncify"` and the transformed blob is compiled instead.
///
/// Instance-free by design — the picker consults only host globals
/// (`WebAssembly.Suspending`, `WebAssembly.promising`) that are
/// present at module load. That is what makes it safe to call BEFORE
/// any `WebAssembly.compile`, unlike
/// [`JS_SUSPENSION_REGISTRY`]'s per-instance `_selectSuspensionBackend`
/// (which needs the instance handle for its per-instance availability
/// probe). Never returns `"none"` — one of the two blobs is always
/// compilable, and the runtime `_selectSuspensionBackend` (post-
/// instantiate) still handles the "no backend available at all"
/// degenerate case for the `_suspend` / `_invoke` primitives.
pub const JS_PREFERRED_BLOB_PICKER: &str = r#"// Pre-compile blob picker (--async-fallback=dual). Instance-free —
// consults host globals only, so it is safe to call before any
// WebAssembly.compile. Never returns "none": one of the two inlined
// blobs is always compilable, and the runtime _selectSuspensionBackend
// (post-instantiate) handles the "no backend" degenerate case for
// _suspend / _invoke.
function _selectBlob() {
    if (typeof WebAssembly !== "undefined"
        && typeof WebAssembly.Suspending === "function"
        && typeof WebAssembly.promising === "function") return "jspi";
    return "asyncify";
}
const _preferredBackend = _selectBlob();
"#;

/// Phase C C1 — Option A waitables split: the NEW P3 endpoint
/// accessors, emitted as a gated prelude only when the emit walked a
/// Future / Stream / Async type ([`crate::emit::Ctx::async_surface_seen`]).
///
/// This is the load-bearing "sync-only invariant" split per
/// docs/design-async-phase-c.md §Sync-only worlds and §Step 2: C1.
/// The pre-existing `_futureTable` / `_streamTable` / `_errCtxTable`
/// handle tables (and their `_liftFuture` / `_lowerFuture` /
/// `_liftStream` / `_lowerStream` / `_liftErrorContext` /
/// `_lowerErrorContext` helpers) STAY in unconditional
/// [`JS_RUNTIME`] so that any WIT surface that mentions
/// `future<T>` / `stream<T>` / `error-context` as a plain named type
/// (without an `async func` boundary) keeps building against the
/// pre-Phase-C shape. Moving those helpers into the gated prelude
/// here would mass re-bless the ~30 sync-only fixtures on any world
/// that walks the async closure — which the Option A split rules
/// out by construction.
///
/// Only the NEW endpoint-shaped accessors — designed for the P3
/// scheduler-owned endpoint records that land in C4 — live in this
/// gated prelude. They are deliberately unreferenced from any
/// wrapper code at C1: the C-series adds them at the top of the
/// emitted module first, wires them from wrapper bodies in C4-C5b,
/// and expands `_bridgeEndpoint` (a stub here) into the full
/// cross-scope trampoline at C6 (§Cross-scope trampoline, F22).
///
/// See docs/design-async-phase-c.md §Step 2: C1 and §Risks
/// (sync-only-invariant row).
pub const JS_P3_WAITABLES: &str = r#"// -----------------------------------------------------------------
// Phase C P3 waitables (Option A split — gated on async_surface_seen).
//
// New endpoint-shaped accessors for the P3 canonical-async ABI.
// Unreferenced from wrapper code at C1 — the C-series wires them
// from lift/lower bodies at C4-C5b and from the cross-scope
// trampoline at C6. Keeping them in a gated prelude preserves the
// sync-only invariant (no snapshot drift on any world without a
// future / stream / async surface).
// -----------------------------------------------------------------

// C1 stub — returns the endpoint accessor shape the C4 scheduler
// will produce. `elemLift` / `elemLower` are lift/lower callbacks
// for the payload type T; `handle` is the scheduler-owned handle
// index; the C4 rework will replace the stub body with a
// scheduler-registered endpoint record. Never invoked at C1.
function _makeReadableFuture(handle, elemLift) {
    return { _p3: "readable-future", handle: handle | 0, elemLift: elemLift };
}
function _makeWritableFuture(handle, elemLower) {
    return { _p3: "writable-future", handle: handle | 0, elemLower: elemLower };
}
function _makeReadableStream(handle, elemLift) {
    return { _p3: "readable-stream", handle: handle | 0, elemLift: elemLift };
}
function _makeWritableStream(handle, elemLower) {
    return { _p3: "writable-stream", handle: handle | 0, elemLower: elemLower };
}

// C1 stub — cross-scope bridge waitable placeholder. The C6
// implementation expands this into a signal-forwarding subscriber
// that pins refcount on the source scope's endpoint, queueMicrotasks
// a signal to the destination scope's endpoint, and races drop /
// close between source-first, destination-first, and concurrent
// orderings per §Cross-scope trampoline (F22). Never invoked at C1.
function _bridgeEndpoint(srcCiIdx, argHandle, dstCiIdx, side, elemTy) {
    throw new Error(
        "_bridgeEndpoint: cross-scope future/stream bridging is not wired \
until Phase C C6 (docs/design-async-phase-c.md §Step 8)"
    );
}
"#;
