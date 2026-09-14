// Integration tests for hosts/js-cm/src/core_engine.mjs — exercises the
// wasmcm:host/core-engine JS impl end-to-end against a minimal core-Wasm
// module built inline from raw bytes (no external fixture required).

import { test } from "node:test";
import assert from "node:assert/strict";

import { createCoreEngine } from "../src/core_engine.mjs";
import { encodeDispatchFrame, dispatchFrameLayout } from "../src/index.mjs";

// ---------------------------------------------------------------------------
// Minimal WASM helpers — build a tiny core module inline. Keeps the
// integration test hermetic (no fixture files needed).
// ---------------------------------------------------------------------------

function leb128(n) {
    const out = [];
    let x = n >>> 0;
    do {
        let b = x & 0x7f;
        x >>>= 7;
        if (x !== 0) b |= 0x80;
        out.push(b);
    } while (x !== 0);
    return out;
}

function section(id, payload) {
    return [id, ...leb128(payload.length), ...payload];
}

// (module (func (export "add") (param i32 i32) (result i32)
//   local.get 0 local.get 1 i32.add))
function buildAddModule() {
    const bytes = new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
        // type section: () (type 0) = (i32, i32) -> i32
        ...section(1, [
            0x01,              // 1 type
            0x60,              // func
            0x02, 0x7f, 0x7f,  // 2 params: i32 i32
            0x01, 0x7f,        // 1 result: i32
        ]),
        // func section: 1 func of type 0
        ...section(3, [0x01, 0x00]),
        // export section: 1 export: "add" -> func 0
        ...section(7, [
            0x01,
            0x03, 0x61, 0x64, 0x64, // "add"
            0x00, 0x00,             // kind=func, idx=0
        ]),
        // code section: 1 func body
        ...section(10, [
            0x01,        // 1 body
            0x07,        // body length
            0x00,        // 0 locals
            0x20, 0x00,  // local.get 0
            0x20, 0x01,  // local.get 1
            0x6a,        // i32.add
            0x0b,        // end
        ]),
    ]);
    return bytes;
}

// (module (memory (export "mem") 1))
function buildMemoryModule() {
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        ...section(5, [0x01, 0x00, 0x01]),               // memory: 1 mem, no max, min=1
        ...section(7, [
            0x01,
            0x03, 0x6d, 0x65, 0x6d,                        // "mem"
            0x02, 0x00,                                    // kind=memory, idx=0
        ]),
    ]);
}

// (module (global (export "g") (mut i32) (i32.const 42)))
function buildGlobalModule() {
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        ...section(6, [                                    // global section
            0x01,           // 1 global
            0x7f, 0x01,     // i32, mut
            0x41, 0x2a,     // i32.const 42
            0x0b,           // end
        ]),
        ...section(7, [
            0x01,
            0x01, 0x67,     // "g"
            0x03, 0x00,     // kind=global, idx=0
        ]),
    ]);
}

// (module (import "env" "cb" (func (param i32) (result i32)))
//         (func (export "run") (param i32) (result i32)
//           local.get 0 call 0))
function buildImportModule() {
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        // type section: [ (i32) -> i32 ] shared by import + local func
        ...section(1, [
            0x01,
            0x60, 0x01, 0x7f, 0x01, 0x7f,
        ]),
        // import section: env.cb : func type 0
        ...section(2, [
            0x01,
            0x03, 0x65, 0x6e, 0x76,        // "env"
            0x02, 0x63, 0x62,              // "cb"
            0x00, 0x00,                    // kind=func, type=0
        ]),
        // func section: 1 func of type 0
        ...section(3, [0x01, 0x00]),
        // export section: "run" -> func 1
        ...section(7, [
            0x01,
            0x03, 0x72, 0x75, 0x6e,
            0x00, 0x01,
        ]),
        // code section
        ...section(10, [
            0x01,
            0x06,           // body length
            0x00,           // 0 locals
            0x20, 0x00,     // local.get 0
            0x10, 0x00,     // call 0
            0x0b,           // end
        ]),
    ]);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

test("core-engine: query-engine-capabilities returns the expected shape", () => {
    const { coreEngine } = createCoreEngine();
    const caps = coreEngine["query-engine-capabilities"]();
    for (const key of [
        "multiValue", "referenceTypes", "bulkMemory", "multiMemory",
        "memory64", "functionReferences", "gc", "exceptions",
        "threads", "simd", "tailCall",
    ]) {
        assert.equal(typeof caps[key], "boolean", `${key} is boolean`);
    }
});

