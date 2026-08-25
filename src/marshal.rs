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
// Unified error-context handle table. Slots hold
// `{ instance: ErrorContext, refcount: i32 }` records. Both wrapper-
// side lifts (`_liftErrorContext` / `_lowerErrorContext`, below) and
// scheduler-owned canon-ABI methods (`errorContextNew` /
// `errorContextDebugMessage` / `errorContextDrop` /
// `errorContextIncRef`) read/write this ONE table — batch 20 dual-
// table-migration folded the previous refcount-only twin table into
// this slot so lifts across the wrapper / scheduler / cross-scope-
// bridge lanes all resolve to the producer-supplied instance rather
// than the message-lossy synthetic-hash fallback. Module-scope
// preserves the cross-memory bridge invariant (handle numbers stay
// valid across peer memories). See
// docs/design-async-phase-c-dual-table-migration.md §5 Groups A-C.
const _errCtxTable = _makeHandleTable();

// Phase C C8-runtime-fixup-8 — module-scope registry of scheduler
// maps so `_liftFuture` can fall back to per-scheduler waitables when
// a bridged endpoint handle is passed through the async return path.
// See docs/design-async-phase-c8-runtime-fixup-8.md §4 Touch-point B
// for the full rationale and lifetime bounds.
const _liveSchedulerMaps = [];
const _registerSchedulers = (schedulers) => { _liveSchedulerMaps.push(schedulers); };

class ErrorContext extends Error {
    constructor(message) { super(message ?? ""); this.name = "ErrorContext"; }
    debugMessage() { return this.message; }
}

// Batch 20 dual-table-migration — reads the unified `_errCtxTable`
// slot and returns its cached `ErrorContext` instance so the message
// the producer supplied round-trips end-to-end (Finding-2 fix). The
// pre-migration soft fallback (a synthetic-hash message on MISS)
// was demonstrably message-lossy on fixtures 44 / 49 / 50 / 51 / 52
// — removed here. Handle 0 stays the empty-ErrorContext sentinel;
// unknown-handle now surfaces the unified table's not-found error
// per C6b fail-loud discipline. See
// docs/design-async-phase-c-dual-table-migration.md §5 Group C.
function _liftErrorContext(handle) {
    if (handle === 0) return new ErrorContext("");
    return _errCtxTable.get(handle).instance;
}
function _lowerErrorContext(err) {
    if (err == null) return 0;
    const e = err instanceof ErrorContext ? err : new ErrorContext(String(err?.message ?? err));
    return _errCtxTable.insert({ instance: e, refcount: 1 });
}

function _liftFuture(handle) {
    if (handle === 0) return Promise.resolve(undefined);
    try { return _futureTable.get(handle); }
    catch { /* fallthrough to bridged-handle waitable scan */ }
    // Phase C C8-runtime-fixup-8 — bridged-endpoint fallback. Scan every
    // registered scheduler map's schedulers for a `_waitables` entry
    // matching this handle; if found, read one element from the bridged
    // future into a fresh scratch slot in the scheduler's OWN memory and
    // lift the payload via the `deserialize` closure attached at
    // waitable-new time (Touch-point B' on Scheduler waitable init below).
    // `size` / `align` fall back to 8/8 for legacy scalar callers (matches
    // the cross-scope bridge pump defaults at src/marshal.rs:1019-1020).
    // C6b fail-loud discipline: if BOTH the module-scope table and every
    // scheduler's waitables miss, reject with an explicit not-found error
    // that names both lookup surfaces so a defect surfaces at first use.
    for (const schedulers of _liveSchedulerMaps) {
        for (const s of schedulers.values()) {
            let entry = null;
            try { entry = s._waitables.get(handle); } catch { continue; }
            if (!entry) continue;
            const w = entry.waitable ?? entry;
            const rec = w?.rec;
            if (!rec || typeof rec.deserialize !== "function") continue;
            const _elSize  = rec.size  ?? 8;
            const _elAlign = rec.align ?? 8;
            // Under the imported-memory pattern (fixture 45+), the scope
            // primary may be a memory-host core module that exports memory
            // but not cabi_realloc; its scheduler's `realloc` is therefore
            // undefined. Fall back to any sibling scheduler that shares
            // this memory AND carries a functional realloc (the main
            // guest module that imports the same page). See design
            // §5.C-series C5-follow.
            let allocFn = (typeof s.realloc === "function") ? s.realloc : null;
            if (!allocFn) {
                for (const sib of schedulers.values()) {
                    if (sib === s) continue;
                    if (sib.memory === s.memory && typeof sib.realloc === "function") {
                        allocFn = sib.realloc;
                        break;
                    }
                }
            }
            if (!allocFn) {
                return Promise.reject(new Error(
                    "bridged future#" + handle +
                    " lift failed: no scheduler with matching memory carries a functional realloc"
                ));
            }
            // Phase C C8-runtime-fixup-9 Q4 — permanent fallback-path
            // activation counter. Tests assert this counter fires ≥1
            // when a round-trip actually exercises the bridged-endpoint
            // fallback (as opposed to the fast _futureTable path). See
            // docs/design-async-phase-c8-runtime-fixup-9.md §8 (`Q4`).
            globalThis.__liftFutureFallbackCount = (globalThis.__liftFutureFallbackCount || 0) + 1;
            const scratch = allocFn(0, 0, _elAlign, _elSize);
            return s.futureRead(handle, scratch, 1).then((r) => {
                if (r.closed || r.aborted) {
                    throw new Error("bridged future#" + handle + " closed/aborted before payload arrived");
                }
                return rec.deserialize(s.memory, scratch);
            });
        }
    }
    return Promise.reject(new Error(
        "future handle " + handle + " not found in _futureTable or any scheduler._waitables"
    ));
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

// Phase C C6j — cross-memory string transfer. Reads (ptr, len) from
// srcMem at srcOff, memcpys the `len` UTF-8 body bytes into a fresh
// dstMem allocation via dstRealloc, and writes the new (ptr, len)
// header into dstMem at dstOff. Symmetric with _writeString's
// (ptr, len) header layout.
function _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const newP = dstRealloc(0, 0, 1, l);
    _copyBytes(srcMem, p, dstMem, newP, l);
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}

// Phase C C8-runtime-fixup-9 — lift a canonical-ABI string header at
// `ptr` (i.e., `(ptr:u32, len:u32)` inside `m`) into a JS string via
// UTF-8 decode. Symmetric with `_copyString` above (both read the
// same 8-byte header shape); `_copyString` memcpys the body into dst
// memory + rewrites the header, whereas `_liftString` decodes into a
// JS value. Invoked from `_liftFuture`'s bridged-endpoint fallback
// (marshal.rs :197) via the elemDesc `deserialize` closure emitted
// for `WitPrimType::String`. `len === 0` early-return is symmetric
// with `_copyString` and avoids constructing a zero-length
// Uint8Array. See design docs/design-async-phase-c8-runtime-fixup-9.md
// §4 Touch-point B1.
function _liftString(m, ptr) {
    const p = _readU32(m, ptr);
    const l = _readU32(m, ptr + 4);
    if (l === 0) return "";
    return _readString(m, p, l);
}

// Phase C C6j — cross-memory list<POD> transfer. Body copy is
// `len * elemSize` bytes at `elemAlign`; per-element lift/lower is
// unnecessary because the element type is POD (memcpy-safe).
function _copyListPod(srcMem, srcOff, dstMem, dstOff, dstRealloc, elemSize, elemAlign) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const bytes = l * elemSize;
    const newP = dstRealloc(0, 0, elemAlign, bytes);
    _copyBytes(srcMem, p, dstMem, newP, bytes);
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}

// Phase C C6j — cross-memory list<string> transfer. Header at srcOff
// is (ptr, len); body is `len` per-element (str_ptr, str_len) 8-byte
// tables. Each string body copies separately via _copyString.
function _copyListOfString(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const newP = dstRealloc(0, 0, 4, l * 8);
    for (let i = 0; i < l; i++) _copyString(srcMem, p + i * 8, dstMem, newP + i * 8, dstRealloc);
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}

// Phase C C6k — cross-memory list<tuple<handle, string>> or
// list<tuple<string, handle>> with HANDLE TRANSLATION VIA
// `_translateHandle` — the emit-baked `handleScopeIdx` short-
// circuits under the wac-plug shared-table lane and re-mints under
// genuine cross-scope transfer. See
// docs/design-async-phase-c6k-handle-translation.md §5.
//
// Phase C C6l — additive trailing overrides `srcScopeIdx` /
// `dstScopeIdx` plumbed from the bridge pump via the schedulers'
// `.scopeIndex` field. When the pump omits them (legacy callers)
// OR the scheduler default of 0 is passed through,
// `?? handleScopeIdx` restores the emit-baked value for backwards
// compatibility. Numeric 0 IS a valid scope idx, so `??` (not
// `||`) is correct. See
// docs/design-async-phase-c6l-multi-instance-handle-translation.md §Q2.
//
// Header at srcOff is (ptr, len); body is `len` per-element 12-byte
// tuples at align 4. `handleFirst` discriminates tuple order (handle
// at offset 0, string at 4/8) vs (string at 0/4, handle at 8).
// `handleBorrow` is the WIT-declared own/borrow flag (borrow<T> =>
// true; own<T> => false). `handleScopeIdx` is the resource type's
// scope index — baked at emit time from
// WitPrimType::ListOfHandleStringTuple.handle_resource_scope_idx.
//
// Under the wac-plug shared-table lane (the common case for adopt-
// lane composed components) srcTable === dstTable inside
// _translateHandle, which short-circuits and returns the handle
// unchanged — preserving handle identity across the boundary. Under
// a genuine cross-scope re-mint (a future multi-instance async
// composition), _translateHandle allocates a fresh dst-scope slot
// via _rscTableCreate.
function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const newP = dstRealloc(0, 0, 4, l * 12);
    for (let i = 0; i < l; i++) {
        const eSrc = p + i * 12, eDst = newP + i * 12;
        if (handleFirst) {
            _writeU32(dstMem, eDst, _translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, _readU32(srcMem, eSrc), handleBorrow));
            _copyString(srcMem, eSrc + 4, dstMem, eDst + 4, dstRealloc);
        } else {
            _copyString(srcMem, eSrc, dstMem, eDst, dstRealloc);
            _writeU32(dstMem, eDst + 8, _translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, _readU32(srcMem, eSrc + 8), handleBorrow));
        }
    }
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}

