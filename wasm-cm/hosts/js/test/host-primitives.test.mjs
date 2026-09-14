import test from "node:test";
import assert from "node:assert/strict";
import { createCoreEngineShim, makeHandleTable, errors } from "../src/index.mjs";

test("handle table allocates monotonic ids starting at 1, freelist reuses", () => {
    const t = makeHandleTable();
    const a = t.insert({ n: 1 });
    const b = t.insert({ n: 2 });
    const c = t.insert({ n: 3 });
    assert.equal(a, 1n);
    assert.equal(b, 2n);
    assert.equal(c, 3n);
    t.remove(b);
    const d = t.insert({ n: 4 });
    assert.equal(d, 2n);
});

test("handle table returns null for unknown or removed handles", () => {
    const t = makeHandleTable();
    const h = t.insert({ n: 1 });
    assert.deepEqual(t.get(h), { n: 1 });
    t.remove(h);
    assert.equal(t.get(h), null);
    assert.equal(t.get(999n), null);
    assert.equal(t.get(0n), null);
});

test("linkTo throws on transpile output with unknown env.host_* import", async () => {
    // Craft a tiny wasm importing env.host_bogus.
    // (i32) -> (i32) function; imports "env"."host_bogus".
    const bytes = new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        // type section: 1 type, (i32) -> (i32)
        0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
        // import section: env.host_bogus func type 0
        0x02, 0x12, 0x01,
        0x03, 0x65, 0x6e, 0x76,
        0x0a, 0x68, 0x6f, 0x73, 0x74, 0x5f, 0x62, 0x6f, 0x67, 0x75, 0x73,
        0x00, 0x00,
    ]);
    const module = await WebAssembly.compile(bytes);
    const shim = createCoreEngineShim();
    assert.throws(() => shim.linkTo(module), /unknown env\.host_bogus/);
});

test("linkTo ignores non-env imports", async () => {
    // wasm with imports from a module other than "env" — shim shouldn't touch.
    const bytes = new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
        // import: other.f func type 0
        0x02, 0x0b, 0x01,
        0x05, 0x6f, 0x74, 0x68, 0x65, 0x72,
        0x01, 0x66,
        0x00, 0x00,
    ]);
    const module = await WebAssembly.compile(bytes);
    const shim = createCoreEngineShim();
    const bag = shim.linkTo(module);
    assert.equal(bag.env, undefined);
});

test("error codes match host_imports.rs constants", () => {
    assert.equal(errors.HOST_OK, 0);
    assert.equal(errors.HOST_ERR_MALFORMED, 1);
    assert.equal(errors.HOST_ERR_INVALID, 2);
    assert.equal(errors.HOST_ERR_UNLINKABLE, 3);
    assert.equal(errors.HOST_ERR_UNINSTANTIABLE, 4);
    assert.equal(errors.HOST_ERR_COMPILE, 5);
    assert.equal(errors.HOST_ERR_TRAP, 6);
    assert.equal(errors.HOST_ERR_UNSUPPORTED, 7);
    assert.equal(errors.HOST_ERR_INVALID_HANDLE, 8);
    assert.equal(errors.HOST_ERR_IO, 9);
});

test("value type constants match host_imports.rs discriminators", () => {
    assert.equal(errors.HOST_VT_I32, 0);
    assert.equal(errors.HOST_VT_I64, 1);
    assert.equal(errors.HOST_VT_F32, 2);
    assert.equal(errors.HOST_VT_F64, 3);
    assert.equal(errors.HOST_VT_V128, 4);
    assert.equal(errors.HOST_VT_FUNCREF, 5);
    assert.equal(errors.HOST_VT_EXTERNREF, 6);
});