test("core-engine: compile + module-imports + module-exports", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildAddModule());
    assert.equal(r.tag, "ok", `compile failed: ${JSON.stringify(r.val)}`);
    const modWrapper = r.val;
    const imports = coreEngine["module-imports"](modWrapper);
    assert.deepEqual(imports, []);
    const exports = coreEngine["module-exports"](modWrapper);
    assert.equal(exports.length, 1);
    assert.equal(exports[0][0], "add");
    assert.equal(exports[0][1].tag, "function");
});

test("core-engine: instantiate + instance-export-func + call", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildAddModule());
    assert.equal(r.tag, "ok");
    const inst = coreEngine.instantiate(r.val, []);
    assert.equal(inst.tag, "ok", `instantiate failed: ${JSON.stringify(inst.val)}`);
    const fnR = coreEngine["instance-export-func"](inst.val, "add");
    assert.equal(fnR.tag, "ok");
    assert.ok(fnR.val, "expected function wrapper");
    const called = coreEngine.call(fnR.val, [
        { tag: "i32", val: 40 },
        { tag: "i32", val: 2 },
    ]);
    assert.equal(called.tag, "ok", `call failed: ${JSON.stringify(called.val)}`);
    assert.equal(called.val.length, 1);
    assert.deepEqual(called.val[0], { tag: "i32", val: 42 });
});

test("core-engine: missing export returns None", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildAddModule());
    const inst = coreEngine.instantiate(r.val, []);
    const missing = coreEngine["instance-export-func"](inst.val, "nope");
    assert.equal(missing.tag, "ok");
    assert.equal(missing.val, undefined);
});

test("core-engine: memory export + typed read/write + size/grow", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildMemoryModule());
    assert.equal(r.tag, "ok");
    const inst = coreEngine.instantiate(r.val, []);
    assert.equal(inst.tag, "ok");
    const memR = coreEngine["instance-export-memory"](inst.val, "mem");
    assert.equal(memR.tag, "ok");
    const mem = memR.val;
    assert.equal(coreEngine["memory-size-pages"](mem), 1);
    const w = coreEngine["memory-write-u32"](mem, 100n, 0xdeadbeef);
    assert.equal(w.tag, "ok");
    const rr = coreEngine["memory-read-u32"](mem, 100n);
    assert.equal(rr.tag, "ok");
    assert.equal(rr.val >>> 0, 0xdeadbeef);
    const grow = coreEngine["memory-grow"](mem, 1n);
    assert.equal(grow.tag, "ok");
    assert.equal(grow.val, 1);
    assert.equal(coreEngine["memory-size-pages"](mem), 2);
});

test("core-engine: memory OOB read returns trap(memory-out-of-bounds)", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildMemoryModule());
    const inst = coreEngine.instantiate(r.val, []);
    const memR = coreEngine["instance-export-memory"](inst.val, "mem");
    const oob = coreEngine["memory-read-u32"](memR.val, BigInt(1 << 20));
    assert.equal(oob.tag, "err");
    assert.equal(oob.val.tag, "trap");
    assert.equal(oob.val.val.tag, "memory-out-of-bounds");
});

test("core-engine: global-get / global-set roundtrip", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildGlobalModule());
    const inst = coreEngine.instantiate(r.val, []);
    const glbR = coreEngine["instance-export-global"](inst.val, "g");
    assert.equal(glbR.tag, "ok");
    const g = glbR.val;
    const v0 = coreEngine["global-get"](g);
    assert.equal(v0.val | 0, 42);
    const s = coreEngine["global-set"](g, { tag: "i32", val: 7 });
    assert.equal(s.tag, "ok");
    const v1 = coreEngine["global-get"](g);
    assert.equal(v1.val | 0, 7);
});

test("core-engine: table-grow / table-get / table-set surface Unsupported", () => {
    const { coreEngine } = createCoreEngine();
    const g = coreEngine["table-grow"](null, 1, { tag: "funcref", val: undefined });
    assert.equal(g.tag, "err");
    assert.equal(g.val.tag, "unsupported-feature");
    assert.match(g.val.val, /deferred/);
    const gt = coreEngine["table-get"](null, 0);
    assert.equal(gt.val.tag, "unsupported-feature");
    const st = coreEngine["table-set"](null, 0, { tag: "funcref", val: undefined });
    assert.equal(st.val.tag, "unsupported-feature");
});

