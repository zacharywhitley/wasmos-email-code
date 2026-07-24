// ComponentValue codec for wasmcm:host/component-runtime.invoke.
//
// Wire format matches wasm-cm/hosts/rust-cm/src/codec.rs byte-for-byte:
//   frame:      [u32 total_bytes] [u32 count] [encoded_value * count]
//   per-value:  [u32 tag] [payload]  (23 tags, LE, no padding)
//   string:     [u32 len] [utf8 bytes]
//   bytes:      TAG_LIST + [u32 count] + N × (TAG_U8 + u8)

const TAG_BOOL = 0;
const TAG_S8 = 1;
const TAG_U8 = 2;
const TAG_U16 = 4;
const TAG_S32 = 5;
const TAG_U32 = 6;
const TAG_S64 = 7;
const TAG_U64 = 8;
const TAG_F32 = 9;
const TAG_F64 = 10;
const TAG_CHAR = 11;
const TAG_STRING = 12;
const TAG_LIST = 13;
const TAG_RECORD = 14;
const TAG_TUPLE = 15;
const TAG_VARIANT = 16;
const TAG_OPTION = 17;
const TAG_RESULT = 18;
const TAG_FLAGS = 19;
const TAG_ENUM = 20;
const TAG_OWN = 21;
const TAG_BORROW = 22;

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8", { fatal: true });

export class CodecError extends Error {
    constructor(kind, message) {
        super(message);
        this.name = "CodecError";
        this.kind = kind;
    }
}

/**
 * Encode a Value list into a runtime-guest frame. Returns Uint8Array.
 * Empty input returns a zero-length buffer — caller passes (0, 0) to
 * wasmcm_call_export_v2 in that case.
 */
export function encodeFrame(values) {
    if (values.length === 0) return new Uint8Array(0);
    const chunks = [];
    const header = new Uint8Array(8);
    // total_bytes patched last; count now.
    writeU32LE(header, 4, values.length);
    chunks.push(header);
    for (const v of values) {
        encodeValue(chunks, v);
    }
    // Concatenate + patch total_bytes.
    const total = chunks.reduce((s, c) => s + c.byteLength, 0);
    const buf = new Uint8Array(total);
    let off = 0;
    for (const c of chunks) {
        buf.set(c, off);
        off += c.byteLength;
    }
    writeU32LE(buf, 0, total);
    return buf;
}

/**
 * Decode a runtime-guest frame into a Value list.
 * Accepts Uint8Array. Throws CodecError on shape errors.
 */
export function decodeFrame(bytes) {
    if (bytes.byteLength < 8) {
        throw new CodecError("invalid", `frame smaller than 8-byte header: ${bytes.byteLength} bytes`);
    }
    const total = readU32LE(bytes, 0);
    if (total > bytes.byteLength) {
        throw new CodecError("invalid", `frame total_bytes=${total} exceeds buffer len=${bytes.byteLength}`);
    }
    const cur = { pos: 4 };
    const count = readU32LEAdv(bytes, cur);
    const out = [];
    for (let i = 0; i < count; i++) {
        out.push(decodeValue(bytes, cur));
    }
    return out;
}

function encodeValue(chunks, v) {
    switch (v.tag) {
        case "v-i32":
            chunks.push(tagAndBytes(TAG_S32, i32Bytes(v.val)));
            break;
        case "v-i64":
            chunks.push(tagAndBytes(TAG_S64, i64Bytes(v.val)));
            break;
        case "v-f32":
            chunks.push(tagAndBytes(TAG_F32, f32Bytes(v.val)));
            break;
        case "v-f64":
            chunks.push(tagAndBytes(TAG_F64, f64Bytes(v.val)));
            break;
        case "v-string": {
            const bytes = utf8Encoder.encode(v.val);
            const buf = new Uint8Array(4 + 4 + bytes.byteLength);
            writeU32LE(buf, 0, TAG_STRING);
            writeU32LE(buf, 4, bytes.byteLength);
            buf.set(bytes, 8);
            chunks.push(buf);
            break;
        }
        case "v-bytes": {
            const src = v.val ?? [];
            const buf = new Uint8Array(4 + 4 + src.length * 5);
            writeU32LE(buf, 0, TAG_LIST);
            writeU32LE(buf, 4, src.length);
            let o = 8;
            for (const b of src) {
                writeU32LE(buf, o, TAG_U8);
                buf[o + 4] = b & 0xff;
                o += 5;
            }
            chunks.push(buf);
            break;
        }
        case "v-null": {
            const buf = new Uint8Array(5);
            writeU32LE(buf, 0, TAG_OPTION);
            buf[4] = 0;
            chunks.push(buf);
            break;
        }
        default:
            throw new CodecError("invalid", `unknown Value tag: ${v.tag}`);
    }
}