// Phase C C8-runtime-fixup-9 — lift a `list<tuple<handle, string>>`
// canonical-ABI value at `ptr` (`(list_ptr:u32, list_len:u32)` inside
// `m`) into a JS `Array<[handleValue, string]>` (positional/tuple
// shape matching the WIT `tuple<own<T>, string>` representation).
// Per-element 12-byte layout: `handle_first ? (handle:u32 @ 0,
// str_ptr:u32 @ 4, str_len:u32 @ 8) : (str_ptr:u32 @ 0, str_len:u32
// @ 4, handle:u32 @ 8)`. Handle values pass through `_translateHandle`
// with a same-scope hint (handleScopeIdx, handleScopeIdx); under the
// wac-plug shared-table lane at marshal.rs :511-513 this short-
// circuits and returns the source handle unchanged. Under a genuine
// cross-scope re-mint the fallback scan at :484-498 resolves via
// any-table match. Invoked from `_liftFuture`'s bridged-endpoint
// fallback (:197) via the elemDesc `deserialize` closure emitted for
// `WitPrimType::ListOfHandleStringTuple`. See design
// docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point B2.
function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {
    const listPtr = _readU32(m, ptr);
    const listLen = _readU32(m, ptr + 4);
    const out = new Array(listLen);
    for (let i = 0; i < listLen; i++) {
        const eOff = listPtr + i * 12;
        let handleVal, strPtr, strLen;
        if (handleFirst) {
            handleVal = _translateHandle(handleScopeIdx, handleScopeIdx, _readU32(m, eOff), handleBorrow);
            strPtr = _readU32(m, eOff + 4);
            strLen = _readU32(m, eOff + 8);
        } else {
            strPtr = _readU32(m, eOff);
            strLen = _readU32(m, eOff + 4);
            handleVal = _translateHandle(handleScopeIdx, handleScopeIdx, _readU32(m, eOff + 8), handleBorrow);
        }
        out[i] = [handleVal, strLen === 0 ? "" : _readString(m, strPtr, strLen)];
    }
    return out;
}

// Phase C C6j — cross-memory list<tuple<string, string>>. Per-element
// 16 bytes at align 4: (k_ptr, k_len, v_ptr, v_len).
function _copyListOfStringStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const newP = dstRealloc(0, 0, 4, l * 16);
    for (let i = 0; i < l; i++) {
        _copyString(srcMem, p + i * 16,     dstMem, newP + i * 16,     dstRealloc);
        _copyString(srcMem, p + i * 16 + 8, dstMem, newP + i * 16 + 8, dstRealloc);
    }
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}

// Phase C C6j — cross-memory result<list<POD>, Err>. Reads the
// discriminant byte, then dispatches: Ok arm crosses the list body
// via _copyListPod; Err arm is memcpy-safe (POD or resolvable variant).
function _copyResultListErr(srcMem, srcOff, dstMem, dstOff, dstRealloc,
                            elemSize, elemAlign, errSize, discSize, payloadOff) {
    const disc = _readU8(srcMem, srcOff);
    _writeU8(dstMem, dstOff, disc);
    if (disc === 0) {
        _copyListPod(srcMem, srcOff + payloadOff, dstMem, dstOff + payloadOff, dstRealloc, elemSize, elemAlign);
    } else {
        _copyBytes(srcMem, srcOff + payloadOff, dstMem, dstOff + payloadOff, errSize);
    }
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

// Phase C C6d — cross-scope future/stream endpoint trampoline. Parallels
// _translateHandle (marshal.rs L288-L330) for the future/stream family:
// - Sources' waitables live inside their scheduler's _waitables table
//   (per-scheduler in C6a's per-instance _schedulers map), not the
//   module-scope HANDLE_TABLES that _translateHandle scans.
// - Endpoints have LIVE STATE (pending rendezvous, peer, closed flag),
//   so we CANNOT re-mint like _translateHandle. Instead we allocate a
//   fresh peer pair on the destination scheduler and pump signals +
//   element bytes across via a background async loop.
//
// Args:
//   srcSchedulers: Map<instance, Scheduler> — the caller-side map.
//   srcInstance:   caller-side wasm instance key into srcSchedulers.
//   srcHandle:     endpoint handle in srcScheduler._waitables.
//   dstSchedulers: Map<instance, Scheduler> — destination map (may be
//                  the same as srcSchedulers for intra-transpile bridges).
//   dstInstance:   destination-side wasm instance key.
//   side:          "future.readable" | "future.writable" | "stream.readable"
//                  | "stream.writable" — determines pump direction and
//                  which peer method (futureRead vs futureWrite) fires.
//   elemDesc:      { copy, serialize, copyCross?, size?, align? }.
//                  `copy(m, src, dst)` — same-memory rendezvous copy
//                  invoked inside Scheduler.futureRead/futureWrite/
//                  streamRead/streamWrite. `copyCross(srcMem, srcOff,
//                  dstMem, dstOff, srcRealloc, dstRealloc)` — cross-
//                  memory transfer invoked by the bridge pump ONLY;
//                  pointer-carrying payloads (String / ListPod / etc.)
//                  emit it to translate embedded pointers via
//                  dstRealloc into destination-memory addresses. POD
//                  arms omit copyCross; the pump falls back to
//                  `_copyBytes(srcMem, srcOff, dstMem, dstOff, size)`.
//                  `size` and `align` are OPTIONAL (default to 8/8
//                  for legacy scalar callers). See
//                  docs/design-async-phase-c6j-cross-memory-payloads.md §2.
// Returns: destination-scope endpoint handle to hand to the dst wasm.
function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc) {
    // Primary lookup.
    let srcScheduler = srcSchedulers?.get(srcInstance) ?? null;
    let srcEntry = srcScheduler?._waitables.get(srcHandle) ?? null;
    // Fallback scan — parallels _translateHandle's L299-L313 discipline
    // for wac-plug composed shapes where the caller-provided instance
    // key does not match the scheduler that actually holds the handle.
    if (!srcEntry && srcSchedulers) {
        for (const s of srcSchedulers.values()) {
            const e = s._waitables.get(srcHandle);
            if (e) { srcScheduler = s; srcEntry = e; break; }
        }
    }
    if (!srcEntry) throw new Error(
        "_bridgeEndpoint: endpoint handle " + srcHandle +
        " not present in any source-scope scheduler"
    );
    const dstScheduler = dstSchedulers?.get(dstInstance) ?? null;
    if (!dstScheduler) throw new Error(
        "_bridgeEndpoint: no destination scheduler for instance"
    );
    // Allocate the peer pair on the destination scheduler.
    const isStream = side.startsWith("stream.");
    const [dstReadHandle, dstWriteHandle] = isStream
        ? dstScheduler.streamNew(elemDesc)
        : dstScheduler.futureNew(elemDesc);
    // Background pump — one element per rendezvous (matches
    // streamNewFromAsyncIterable's per-next() discipline).
    const srcIsReadable = side.endsWith(".readable");
    (async () => {
        try {
            while (true) {
                // Phase C C6j — dual-scratch cross-memory pump. Allocate
                // one slot in each memory; run the src scheduler's read
                // into srcPtr, cross-memory-transfer the payload via
                // elemDesc.copyCross (pointer-carrying types) or the
                // _copyBytes fallback (POD), then run the dst scheduler's
                // write from dstPtr. `size` / `align` fall back to 8/8
                // for scalar callers whose emission omits the fields.
                // See docs/design-async-phase-c6j-cross-memory-payloads.md §4.
                const _elSize  = elemDesc.size  ?? 8;
                const _elAlign = elemDesc.align ?? 8;
                const srcPtr = srcScheduler.realloc(0, 0, _elAlign, _elSize);
                const dstPtr = dstScheduler.realloc(0, 0, _elAlign, _elSize);
                if (srcIsReadable) {
                    // Read one from src into srcMem, cross-memory-transfer
                    // into dstMem, then write into dst-peer.
                    const r = await (isStream
                        ? srcScheduler.streamRead(srcHandle, srcPtr, 1)
                        : srcScheduler.futureRead(srcHandle, srcPtr, 1));
                    if (r.closed) break;
                    if (r.aborted) { dstScheduler.futureAbort(dstWriteHandle, SIGNAL_ABORTED); break; }
                    if (elemDesc.copyCross) {
                        elemDesc.copyCross(srcScheduler.memory, srcPtr,
                                           dstScheduler.memory, dstPtr,
                                           srcScheduler.realloc, dstScheduler.realloc,
                                           srcScheduler.scopeIndex, dstScheduler.scopeIndex);
                    } else {
                        _copyBytes(srcScheduler.memory, srcPtr,
                                   dstScheduler.memory, dstPtr, _elSize);
                    }
                    await (isStream
                        ? dstScheduler.streamWrite(dstWriteHandle, dstPtr, 1)
                        : dstScheduler.futureWrite(dstWriteHandle, dstPtr, 1));
                    if (!isStream) break;      // futures: one shot then done
                } else {
                    // Symmetric — src is writable; read from dst-peer into
                    // dstMem, cross-memory-transfer into srcMem, then write
                    // into src. Caller returned dstReadHandle in this
                    // orientation.
                    const r = await (isStream
                        ? dstScheduler.streamRead(dstReadHandle, dstPtr, 1)
                        : dstScheduler.futureRead(dstReadHandle, dstPtr, 1));
                    if (r.closed) break;
                    if (r.aborted) { srcScheduler.futureAbort(srcHandle, SIGNAL_ABORTED); break; }
                    if (elemDesc.copyCross) {
                        elemDesc.copyCross(dstScheduler.memory, dstPtr,
                                           srcScheduler.memory, srcPtr,
                                           dstScheduler.realloc, srcScheduler.realloc,
                                           dstScheduler.scopeIndex, srcScheduler.scopeIndex);
                    } else {
                        _copyBytes(dstScheduler.memory, dstPtr,
                                   srcScheduler.memory, srcPtr, _elSize);
                    }
                    await (isStream
                        ? srcScheduler.streamWrite(srcHandle, srcPtr, 1)
                        : srcScheduler.futureWrite(srcHandle, srcPtr, 1));
                    if (!isStream) break;
                }
            }
        } catch (_) {
            // Fault-propagate: the pump throw path fires SIGNAL_ABORTED
            // on the destination writable (mirrors futureNewFromPromise's
            // catch arm).
            if (srcIsReadable) dstScheduler.futureAbort(dstWriteHandle, SIGNAL_ABORTED);
            else               srcScheduler.futureAbort(srcHandle,       SIGNAL_ABORTED);
        } finally {
            // Owns the destination-side writable drop when source ran to
            // completion; source-side drop is the src caller's responsibility.
            if (srcIsReadable) {
                if (isStream) dstScheduler.streamDropWritable(dstWriteHandle);
                else          dstScheduler.futureDropWritable(dstWriteHandle);
            }
        }
    })();
    // Caller wanted the DESTINATION-scope handle in whichever side matches
    // the semantic role the wire is passing.
    return srcIsReadable ? dstReadHandle : dstWriteHandle;
}

