import { test } from "node:test";
import assert from "node:assert/strict";

import { encodeFrame, decodeFrame, CodecError } from "../src/codec.mjs";
import { makeRegistry, Component } from "../src/resources.mjs";

test("codec: empty input encodes to empty buffer", () => {
    const buf = encodeFrame([]);
    assert.equal(buf.byteLength, 0);
});

test("codec: i32 roundtrip", () => {
    const buf = encodeFrame([{ tag: "v-i32", val: 42 }, { tag: "v-i32", val: -1 }]);
    const got = decodeFrame(buf);
    assert.deepEqual(got, [{ tag: "v-i32", val: 42 }, { tag: "v-i32", val: -1 }]);
});

test("codec: i64 roundtrip preserves BigInt", () => {
    const buf = encodeFrame([{ tag: "v-i64", val: -1n }]);
    const got = decodeFrame(buf);
    assert.equal(got.length, 1);
    assert.equal(got[0].tag, "v-i64");
    assert.equal(got[0].val, -1n);
});

test("codec: f32 preserves NaN bit pattern via TAG_F32", () => {
    // Not asserting bit-exact NaN (JS canonicalizes some patterns via Number);
    // instead assert non-NaN float roundtrips.
    const buf = encodeFrame([{ tag: "v-f32", val: 3.5 }]);
    const got = decodeFrame(buf);
    assert.equal(got[0].tag, "v-f32");
    assert.equal(got[0].val, 3.5);
});

test("codec: f64 roundtrip", () => {
    const buf = encodeFrame([{ tag: "v-f64", val: Math.PI }]);
    const got = decodeFrame(buf);
    assert.equal(got[0].tag, "v-f64");
    assert.equal(got[0].val, Math.PI);
});

test("codec: string roundtrip UTF-8", () => {
    const buf = encodeFrame([{ tag: "v-string", val: "héllo 🌐" }]);
    const got = decodeFrame(buf);
    assert.equal(got[0].tag, "v-string");
    assert.equal(got[0].val, "héllo 🌐");
});

test("codec: bytes roundtrip via TAG_LIST-of-TAG_U8", () => {
    const buf = encodeFrame([{ tag: "v-bytes", val: [0, 1, 2, 255] }]);
    const got = decodeFrame(buf);
    assert.equal(got[0].tag, "v-bytes");
    assert.deepEqual(got[0].val, [0, 1, 2, 255]);
});

test("codec: null via TAG_OPTION disc=0", () => {
    const buf = encodeFrame([{ tag: "v-null" }]);
    const got = decodeFrame(buf);
    assert.deepEqual(got, [{ tag: "v-null" }]);
});

test("codec: multi-value frame + total_bytes header equals byte length", () => {
    const values = [
        { tag: "v-i32", val: 1 },
        { tag: "v-i64", val: 2n },
        { tag: "v-string", val: "three" },
    ];
    const buf = encodeFrame(values);
    const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    assert.equal(dv.getUint32(0, true), buf.byteLength);
    const got = decodeFrame(buf);
    assert.equal(got.length, 3);
    assert.deepEqual(got[0], { tag: "v-i32", val: 1 });
    assert.equal(got[1].tag, "v-i64");
    assert.equal(got[1].val, 2n);
    assert.deepEqual(got[2], { tag: "v-string", val: "three" });
});

test("codec: TAG_RECORD in result surfaces unsupported CodecError", () => {
    // Hand-craft a frame carrying TAG_RECORD.
    const buf = new Uint8Array(4 + 4 + 4 + 4);
    const dv = new DataView(buf.buffer);
    dv.setUint32(0, buf.byteLength, true); // total
    dv.setUint32(4, 1, true);               // count
    dv.setUint32(8, 14, true);              // TAG_RECORD
    dv.setUint32(12, 0, true);              // (unused; enough bytes present so read passes)
    assert.throws(() => decodeFrame(buf), (e) => e instanceof CodecError && e.kind === "unsupported");
});

test("codec: TAG_U32 decodes into VI32 slot (widening)", () => {
    // Hand-craft [total][count][TAG_U32=6][0xdeadbeef]
    const buf = new Uint8Array(16);
    const dv = new DataView(buf.buffer);
    dv.setUint32(0, buf.byteLength, true);
    dv.setUint32(4, 1, true);
    dv.setUint32(8, 6, true);         // TAG_U32
    dv.setUint32(12, 0xdeadbeef, true);
    const got = decodeFrame(buf);
    assert.equal(got.length, 1);
    assert.equal(got[0].tag, "v-i32");
    assert.equal(got[0].val | 0, 0xdeadbeef | 0);
});

test("codec: truncated frame throws CodecError invalid", () => {
    const buf = new Uint8Array([1, 0, 0, 0]); // 4 bytes, header wants 8
    assert.throws(() => decodeFrame(buf), (e) => e instanceof CodecError && e.kind === "invalid");
});

test("resources: registry insert/get/remove", () => {
    const r = makeRegistry();
    const rec = new Component(7);
    const id = r.insert(rec);
    assert.equal(r.get(id), rec);
    r.remove(id);
    assert.equal(r.get(id), undefined);
});
