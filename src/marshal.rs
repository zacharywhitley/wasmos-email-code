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