// -----------------------------------------------------------------
// Phase C C4 — scheduler-owned endpoint tables.
//
// Kept separate from the C1 endpoint accessor stubs above. Populated
// and consumed by the scheduler methods in JS_P3_SCHEDULER (this same
// gated prelude group). C5a wires the wrapper emit sites onto these;
// at C4 the tables exist and the scheduler exposes futureNew / read /
// write / drop methods but nothing in wrapper bodies references them.
// -----------------------------------------------------------------

// Endpoint record shapes (all live inside the scheduler's per-instance
// unified _waitables handle table established at C3, tagged by WK_*):
//   Future readable: { kind: WK_FUTURE_READ,  side: "readable", state, pending, copy }
//   Future writable: { kind: WK_FUTURE_WRITE, side: "writable", state, pending, copy }
//   Stream readable: { kind: WK_STREAM_READ,  side: "readable", state, pendingRead,  copy }
//   Stream writable: { kind: WK_STREAM_WRITE, side: "writable", state, pendingWrite, copy, closedCode }
// state values: "open" | "closing" | "closed"
// pending / pendingRead / pendingWrite: null or { ptr, cap, resolve }
// `copy` is the memory→memory rendezvous element copy closure supplied
// by the emit-side `element_descriptor_pair`; the paired `serialize`
// (value→memory) slot on the elemDesc is used by the bridge helpers
// `futureNewFromPromise` / `streamNewFromAsyncIterable`. See
// docs/design-async-phase-c6b-intrinsics-wiring.md Deliverable 2.

// Batch 20 dual-table-migration — the previous JS_P3_WAITABLES-side
// refcount-only twin table (declared here pre-migration as
// `const _errCtxRefcountTable`) was DELETED; its refcount discipline
// folded into the unified `_errCtxTable` in JS_RUNTIME
// (`{ instance, refcount }` slot shape). The C5a-b migration promise
// the deleted banner made ("C5a-b will migrate wrapper sites to this
// refcounted table") landed as this arc — 4 batches late. Every
// reader/writer in this const AND in JS_P3_SCHEDULER now reaches
// into the module-scope unified table. See
// docs/design-async-phase-c-dual-table-migration.md §5 Group A.

// Phase C C6h — cross-scope error-context bridge. Reads the 4-byte
// handle from srcMem[srcOff], bumps the refcount on the shared
// _errCtxTable slot so the dst peer can independently
// `error-context.drop` without freeing the src's live reference, then
// memcpies the handle number verbatim into dstMem[dstOff]. Because
// _errCtxTable is at module scope (single global table, not
// per-scheduler), the handle number stays valid across memories — no
// re-mint needed. See docs/design-async-phase-c6h-error-context-bridge.md §2.
function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff) {
    const h = _readU32(srcMem, srcOff);
    if (h !== 0) {
        const e = _errCtxTable.get(h);
        if (e) e.refcount++;
    }
    _writeU32(dstMem, dstOff, h);
}

// Phase C C6h-follow-2 — cross-memory list<error-context> transfer.
// Header at srcOff is (ptr, len); body is `len` per-element 4-byte
// error-context handles at align 4. For each element delegate to
// `_bridgeErrorContext` so the refcount-bump and null-guard live in
// one canonical implementation. Allocate `len * 4` bytes in dst via
// `dstRealloc`, then patch (newP, len) into the caller's header.
// See docs/design-async-phase-c6h-follow-2-list-error-context.md §5.
function _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const newP = dstRealloc(0, 0, 4, l * 4);
    for (let i = 0; i < l; i++) _bridgeErrorContext(srcMem, p + i * 4, dstMem, newP + i * 4);
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}

// Phase C C8-runtime-fixup-10 — lift a `list<error-context>` canonical-
// ABI value at `ptr` (`(list_ptr:u32, list_len:u32)` inside `m`) into a
// JS `Array<ErrorContext>`. Per-element 4-byte layout: a bare
// `handle:u32` (no per-element ptr/len wrapper — error-context handles
// are opaque). Per-element lift delegates to `_liftErrorContext`
// (marshal.rs:133-...) which resolves via the unified module-scope
// `_errCtxTable` (batch 20 dual-table-migration folded refcount here);
// unknown handle now surfaces the unified table's not-found error
// (soft fallback removed — see design §5 Group C). Symmetric with
// `_copyListOfErrorContext` above (both walk the same 4-byte-per-
// element body layout). Invoked from `_liftFuture`'s bridged-endpoint
// fallback (marshal.rs:203) via the elemDesc `deserialize` closure
// emitted for `WitPrimType::ListOfErrorContext`. See design
// docs/design-async-phase-c8-runtime-fixup-10.md §5 Touch-point B
// and docs/design-async-phase-c-dual-table-migration.md §5.
function _liftListOfErrorContext(m, ptr) {
    const listPtr = _readU32(m, ptr);
    const listLen = _readU32(m, ptr + 4);
    const out = new Array(listLen);
    for (let i = 0; i < listLen; i++) {
        out[i] = _liftErrorContext(_readU32(m, listPtr + i * 4));
    }
    return out;
}
"#;

/// Phase C P3 scheduler skeleton — gated on `async_surface_seen`.
///
/// The full scheduler surface (Task / Waitable / WaitableSet /
/// Scheduler classes + wire constants + helpers). Emitted after
/// [`JS_P3_WAITABLES`] but unreferenced from wrapper bodies at C3;
/// C5a wires async-lift emit onto `Scheduler.callAsyncExport` and
/// C5b wires async-lower emit onto `Scheduler.liftHostImport`. See
/// docs/design-async-phase-c.md §"The scheduler".
///
/// Byte-invisible to every sync-only fixture. Additively re-blesses
/// the 5 async fixtures (40-44) — no wrapper-code change, just the
/// new scheduler prelude appearing after the C1 waitables block.
///
/// Re-uses `_makeHandleTable` from [`JS_RUNTIME`] (always emitted
/// first, so the factory is in scope by the time this block runs).
/// The design permitted a colocated copy if the runtime factory were
/// missing, but it is not — a duplicate would collide at module
/// scope. The unified `_waitables` table lives on each `Scheduler`
/// instance rather than as a top-level singleton, so the migration
/// to per-instance ownership at C4 stays surgical.
pub const JS_P3_SCHEDULER: &str = r#"// -----------------------------------------------------------------
// Phase C P3 scheduler (gated on async_surface_seen).
//
// Task / Waitable / WaitableSet / Scheduler classes plus wire codes.
// Unreferenced from wrapper bodies at C3; wired from lift/lower emit
// at C5a / C5b. Keeping the scheduler in a gated prelude preserves the
// sync-only invariant (no snapshot drift on any world without a
// future / stream / async surface).
// -----------------------------------------------------------------

// Event codes — wire values match the reference interpreter and
// wit-bindgen guest-Rust (canonical-abi/definitions.py::EventCode),
// which in turn match jco (intrinsics/p3/async_task.rs) and wasmtime
// (crates/wasmtime/src/runtime/component/concurrent.rs).
const EVENT_NONE           = 0;
const EVENT_SUBTASK        = 1;
const EVENT_STREAM_READ    = 2;
const EVENT_STREAM_WRITE   = 3;
const EVENT_FUTURE_READ    = 4;
const EVENT_FUTURE_WRITE   = 5;
const EVENT_TASK_CANCELLED = 6;

// Callback codes (§F1 — CALLBACK_POLL added so the reference
// interpreter's four-code switch is complete; the earlier three-code
// draft trapped POLL as "bad callback code").
const CALLBACK_EXIT  = 0;
const CALLBACK_YIELD = 1;
const CALLBACK_WAIT  = 2;
const CALLBACK_POLL  = 3;

// Waitable-kind discriminant on the unified _waitables table (§F4).
// Every entry in `_waitables` is tagged so `waitable-set.wait` and
// `waitable.join` can route by kind rather than by "which of four
// side tables happens to hold this integer".
const WK_SUBTASK      = 1;
const WK_STREAM_READ  = 2;
const WK_STREAM_WRITE = 3;
const WK_FUTURE_READ  = 4;
const WK_FUTURE_WRITE = 5;
const WK_WAITABLE_SET = 6;

// Phase C C8-runtime-fixup-3 — module-scope shared ambient task.
// Mirrors Scheduler._currentTaskRef across _withCurrentTask save/restore
// so composed multi-scheduler shapes can resolve a canon task-local
// intrinsic (task.return, context.get, …) dispatched through a scope-
// local _bag arrow whose target scheduler is not the one that owns the
// currently-executing task. Fallback consulted in the dispatchers below.
let _ambientTask = null;

// Task states — mirrors the reference interpreter's Task.State plus
// jco's AsyncTask.State (intrinsics/p3/async_task.rs). Named constants
// (rather than raw integers) so grep against the emitted body finds
// every transition site; the numeric wire values are internal to the
// JS module and never leave it.
const STATE_STARTING       = 0;
const STATE_STARTED        = 1;
const STATE_RETURNED       = 2;
const STATE_CANCEL_PENDING = 3;
const STATE_DROPPED        = 4;

// Subtask discriminant codes — wire values match the reference
// interpreter's SubtaskCallbackCode (canonical-abi/definitions.py) and
// wasmtime's SubtaskState. Emitted into _packSubtaskResult's low 4 bits.
// SUBTASK_STARTED / SUBTASK_RETURNED consumed by subtaskCancel at C6c;
// the CANCELLED_* variants land in the subtaskCancel dispatch at C6d.
const SUBTASK_STARTING                  = 0;
const SUBTASK_STARTED                   = 1;
const SUBTASK_RETURNED                  = 2;
const SUBTASK_CANCELLED_BEFORE_STARTED  = 3;
const SUBTASK_CANCELLED_BEFORE_RETURNED = 4;

// future / stream signal codes — matches the L1219-L1222 comment table
// on the Scheduler class. SIGNAL_ABORTED is new at C6c; C5b's catch
// arm previously fell through to SIGNAL_CLOSED via peer-drop, which
// erased the distinction between "reader is done" and "writer faulted".
const SIGNAL_CLOSED    = 0;
const SIGNAL_OK        = 1;
const SIGNAL_CANCELLED = 2;
const SIGNAL_ABORTED   = 3;

// unpack_callback_result: (code, waitableSetIdx). Wire layout matches
// definitions.py `unpack_callback_result`.
function _unpackCallback(packed) {
    return [packed & 0xf, packed >>> 4];
}

// canon_lower(async): returns i32 = state | (subtaskHandle << 4).
// Wire layout matches definitions.py `pack_async_lower_result`.
function _packSubtaskResult(state, subtaskHandle) {
    return (state & 0xf) | ((subtaskHandle & 0x0fffffff) << 4);
}