test("core-engine: instantiate with missing import → uninstantiable error", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildImportModule());
    // no bindings supplied
    const inst = coreEngine.instantiate(r.val, []);
    assert.equal(inst.tag, "err");
    assert.match(inst.val.tag, /uninstantiable|unlinkable/);
});

test("core-engine: compile invalid bytes → compile error", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(new Uint8Array([0, 1, 2, 3]));
    assert.equal(r.tag, "err");
    assert.equal(r.val.tag, "compile");
});

test("core-engine: function-binding import without dispatcher → uninstantiable (parity with rust-cm)", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildImportModule());
    // Pass a function-binding but no GuestDispatch registered.
    const funcBinding = {
        type: { params: [{ tag: "i32" }], results: [{ tag: "i32" }] },
        callbackId: 42n,
    };
    const inst = coreEngine.instantiate(r.val, [{
        key: { module: "env", name: "cb" },
        binding: { tag: "function", val: funcBinding },
    }]);
    assert.equal(inst.tag, "err");
    assert.match(String(inst.val.val ?? ""), /dispatcher/i);
});

test("core-engine: GuestDispatch validation — missing exports throws", () => {
    const { coreEngine } = createCoreEngine();
    // Instance wrapper without the required exports.
    const fakeInst = { instance: { exports: {} } };
    assert.throws(() => new coreEngine.GuestDispatch(fakeInst, "wasmcm_dispatch"));
});

test("core-engine: guest-dispatch end-to-end via a self-hosted dispatcher", () => {
    // Build a stand-in "dispatcher instance" that speaks the wasmcm_alloc /
    // wasmcm_free / wasmcm_dispatch protocol. The dispatcher's wasmcm_dispatch
    // reads (i32) i-in from the arg frame, writes (i32) i-out = 2*i-in to
    // the result frame, and returns the result pointer.
    //
    // Then compile buildImportModule() which calls env.cb(param) → i32,
    // wire env.cb as a function-binding whose callback-id routes through
    // the dispatcher, and assert run(21) == 42.

    const { coreEngine } = createCoreEngine();

    // Dispatcher is itself a wasm instance with alloc/free/dispatch/memory.
    // For test simplicity we hand-craft an instance-shaped JS object.
    const memory = new WebAssembly.Memory({ initial: 1 });
    const buf = memory.buffer;
    let bumpPtr = 128; // trivial bump allocator
    const dispatcherExports = {
        memory,
        wasmcm_alloc: (size, _align) => {
            const p = bumpPtr;
            bumpPtr += size;
            return p;
        },
        wasmcm_free: (_p, _sz) => { /* no-op */ },
        wasmcm_dispatch: (_callbackId, argPtr) => {
            // Read one i32 from arg frame (layout: [i32] → size 4, align 4)
            const argsBuf = new DataView(memory.buffer, Number(argPtr), 4);
            const arg = argsBuf.getInt32(0, true);
            // Write result i32 at a fresh alloc.
            const resPtr = bumpPtr;
            bumpPtr += 4;
            new DataView(memory.buffer, resPtr, 4).setInt32(0, arg * 2, true);
            return resPtr;
        },
    };
    // Fake Instance wrapper matching what _ht_instance.get(rep) would return.
    const dispatcherWrapper = { instance: { exports: dispatcherExports } };

    // Register the dispatcher.
    const gd = new coreEngine.GuestDispatch(dispatcherWrapper, "wasmcm_dispatch");
    assert.ok(gd);

    // Now instantiate the import module with env.cb bound to the dispatcher.
    const r = coreEngine.compile(buildImportModule());
    assert.equal(r.tag, "ok");
    const funcBinding = {
        type: { params: [{ tag: "i32" }], results: [{ tag: "i32" }] },
        callbackId: 99n,
    };
    const inst = coreEngine.instantiate(r.val, [{
        key: { module: "env", name: "cb" },
        binding: { tag: "function", val: funcBinding },
    }]);
    assert.equal(inst.tag, "ok", `instantiate failed: ${JSON.stringify(inst.val)}`);

    const runR = coreEngine["instance-export-func"](inst.val, "run");
    assert.equal(runR.tag, "ok");
    // instance-export-func doesn't reflect signature on this engine — patch
    // funcType manually so `call` decodes the result. (In practice adapter-
    // wasm-cm knows the type from the WIT world it consumes.)
    runR.val.funcType = { params: [{ tag: "i32" }], results: [{ tag: "i32" }] };
    const called = coreEngine.call(runR.val, [{ tag: "i32", val: 21 }]);
    assert.equal(called.tag, "ok", `call failed: ${JSON.stringify(called.val)}`);
    assert.deepEqual(called.val, [{ tag: "i32", val: 42 }]);
});

