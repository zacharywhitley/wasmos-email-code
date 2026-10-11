// Unit tests for the TAG_LIST_U8_VIEW (=25) fast path added to
// `web/src/runtime/codec.js`. Covers:
//
//   * `val.listU8(Uint8Array)` builds a `{tag:'list', val: Uint8Array}`
//     shape without copying.
//   * `encodeValue` on a `list` whose payload is a `Uint8Array` writes
//     the compact `[u32 TAG_LIST_U8_VIEW][u32 len][bytes]` layout,
//     never the boxed `TAG_LIST + per-byte TAG_U8` fallback.
//   * `encodeFrameListU8(bytes)` produces the byte-for-byte identical
//     frame as `encodeFrame([val.listU8(bytes)])`.
//   * `decodeFrame` round-trips both:
//       - producers using TAG_LIST_U8_VIEW (new form) — decodes as a
//         `Uint8Array` view of the frame buffer;
//       - producers still on TAG_LIST + TAG_U8 (old form) — the
//         backwards-compat slurp collapses to a `Uint8Array` too.
//   * Empty payload is handled correctly at the frame boundary.
//
// This is a pure JS codec test — it does NOT boot the runtime-guest
// wasm binary. The wall-clock win only materialises once the
// runtime-guest ship lands with a matching tag-25 decoder; until then
// this file at least asserts the JS side emits the expected wire
// bytes.

import test from 'node:test';
import assert from 'node:assert/strict';

const CODEC_URL = new URL('../src/runtime/codec.js', import.meta.url);
const {
  TAG_U8,
  TAG_LIST,
  TAG_LIST_U8_VIEW,
  encodeFrame,
  encodeFrameListU8,
  decodeFrame,
  val,
} = await import(CODEC_URL);

test('TAG_LIST_U8_VIEW is 25', () => {
  assert.equal(TAG_LIST_U8_VIEW, 25);
});

test('val.listU8 wraps a Uint8Array without copying', () => {
  const bytes = new Uint8Array([1, 2, 3, 4, 5]);
  const v = val.listU8(bytes);
  assert.equal(v.tag, 'list');
  assert.ok(v.val instanceof Uint8Array);
  assert.equal(v.val, bytes, 'expected identity, not a copy');
});

test('val.listU8 accepts array-like inputs', () => {
  const v = val.listU8([0xde, 0xad, 0xbe, 0xef]);
  assert.equal(v.tag, 'list');
  assert.ok(v.val instanceof Uint8Array);
  assert.deepEqual(Array.from(v.val), [0xde, 0xad, 0xbe, 0xef]);
});

test('encodeFrame([val.listU8(bytes)]) emits TAG_LIST_U8_VIEW inline layout', () => {
  const payload = new Uint8Array([0x10, 0x20, 0x30, 0x40, 0x50]);
  const frame = encodeFrame([val.listU8(payload)]);

  // Frame header: [u32 total_bytes | u32 count=1]
  //   = 4 + 4 + (4 tag + 4 len + 5 payload) = 21 bytes
  const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  assert.equal(dv.getUint32(0, true), frame.length, 'total_bytes matches frame length');
  assert.equal(dv.getUint32(4, true), 1, 'count == 1');
  assert.equal(dv.getUint32(8, true), TAG_LIST_U8_VIEW, 'tag == 25');
  assert.equal(dv.getUint32(12, true), payload.length, 'len matches payload');
  assert.deepEqual(
    Array.from(frame.slice(16)),
    Array.from(payload),
    'inline byte payload matches',
  );
  // Total is exactly 8 (header) + 8 (tag+len) + N (payload).
  assert.equal(frame.length, 8 + 8 + payload.length);
});

test('encodeFrameListU8 matches encodeFrame([val.listU8(bytes)]) byte-for-byte', () => {
  const payload = new Uint8Array(1024);
  for (let i = 0; i < payload.length; i++) payload[i] = i & 0xff;

  const a = encodeFrame([val.listU8(payload)]);
  const b = encodeFrameListU8(payload);
  assert.deepEqual(Array.from(a), Array.from(b));
});

