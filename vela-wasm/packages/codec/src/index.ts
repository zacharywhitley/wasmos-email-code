// wasm-cm runtime-guest value-frame codec.
//
// The runtime-guest's `wasmcm_call_export_v2` speaks a self-describing
// tagged wire — see `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`
// for the canonical spec. Every value is `[u32 tag | payload...]`; a
// frame is `[u32 total_bytes | u32 count | encoded_value * count]`.
//
// This module carries only the wire codec (encode/decode arms, tag
// constants). Per-WIT-type shape encoders live in `schema.ts` and
// compose these primitives.

const TE = new TextEncoder();
const TD = new TextDecoder("utf-8", { fatal: true });

// Every runtime-guest TAG_* constant. Kept in the file so schema.ts
// can reference by name without a runtime dep.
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
// Path B: stream/future carry only a u32 handle into the runtime's
// StreamTable/FutureTable. Element type is out-of-band; JS drives
// reads via a separate runtime-guest export.
export const TAG_STREAM = 23;
export const TAG_FUTURE = 24;

// A ComponentValue is the JS-side mirror of the guest's ComponentValue
// enum — the intermediate representation between typed JS objects and
// the wire bytes. Schema encoders build these; codec.encodeFrame
// serialises them.
export type ComponentValue =
  | { tag: "bool"; val: boolean }
  | { tag: "s8"; val: number }
  | { tag: "u8"; val: number }
  | { tag: "s16"; val: number }
  | { tag: "u16"; val: number }
  | { tag: "s32"; val: number }
  | { tag: "u32"; val: number }
  | { tag: "s64"; val: bigint }
  | { tag: "u64"; val: bigint }
  | { tag: "f32"; val: number }
  | { tag: "f64"; val: number }
  | { tag: "char"; val: number }
  | { tag: "string"; val: string }
  | { tag: "list"; items: ComponentValue[] }
  | { tag: "record"; fields: { name: string; value: ComponentValue }[] }
  | { tag: "tuple"; items: ComponentValue[] }
  | {
      tag: "variant";
      caseIndex: number;
      caseName: string;
      payload: ComponentValue | null;
    }
  | { tag: "option"; value: ComponentValue | null }
  | { tag: "result"; ok: boolean; payload: ComponentValue | null }
  | { tag: "flags"; labels: string[] }
  | { tag: "enum"; caseIndex: number; caseName: string }
  | { tag: "own"; handle: number }
  | { tag: "borrow"; handle: number }
  | { tag: "stream"; handle: number }
  | { tag: "future"; handle: number };

// Growable buffer with LE writers. Encoders push into one instance
// per frame; the final `.toBytes()` materialises a single Uint8Array.
class Writer {
  private buf: Uint8Array;
  private view: DataView;
  private pos = 0;

  constructor(initial = 256) {
    this.buf = new Uint8Array(initial);
    this.view = new DataView(this.buf.buffer);
  }

  private ensure(n: number): void {
    if (this.pos + n <= this.buf.byteLength) return;
    let cap = this.buf.byteLength;
    while (cap < this.pos + n) cap *= 2;
    const grown = new Uint8Array(cap);
    grown.set(this.buf);
    this.buf = grown;
    this.view = new DataView(this.buf.buffer);
  }

  writeU8(v: number): void {
    this.ensure(1);
    this.view.setUint8(this.pos, v);
    this.pos += 1;
  }

  writeS8(v: number): void {
    this.ensure(1);
    this.view.setInt8(this.pos, v);
    this.pos += 1;
  }

  writeU16(v: number): void {
    this.ensure(2);
    this.view.setUint16(this.pos, v, true);
    this.pos += 2;
  }

  writeS16(v: number): void {
    this.ensure(2);
    this.view.setInt16(this.pos, v, true);
    this.pos += 2;
  }

  writeU32(v: number): void {
    this.ensure(4);
    this.view.setUint32(this.pos, v >>> 0, true);
    this.pos += 4;
  }