function decodeValue(bytes, cur) {
    const tag = readU32LEAdv(bytes, cur);
    switch (tag) {
        case TAG_S32:
            return { tag: "v-i32", val: readI32LEAdv(bytes, cur) };
        case TAG_S64:
            return { tag: "v-i64", val: readI64LEAdv(bytes, cur) };
        case TAG_F32:
            return { tag: "v-f32", val: readF32LEAdv(bytes, cur) };
        case TAG_F64:
            return { tag: "v-f64", val: readF64LEAdv(bytes, cur) };
        case TAG_STRING: {
            const len = readU32LEAdv(bytes, cur);
            check(cur.pos + len <= bytes.byteLength, "string payload truncated");
            const s = utf8Decoder.decode(bytes.subarray(cur.pos, cur.pos + len));
            cur.pos += len;
            return { tag: "v-string", val: s };
        }
        case TAG_LIST:
            return decodeList(bytes, cur);
        case TAG_OPTION: {
            const disc = readU8Adv(bytes, cur);
            if (disc === 0) return { tag: "v-null" };
            if (disc === 1) return decodeValue(bytes, cur);
            throw new CodecError("invalid", `invalid option discriminant: ${disc}`);
        }
        case TAG_BOOL: {
            const b = readU8Adv(bytes, cur);
            if (b !== 0 && b !== 1) throw new CodecError("invalid", `invalid bool: ${b}`);
            return { tag: "v-i32", val: b };
        }
        case TAG_S8:
            return { tag: "v-i32", val: (readU8Adv(bytes, cur) << 24) >> 24 };
        case TAG_U8:
            return { tag: "v-i32", val: readU8Adv(bytes, cur) };
        case TAG_U16: {
            const lo = readU8Adv(bytes, cur);
            const hi = readU8Adv(bytes, cur);
            return { tag: "v-i32", val: (hi << 8) | lo };
        }
        case TAG_U32:
            return { tag: "v-i32", val: readI32LEAdv(bytes, cur) };
        case TAG_U64:
            return { tag: "v-i64", val: readI64LEAdv(bytes, cur) };
        case TAG_CHAR:
            return { tag: "v-i32", val: readI32LEAdv(bytes, cur) };
        case TAG_RECORD:
        case TAG_TUPLE:
        case TAG_VARIANT:
        case TAG_RESULT:
        case TAG_FLAGS:
        case TAG_ENUM:
        case TAG_OWN:
        case TAG_BORROW:
            throw new CodecError(
                "unsupported",
                `component returned tag ${tag} — wasmos:runtime/types.value has no arm for this. Consumer needs a richer value type.`,
            );
        default:
            throw new CodecError("invalid", `unknown tag ${tag}`);
    }
}

function decodeList(bytes, cur) {
    const count = readU32LEAdv(bytes, cur);
    const saved = cur.pos;
    let allU8 = true;
    for (let i = 0; i < count; i++) {
        if (cur.pos + 5 > bytes.byteLength) { allU8 = false; break; }
        const elemTag = readU32LE(bytes, cur.pos);
        if (elemTag !== TAG_U8) { allU8 = false; break; }
        cur.pos += 5;
    }
    if (allU8) {
        cur.pos = saved;
        const out = new Array(count);
        for (let i = 0; i < count; i++) {
            readU32LEAdv(bytes, cur); // TAG_U8
            out[i] = readU8Adv(bytes, cur);
        }
        return { tag: "v-bytes", val: out };
    }
    throw new CodecError(
        "unsupported",
        "component returned list of non-u8 — wasmos:runtime/types.value only expresses bytes (as list<u8>).",
    );
}

function tagAndBytes(tag, payload) {
    const buf = new Uint8Array(4 + payload.byteLength);
    writeU32LE(buf, 0, tag);
    buf.set(payload, 4);
    return buf;
}

function i32Bytes(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setInt32(0, v | 0, true);
    return b;
}

function i64Bytes(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigInt64(0, typeof v === "bigint" ? v : BigInt(v), true);
    return b;
}

function f32Bytes(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setFloat32(0, v, true);
    return b;
}

function f64Bytes(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setFloat64(0, v, true);
    return b;
}

function writeU32LE(buf, off, v) {
    new DataView(buf.buffer, buf.byteOffset, buf.byteLength).setUint32(off, v >>> 0, true);
}

function readU32LE(buf, off) {
    return new DataView(buf.buffer, buf.byteOffset, buf.byteLength).getUint32(off, true);
}

function readU32LEAdv(buf, cur) {
    check(cur.pos + 4 <= buf.byteLength, "truncated u32");
    const v = readU32LE(buf, cur.pos);
    cur.pos += 4;
    return v;
}

function readI32LEAdv(buf, cur) {
    check(cur.pos + 4 <= buf.byteLength, "truncated i32");
    const v = new DataView(buf.buffer, buf.byteOffset, buf.byteLength).getInt32(cur.pos, true);
    cur.pos += 4;
    return v;
}

function readI64LEAdv(buf, cur) {
    check(cur.pos + 8 <= buf.byteLength, "truncated i64");
    const v = new DataView(buf.buffer, buf.byteOffset, buf.byteLength).getBigInt64(cur.pos, true);
    cur.pos += 8;
    return v;
}

function readF32LEAdv(buf, cur) {
    check(cur.pos + 4 <= buf.byteLength, "truncated f32");
    const v = new DataView(buf.buffer, buf.byteOffset, buf.byteLength).getFloat32(cur.pos, true);
    cur.pos += 4;
    return v;
}

function readF64LEAdv(buf, cur) {
    check(cur.pos + 8 <= buf.byteLength, "truncated f64");
    const v = new DataView(buf.buffer, buf.byteOffset, buf.byteLength).getFloat64(cur.pos, true);
    cur.pos += 8;
    return v;
}

function readU8Adv(buf, cur) {
    check(cur.pos + 1 <= buf.byteLength, "truncated u8");
    return buf[cur.pos++];
}

function check(cond, msg) {
    if (!cond) throw new CodecError("invalid", msg);
}