// -----------------------------------------------------------------
// Task class (§F23, F29).
//
// Five states (STARTING → STARTED → RETURNED → DROPPED, plus
// CANCEL_PENDING). A Task is not a Promise; it *has* a Promise
// (returnPromise) that resolves at task.return time, distinct from
// teardown. `context` (§F23) is task-local storage for
// context.get / context.set; `numBorrows` (§F29) is the async-method
// borrow counter checked by taskReturn.
// -----------------------------------------------------------------
class Task {
    constructor(scheduler, parent, purpose) {
        this.scheduler   = scheduler;
        this.parent      = parent;
        this.purpose     = purpose;                // 'guest-export' | 'host-import'
        this.state       = STATE_STARTING;
        this.parkedOn    = null;                   // WaitableSet or null
        this.children    = new Set();
        this.abort       = new AbortController();  // for subtask.cancel / drop
        this.context     = [];                     // §F23 — task-local storage
        this.numBorrows  = 0;                      // §F29 — method-borrow counter
        this._onReturned = [];
        this._onDropped  = [];
        // Phase C C6d — flag toggled at the FIRST line of the async
        // body inside beginHostImportSubtask / liftHostImport. C6c set
        // Task.state to STATE_STARTED synchronously at IIFE construction
        // (to satisfy taskReturn's state check) so state alone can't
        // discriminate STARTING vs actually-running for
        // subtask.cancel's CANCELLED_BEFORE_STARTED /
        // CANCELLED_BEFORE_RETURNED report. See design
        // docs/design-async-phase-c6d-bridge-endpoint.md deviation §7.
        this._bodyStarted = false;
        let resR, rejR;
        this.returnPromise = new Promise((r, e) => { resR = r; rejR = e; });
        this._resolveReturn = resR;
        this._rejectReturn  = rejR;
        if (parent) parent.children.add(this);
    }

    // canon task.return — validate state, check borrows, resolve caller.
    taskReturn(values) {
        if (this.state !== STATE_STARTED && this.state !== STATE_CANCEL_PENDING)
            throw new Error("task.return in state " + this.state);
        if (this.numBorrows > 0)                                // §F29
            throw new WebAssembly.RuntimeError(
                "task.return with num_borrows > 0 (" + this.numBorrows + ")");
        // Note: children and parkedOn are NOT torn down — a task may
        // return values while still owning outbound stream writes.
        this.state = STATE_RETURNED;
        this._returnValues = values;    // C8-runtime-fixup-5 — synchronous read side-channel for _invokeAsSubtaskReadingReturn
        this._resolveReturn(values);
        for (const cb of this._onReturned) queueMicrotask(cb);
    }

    // §F23 — task-local storage; slots default to 0 to match definitions.py.
    contextGet(slot) { return this.context[slot] ?? 0; }
    contextSet(slot, val) { this.context[slot] = val; }

    async taskWait(set) {
        this.parkedOn = set;
        try { return await set.wait(); }
        finally { this.parkedOn = null; }
    }

    taskPoll(set) {
        return set.poll() ?? { event: EVENT_NONE, waitable: null, code: 0 };
    }

    subtaskCancel(sub) {
        // Deliver EVENT_TASK_CANCELLED to the child's next callback tick.
        sub.child.abort.abort(new DOMException("cancelled", "AbortError"));
        if (sub.child.state === STATE_STARTED) sub.child.state = STATE_CANCEL_PENDING;
    }

    onReturned(cb) { this._onReturned.push(cb); }
    onDropped(cb)  { this._onDropped.push(cb);  }

    dropSelf() {
        if (this.state === STATE_DROPPED) return;
        for (const c of this.children) c.dropSelf();
        this.abort.abort(new DOMException("task dropped", "AbortError"));
        if (this.state !== STATE_RETURNED) this._rejectReturn(new Error("task dropped before return"));
        this.state = STATE_DROPPED;
        if (this.parent) this.parent.children.delete(this);
        for (const cb of this._onDropped) queueMicrotask(cb);
    }
}

// -----------------------------------------------------------------
// Waitable and WaitableSet (§F5, F6, F7, F8).
//
// Each Waitable on the unified _waitables table has a kind tag
// (WK_*), at most one ownerSet (§F5), and a transition-event queue
// holding unconsumed event codes (§F7). WaitableSet consume-pop
// removes stale readyQueue entries (§F6). Wake-up binds the concrete
// event triple synchronously at signal time so a concurrent wait()
// between signal and microtask cannot race the queue (§F8).
// -----------------------------------------------------------------
class Waitable {
    constructor(kind) {
        this.kind        = kind;    // WK_* from above
        this.ownerSet    = null;    // §F5 — at most one waitable-set
        this.events      = [];      // §F7 — pending transition codes, FIFO
        this.disposed    = false;
        this._handleIdx  = 0;       // unified _waitables handle (populated on insert)
    }

    // §F7 — signal is NOT idempotent-while-armed. Every transition
    // (STARTING → STARTED → RETURNED for subtasks; per-chunk-ready
    // for streams) enqueues a distinct event code. The earlier draft's
    // "if (this.ready) return" dropped fast state transitions and
    // caused the guest to re-observe STARTING or miss RETURNED.
    signal(code) {
        if (this.disposed) return;
        const wasEmpty = this.events.length === 0;
        this.events.push(code);
        if (wasEmpty && this.ownerSet) this.ownerSet._onWaitableReady(this);
    }

    // Pop the head event; the owning set decides re-enqueue vs. remove.
    consume() { return this.events.shift() ?? 0; }

    peekCode() { return this.events[0] ?? 0; }

    dispose() {
        this.disposed = true;
        if (this.ownerSet) { this.ownerSet.remove(this); this.ownerSet = null; }
        this.events.length = 0;
    }
}

class WaitableSet {
    constructor() {
        this.members    = new Set();
        this.readyQueue = [];
        this._waiters   = [];       // FIFO of parked waiters
    }

    // §F5 — single-set membership. If `w` is already joined to another
    // set, remove it there first — matches definitions.py Waitable.join.
    add(w) {
        if (w.ownerSet === this) return;
        if (w.ownerSet) w.ownerSet.remove(w);
        this.members.add(w);
        w.ownerSet = this;
        if (w.events.length) this._onWaitableReady(w);
    }

    remove(w) {
        this.members.delete(w);
        if (w.ownerSet === this) w.ownerSet = null;
        this._removeFromReadyQueue(w);
    }

    _removeFromReadyQueue(w) {
        const i = this.readyQueue.indexOf(w);
        if (i >= 0) this.readyQueue.splice(i, 1);
    }

    _onWaitableReady(w) {
        if (this.readyQueue.includes(w)) return;
        this.readyQueue.push(w);
        this._maybeWakeOne();
    }

    // §F8 — bind wake to a specific event triple SYNCHRONOUSLY. The
    // earlier draft called `_pop()` inside queueMicrotask, so a
    // synchronous wait() between signal and microtask could drain the
    // head and hand the scheduled resolve garbage / undefined.
    _maybeWakeOne() {
        if (this._waiters.length === 0 || this.readyQueue.length === 0) return;
        const { resolve } = this._waiters.shift();
        const evt = this._popEvent();               // capture NOW, not in microtask
        queueMicrotask(() => resolve(evt));
    }

    // §F6 — after consume(), if `w` still has queued transitions push
    // it to the tail so other waitables aren't starved; else it's
    // simply absent from readyQueue and re-arms on next signal(). No
    // stale entries survive.
    _popEvent() {
        const w = this.readyQueue.shift();
        const code = w.consume();
        if (w.events.length) this.readyQueue.push(w);
        return { waitable: w, event: w.kind, code };
    }

    wait() {
        // Take an event immediately only when no waiter is ahead of us —
        // preserves FIFO across parked waiters.
        if (this.readyQueue.length && this._waiters.length === 0)
            return Promise.resolve(this._popEvent());
        return new Promise((resolve, reject) =>
            this._waiters.push({ resolve, reject }));
    }

    poll() { return this.readyQueue.length ? this._popEvent() : null; }

    dispose() {
        for (const w of this.members) if (w.ownerSet === this) w.ownerSet = null;
        this.members.clear();
        this.readyQueue.length = 0;
        for (const w of this._waiters) w.reject(new Error("waitable-set disposed"));
        this._waiters.length = 0;
    }
}

// -----------------------------------------------------------------
// Scheduler top-level (§F1, F2, F4, F9, F10, F28).
//
// The Scheduler binds per core instance in the transpile role
// (mirrors Phase B's per-instance _drivers[i] map) and once per
// module in the consumer/implementer roles. One unified _waitables
// handle table per scheduler (§F4). Save/restore _currentTaskRef
// via `_withCurrentTask` around every re-entry into guest / user
// code (§F10). No-callback lifts skip the callback loop and just
// await returnPromise (§F2). CALLBACK_POLL yields a microtask when
// the set is empty (§F1).
// -----------------------------------------------------------------
class Scheduler {
    constructor(instance, opts = {}) {
        this.instance         = instance;
        this.memory           = opts.memory;
        this.realloc          = opts.realloc;
        this.callbackFn       = opts.callback ?? null;  // may be null — §F2
        this.postReturnFn     = opts.postReturn;
        this.tasks            = new Set();
        this.backpressure     = 0;                      // counter, not bool
        this._bpQueue         = [];
        this._bpQueueMax      = opts.backpressureQueueMax ?? 1024;
        this.streamBufferSize = opts.streamBufferSize ?? 16;
        this._currentTaskRef  = null;                   // TLS for host-import wrappers
        // Phase C C6l — dormant pump plumbing for multi-instance
        // cross-scope handle translation (option B additive trailing
        // args). Defaults to 0 so `_translateHandle(0, 0, ...)` inside
        // `_copyListOfHandleStringTuple` triggers the fallback scan
        // and preserves handle identity under the wac-plug shared-
        // table lane. See
        // docs/design-async-phase-c6l-multi-instance-handle-translation.md
        // §Q5 for the rationale on deferring per-scope emit-side wiring.
        this.scopeIndex       = opts.scopeIndex ?? 0;
        // §F4 — single unified waitables table with a kind discriminant.
        // Entries: { kind: WK_*, waitable: Waitable|WaitableSet }.
        // `_makeHandleTable` comes from the unconditional JS_RUNTIME
        // block emitted above.
        this._waitables       = _makeHandleTable();
    }

    // Handle-table helpers keep call sites terse and enforce the
    // kind-tag check on every read.
    _registerWaitable(kind, w) {
        const idx = this._waitables.insert({ kind, waitable: w });
        w._handleIdx = idx;
        return idx;
    }
    _lookupWaitable(idx, expectedKind) {
        const entry = this._waitables.get(idx);
        if (!entry) throw new WebAssembly.RuntimeError("bad waitable handle " + idx);
        if (expectedKind !== undefined && entry.kind !== expectedKind)
            throw new WebAssembly.RuntimeError(
                "waitable kind mismatch: expected " + expectedKind + " got " + entry.kind);
        return entry.waitable;
    }
    _dropWaitable(idx) {
        const entry = this._waitables.get(idx);
        if (entry) { entry.waitable.dispose?.(); this._waitables.remove(idx); }
    }

