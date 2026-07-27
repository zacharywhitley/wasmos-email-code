// Golden-vector conformance tests for dispatcher-frame v1.
//
// The JS codec must produce byte-identical output to the Rust reference
// at hosts/rust-cm/src/guest_dispatch.rs — the same adapter-wasm-cm.wasm
// writes and reads these frames on the guest side.
//
// The golden vectors below encode the layout spec directly (spec table
// in guest_dispatch.rs §Frame layout) rather than a checked-in Rust-
// generated blob. Rationale: the spec is short, self-documenting, and
// any drift shows up here immediately. A physical rust-generated golden
// blob can be added when the Rust side ships a fixture emitter.

import { test } from "node:test";
import assert from "node:assert/strict";

import {
    encodeFrame,
    decodeFrame,
    frameLayout,
    frameOffsets,
    valueBytes,
    valueAlign,
} from "../src/dispatcher_frame.mjs";

// The tag-object shape used everywhere in the generated bindings.
const T = {
    i32: { tag: "i32" }, i64: { tag: "i64" },
    f32: { tag: "f32" }, f64: { tag: "f64" },
    v128: { tag: "v128" },
    funcref: { tag: "funcref" }, externref: { tag: "externref" },
};

test("layout: value sizes/aligns match spec", () => {
    assert.equal(valueBytes(T.i32), 4);
    assert.equal(valueBytes(T.f32), 4);
    assert.equal(valueBytes(T.i64), 8);
    assert.equal(valueBytes(T.f64), 8);
    assert.equal(valueBytes(T.funcref), 8);
    assert.equal(valueBytes(T.externref), 8);
    assert.equal(valueBytes(T.v128), 16);
    for (const t of Object.values(T)) {
        assert.equal(valueAlign(t), valueBytes(t), `align == bytes for ${t.tag}`);
    }
});

test("layout: empty sequence → (size=0, align=1)", () => {
    assert.deepEqual(frameLayout([]), { size: 0, align: 1 });
    assert.deepEqual(frameOffsets([]), { offsets: [], size: 0, align: 1 });
});

test("layout: (i32, i64) — 4+pad4+8 = 16 bytes, align 8", () => {
    const layout = frameOffsets([T.i32, T.i64]);
    assert.deepEqual(layout.offsets, [0, 8]);
    assert.equal(layout.size, 16);
    assert.equal(layout.align, 8);
});

test("layout: (i32, i32) — packed 8 bytes, align 4", () => {
    const layout = frameOffsets([T.i32, T.i32]);
    assert.deepEqual(layout.offsets, [0, 4]);
    assert.equal(layout.size, 8);
    assert.equal(layout.align, 4);
});

test("layout: (i32, v128, i32) — i32 at 0, v128 aligned to 16, trailing i32 rounded to 16", () => {
    const layout = frameOffsets([T.i32, T.v128, T.i32]);
    assert.deepEqual(layout.offsets, [0, 16, 32]);
    // 32 + 4 = 36, aligned up to 16 = 48
    assert.equal(layout.size, 48);
    assert.equal(layout.align, 16);
});

test("layout: (funcref, externref, i32) — 8+8+4 padded to 24, align 8", () => {
    const layout = frameOffsets([T.funcref, T.externref, T.i32]);
    assert.deepEqual(layout.offsets, [0, 8, 16]);
    assert.equal(layout.size, 24);
    assert.equal(layout.align, 8);
});

// ---------------------------------------------------------------------------
// Byte-exact golden vectors — hand-computed from the spec.
// ---------------------------------------------------------------------------

test("golden: encode (i32=0x11223344) — 4 bytes LE", () => {
    const buf = encodeFrame([{ tag: "i32", val: 0x11223344 }], [T.i32]);
    assert.deepEqual([...buf], [0x44, 0x33, 0x22, 0x11]);
});

test("golden: encode (i64=1) — 8 bytes LE", () => {
    const buf = encodeFrame([{ tag: "i64", val: 1n }], [T.i64]);
    assert.deepEqual([...buf], [0x01, 0, 0, 0, 0, 0, 0, 0]);
});

test("golden: encode (i32, i64) — 4 bytes val, 4 pad, 8 bytes val", () => {
    const buf = encodeFrame(
        [{ tag: "i32", val: 0x01020304 }, { tag: "i64", val: 0xaabbccdd_11223344n }],
        [T.i32, T.i64],
    );
    assert.equal(buf.byteLength, 16);
    // i32 LE
    assert.deepEqual([...buf.slice(0, 4)], [0x04, 0x03, 0x02, 0x01]);
    // 4 bytes pad
    assert.deepEqual([...buf.slice(4, 8)], [0, 0, 0, 0]);
    // i64 LE
    assert.deepEqual([...buf.slice(8, 16)], [0x44, 0x33, 0x22, 0x11, 0xdd, 0xcc, 0xbb, 0xaa]);
});

test("golden: encode (f32=1.0) — 4 bytes IEEE754 LE", () => {
    const buf = encodeFrame([{ tag: "f32", val: 1.0 }], [T.f32]);
    // 1.0 f32 == 0x3f800000
    assert.deepEqual([...buf], [0, 0, 0x80, 0x3f]);
});

test("golden: encode (v128=(1,2)) — 16 bytes lo|hi LE", () => {
    const buf = encodeFrame([{ tag: "v128", val: [1n, 2n] }], [T.v128]);
    assert.equal(buf.byteLength, 16);
    assert.deepEqual([...buf.slice(0, 8)], [1, 0, 0, 0, 0, 0, 0, 0]);
    assert.deepEqual([...buf.slice(8, 16)], [2, 0, 0, 0, 0, 0, 0, 0]);
});

test("golden: encode (funcref=null) — 8 zero bytes (MVP null-ref)", () => {
    const buf = encodeFrame([{ tag: "funcref", val: undefined }], [T.funcref]);
    assert.deepEqual([...buf], [0, 0, 0, 0, 0, 0, 0, 0]);
});

test("roundtrip: (i32, i64, f32, f64) — decode(encode(x)) == x", () => {
    const types = [T.i32, T.i64, T.f32, T.f64];
    const vals = [
        { tag: "i32", val: -42 },
        { tag: "i64", val: -1n },
        { tag: "f32", val: 2.5 },
        { tag: "f64", val: Math.PI },
    ];
    const got = decodeFrame(encodeFrame(vals, types), types);
    assert.deepEqual(got, vals);
});

test("roundtrip: v128 preserves both u64 limbs", () => {
    const types = [T.v128];
    const vals = [{ tag: "v128", val: [0xffff_ffff_ffff_ffffn, 0x0123_4567_89ab_cdefn] }];
    const got = decodeFrame(encodeFrame(vals, types), types);
    assert.deepEqual(got, vals);
});

test("roundtrip: empty types → empty buffer, empty decode", () => {
    const buf = encodeFrame([], []);
    assert.equal(buf.byteLength, 0);
    const got = decodeFrame(buf, []);
    assert.deepEqual(got, []);
});

test("arity mismatch: throws on encode", () => {
    assert.throws(
        () => encodeFrame([{ tag: "i32", val: 1 }], [T.i32, T.i32]),
        /arity mismatch/,
    );
});

test("decode: too-short buffer throws", () => {
    assert.throws(
        () => decodeFrame(new Uint8Array(3), [T.i32]),
        /buffer/,
    );
});

test("accept types as strings too (parity with { tag } shape)", () => {
    const buf = encodeFrame([{ tag: "i32", val: 7 }], ["i32"]);
    const got = decodeFrame(buf, ["i32"]);
    assert.deepEqual(got, [{ tag: "i32", val: 7 }]);
});