test("core-engine: dispatch-frame layout matches spec for (i32) → (i32)", () => {
    // Sanity check on the internal layout the guest-dispatch codepath uses.
    const arg = dispatchFrameLayout([{ tag: "i32" }]);
    const res = dispatchFrameLayout([{ tag: "i32" }]);
    assert.deepEqual(arg, { size: 4, align: 4 });
    assert.deepEqual(res, { size: 4, align: 4 });
    const buf = encodeDispatchFrame([{ tag: "i32", val: 21 }], [{ tag: "i32" }]);
    assert.deepEqual([...buf], [21, 0, 0, 0]);
});

// ---------------------------------------------------------------------------
// probe-and-cache trampoline (signature reflection for imports/exports)
// ---------------------------------------------------------------------------

// Byte-string encoding helper for names in wasm section payloads.
function nameBytes(s) {
    const utf8 = new TextEncoder().encode(s);
    return [utf8.length, ...utf8];
}

// (module
//   (type (func (param i32 i32) (result i32)))
//   (type (func))
//   (import "env" "add" (func (type 0)))
//   (func (type 1) i32.const 1 i32.const 2 call 0 drop)
//   (start 1))
// Instantiating this triggers env.add(1, 2) during start.
function buildImportAddStartModule() {
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        ...section(1, [
            0x02,
            0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f,   // (i32,i32) -> i32
            0x60, 0x00, 0x00,                     // () -> ()
        ]),
        ...section(2, [
            0x01,
            ...nameBytes("env"),
            ...nameBytes("add"),
            0x00, 0x00,                           // func kind, type 0
        ]),
        ...section(3, [0x01, 0x01]),              // 1 func of type 1
        ...section(8, [0x01]),                    // start func idx 1
        ...section(10, [
            0x01,
            0x09,                                 // body length
            0x00,                                 // 0 locals
            0x41, 0x01,                           // i32.const 1
            0x41, 0x02,                           // i32.const 2
            0x10, 0x00,                           // call 0
            0x1a,                                 // drop
            0x0b,                                 // end
        ]),
    ]);
}

// (module
//   (type (func (param i64)))
//   (type (func))
//   (import "env" "receive_i64" (func (type 0)))
//   (func (type 1) i64.const 42 call 0)
//   (start 1))
function buildImportI64StartModule() {
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        ...section(1, [
            0x02,
            0x60, 0x01, 0x7e, 0x00,               // (i64) -> ()
            0x60, 0x00, 0x00,                     // () -> ()
        ]),
        ...section(2, [
            0x01,
            ...nameBytes("env"),
            ...nameBytes("receive_i64"),
            0x00, 0x00,
        ]),
        ...section(3, [0x01, 0x01]),
        ...section(8, [0x01]),
        ...section(10, [
            0x01,
            0x06,                                 // body length
            0x00,                                 // 0 locals
            0x42, 0x2a,                           // i64.const 42
            0x10, 0x00,                           // call 0
            0x0b,                                 // end
        ]),
    ]);
}

// (module
//   (type (func))
//   (import "env" "unused" (func (type 0)))
//   (func (type 0) unreachable)
//   (start 1))
// start traps immediately, so probeInstance fails and no import is
// ever recorded — verifies graceful placeholder fallback.
function buildTrapStartModule() {
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        ...section(1, [0x01, 0x60, 0x00, 0x00]),
        ...section(2, [
            0x01,
            ...nameBytes("env"),
            ...nameBytes("unused"),
            0x00, 0x00,
        ]),
        ...section(3, [0x01, 0x00]),
        ...section(8, [0x01]),
        ...section(10, [
            0x01,
            0x03,                                 // body length
            0x00,                                 // 0 locals
            0x00,                                 // unreachable
            0x0b,                                 // end
        ]),
    ]);
}