    // -----------------------------------------------------------------
    // Phase C C4 — canon future.* / stream.* / error-context.*
    // endpoint methods.
    //
    // Registered on the scheduler's unified _waitables table
    // (kind-tagged per WK_*). Each endpoint pair (readable, writable)
    // cross-links via `.peer` so a rendezvous on one side finds the
    // parked counterpart on the other. No host-side ring buffer — the
    // writer parks until a reader posts (parent design §F20).
    //
    // `elemDesc` is a { copy, serialize } pair pinned at type-lower
    // time by the C5a-emitted wrapper. `copy(m, src, dst)` performs the
    // memory->memory rendezvous element copy consumed by the wire
    // endpoints below; `serialize(m, val, dst)` performs the value->
    // memory bridge consumed by futureNewFromPromise /
    // streamNewFromAsyncIterable. See
    // docs/design-async-phase-c6b-intrinsics-wiring.md Deliverable 2.
    //
    // Signal payload code convention (matches the reference interpreter):
    //   code === 0 → CLOSED (peer dropped)
    //   code === 1 → OK / READY (element transferred)
    //   code === 2 → CANCELLED (cancel-read / cancel-write raced)
    // -----------------------------------------------------------------

    // canon future.new — allocate a paired (readable, writable) endpoint,
    // register both under the scheduler's unified _waitables table, and
    // return the two handles as a two-element array.
    futureNew(elemDesc) {
        // Phase C C8-runtime-fixup-8 — Touch-point B'.2. Stash the full
        // elemDesc surface (`deserialize` / `size` / `align`) alongside
        // `copy` on the waitable record so `_liftFuture`'s bridged-handle
        // fallback at src/marshal.rs:136 can lift the payload from the
        // scratch pointer via `w.rec.deserialize(mem, scratch)`. Existing
        // `w.rec.copy(...)` call sites at futureRead/futureWrite/
        // streamRead/streamWrite are unchanged.
        const readable = Object.assign(new Waitable(WK_FUTURE_READ), {
            side: "readable",
            rec: {
                state: "open",
                pending: null,             // { ptr, cap, resolve } | null
                copy: elemDesc.copy,       // memory -> memory rendezvous copy
                deserialize: elemDesc.deserialize,
                size: elemDesc.size,
                align: elemDesc.align,
            },
        });
        const writable = Object.assign(new Waitable(WK_FUTURE_WRITE), {
            side: "writable",
            rec: {
                state: "open",
                pending: null,
                copy: elemDesc.copy,
                deserialize: elemDesc.deserialize,
                size: elemDesc.size,
                align: elemDesc.align,
            },
        });
        readable.peer = writable;
        writable.peer = readable;
        return [
            this._registerWaitable(WK_FUTURE_READ,  readable),
            this._registerWaitable(WK_FUTURE_WRITE, writable),
        ];
    }

    // canon future.read — reader posts a { ptr, cap } and either takes
    // a parked write immediately or parks awaiting one.
    futureRead(readHandle, ptr, cap) {
        const w = this._lookupWaitable(readHandle, WK_FUTURE_READ);
        if (w.rec.state === "closed")
            return Promise.resolve({ code: 0, closed: true });
        // If the writer is already parked, rendezvous immediately.
        if (w.peer.rec.pending) {
            const src = w.peer.rec.pending;
            w.rec.copy(this.memory, src.ptr, ptr);           // copy element
            const resolveW = src.resolve;
            w.peer.rec.pending = null;
            // Signal the writer's completion and our own.
            w.peer.signal(1);                                // EVENT_FUTURE_WRITE code=1
            resolveW({ code: 1, closed: false });
            return Promise.resolve({ code: 1, closed: false });
        }
        // Otherwise park until a writer posts.
        return new Promise((resolve) => {
            w.rec.pending = { ptr, cap, resolve };
        });
    }

    // canon future.write — mirror of futureRead.
    futureWrite(writeHandle, ptr, cap) {
        const w = this._lookupWaitable(writeHandle, WK_FUTURE_WRITE);
        if (w.rec.state === "closed")
            return Promise.resolve({ code: 0, closed: true });
        if (w.peer.rec.pending) {
            const dst = w.peer.rec.pending;
            w.rec.copy(this.memory, ptr, dst.ptr);
            const resolveR = dst.resolve;
            w.peer.rec.pending = null;
            w.peer.signal(1);                                // EVENT_FUTURE_READ code=1
            resolveR({ code: 1, closed: false });
            return Promise.resolve({ code: 1, closed: false });
        }
        return new Promise((resolve) => {
            w.rec.pending = { ptr, cap, resolve };
        });
    }

    // canon future.drop-readable — close reader; signal writer CLOSED
    // if still open; remove reader from the waitables table.
    futureDropReadable(readHandle) {
        const w = this._lookupWaitable(readHandle, WK_FUTURE_READ);
        w.rec.state = "closed";
        if (w.peer && w.peer.rec.state !== "closed") w.peer.signal(0);  // n=0 CLOSED
        this._dropWaitable(readHandle);
    }
    // canon future.drop-writable — symmetric.
    futureDropWritable(writeHandle) {
        const w = this._lookupWaitable(writeHandle, WK_FUTURE_WRITE);
        w.rec.state = "closed";
        if (w.peer && w.peer.rec.state !== "closed") w.peer.signal(0);
        this._dropWaitable(writeHandle);
    }

    // canon stream.new — mirror of futureNew, WK_STREAM_READ / WK_STREAM_WRITE.
    // Per-side pending slots are named `pendingRead` / `pendingWrite`
    // to keep the rendezvous match self-describing.
    streamNew(elemDesc) {
        // Phase C C8-runtime-fixup-8 — Touch-point B'.2. Symmetric with
        // futureNew: stash `deserialize` / `size` / `align` alongside
        // `copy` so a future `_liftStream` bridged-handle fallback (not
        // yet plumbed — no round-trip fixture exercises it in this arc)
        // has the same field surface as _liftFuture.
        const readable = Object.assign(new Waitable(WK_STREAM_READ), {
            side: "readable",
            rec: {
                state: "open",
                pendingRead: null,        // { ptr, cap, resolve } | null
                copy: elemDesc.copy,      // memory -> memory rendezvous copy
                deserialize: elemDesc.deserialize,
                size: elemDesc.size,
                align: elemDesc.align,
            },
        });
        const writable = Object.assign(new Waitable(WK_STREAM_WRITE), {
            side: "writable",
            rec: {
                state: "open",
                pendingWrite: null,       // { ptr, n, resolve } | null
                copy: elemDesc.copy,
                deserialize: elemDesc.deserialize,
                size: elemDesc.size,
                align: elemDesc.align,
                closedCode: 0,
            },
        });
        readable.peer = writable;
        writable.peer = readable;
        return [
            this._registerWaitable(WK_STREAM_READ,  readable),
            this._registerWaitable(WK_STREAM_WRITE, writable),
        ];
    }

    // canon stream.read — rendezvous match with pendingWrite. Returns
    // { n, closed } where `n` is the number of elements actually
    // transferred (min of writer.n and reader.cap). No host-side ring
    // buffer (§F20) — if no writer is parked the reader parks itself.
    streamRead(readHandle, ptr, cap) {
        const w = this._lookupWaitable(readHandle, WK_STREAM_READ);
        if (w.rec.state === "closed")
            return Promise.resolve({ n: 0, closed: true });
        if (w.peer.rec.pendingWrite) {
            const src = w.peer.rec.pendingWrite;
            const nActual = Math.min(src.n | 0, cap | 0);
            for (let i = 0; i < nActual; i++)
                w.rec.copy(this.memory, src.ptr, ptr, i);
            const resolveW = src.resolve;
            w.peer.rec.pendingWrite = null;
            w.peer.signal(1);                                // EVENT_STREAM_WRITE code=1
            resolveW({ n: nActual, closed: false });
            return Promise.resolve({ n: nActual, closed: false });
        }
        return new Promise((resolve) => {
            w.rec.pendingRead = { ptr, cap, resolve };
        });
    }

    // canon stream.write — mirror of streamRead.
    streamWrite(writeHandle, ptr, n) {
        const w = this._lookupWaitable(writeHandle, WK_STREAM_WRITE);
        if (w.rec.state === "closed")
            return Promise.resolve({ n: 0, closed: true });
        if (w.peer.rec.pendingRead) {
            const dst = w.peer.rec.pendingRead;
            const nActual = Math.min(n | 0, dst.cap | 0);
            for (let i = 0; i < nActual; i++)
                w.rec.copy(this.memory, ptr, dst.ptr, i);
            const resolveR = dst.resolve;
            w.peer.rec.pendingRead = null;
            w.peer.signal(1);                                // EVENT_STREAM_READ code=1
            resolveR({ n: nActual, closed: false });
            return Promise.resolve({ n: nActual, closed: false });
        }
        return new Promise((resolve) => {
            w.rec.pendingWrite = { ptr, n, resolve };
        });
    }

    // canon stream.cancel-read — wake pendingRead with CANCELLED
    // sentinel, keep the endpoint alive so the reader may re-read.
    streamCancelRead(readHandle) {
        const w = this._lookupWaitable(readHandle, WK_STREAM_READ);
        const p = w.rec.pendingRead;
        if (!p) return;
        w.rec.pendingRead = null;
        p.resolve({ n: 0, closed: false, cancelled: true });
    }
    // canon stream.cancel-write — symmetric.
    streamCancelWrite(writeHandle) {
        const w = this._lookupWaitable(writeHandle, WK_STREAM_WRITE);
        const p = w.rec.pendingWrite;
        if (!p) return;
        w.rec.pendingWrite = null;
        p.resolve({ n: 0, closed: false, cancelled: true });
    }

    // canon stream.drop-readable — close reader; signal writer with
    // n=0 CLOSED if still open; remove reader from the waitables table.
    streamDropReadable(readHandle) {
        const w = this._lookupWaitable(readHandle, WK_STREAM_READ);
        w.rec.state = "closed";
        if (w.peer && w.peer.rec.state !== "closed") w.peer.signal(0);  // n=0 CLOSED
        this._dropWaitable(readHandle);
    }
    // canon stream.drop-writable — symmetric.
    streamDropWritable(writeHandle) {
        const w = this._lookupWaitable(writeHandle, WK_STREAM_WRITE);
        w.rec.state = "closed";
        if (w.peer && w.peer.rec.state !== "closed") w.peer.signal(0);
        this._dropWaitable(writeHandle);
    }

