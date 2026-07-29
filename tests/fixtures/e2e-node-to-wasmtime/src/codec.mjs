// ComponentValue codec for the wasmcm-runtime-guest ↔ JS host-provider
// wire (`wasmos:host/embedder-callbacks@0.1.0::host-call`).
//
// Byte-for-byte mirror of
// `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs` — the CM
// interpreter inside the runtime-guest encodes a call's arguments as
// this codec frame, invokes host-call, and decodes the host's result
// frame back into `ComponentValue`s to lift to WIT values.
//
// This is NOT the canonical ABI. Canonical ABI passes ptr+len into a
// shared linear memory; here everything is a self-contained
// `Uint8Array`. wit-js-bindgen emits canonical-ABI marshaling code
// (see `../generated/counter-workload.impl.mjs`), which does not apply
// on the host-provider path — that generated code is retained as a
// shape check / documentation reference, but continuity-provider.mjs
// speaks THIS codec directly.
//
// Frame layout (matches encode_frame / decode_frame in the Rust codec):
//   [u32 total_bytes] [u32 count] [encoded_value * count]
//
// Per-tag payload (see the table in codec.rs — kept here for
// legibility next to the code):
//   0  bool     u8
//   1  s8       i8
//   2  u8       u8
//   3  s16 / 4 u16
//   5  s32 / 6 u32
//   7  s64 / 8 u64
//   9  f32 bits / 10 f64 bits
//   11 char     u32 codepoint
//   12 string   u32 len + utf8 bytes
//   13 list     u32 count + value*
//   14 record   u32 count + (string_name + value)*
//   15 tuple    u32 count + value*
//   16 variant  u32 case_index + string_case + u8 has_payload + value?
//   17 option   u8 has_value + value?
//   18 result   u8 is_ok + u8 has_payload + value?
//   19 flags    u32 count + string*
//   20 enum     u32 case_index + string_case
//   21 own / 22 borrow  u32 handle
//
// This module surfaces ComponentValues as JS objects of shape
// `{ tag: "kind", ... }`, e.g. `{ tag: "u64", val: 5n }`,
// `{ tag: "record", fields: [[name, value], ...] }`,
// `{ tag: "variant", case, caseIndex, payload }`. Higher layers
// (continuity-provider.mjs) translate these to/from WIT-typed
// application values.

// -----------------------------------------------------------------------------
// Tag constants — MUST stay in sync with wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs.
// -----------------------------------------------------------------------------

export const TAG_BOOL = 0;
export const TAG_S8 = 1;
export const TAG_U8 = 2;
export const TAG_S16 = 3;
export const TAG_U16 = 4;
export const TAG_S32 = 5;
export const TAG_U32 = 6;
export const TAG_S64 = 7;
export const TAG_U64 = 8;
export const TAG_F32 = 9;
export const TAG_F64 = 10;
export const TAG_CHAR = 11;
export const TAG_STRING = 12;
export const TAG_LIST = 13;
export const TAG_RECORD = 14;
export const TAG_TUPLE = 15;
export const TAG_VARIANT = 16;
export const TAG_OPTION = 17;
export const TAG_RESULT = 18;
export const TAG_FLAGS = 19;
export const TAG_ENUM = 20;
export const TAG_OWN = 21;
export const TAG_BORROW = 22;

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8", { fatal: true });

// -----------------------------------------------------------------------------
// Frame codec.
// -----------------------------------------------------------------------------

/**
 * Encode a list of ComponentValues as a top-level frame.
 * Returns Uint8Array; empty input returns an empty buffer (matches
 * the Rust encoder's contract).
 */
export function encodeFrame(values) {
  if (!Array.isArray(values)) {
    throw new TypeError(`encodeFrame: values must be an array, got ${typeof values}`);
  }
  if (values.length === 0) return new Uint8Array(0);
  const w = new Writer();
  w.reserveHeader(); // 4B total_bytes placeholder
  w.writeU32(values.length);
  for (const v of values) encodeValue(w, v);
  return w.finish();
}

/**
 * Decode a top-level frame. Empty input yields `[]` (matches the
 * Rust decoder's contract for the empty-frame optimisation).
 */