test('encodeValue never falls back to TAG_LIST for Uint8Array payload', () => {
  // 40 000-byte payload — same order-of-magnitude as one fs-read chunk
  // on the ORT model load path. If the encoder took the TAG_LIST +
  // per-byte TAG_U8 branch we'd get 8 + 5 * 40000 = 200 008 bytes
  // instead of 8 + 40 000 = 40 008 bytes inside the value.
  const payload = new Uint8Array(40_000);
  for (let i = 0; i < payload.length; i++) payload[i] = (i * 7) & 0xff;

  const frame = encodeFrame([val.listU8(payload)]);
  // Frame overhead is 16 bytes (8 header + 4 tag + 4 len).
  assert.equal(frame.length, 16 + payload.length);
  const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  assert.equal(dv.getUint32(8, true), TAG_LIST_U8_VIEW);
});

test('decodeFrame round-trips a TAG_LIST_U8_VIEW frame as a Uint8Array view', () => {
  const payload = new Uint8Array([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
  const frame = encodeFrame([val.listU8(payload)]);

  const decoded = decodeFrame(frame);
  assert.equal(decoded.length, 1);
  assert.equal(decoded[0].tag, 'list');
  assert.ok(decoded[0].val instanceof Uint8Array);
  assert.deepEqual(Array.from(decoded[0].val), Array.from(payload));

  // The decoder should return a view into the frame buffer, not a
  // copy — verify the underlying buffer is shared.
  assert.equal(decoded[0].val.buffer, frame.buffer);
});

test('decodeFrame slurps a legacy TAG_LIST + TAG_U8 frame into a Uint8Array', () => {
  // Hand-build a legacy frame (what the old fs-read path would have
  // produced): [u32 total | u32 count=1 | u32 TAG_LIST | u32 N |
  // (u32 TAG_U8 | u8 byte) * N].
  const src = [0x01, 0x02, 0x03, 0x04];
  const N = src.length;
  const total = 8 /* header */ + 4 /* TAG_LIST */ + 4 /* len */ + N * 5;
  const buf = new Uint8Array(total);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, total, true);
  dv.setUint32(4, 1, true);
  dv.setUint32(8, TAG_LIST, true);
  dv.setUint32(12, N, true);
  for (let i = 0; i < N; i++) {
    dv.setUint32(16 + i * 5, TAG_U8, true);
    buf[16 + i * 5 + 4] = src[i];
  }

  const decoded = decodeFrame(buf);
  assert.equal(decoded.length, 1);
  assert.equal(decoded[0].tag, 'list');
  assert.ok(decoded[0].val instanceof Uint8Array,
    'legacy TAG_LIST + TAG_U8 should collapse to Uint8Array');
  assert.deepEqual(Array.from(decoded[0].val), src);
});

test('empty list<u8> round-trips through the fast path', () => {
  const empty = new Uint8Array(0);
  const frame = encodeFrame([val.listU8(empty)]);
  // Header (8) + tag (4) + len (4) + no payload.
  assert.equal(frame.length, 16);

  const decoded = decodeFrame(frame);
  assert.equal(decoded.length, 1);
  assert.equal(decoded[0].tag, 'list');
  assert.ok(decoded[0].val instanceof Uint8Array);
  assert.equal(decoded[0].val.length, 0);
});

test('mixed frame: TAG_LIST_U8_VIEW value alongside other values', () => {
  const bytes = new Uint8Array([9, 8, 7]);
  const frame = encodeFrame([val.u32(42), val.listU8(bytes), val.string('hi')]);

  const decoded = decodeFrame(frame);
  assert.equal(decoded.length, 3);
  assert.deepEqual(decoded[0], { tag: 'u32', val: 42 });
  assert.equal(decoded[1].tag, 'list');
  assert.ok(decoded[1].val instanceof Uint8Array);
  assert.deepEqual(Array.from(decoded[1].val), [9, 8, 7]);
  assert.deepEqual(decoded[2], { tag: 'string', val: 'hi' });
});