  writeS32(v: number): void {
    this.ensure(4);
    this.view.setInt32(this.pos, v | 0, true);
    this.pos += 4;
  }

  writeU64(v: bigint): void {
    this.ensure(8);
    this.view.setBigUint64(this.pos, v, true);
    this.pos += 8;
  }

  writeS64(v: bigint): void {
    this.ensure(8);
    this.view.setBigInt64(this.pos, v, true);
    this.pos += 8;
  }

  writeF32(v: number): void {
    this.ensure(4);
    this.view.setFloat32(this.pos, v, true);
    this.pos += 4;
  }

  writeF64(v: number): void {
    this.ensure(8);
    this.view.setFloat64(this.pos, v, true);
    this.pos += 8;
  }

  writeBytes(b: Uint8Array): void {
    this.ensure(b.byteLength);
    this.buf.set(b, this.pos);
    this.pos += b.byteLength;
  }

  offset(): number {
    return this.pos;
  }

  patchU32(at: number, v: number): void {
    this.view.setUint32(at, v >>> 0, true);
  }

  toBytes(): Uint8Array {
    return this.buf.subarray(0, this.pos);
  }
}

class Reader {
  private view: DataView;
  private buf: Uint8Array;
  private pos: number;
  private end: number;

  constructor(bytes: Uint8Array, start = 0, end = bytes.byteLength) {
    this.buf = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.pos = start;
    this.end = end;
  }

  private checkRoom(n: number): void {
    if (this.pos + n > this.end) {
      throw new RangeError(
        `wasmos-browser codec: short read at ${this.pos}, need ${n}, end=${this.end}`,
      );
    }
  }

  readU8(): number {
    this.checkRoom(1);
    const v = this.view.getUint8(this.pos);
    this.pos += 1;
    return v;
  }

  readS8(): number {
    this.checkRoom(1);
    const v = this.view.getInt8(this.pos);
    this.pos += 1;
    return v;
  }

  readU16(): number {
    this.checkRoom(2);
    const v = this.view.getUint16(this.pos, true);
    this.pos += 2;
    return v;
  }

  readS16(): number {
    this.checkRoom(2);
    const v = this.view.getInt16(this.pos, true);
    this.pos += 2;
    return v;
  }

  readU32(): number {
    this.checkRoom(4);
    const v = this.view.getUint32(this.pos, true);
    this.pos += 4;
    return v;
  }

  readS32(): number {
    this.checkRoom(4);
    const v = this.view.getInt32(this.pos, true);
    this.pos += 4;
    return v;
  }

  readU64(): bigint {
    this.checkRoom(8);
    const v = this.view.getBigUint64(this.pos, true);
    this.pos += 8;
    return v;
  }

  readS64(): bigint {
    this.checkRoom(8);
    const v = this.view.getBigInt64(this.pos, true);
    this.pos += 8;
    return v;
  }

  readF32(): number {
    this.checkRoom(4);
    const v = this.view.getFloat32(this.pos, true);
    this.pos += 4;
    return v;
  }

  readF64(): number {
    this.checkRoom(8);
    const v = this.view.getFloat64(this.pos, true);
    this.pos += 8;
    return v;
  }

  readBytes(n: number): Uint8Array {
    this.checkRoom(n);
    const out = this.buf.subarray(
      this.buf.byteOffset + this.pos,
      this.buf.byteOffset + this.pos + n,
    );
    this.pos += n;
    // Copy so callers can retain past codec cleanup without pinning the
    // frame buffer.
    return new Uint8Array(out);
  }

  offset(): number {
    return this.pos;
  }

  atEnd(): boolean {
    return this.pos >= this.end;
  }
}

function encodeString(w: Writer, s: string): void {
  const bytes = TE.encode(s);
  w.writeU32(bytes.byteLength);
  w.writeBytes(bytes);
}