export function decodeFrame(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError("decodeFrame: expected Uint8Array");
  }
  if (bytes.byteLength === 0) return [];
  if (bytes.byteLength < 8) {
    throw new CodecError(`frame smaller than 8-byte header: ${bytes.byteLength}`);
  }
  const r = new Reader(bytes);
  const total = r.readU32();
  if (total > bytes.byteLength) {
    throw new CodecError(`frame total_bytes=${total} exceeds buffer len=${bytes.byteLength}`);
  }
  const count = r.readU32();
  const out = new Array(count);
  for (let i = 0; i < count; i++) out[i] = decodeValue(r);
  return out;
}

// -----------------------------------------------------------------------------
// Value codec.
// -----------------------------------------------------------------------------

export function encodeValue(w, v) {
  if (!v || typeof v !== "object" || typeof v.tag !== "string") {
    throw new TypeError(`encodeValue: expected {tag, ...} object, got ${JSON.stringify(v)}`);
  }
  switch (v.tag) {
    case "bool":
      w.writeU32(TAG_BOOL);
      w.writeU8(v.val ? 1 : 0);
      return;
    case "s8":
      w.writeU32(TAG_S8);
      w.writeU8(v.val & 0xff);
      return;
    case "u8":
      w.writeU32(TAG_U8);
      w.writeU8(v.val & 0xff);
      return;
    case "s16":
      w.writeU32(TAG_S16);
      w.writeI16(v.val);
      return;
    case "u16":
      w.writeU32(TAG_U16);
      w.writeU16(v.val);
      return;
    case "s32":
      w.writeU32(TAG_S32);
      w.writeI32(v.val);
      return;
    case "u32":
      w.writeU32(TAG_U32);
      w.writeU32(v.val);
      return;
    case "s64":
      w.writeU32(TAG_S64);
      w.writeI64(BigInt(v.val));
      return;
    case "u64":
      w.writeU32(TAG_U64);
      w.writeU64(BigInt(v.val));
      return;
    case "f32":
      w.writeU32(TAG_F32);
      w.writeF32(v.val);
      return;
    case "f64":
      w.writeU32(TAG_F64);
      w.writeF64(v.val);
      return;
    case "char":
      w.writeU32(TAG_CHAR);
      w.writeU32(typeof v.val === "string" ? v.val.codePointAt(0) ?? 0 : v.val >>> 0);
      return;
    case "string":
      w.writeU32(TAG_STRING);
      w.writeString(v.val);
      return;
    case "list":
      w.writeU32(TAG_LIST);
      w.writeU32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      return;
    case "record":
      w.writeU32(TAG_RECORD);
      w.writeU32(v.fields.length);
      for (const [name, value] of v.fields) {
        w.writeString(name);
        encodeValue(w, value);
      }
      return;
    case "tuple":
      w.writeU32(TAG_TUPLE);
      w.writeU32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      return;
    case "variant":
      w.writeU32(TAG_VARIANT);
      w.writeU32(v.caseIndex >>> 0);
      w.writeString(v.case);
      if (v.payload === undefined || v.payload === null) {
        w.writeU8(0);
      } else {
        w.writeU8(1);
        encodeValue(w, v.payload);
      }
      return;
    case "option":
      w.writeU32(TAG_OPTION);
      if (v.payload === undefined || v.payload === null) {
        w.writeU8(0);
      } else {
        w.writeU8(1);
        encodeValue(w, v.payload);
      }
      return;
    case "result":
      w.writeU32(TAG_RESULT);
      w.writeU8(v.ok ? 1 : 0);
      if (v.payload === undefined || v.payload === null) {
        w.writeU8(0);
      } else {
        w.writeU8(1);
        encodeValue(w, v.payload);
      }
      return;
    case "flags":
      w.writeU32(TAG_FLAGS);
      w.writeU32(v.labels.length);
      for (const label of v.labels) w.writeString(label);
      return;
    case "enum":
      w.writeU32(TAG_ENUM);
      w.writeU32(v.caseIndex >>> 0);
      w.writeString(v.case);
      return;
    case "own":
      w.writeU32(TAG_OWN);
      w.writeU32(v.handle >>> 0);
      return;
    case "borrow":
      w.writeU32(TAG_BORROW);
      w.writeU32(v.handle >>> 0);
      return;
    default:
      throw new CodecError(`encodeValue: unknown value tag ${JSON.stringify(v.tag)}`);
  }
}