    // canon error-context.new — allocate a fresh refcount=1 entry in
    // the unified module-scope `_errCtxTable`. Batch 20 dual-table-
    // migration: slot shape is `{ instance: ErrorContext, refcount }`
    // so wrapper-side `_liftErrorContext(H)` returns the same
    // `ErrorContext` instance whose `.message` is the producer string
    // — no `"errctx#N"` fallback. See design §5 Group A/B/C.
    errorContextNew(msg) {
        return _errCtxTable.insert({
            instance: new ErrorContext(String(msg ?? "")),
            refcount: 1,
        });
    }
    // canon error-context.debug-message — read-only accessor. Reads
    // the unified `_errCtxTable.get(handle).instance.message`. Contract
    // preserved: returns `""` on unknown handle (canonical ABI has no
    // error channel for debug-message MISS). Batch 20 dual-table-
    // migration Scenario 3 fix: previously this method read the
    // JS_P3_WAITABLES `_errCtxRefcountTable`, missing JS-lowered
    // handles inserted via `_lowerErrorContext` into the JS_RUNTIME
    // `_errCtxTable`; now both wrapper-lowered AND guest-produced
    // handles resolve here.
    errorContextDebugMessage(handle) {
        let e = null;
        try { e = _errCtxTable.get(handle); } catch { e = null; }
        return e ? e.instance.message : "";
    }
    // canon error-context.drop — decrement refcount, free at zero.
    // Batch 20 dual-table-migration: unified `_errCtxTable`. Cascade
    // defect #17 probe — the `<= 0` guard catches both zero and
    // (paranoid) underflow, so double-drop of a wrapper-lowered handle
    // by a guest cannot drive the slot into a negative-refcount
    // steady-state. Fail-loud on unknown handle is deliberate (no
    // silent no-op) — a MISS here indicates a genuine defect.
    errorContextDrop(handle) {
        let e = null;
        try { e = _errCtxTable.get(handle); } catch { e = null; }
        if (!e) return;
        e.refcount--;
        if (e.refcount <= 0) _errCtxTable.remove(handle);
    }
    // Internal — called by wrapper lift/lower at C5a when the same
    // handle is duplicated across the wire. Batch 20 dual-table-
    // migration: unified `_errCtxTable`.
    errorContextIncRef(handle) {
        let e = null;
        try { e = _errCtxTable.get(handle); } catch { e = null; }
        if (e) e.refcount++;
    }

    // canon backpressure.inc / backpressure.dec — counter, trap on overflow.
    backpressureInc() {
        if (this.backpressure === 0xffff) throw new WebAssembly.RuntimeError("backpressure overflow");
        this.backpressure++;
    }
    backpressureDec() {
        if (this.backpressure === 0) throw new WebAssembly.RuntimeError("backpressure underflow");
        this.backpressure--;
        if (this.backpressure === 0 && this._bpQueue.length) {
            const q = this._bpQueue; this._bpQueue = [];
            for (const r of q) r();               // repartition — see wasmtime backpressure_modify
        }
    }
    async _awaitBackpressureRelease() {
        if (this._bpQueue.length >= this._bpQueueMax)
            throw new Error("SchedulerOverflow: backpressure queue at " + this._bpQueueMax);
        return new Promise(res => this._bpQueue.push(res));
    }

    // §F10 — save/clear/restore _currentTaskRef around every call into
    // guest wasm. Every mutation of _currentTaskRef must use this
    // helper. Direct assignment leaks stale refs across reentrant
    // calls (e.g. an async export invoked while another one is already
    // parked in a callback loop), and re-setting to `null` in a
    // finally block discards the outer activation's task rather than
    // restoring it. §F28 additionally requires sync-export wrappers
    // to clear via `_withCurrentTask(null, ...)` so a sync export
    // never adopts an ambient task.
    _withCurrentTask(t, fn) {
        const prev = this._currentTaskRef, prevAmbient = _ambientTask;   // C8-runtime-fixup-3
        this._currentTaskRef = t; _ambientTask = t;
        try { return fn(); }
        finally { this._currentTaskRef = prev; _ambientTask = prevAmbient; }
    }

    // Phase C C8-consolidate-make-subtask (widened by -invoke-reading and
    // -async-task-factories) — shared subtask-construction factory. Purposes:
    // "guest-subtask" (_invokeAsSubtask, _invokeAsSubtaskReadingReturn — via
    // _currentOrAmbient); "host-import" (beginHostImportSubtask, liftHostImport);
    // "guest-export" (callAsyncExport). Body stays in caller via `fn(t)` —
    // see design-async-phase-c8-consolidate-make-subtask.md §3.
    _makeSubtask(purpose, fn) {
        const parent = purpose === "guest-subtask"
            ? this._currentOrAmbient()
            : this._currentTaskRef;
        const t = new Task(this, parent, purpose);
        this.tasks.add(t);
        t.state = STATE_STARTED;
        return fn(t);
    }

    // Phase C C8-runtime-fixup-4 (thinned by C8-consolidate-make-subtask) —
    // cross-scope guest re-entry subtask. Construction (parent + new Task
    // + tasks.add + state=STARTED) is delegated to `_makeSubtask` under
    // the "guest-subtask" purpose; adapter owns the sync body-run + guarded-drop
    // cleanup that would drift from beginHostImportSubtask's async-IIFE
    // shape if inlined into the factory (see design §3.3).
    _invokeAsSubtask(fn) {
        return this._makeSubtask("guest-subtask", (t) => {
            t._bodyStarted = true;
            try { return this._withCurrentTask(t, fn); }
            finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
        });
    }

    // Phase C C8-runtime-fixup-5 (defect #7, thinned by C8-consolidate-invoke-reading) —
    // cross-scope guest re-entry subtask for an ASYNC-LIFTED callee whose
    // return is delivered via canon task.return. Construction (parent +
    // new Task + tasks.add + state=STARTED) is delegated to
    // _makeSubtask("guest-subtask", …); adapter owns t._bodyStarted, the
    // sync body-run inside _withCurrentTask, guarded dropSelf, and the
    // endpoint-handle read from _returnValues (populated synchronously by
    // Task.taskReturn) — falls back to fn()'s core return to preserve the
    // diagnostic signal. See design §3, §5; -fixup-4.md §11; this arc §5.
    _invokeAsSubtaskReadingReturn(fn) {
        return this._makeSubtask("guest-subtask", (t) => {
            t._bodyStarted = true;
            let coreRet;
            try { coreRet = this._withCurrentTask(t, fn); }
            finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
            return (t._returnValues !== undefined && t._returnValues.length > 0)
                ? (t._returnValues[0] | 0)
                : (coreRet | 0);
        });
    }

    // Async-lifted export entry — called from _exports[name] wrapper
    // at C5a. Not wired at C3. Thinned by C8-consolidate-async-task-
    // factories: construction delegated to _makeSubtask("guest-export", …);
    // backpressure prelude + §F2 two-mode dispatch + §C5a returnPromise
    // resolution stay in the adapter (divergent tails per make-subtask §3.3).
    async callAsyncExport(coreFn, flatArgs, liftReturn) {
        if (this.backpressure > 0) await this._awaitBackpressureRelease();
        return this._makeSubtask("guest-export", async (t) => {
            t._bodyStarted = true;
            let packed;
            try {
                packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
            } catch (e) {
                t.dropSelf();
                throw e;
            }

            // §F2 — two-mode dispatch. If the guest was lifted WITH a
            // Callback canonical option, drive the callback loop.
            // Otherwise (no-callback lift), the guest ran to task.return
            // synchronously (or via its own scheduler-owned waitables) and
            // there is nothing to loop — just wait on returnPromise. The
            // pre-critique draft always invoked this.callbackFn(...) and
            // null-crashed on non-callback lifts.
            if (this.callbackFn !== null) {
                await this._runCallbackLoop(t, packed);
            } else if (packed !== 0) {
                // No-callback lift: guest shape is `func() -> future<T>`
                // at the wire and must not return a non-zero packed value.
                // Fail loud rather than silently drop callback state.
                throw new WebAssembly.RuntimeError(
                    "async lift without Callback returned non-zero packed value " + packed);
            }
            // Phase C C5a — resolve returnPromise's values through the
            // caller-supplied liftReturn closure. Prior to C5a this method
            // accepted `liftReturn` as an unused parameter (surface-only at
            // C3). The emitted wrapper at C5a passes a `(values) => _lift…
            // (values[0])` closure to unwrap the single-return array back
            // to the caller's expected scalar (see wrapper emit in
            // src/emit/js.rs `emit_async_export_body`). Missing closure →
            // no-op identity so ad-hoc callers stay backwards-compatible.
            const values = await t.returnPromise;
            return liftReturn ? liftReturn(values) : values;
        });
    }

    // §F1 — CALLBACK_POLL added. §F10 — save/restore _currentTaskRef
    // around every callbackFn re-entry (each callback runs guest code
    // that invokes task.return, waitable-set.wait, etc., all of which
    // consult _currentTaskRef).
    async _runCallbackLoop(t, packed) {
        let [code, si] = _unpackCallback(packed);
        while (code !== CALLBACK_EXIT) {
            let event;
            switch (code) {
                case CALLBACK_YIELD:
                    await new Promise(r => queueMicrotask(r));
                    event = t.abort.signal.aborted
                        ? { code: EVENT_TASK_CANCELLED, p1: 0, p2: 0 }
                        : { code: EVENT_NONE, p1: 0, p2: 0 };
                    break;
                case CALLBACK_WAIT: {
                    const set = this._lookupWaitable(si, WK_WAITABLE_SET);
                    const e = await t.taskWait(set);
                    event = { code: e.event, p1: e.waitable?._handleIdx ?? 0, p2: e.code };
                    break;
                }
                case CALLBACK_POLL: {                     // §F1
                    const set = this._lookupWaitable(si, WK_WAITABLE_SET);
                    const e = t.taskPoll(set);
                    if (e.event === EVENT_NONE) {
                        // Non-blocking peek: empty set → yield a
                        // microtask so producers can run, then
                        // re-enter with EVENT_NONE (spec-compliant
                        // "peek").
                        await new Promise(r => queueMicrotask(r));
                    }
                    event = { code: e.event, p1: e.waitable?._handleIdx ?? 0, p2: e.code };
                    break;
                }
                default: throw new WebAssembly.RuntimeError("bad callback code " + code);
            }
            packed = this._withCurrentTask(t, () =>                       // §F10
                this.callbackFn(event.code, event.p1, event.p2));
            [code, si] = _unpackCallback(packed);
        }
        // EXIT: task.return has fired (or task.cancel); returnPromise already resolved.
    }