function decodeString(r: Reader): string {
  const len = r.readU32();
  if (len === 0) return "";
  const bytes = r.readBytes(len);
  return TD.decode(bytes);
}

export function encodeValue(w: Writer, v: ComponentValue): void {
  switch (v.tag) {
    case "bool":
      w.writeU32(TAG_BOOL);
      w.writeU8(v.val ? 1 : 0);
      return;
    case "s8":
      w.writeU32(TAG_S8);
      w.writeS8(v.val);
      return;
    case "u8":
      w.writeU32(TAG_U8);
      w.writeU8(v.val);
      return;
    case "s16":
      w.writeU32(TAG_S16);
      w.writeS16(v.val);
      return;
    case "u16":
      w.writeU32(TAG_U16);
      w.writeU16(v.val);
      return;
    case "s32":
      w.writeU32(TAG_S32);
      w.writeS32(v.val);
      return;
    case "u32":
      w.writeU32(TAG_U32);
      w.writeU32(v.val);
      return;
    case "s64":
      w.writeU32(TAG_S64);
      w.writeS64(v.val);
      return;
    case "u64":
      w.writeU32(TAG_U64);
      w.writeU64(v.val);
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
      w.writeU32(v.val);
      return;
    case "string":
      w.writeU32(TAG_STRING);
      encodeString(w, v.val);
      return;
    case "list":
      w.writeU32(TAG_LIST);
      w.writeU32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      return;
    case "record":
      w.writeU32(TAG_RECORD);
      w.writeU32(v.fields.length);
      for (const f of v.fields) {
        encodeString(w, f.name);
        encodeValue(w, f.value);
      }
      return;
    case "tuple":
      w.writeU32(TAG_TUPLE);
      w.writeU32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      return;
    case "variant":
      w.writeU32(TAG_VARIANT);
      w.writeU32(v.caseIndex);
      encodeString(w, v.caseName);
      w.writeU8(v.payload === null ? 0 : 1);
      if (v.payload !== null) encodeValue(w, v.payload);
      return;
    case "option":
      w.writeU32(TAG_OPTION);
      w.writeU8(v.value === null ? 0 : 1);
      if (v.value !== null) encodeValue(w, v.value);
      return;
    case "result":
      w.writeU32(TAG_RESULT);
      w.writeU8(v.ok ? 1 : 0);
      w.writeU8(v.payload === null ? 0 : 1);
      if (v.payload !== null) encodeValue(w, v.payload);
      return;
    case "flags":
      w.writeU32(TAG_FLAGS);
      w.writeU32(v.labels.length);
      for (const l of v.labels) encodeString(w, l);
      return;
    case "enum":
      w.writeU32(TAG_ENUM);
      w.writeU32(v.caseIndex);
      encodeString(w, v.caseName);
      return;
    case "own":
      w.writeU32(TAG_OWN);
      w.writeU32(v.handle);
      return;
    case "borrow":
      w.writeU32(TAG_BORROW);
      w.writeU32(v.handle);
      return;
    case "stream":
      w.writeU32(TAG_STREAM);
      w.writeU32(v.handle);
      return;
    case "future":
      w.writeU32(TAG_FUTURE);
      w.writeU32(v.handle);
      return;
  }
  const exhaustive: never = v;
  throw new Error(
    `wasmos-browser codec: unknown ComponentValue tag: ${JSON.stringify(exhaustive)}`,
  );
}