export function decodeValue(r) {
  const tag = r.readU32();
  switch (tag) {
    case TAG_BOOL: {
      const b = r.readU8();
      if (b !== 0 && b !== 1) throw new CodecError(`bad bool disc ${b}`);
      return { tag: "bool", val: b === 1 };
    }
    case TAG_S8:
      return { tag: "s8", val: (r.readU8() << 24) >> 24 };
    case TAG_U8:
      return { tag: "u8", val: r.readU8() };
    case TAG_S16:
      return { tag: "s16", val: r.readI16() };
    case TAG_U16:
      return { tag: "u16", val: r.readU16() };
    case TAG_S32:
      return { tag: "s32", val: r.readI32() };
    case TAG_U32:
      return { tag: "u32", val: r.readU32() };
    case TAG_S64:
      return { tag: "s64", val: r.readI64() };
    case TAG_U64:
      return { tag: "u64", val: r.readU64() };
    case TAG_F32:
      return { tag: "f32", val: r.readF32() };
    case TAG_F64:
      return { tag: "f64", val: r.readF64() };
    case TAG_CHAR:
      return { tag: "char", val: String.fromCodePoint(r.readU32()) };
    case TAG_STRING:
      return { tag: "string", val: r.readString() };
    case TAG_LIST: {
      const count = r.readU32();
      const items = new Array(count);
      for (let i = 0; i < count; i++) items[i] = decodeValue(r);
      return { tag: "list", items };
    }
    case TAG_RECORD: {
      const count = r.readU32();
      const fields = new Array(count);
      for (let i = 0; i < count; i++) {
        const name = r.readString();
        const value = decodeValue(r);
        fields[i] = [name, value];
      }
      return { tag: "record", fields };
    }
    case TAG_TUPLE: {
      const count = r.readU32();
      const items = new Array(count);
      for (let i = 0; i < count; i++) items[i] = decodeValue(r);
      return { tag: "tuple", items };
    }
    case TAG_VARIANT: {
      const caseIndex = r.readU32();
      const caseName = r.readString();
      const hasPayload = r.readU8();
      let payload;
      if (hasPayload === 0) payload = undefined;
      else if (hasPayload === 1) payload = decodeValue(r);
      else throw new CodecError(`variant has_payload bad disc ${hasPayload}`);
      return { tag: "variant", case: caseName, caseIndex, payload };
    }
    case TAG_OPTION: {
      const disc = r.readU8();
      if (disc === 0) return { tag: "option", payload: undefined };
      if (disc === 1) return { tag: "option", payload: decodeValue(r) };
      throw new CodecError(`option has_value bad disc ${disc}`);
    }
    case TAG_RESULT: {
      const isOk = r.readU8();
      const hasPayload = r.readU8();
      let payload;
      if (hasPayload === 0) payload = undefined;
      else if (hasPayload === 1) payload = decodeValue(r);
      else throw new CodecError(`result has_payload bad disc ${hasPayload}`);
      if (isOk !== 0 && isOk !== 1) throw new CodecError(`result is_ok bad disc ${isOk}`);
      return { tag: "result", ok: isOk === 1, payload };
    }
    case TAG_FLAGS: {
      const count = r.readU32();
      const labels = new Array(count);
      for (let i = 0; i < count; i++) labels[i] = r.readString();
      return { tag: "flags", labels };
    }
    case TAG_ENUM: {
      const caseIndex = r.readU32();
      const caseName = r.readString();
      return { tag: "enum", case: caseName, caseIndex };
    }
    case TAG_OWN:
      return { tag: "own", handle: r.readU32() };
    case TAG_BORROW:
      return { tag: "borrow", handle: r.readU32() };
    default:
      throw new CodecError(`unknown value tag ${tag}`);
  }
}

// -----------------------------------------------------------------------------
// Reader / Writer.
// -----------------------------------------------------------------------------

export class CodecError extends Error {
  constructor(message) {
    super(`codec: ${message}`);
    this.name = "CodecError";
  }
}