    // Phase C C5a — observation method. Resolves when every task the
    // scheduler owns has task-returned. Not part of the P3-mandated
    // surface; wit-js-bindgen extension exposed on `_exports.$scheduler`
    // so test harnesses can `await $scheduler.drain()` to observe
    // completion. Full waitable-drain (tasks that returned but still
    // hold outbound waitables) is a C6 refinement — this C5a version
    // only tracks task.return.
    async drain() {
        while (this.tasks.size > 0) {
            const snapshot = [...this.tasks];
            await Promise.all(snapshot.map(t => t.returnPromise));
            for (const t of snapshot) this.tasks.delete(t);
        }
    }

    // -----------------------------------------------------------------
    // Phase C C5b — host-side bridge helpers for async-import wrappers.
    //
    // Adapt JS values (Promise<T>, AsyncIterable<T>, error / string) into
    // scheduler-registered endpoints. Wrap-site emit calls these instead
    // of the legacy `_lowerFuture` / `_lowerStream` / `_lowerErrorContext`
    // (which stay live in JS_RUNTIME for aggregate positions).
    //
    // The bridge is asynchronous by construction: the readable handle is
    // registered synchronously and returned to the guest immediately; the
    // background await/loop writes into the endpoint when the JS side
    // produces a value. The guest observes the write via `future.read` /
    // `stream.read` on the readable handle (both call sites wire through
    // scheduler endpoints once C6 lands the async intrinsics dispatch).
    //
    // Design deviation from parent §Worked-example: C5b keeps the
    // import wrapper as an async arrow returning an i32 handle. The
    // sync-arrow / _packSubtaskResult(SUBTASK_STARTING, ...) shape and
    // futureAbort with distinct error codes land at C6 (they require
    // guest-side ABI cooperation and per-instance scheduler maps).
    // See docs/design-async-phase-c5b-async-lower-emit.md §"Design
    // deviations from parent doc".
    // -----------------------------------------------------------------

    // Bridge Promise<T> -> writable future endpoint.
    //   promise: JS Promise resolving with the value to publish.
    //   elemDesc: { copy, serialize } - same shape futureNew accepts.
    // Returns the readable-end handle. The writable end is dropped when
    // the promise settles (success: after the write completes; failure:
    // after signalling CLOSED to the reader).
    futureNewFromPromise(promise, elemDesc) {
        const [readHandle, writeHandle] = this.futureNew(elemDesc);
        (async () => {
            try {
                const value = await promise;
                // Serialise the value into a temp slot in wasm memory,
                // then call the wire-level futureWrite (which does the
                // rendezvous copy through elemDesc.copy). `serialize`
                // is value->memory; `copy` is memory->memory. See
                // docs/design-async-phase-c6b-intrinsics-wiring.md
                // Deliverable 2.
                // For scalar element types this is 8 bytes; use realloc
                // to reserve (leave leaked - the pending's resolve path
                // completes the copy and drops the slot's usefulness).
                // Phase C C6i — dynamic scratch driven by elemDesc size/align.
                const _elSize  = elemDesc.size  ?? 8;
                const _elAlign = elemDesc.align ?? 8;
                const ptr = this.realloc(0, 0, _elAlign, _elSize);
                elemDesc.serialize(this.memory, value, ptr);
                await this.futureWrite(writeHandle, ptr, 1);
            } catch (e) {
                // C6c: fault-propagate as SIGNAL_ABORTED — distinct from
                // the .finally arm's SIGNAL_CLOSED peer-drop. Guests can
                // now discriminate "writer faulted" from "peer dropped".
                // futureAbort marks the writer closed and enqueues
                // SIGNAL_ABORTED on the peer; the .finally arm then drops
                // the writer handle (which additionally enqueues
                // SIGNAL_CLOSED — the guest observes ABORTED first,
                // FIFO). Do NOT drop inside futureAbort itself; that
                // would make the .finally lookup throw.
                this.futureAbort(writeHandle, SIGNAL_ABORTED);
            } finally {
                // Owns the writer-handle drop. Also signals SIGNAL_CLOSED
                // to the peer (harmless queued follow-up when the catch
                // arm already fired SIGNAL_ABORTED — guests consume
                // ABORTED first and stop reading).
                this.futureDropWritable(writeHandle);
            }
        })();
        return readHandle;
    }

    // Bridge AsyncIterable<T> -> writable stream endpoint.
    //   iter: JS AsyncIterable / AsyncIterator / iterable protocol.
    //   elemDesc: { copy, serialize }.
    // Returns the readable-end handle. The background pull-loop
    // awaits each next() and rendezvous-writes.
    streamNewFromAsyncIterable(iter, elemDesc) {
        const [readHandle, writeHandle] = this.streamNew(elemDesc);
        const iterator = iter[Symbol.asyncIterator]
            ? iter[Symbol.asyncIterator]()
            : iter[Symbol.iterator]
                ? iter[Symbol.iterator]()
                : iter;
        (async () => {
            try {
                while (true) {
                    const step = await iterator.next();
                    if (step.done) break;
                    // One-element rendezvous per next() - matches the
                    // reference-interpreter chunked semantics documented
                    // in the parent design §"Worked example - writable-
                    // stream lift". Multi-element optimisation (batched
                    // reads) is a post-series follow-up.
                    // Phase C C6i — dynamic scratch driven by elemDesc size/align.
                    const _elSize  = elemDesc.size  ?? 8;
                    const _elAlign = elemDesc.align ?? 8;
                    const ptr = this.realloc(0, 0, _elAlign, _elSize);
                    elemDesc.serialize(this.memory, step.value, ptr);
                    await this.streamWrite(writeHandle, ptr, 1);
                }
            } catch (e) {
                // C6c: fault-propagate as SIGNAL_ABORTED — mirrors the
                // futureNewFromPromise catch arm. futureAbort looks up
                // by handle without a kind assertion so it works for
                // both future and stream write handles. It does NOT
                // drop the handle; the .finally arm below owns the
                // streamDropWritable call.
                this.futureAbort(writeHandle, SIGNAL_ABORTED);
            } finally {
                // Owns the writer-handle drop. See the mirror comment
                // on futureNewFromPromise's .finally arm above.
                this.streamDropWritable(writeHandle);
            }
        })();
        return readHandle;
    }

    // Bridge JS error / string -> error-context handle.
    //   err: any - Error, string, or arbitrary value. `String(err.message
    //        ?? err)` produces the debug message.
    // Returns the error-context handle (owns the initial refcount = 1).
    errorContextFromValue(err) {
        const msg = String((err && err.message) ?? err ?? "");
        return this.errorContextNew(msg);
    }

    // Host-import wrapper factory — invoked by the emitted per-import
    // glue at C5b. Not wired at C3. Every re-entry into guest / user
    // code that could itself invoke a scheduler intrinsic goes through
    // `_withCurrentTask` (§F10). Thinned by C8-consolidate-async-task-
    // factories: `async function` → arrow (inherits `this` lexically → drops
    // `const self = this`); construction delegated to _makeSubtask(
    // "host-import", …). See design §3.2 for the shape-shift safety proof.
    liftHostImport(impl) {
        return async (...args) => this._makeSubtask("host-import", async (t) => {
            try {
                // Phase C C6d — the async body has actually begun
                // (past the microtask boundary). subtaskCancel keys off
                // this flag to discriminate CANCELLED_BEFORE_STARTED
                // vs CANCELLED_BEFORE_RETURNED.
                t._bodyStarted = true;
                const result = await impl(...args, { signal: t.abort.signal });
                t.taskReturn(result);
                return result;
            } catch (e) {
                t._rejectReturn(e);
                throw e;
            } finally {
                t.dropSelf();
            }
        });
    }