export function decodeValue(r: Reader): ComponentValue {
  const tag = r.readU32();
  switch (tag) {
    case TAG_BOOL:
      return { tag: "bool", val: r.readU8() === 1 };
    case TAG_S8:
      return { tag: "s8", val: r.readS8() };
    case TAG_U8:
      return { tag: "u8", val: r.readU8() };
    case TAG_S16:
      return { tag: "s16", val: r.readS16() };
    case TAG_U16:
      return { tag: "u16", val: r.readU16() };
    case TAG_S32:
      return { tag: "s32", val: r.readS32() };
    case TAG_U32:
      return { tag: "u32", val: r.readU32() };
    case TAG_S64:
      return { tag: "s64", val: r.readS64() };
    case TAG_U64:
      return { tag: "u64", val: r.readU64() };
    case TAG_F32:
      return { tag: "f32", val: r.readF32() };
    case TAG_F64:
      return { tag: "f64", val: r.readF64() };
    case TAG_CHAR:
      return { tag: "char", val: r.readU32() };
    case TAG_STRING:
      return { tag: "string", val: decodeString(r) };
    case TAG_LIST: {
      const count = r.readU32();
      const items: ComponentValue[] = new Array(count);
      for (let i = 0; i < count; i++) items[i] = decodeValue(r);
      return { tag: "list", items };
    }
    case TAG_RECORD: {
      const count = r.readU32();
      const fields: { name: string; value: ComponentValue }[] = new Array(
        count,
      );
      for (let i = 0; i < count; i++) {
        const name = decodeString(r);
        const value = decodeValue(r);
        fields[i] = { name, value };
      }
      return { tag: "record", fields };
    }
    case TAG_TUPLE: {
      const count = r.readU32();
      const items: ComponentValue[] = new Array(count);
      for (let i = 0; i < count; i++) items[i] = decodeValue(r);
      return { tag: "tuple", items };
    }
    case TAG_VARIANT: {
      const caseIndex = r.readU32();
      const caseName = decodeString(r);
      const hasPayload = r.readU8() === 1;
      const payload = hasPayload ? decodeValue(r) : null;
      return { tag: "variant", caseIndex, caseName, payload };
    }
    case TAG_OPTION: {
      const has = r.readU8() === 1;
      return { tag: "option", value: has ? decodeValue(r) : null };
    }
    case TAG_RESULT: {
      const ok = r.readU8() === 1;
      const has = r.readU8() === 1;
      return { tag: "result", ok, payload: has ? decodeValue(r) : null };
    }
    case TAG_FLAGS: {
      const count = r.readU32();
      const labels: string[] = new Array(count);
      for (let i = 0; i < count; i++) labels[i] = decodeString(r);
      return { tag: "flags", labels };
    }
    case TAG_ENUM: {
      const caseIndex = r.readU32();
      const caseName = decodeString(r);
      return { tag: "enum", caseIndex, caseName };
    }
    case TAG_OWN:
      return { tag: "own", handle: r.readU32() };
    case TAG_BORROW:
      return { tag: "borrow", handle: r.readU32() };
    case TAG_STREAM:
      return { tag: "stream", handle: r.readU32() };
    case TAG_FUTURE:
      return { tag: "future", handle: r.readU32() };
    default:
      throw new RangeError(
        `wasmos-browser codec: unknown TAG at offset ${r.offset() - 4}: ${tag}`,
      );
  }
}

// Frame layout: [u32 total_bytes | u32 count | encoded_value * count].
// `total_bytes` includes the 4-byte header itself; the guest uses it
// to call `wasmcm_free` after consuming the frame.
export function encodeFrame(values: ComponentValue[]): Uint8Array {
  if (values.length === 0) return new Uint8Array(0);
  const w = new Writer();
  w.writeU32(0); // total_bytes placeholder
  w.writeU32(values.length);
  for (const v of values) encodeValue(w, v);
  const total = w.offset();
  w.patchU32(0, total);
  return w.toBytes();
}

export function decodeFrame(bytes: Uint8Array): ComponentValue[] {
  if (bytes.byteLength === 0) return [];
  if (bytes.byteLength < 8) {
    throw new RangeError(
      `wasmos-browser codec: frame too short (${bytes.byteLength} bytes)`,
    );
  }
  const r = new Reader(bytes);
  r.readU32(); // total_bytes (skip; already have byteLength)
  const count = r.readU32();
  const out: ComponentValue[] = new Array(count);
  for (let i = 0; i < count; i++) out[i] = decodeValue(r);
  return out;
}