class Reader {
  constructor(bytes) {
    this.bytes = bytes;
    this.pos = 0;
  }
  #dv() {
    return new DataView(this.bytes.buffer, this.bytes.byteOffset, this.bytes.byteLength);
  }
  #need(n) {
    if (this.pos + n > this.bytes.byteLength) {
      throw new CodecError(`truncated: need ${n} at pos ${this.pos}, have ${this.bytes.byteLength}`);
    }
  }
  readU8() {
    this.#need(1);
    const v = this.bytes[this.pos];
    this.pos += 1;
    return v;
  }
  readU16() {
    this.#need(2);
    const v = this.#dv().getUint16(this.pos, true);
    this.pos += 2;
    return v;
  }
  readI16() {
    this.#need(2);
    const v = this.#dv().getInt16(this.pos, true);
    this.pos += 2;
    return v;
  }
  readU32() {
    this.#need(4);
    const v = this.#dv().getUint32(this.pos, true);
    this.pos += 4;
    return v;
  }
  readI32() {
    this.#need(4);
    const v = this.#dv().getInt32(this.pos, true);
    this.pos += 4;
    return v;
  }
  readU64() {
    this.#need(8);
    const v = this.#dv().getBigUint64(this.pos, true);
    this.pos += 8;
    return v;
  }
  readI64() {
    this.#need(8);
    const v = this.#dv().getBigInt64(this.pos, true);
    this.pos += 8;
    return v;
  }
  readF32() {
    this.#need(4);
    const v = this.#dv().getFloat32(this.pos, true);
    this.pos += 4;
    return v;
  }
  readF64() {
    this.#need(8);
    const v = this.#dv().getFloat64(this.pos, true);
    this.pos += 8;
    return v;
  }
  readString() {
    const len = this.readU32();
    this.#need(len);
    const s = len === 0 ? "" : utf8Decoder.decode(this.bytes.subarray(this.pos, this.pos + len));
    this.pos += len;
    return s;
  }
}

class Writer {
  constructor() {
    // Simple growable buffer — the frames we produce are small.
    this.chunks = [];
    this.length = 0;
    this.headerReserved = false;
  }
  reserveHeader() {
    // Reserve 4 bytes at the start for total_bytes; patched in finish().
    this.chunks.push(new Uint8Array(4));
    this.length += 4;
    this.headerReserved = true;
  }
  #push(bytes) {
    this.chunks.push(bytes);
    this.length += bytes.byteLength;
  }
  writeU8(v) {
    const b = new Uint8Array(1);
    b[0] = v & 0xff;
    this.#push(b);
  }
  writeU16(v) {
    const b = new Uint8Array(2);
    new DataView(b.buffer).setUint16(0, v & 0xffff, true);
    this.#push(b);
  }
  writeI16(v) {
    const b = new Uint8Array(2);
    new DataView(b.buffer).setInt16(0, v, true);
    this.#push(b);
  }
  writeU32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, v >>> 0, true);
    this.#push(b);
  }
  writeI32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setInt32(0, v | 0, true);
    this.#push(b);
  }
  writeU64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigUint64(0, BigInt.asUintN(64, v), true);
    this.#push(b);
  }
  writeI64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigInt64(0, BigInt.asIntN(64, v), true);
    this.#push(b);
  }
  writeF32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setFloat32(0, v, true);
    this.#push(b);
  }
  writeF64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setFloat64(0, v, true);
    this.#push(b);
  }
  writeString(s) {
    const bytes = utf8Encoder.encode(s);
    this.writeU32(bytes.byteLength);
    if (bytes.byteLength > 0) this.#push(bytes);
  }
  finish() {
    const out = new Uint8Array(this.length);
    let off = 0;
    for (const c of this.chunks) {
      out.set(c, off);
      off += c.byteLength;
    }
    if (this.headerReserved) {
      new DataView(out.buffer).setUint32(0, this.length >>> 0, true);
    }
    return out;
  }
}

// -----------------------------------------------------------------------------
// Convenience helpers for the common shapes continuity-provider.mjs needs.
// -----------------------------------------------------------------------------

/** Encode a single value as a top-level frame. */
export function encodeSingleValueFrame(value) {
  return encodeFrame([value]);
}

/** Encode an empty (no-arg / no-result) frame. */
export function encodeEmptyFrame() {
  return new Uint8Array(0);
}