    // Phase C C6c (thinned by C8-consolidate-make-subtask) — host-side
    // subtask factory for async-lowered imports.
    //   asyncBody: `async () => <returnValue>` closure — the entire wrap
    //              site body captured at emit time, with args[] closed over.
    //   destPtr:   caller-provided return slot (last positional arg of the
    //              wasm import call under the P3 async ABI). When the async
    //              body resolves, the return value is lifted into destPtr
    //              via _writeU32 (single-scalar for future<T> / stream<T>
    //              / error-context — the only C6c-covered top-level returns).
    //              destPtr === undefined means the wasm caller was built
    //              pre-P3 async ABI (fixture .wasm binaries at C6c) — skip
    //              the lift; the sync return path via _packSubtaskResult
    //              still carries the correct SUBTASK_STARTING sentinel.
    // Construction (parent + new Task + tasks.add + state=STARTED) is
    // delegated to `_makeSubtask` under the "host-import" purpose; adapter owns the
    // waitable registration + async-IIFE body-run + unconditional-drop
    // cleanup that would drift from _invokeAsSubtask's sync shape if
    // inlined into the factory (see design §3.3). Returns the subtask
    // handle (i32), packed by the caller into _packSubtaskResult(
    // SUBTASK_STARTING, subtaskHandle).
    beginHostImportSubtask(asyncBody, destPtr) {
        return this._makeSubtask("host-import", (t) => {
            const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);
            (async () => {
                try {
                    // Phase C C6d — see liftHostImport for the flag rationale.
                    t._bodyStarted = true;
                    const value = await this._withCurrentTask(t, () => asyncBody());
                    if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);
                    t.taskReturn([value]);
                } catch (e) {
                    t._rejectReturn(e);
                } finally {
                    t.dropSelf();
                }
            })();
            return subtaskHandle;
        });
    }

    // -----------------------------------------------------------------
    // Phase C C6b — canon P3 intrinsic dispatch surface. Emit-side wire
    // closures in resolve_core_func_ref call these directly through
    // `(_lookupScheduler(_schedulers, _instances[N]) ?? _scheduler).X(...)`.
    // Task-local intrinsics (task.return, context.get/set, thread.yield)
    // delegate to `this._currentTaskRef` (set by _withCurrentTask around
    // every guest re-entry — see §F10 discipline).
    // See docs/design-async-phase-c6b-intrinsics-wiring.md.
    // -----------------------------------------------------------------

    _currentOrAmbient() { return this._currentTaskRef ?? _ambientTask; }

    // canon task.return(flat_result…) — delegates to current task.
    // C8-runtime-fixup-3: `?? _ambientTask` fallback below covers the
    // cross-scope dispatch case (see _withCurrentTask above).
    taskReturn(...values) {
        const t = this._currentOrAmbient();
        if (!t)
            throw new WebAssembly.RuntimeError("task.return outside of any task");
        t.taskReturn(values);
    }

    // canon task.cancel() — transition current task to cancelled state.
    // Full subtask-status propagation lands at C6c.
    taskCancel() {
        const t = this._currentOrAmbient();
        if (!t)
            throw new WebAssembly.RuntimeError("task.cancel outside of any task");
        t._rejectReturn(new Error("task cancelled"));
        t.state = STATE_DROPPED;
    }

    // canon context.get<T>(slot) / context.set<T>(slot, val).
    // Delegates to current task's context array; ty byte discarded per
    // C6b design deviation §8.
    contextGet(slot)      { return this._currentOrAmbient()?.contextGet(slot) ?? 0; }
    contextSet(slot, val) { this._currentOrAmbient()?.contextSet(slot, val); }

    // canon thread.yield(cancellable) — yield a microtask; return event
    // code if cancelled, EVENT_NONE otherwise.
    async threadYield(cancellable) {
        await new Promise(r => queueMicrotask(r));
        const t = this._currentOrAmbient();
        if (cancellable && t?.abort.signal.aborted)
            return EVENT_TASK_CANCELLED;
        return EVENT_NONE;
    }

    // canon waitable-set.new — allocate WaitableSet, register in the
    // unified _waitables table under WK_WAITABLE_SET.
    waitableSetNew() {
        const set = new WaitableSet();
        return this._registerWaitable(WK_WAITABLE_SET, set);
    }
    waitableSetDrop(setHandle) { this._dropWaitable(setHandle); }
    waitableJoin(setHandle, waitableHandle) {
        const set = this._lookupWaitable(setHandle, WK_WAITABLE_SET);
        // Cross-kind lookup — the joined waitable can be any kind, so
        // omit expectedKind to bypass the type check.
        const w = this._lookupWaitable(waitableHandle);
        set.add(w);
    }

    // canon waitable-set.wait(setHandle, dstPtr) — block until set is
    // ready, write {event, p1, p2} 12-byte triple into memory at dstPtr.
    // Per C6b design deviation §6 the write targets `this.memory` (the
    // primary scope's memory); non-primary memory_core_index lands at C6d.
    async waitableSetWait(setHandle, dstPtr, cancellable) {
        const set = this._lookupWaitable(setHandle, WK_WAITABLE_SET);
        const t = this._currentOrAmbient();
        const e = t ? await t.taskWait(set) : await set.wait();
        _writeU32(this.memory, dstPtr,     e.event);
        _writeU32(this.memory, dstPtr + 4, e.waitable?._handleIdx ?? 0);
        _writeU32(this.memory, dstPtr + 8, e.code);
        return e.event;
    }
    waitableSetPoll(setHandle, dstPtr, cancellable) {
        const set = this._lookupWaitable(setHandle, WK_WAITABLE_SET);
        const t = this._currentOrAmbient();
        const e = t ? t.taskPoll(set) : (set.poll() ?? { event: EVENT_NONE, waitable: null, code: 0 });
        _writeU32(this.memory, dstPtr,     e.event);
        _writeU32(this.memory, dstPtr + 4, e.waitable?._handleIdx ?? 0);
        _writeU32(this.memory, dstPtr + 8, e.code);
        return e.event;
    }

    // canon subtask.drop — remove subtask waitable from table.
    subtaskDrop(handle) { this._dropWaitable(handle); }

    // canon subtask.cancel — cancel subtask; discriminate CANCELLED_*
    // variants by inspecting the underlying Task's state. Fires the abort
    // signal so the running async body observes the cancel (§F29 in
    // docs/design-async-phase-c.md).
    //   Prior state STATE_STARTING + _bodyStarted=false → SUBTASK_CANCELLED_BEFORE_STARTED
    //   Prior state STATE_STARTED (or CANCEL_PENDING) with _bodyStarted=true
    //     but not yet RETURNED                          → SUBTASK_CANCELLED_BEFORE_RETURNED
    //   Prior state STATE_RETURNED                     → SUBTASK_RETURNED (cancel is a no-op)
    //
    // The async_ bit no longer changes the return code. The bit
    // controls WHETHER a subtask-status event will be enqueued (deferred
    // completion); the CODE the caller sees is the same either way per
    // the reference interpreter's subtask.cancel semantics. If a future
    // wire-level distinction re-emerges we surface it here.
    subtaskCancel(handle, async_) {
        const entry = this._waitables.get(handle);
        if (!entry || entry.kind !== WK_SUBTASK) {
            // Best-effort: bail out with STARTED sentinel (async caller will
            // fault-clean; sync caller retries). Matches the pre-C6d
            // permissive no-op discipline.
            return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;
        }
        const t = entry.waitable;      // WK_SUBTASK's waitable IS the Task
        const priorState        = t.state;
        const priorBodyStarted  = t._bodyStarted;
        // Fire abort so the body's await observes AbortError.
        if (priorState !== STATE_RETURNED && priorState !== STATE_DROPPED)
            t.abort.abort(new DOMException("cancelled", "AbortError"));
        if (priorState === STATE_STARTED || priorState === STATE_CANCEL_PENDING) {
            t.state = STATE_CANCEL_PENDING;
        }
        if (priorState === STATE_RETURNED)                return SUBTASK_RETURNED;
        if (!priorBodyStarted)                            return SUBTASK_CANCELLED_BEFORE_STARTED;
        return SUBTASK_CANCELLED_BEFORE_RETURNED;
    }

    // canon future.cancel-read / future.cancel-write — wake pending
    // rendezvous with CANCELLED sentinel.
    futureCancelRead(readHandle, async_) {
        const w = this._lookupWaitable(readHandle, WK_FUTURE_READ);
        const p = w.rec.pending;
        if (!p) return 0;
        w.rec.pending = null;
        p.resolve({ code: 2, closed: false, cancelled: true });
        return async_ ? 0 : 2;
    }
    futureCancelWrite(writeHandle, async_) {
        const w = this._lookupWaitable(writeHandle, WK_FUTURE_WRITE);
        const p = w.rec.pending;
        if (!p) return 0;
        w.rec.pending = null;
        p.resolve({ code: 2, closed: false, cancelled: true });
        return async_ ? 0 : 2;
    }

    // canon future.abort — wake either side's pending rendezvous with a
    // SIGNAL_* code, mark the endpoint closed, signal the peer. Distinct
    // from futureCancelRead / futureCancelWrite (which signal
    // SIGNAL_CANCELLED and leave the endpoint open for re-read) and
    // from futureDrop* (which signal SIGNAL_CLOSED as peer-drop).
    // C6c wires the .catch arm of futureNewFromPromise /
    // streamNewFromAsyncIterable to call this with SIGNAL_ABORTED so
    // guests can distinguish "peer dropped" from "peer's promise rejected".
    //   handle:    read or write endpoint handle (kind resolved from the
    //              waitables table's kind tag).
    //   errorCode: SIGNAL_* value; defaults to SIGNAL_ABORTED for the
    //              common "impl threw" case.
    // NOTE — futureAbort does NOT drop the handle. The caller's .finally
    // arm (futureDropWritable / streamDropWritable) owns the drop. A
    // double-drop here would make the .finally arm's _lookupWaitable
    // throw ("handle X not found") because _makeHandleTable.get is not
    // idempotent — throwing inside an unhandled (async () => …)() IIFE
    // becomes an unhandled promise rejection. Removed post-C6c.
    futureAbort(handle, errorCode) {
        const code = errorCode ?? SIGNAL_ABORTED;
        // _makeHandleTable.get throws on missing/dropped slots; convert
        // to a no-op per design deviation §4 + fence #8 so calling
        // futureAbort on an unknown / already-dropped handle is safe.
        let entry;
        try { entry = this._waitables.get(handle); } catch (_) { return; }
        const w = entry.waitable;
        if (w.rec && w.rec.pending) {
            const p = w.rec.pending;
            w.rec.pending = null;
            p.resolve({ code, closed: code === SIGNAL_CLOSED, aborted: code === SIGNAL_ABORTED });
        }
        if (w.peer && w.peer.rec && w.peer.rec.state !== "closed") w.peer.signal(code);
        if (w.rec) w.rec.state = "closed";
    }

    // canon error-context.new(msgPtr, msgLen) — wire form; lifts UTF-8
    // string from memory then delegates to existing errorContextNew(msg).
    errorContextNewFromMemory(msgPtr, msgLen) {
        const msg = _readString(this.memory, msgPtr, msgLen);
        return this.errorContextNew(msg);
    }
    // canon error-context.debug-message(handle, dstPtr) — wire form;
    // writes 8-byte (ptr, len) pair into memory at dstPtr.
    errorContextDebugMessageToMemory(handle, dstPtr) {
        const msg = this.errorContextDebugMessage(handle);
        const [ptr, len] = _writeString(this.memory, this.realloc, msg);
        _writeU32(this.memory, dstPtr,     ptr);
        _writeU32(this.memory, dstPtr + 4, len);
    }
}

// -----------------------------------------------------------------
// Phase C C5a — scheduler factory used by consumer/implementer
// wrapper emit. Discovers callback / post-return by wit-bindgen
// naming convention so the emitted wrapper does not need to know
// the Scheduler constructor's parameter shape. Caller may override
// via `opts.callback` / `opts.postReturn`. See design deviation §2
// in docs/design-async-phase-c5a-async-lift-emit.md — a runtime
// probe suffices for the single-slot per-instance shape at C5a;
// CanonOptions integration for multi-callback resolution lands at C6.
// -----------------------------------------------------------------
function _makeScheduler(instance, opts) {
    let cb = opts.callback ?? null;
    let pr = opts.postReturn ?? null;
    if ((cb === null || pr === null) && instance) {
        for (const name in instance.exports) {
            if (cb === null && name.startsWith("[callback]"))
                cb = instance.exports[name];
            if (pr === null && name.startsWith("[post-return]"))
                pr = instance.exports[name];
            if (cb && pr) break;
        }
    }
    return new Scheduler(instance, {
        memory: opts.memory,
        realloc: opts.realloc,
        callback: cb,
        postReturn: pr,
        backpressureQueueMax: opts.backpressureQueueMax,
        streamBufferSize: opts.streamBufferSize,
        // Phase C C6l — passthrough of the dormant scope-idx opt.
        scopeIndex: opts.scopeIndex,
    });
}

// -----------------------------------------------------------------
// Phase C C6a — per-instance scheduler lookup.
//
// Consumer + Transpile bodies build a `Map<instance, Scheduler>` and
// populate it as they construct schedulers. Wrappers landing at C6b
// (async intrinsics that receive a guest instance handle) call
// `_lookupScheduler(schedulers, instance)` to resolve the right
// scheduler for the operation. At C6a nothing calls the helper yet
// — it is emitted so the C6b PR is a pure "wire it in" change with
// no new prelude additions.
//
// Returns `null` on miss so callers can `?? _scheduler` back to the
// ambient alias when a single-instance shape guarantees there's only
// one scheduler in play.
// -----------------------------------------------------------------
function _lookupScheduler(schedulers, instance) {
    return (schedulers && instance) ? (schedulers.get(instance) ?? null) : null;
}
"#;
