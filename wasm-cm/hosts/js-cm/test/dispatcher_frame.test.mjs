// Golden-vector conformance tests for dispatcher-frame v1.
//
// The JS codec must produce byte-identical output to the Rust reference
// at hosts/rust-cm/src/guest_dispatch.rs — the same adapter-wasm-cm.wasm
// writes and reads these frames on the guest side.
//
// Byte-parity vectors are emitted by the Rust reference into
// hosts/rust-cm/tests/fixtures/dispatcher_frame_v1/{name}.bin +
// {name}.json (metadata: input value list + layout). This suite loads
// each sibling pair, re-encodes the JSON input on the JS side, and
// asserts byte-equality with the Rust-produced .bin blob.
//
// Regenerate fixtures via:
//   `cargo run --release --bin emit_dispatcher_frame_fixtures -p wasmcm-cm-host-rust`
// (run from anywhere in the workspace).
//
// One hand-computed vector remains as a self-consistency guard against
// silent emitter drift (see "self-consistency: hand-computed i32" below).

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
    encodeFrame,
    decodeFrame,
    frameLayout,
    frameOffsets,
    valueBytes,
    valueAlign,
} from "../src/dispatcher_frame.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const FIXTURES_DIR = join(
    __dirname,
    "..",
    "..",
    "rust-cm",
    "tests",
    "fixtures",
    "dispatcher_frame_v1",
);

// The tag-object shape used everywhere in the generated bindings.
const T = {
    i32: { tag: "i32" }, i64: { tag: "i64" },
    f32: { tag: "f32" }, f64: { tag: "f64" },
    v128: { tag: "v128" },
    funcref: { tag: "funcref" }, externref: { tag: "externref" },
};

// ---------------------------------------------------------------------------
// Layout unit tests (no golden bytes) — these remain hand-authored so the
// spec table is self-documented in the JS test suite too.
// ---------------------------------------------------------------------------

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
// Fixture-driven byte-parity tests.
//
// For each {name}.bin / {name}.json pair emitted by the Rust reference:
//   1. Parse the JSON metadata to reconstruct the input value list.
//   2. Run the JS encodeFrame on it.
//   3. Assert byte-equality with the loaded .bin blob.
//
// Also asserts the JS frameOffsets output matches the Rust-computed
// layout stashed in the JSON — catches layout drift independently of
// the encode step.
// ---------------------------------------------------------------------------

// Convert one JSON `values[i]` entry into the CoreValue shape the JS
// `encodeFrame` expects: `{ tag, val }`.
function reifyValue(entry) {
    switch (entry.tag) {
        case "i32":
            return { tag: "i32", val: entry.val };
        case "i64":
            return { tag: "i64", val: BigInt(entry.val_str) };
        case "f32": {
            const buf = new ArrayBuffer(4);
            const dv = new DataView(buf);
            dv.setUint32(0, entry.bits >>> 0, true);
            return { tag: "f32", val: dv.getFloat32(0, true) };
        }
        case "f64": {
            const buf = new ArrayBuffer(8);
            const dv = new DataView(buf);
            dv.setBigUint64(0, BigInt(entry.bits_str), true);
            return { tag: "f64", val: dv.getFloat64(0, true) };
        }
        case "v128":
            return {
                tag: "v128",
                val: [BigInt(entry.lo_str), BigInt(entry.hi_str)],
            };
        case "funcref":
            return { tag: "funcref", val: undefined };
        case "externref":
            return { tag: "externref", val: undefined };
        default:
            throw new Error(`reifyValue: unknown tag ${entry.tag}`);
    }
}

function loadFixture(name) {
    const meta = JSON.parse(
        readFileSync(join(FIXTURES_DIR, `${name}.json`), "utf8"),
    );
    const bytes = new Uint8Array(readFileSync(join(FIXTURES_DIR, `${name}.bin`)));
    return { meta, bytes };
}

function listFixtureNames() {
    return readdirSync(FIXTURES_DIR)
        .filter((f) => f.endsWith(".bin"))
        .map((f) => f.replace(/\.bin$/, ""))
        .sort();
}

// The 12 vectors documented in the emitter — asserted explicitly so a
// missing fixture blows up here rather than silently under-testing.
const EXPECTED_FIXTURES = [
    "empty",
    "mixed_8_all_types",
    "pair_funcref_i32",
    "pair_i32_i64",
    "single_externref_null",
    "single_f32_1_0",
    "single_f64_nan",
    "single_funcref_null",
    "single_i32_42",
    "single_i64_neg1",
    "single_v128_0_15",
    "triple_i32_v128_i32",
];

test("fixtures directory contains the expected vector set", () => {
    const found = listFixtureNames();
    assert.deepEqual(
        found,
        EXPECTED_FIXTURES,
        "checked-in fixture set drifted from expectation — regenerate with " +
            "`cargo run --release --bin emit_dispatcher_frame_fixtures -p wasmcm-cm-host-rust` " +
            "and update EXPECTED_FIXTURES here.",
    );
});

for (const name of EXPECTED_FIXTURES) {
    test(`fixture[${name}]: JS encode matches Rust golden .bin`, () => {
        const { meta, bytes } = loadFixture(name);

        // (1) Layout parity: JS frameOffsets == Rust-emitted layout.
        const layout = frameOffsets(meta.types);
        assert.deepEqual(
            { offsets: layout.offsets, size: layout.size, align: layout.align },
            meta.layout,
            `layout mismatch for ${name}`,
        );

        // (2) Byte parity: JS encodeFrame == Rust-produced bytes.
        const vals = meta.values.map(reifyValue);
        const got = encodeFrame(vals, meta.types);
        assert.equal(
            got.byteLength,
            bytes.byteLength,
            `byte length mismatch for ${name}: js=${got.byteLength} rs=${bytes.byteLength}`,
        );
        assert.deepEqual(
            [...got],
            [...bytes],
            `byte mismatch for ${name}`,
        );

        // (3) Roundtrip sanity: decoding then re-encoding matches too.
        // Skips funcref/externref because decode surfaces `val: undefined`
        // and re-encode writes 8 zero bytes either way — already covered
        // by (2).
        const decoded = decodeFrame(bytes, meta.types);
        const re = encodeFrame(decoded, meta.types);
        assert.deepEqual([...re], [...bytes], `roundtrip mismatch for ${name}`);
    });
}

// ---------------------------------------------------------------------------
// One hand-computed vector kept in-tree as a self-consistency guard.
//
// If the Rust emitter ever drifts (bug introduced in the reference) we
// still want the JS suite to catch it — this test doesn't touch the
// checked-in blobs at all, only the JS codec + the spec.
// ---------------------------------------------------------------------------

test("self-consistency: hand-computed i32=0x11223344 encodes to [0x44,0x33,0x22,0x11]", () => {
    const buf = encodeFrame([{ tag: "i32", val: 0x11223344 }], [T.i32]);
    assert.deepEqual([...buf], [0x44, 0x33, 0x22, 0x11]);
});

// ---------------------------------------------------------------------------
// Behavioural tests (arity, decode-time errors, string type shape).
// Not byte-parity assertions — validate the JS API contract.
// ---------------------------------------------------------------------------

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