test("probe: import (i32,i32)->i32 recovers arity=2", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildImportAddStartModule());
    assert.equal(r.tag, "ok", `compile failed: ${JSON.stringify(r.val)}`);
    const imports = coreEngine["module-imports"](r.val);
    assert.equal(imports.length, 1);
    const [key, ty] = imports[0];
    assert.deepEqual(key, { module: "env", name: "add" });
    assert.equal(ty.tag, "function");
    // Arity is the load-bearing observation.
    assert.equal(ty.val.params.length, 2, "expected 2 params from probe");
    // Both args are integer-valued Numbers → probe reports i32 (lossy
    // fallback: i32 vs f32 vs integer-valued f64 are indistinguishable).
    assert.equal(ty.val.params[0].tag, "i32");
    assert.equal(ty.val.params[1].tag, "i32");
    // Result arity is not observable at the trampoline call site.
    assert.deepEqual(ty.val.results, []);
});

test("probe: BigInt args are distinguished from Number → i64", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildImportI64StartModule());
    assert.equal(r.tag, "ok");
    const imports = coreEngine["module-imports"](r.val);
    assert.equal(imports.length, 1);
    const [key, ty] = imports[0];
    assert.deepEqual(key, { module: "env", name: "receive_i64" });
    assert.equal(ty.tag, "function");
    assert.equal(ty.val.params.length, 1);
    // BigInt is the one exact recovery — verifies the i64 path.
    assert.equal(ty.val.params[0].tag, "i64",
        "i64 wasm import must come through as JS BigInt");
});

test("probe: export (i32,i32)->i32 recovers signature via .length + probe cache", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildAddModule());
    assert.equal(r.tag, "ok");
    const exports = coreEngine["module-exports"](r.val);
    assert.equal(exports.length, 1);
    const [name, ty] = exports[0];
    assert.equal(name, "add");
    assert.equal(ty.tag, "function");
    // Whether via type-reflection (params=[i32,i32]) or the .length
    // fallback (arity=2 → 2×i32), the params count must be 2.
    assert.equal(ty.val.params.length, 2);
    // The smoke fallback assumes a single i32 result for non-zero-arity
    // exports; type-reflection would report the same. Either way, one
    // result value is expected.
    assert.equal(ty.val.results.length, 1);
});

test("probe: trap-in-start module falls back to placeholder without crashing", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildTrapStartModule());
    assert.equal(r.tag, "ok");
    // module-imports must not throw even though probing traps.
    const imports = coreEngine["module-imports"](r.val);
    assert.equal(imports.length, 1);
    const [key, ty] = imports[0];
    assert.deepEqual(key, { module: "env", name: "unused" });
    assert.equal(ty.tag, "function");
    // Import was never called before the trap, so no signature was
    // observed — the placeholder must show.
    assert.deepEqual(ty.val.params, []);
    assert.deepEqual(ty.val.results, []);
    // Exports side also survives: nothing exported.
    const exports = coreEngine["module-exports"](r.val);
    assert.deepEqual(exports, []);
});

test("probe: results are cached per Module — second call is a no-op", () => {
    const { coreEngine, _internal } = createCoreEngine();
    const r = coreEngine.compile(buildImportAddStartModule());
    assert.equal(r.tag, "ok");
    const first = _internal.probeModuleSignatures(r.val.module);
    const second = _internal.probeModuleSignatures(r.val.module);
    // Same object identity → the cache hit path returned early.
    assert.strictEqual(first, second, "probe cache must return the same object");
});

test("probe: inferCoreTypeFromJs classifies observed values", () => {
    const { _internal } = createCoreEngine();
    const infer = _internal.inferCoreTypeFromJs;
    assert.deepEqual(infer(42n), { tag: "i64" });
    assert.deepEqual(infer(0n), { tag: "i64" });
    assert.deepEqual(infer(1), { tag: "i32" });
    assert.deepEqual(infer(-1), { tag: "i32" });
    // Fractional Number → f64 (lossy: an f32 would arrive as Number too).
    assert.deepEqual(infer(1.5), { tag: "f64" });
    // Anything else defers to the type-reflection proposal via the
    // documented v128 fallback; we keep i32 as a safe placeholder here.
    assert.deepEqual(infer({}), { tag: "i32" });
});

test("probe: instance-export-func consults probe cache for funcType", () => {
    const { coreEngine } = createCoreEngine();
    const r = coreEngine.compile(buildAddModule());
    const inst = coreEngine.instantiate(r.val, []);
    assert.equal(inst.tag, "ok");
    const fnR = coreEngine["instance-export-func"](inst.val, "add");
    assert.equal(fnR.tag, "ok");
    // Prior to the probe wiring this was `{params:[], results:[]}`;
    // now it must reflect the arity discovered by the export probe.
    assert.equal(fnR.val.funcType.params.length, 2);
    assert.equal(fnR.val.funcType.results.length, 1);
});
