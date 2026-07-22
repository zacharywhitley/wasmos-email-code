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
"#;
