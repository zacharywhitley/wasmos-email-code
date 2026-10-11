// Byte-list fast-path codec extensions used by opencv.js.
//
// ~/git/opencv-wasm/web/src/runtime/codec.js exposes these as first-class
// exports (Writer, Reader, writeByteList, readByteList) so the opencv
// module can build the arg frame directly into a flat Uint8Array and
// avoid materialising the `{tag:'u8', val:byte}` ADT for every pixel
// in an image payload — the difference between "runs" and "burns the
// heap" on any non-trivial frame (a 1024×1024 RGBA is 4M items).
//
// Cognition's `./codec.js` covers the same wire format (TAG_* + the
// value ADT + encodeFrame / decodeFrame + val ctors) but keeps the
// direct-write helpers internal. Ship them as a sibling here so
// `codec.js` stays untouched — speech.js and any other adopt consumer
// keeps its exact current surface.
//
// Wire format is identical to `~/git/wasm-cm/crates/wasmcm-runtime-
// guest/src/codec.rs`; the fast path emits TAG_LIST_U8_VIEW (25).

import { TAG_LIST, TAG_LIST_U8_VIEW, TAG_U8 } from './codec.js';

export class Writer {
  constructor() { this.chunks = []; this.length = 0; }
  push(bytes) { this.chunks.push(bytes); this.length += bytes.length; }
  u8(v) { this.push(new Uint8Array([v & 0xff])); }
  u32(v) { const b = new Uint8Array(4); new DataView(b.buffer).setUint32(0, v >>> 0, true); this.push(b); }
  s32(v) { const b = new Uint8Array(4); new DataView(b.buffer).setInt32(0, v | 0, true); this.push(b); }
  u64(v) { const b = new Uint8Array(8); new DataView(b.buffer).setBigUint64(0, BigInt.asUintN(64, v), true); this.push(b); }
  s64(v) { const b = new Uint8Array(8); new DataView(b.buffer).setBigInt64(0, BigInt.asIntN(64, v), true); this.push(b); }
  f32(v) { const b = new Uint8Array(4); new DataView(b.buffer).setFloat32(0, v, true); this.push(b); }
  f64(v) { const b = new Uint8Array(8); new DataView(b.buffer).setFloat64(0, v, true); this.push(b); }
  bytes(bs) { this.u32(bs.length); this.push(bs instanceof Uint8Array ? bs : new Uint8Array(bs)); }
  finish() {
    const out = new Uint8Array(this.length);
    let cursor = 0;
    for (const c of this.chunks) { out.set(c, cursor); cursor += c.length; }
    return out;
  }
}

export class Reader {
  constructor(bytes) {
    this.buf = bytes;
    this.dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.cursor = 0;
  }
  need(n) { if (this.cursor + n > this.buf.length) throw new Error(`codec: truncated frame (need ${n} at ${this.cursor}, len ${this.buf.length})`); }
  u8() { this.need(1); const v = this.dv.getUint8(this.cursor); this.cursor += 1; return v; }
  u16() { this.need(2); const v = this.dv.getUint16(this.cursor, true); this.cursor += 2; return v; }
  s16() { this.need(2); const v = this.dv.getInt16(this.cursor, true); this.cursor += 2; return v; }
  u32() { this.need(4); const v = this.dv.getUint32(this.cursor, true); this.cursor += 4; return v; }
  s32() { this.need(4); const v = this.dv.getInt32(this.cursor, true); this.cursor += 4; return v; }
  u64() { this.need(8); const v = this.dv.getBigUint64(this.cursor, true); this.cursor += 8; return v; }
  s64() { this.need(8); const v = this.dv.getBigInt64(this.cursor, true); this.cursor += 8; return v; }
  f32() { this.need(4); const v = this.dv.getFloat32(this.cursor, true); this.cursor += 4; return v; }
  f64() { this.need(8); const v = this.dv.getFloat64(this.cursor, true); this.cursor += 8; return v; }
  s8() { this.need(1); const v = this.dv.getInt8(this.cursor); this.cursor += 1; return v; }
  bytes(n) { this.need(n); const v = this.buf.slice(this.cursor, this.cursor + n); this.cursor += n; return v; }
  string() { const len = this.u32(); const bs = this.bytes(len); return new TextDecoder('utf-8').decode(bs); }
}

/**
 * Write a `list<u8>` inline via the TAG_LIST_U8_VIEW fast path.
 * Wire: `[u32 tag=25 | u32 len | bytes inline]`.
 */
export function writeByteList(w, bytes) {
  const src = bytes instanceof Uint8Array
    ? bytes
    : new Uint8Array(bytes ?? 0);
  w.u32(TAG_LIST_U8_VIEW);
  w.u32(src.length);
  if (src.length > 0) w.push(src);
}

/**
 * Read a `list<u8>` starting at the reader's current position.
 * Accepts both wire forms — the runtime-guest emits
 * TAG_LIST_U8_VIEW when it can; older runtime-guests still emit the
 * wrapped TAG_LIST + TAG_U8*N form. Both decode to a Uint8Array.
 */
export function readByteList(r) {
  const tag = r.u32();
  if (tag === TAG_LIST_U8_VIEW) {
    const len = r.u32();
    if (len === 0) return new Uint8Array(0);
    return r.bytes(len);
  }
  if (tag !== TAG_LIST) {
    throw new Error(
      `readByteList: expected TAG_LIST_U8_VIEW (${TAG_LIST_U8_VIEW}) or TAG_LIST (${TAG_LIST}), got ${tag}`
    );
  }
  const count = r.u32();
  if (count === 0) return new Uint8Array(0);
  r.need(count * 5);
  const out = new Uint8Array(count);
  const base = r.cursor;
  for (let i = 0; i < count; i++) {
    const itemTag = r.dv.getUint32(base + i * 5, true);
    if (itemTag !== TAG_U8) {
      throw new Error(
        `readByteList: item ${i} has tag ${itemTag}, expected TAG_U8 (${TAG_U8})`,
      );
    }
    out[i] = r.dv.getUint8(base + i * 5 + 4);
  }
  r.cursor = base + count * 5;
  return out;
}
