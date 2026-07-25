import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import {
    decodeComponent,
    compileCoreModule,
    compileAllCoreModules,
    DecoderError,
    SECTION,
} from "../src/index.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../..");

// -------------------------------------------------------------------
// Preamble sanity.
// -------------------------------------------------------------------

test("rejects a truncated buffer", () => {
    assert.throws(() => decodeComponent(new Uint8Array([0x00, 0x61])), DecoderError);
});

test("rejects a core wasm module (version 0x01, not 0x0d)", () => {
    const core = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
    assert.throws(() => decodeComponent(core), DecoderError);
});

test("accepts a bare 8-byte component preamble", () => {
    const empty = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]);
    const decoded = decodeComponent(empty);
    assert.equal(decoded.kind, "component");
    assert.equal(decoded.coreModules.length, 0);
    assert.equal(decoded.imports.length, 0);
    assert.equal(decoded.exports.length, 0);
    assert.equal(decoded.sections.length, 0);
});

// -------------------------------------------------------------------
// Fixture: 00-empty (only the preamble).
// -------------------------------------------------------------------

test("fixture 00-empty decodes cleanly", async () => {
    const p = resolve(REPO_ROOT, "tests/fixtures/00-empty/component.wasm");
    if (!existsSync(p)) return;
    const bytes = new Uint8Array(await readFile(p));
    const decoded = decodeComponent(bytes);
    assert.equal(decoded.coreModules.length, 0);
    assert.deepEqual(decoded.preamble.version, [0x0d, 0x00]);
    assert.deepEqual(decoded.preamble.layer, [0x01, 0x00]);
});

// -------------------------------------------------------------------
// Fixture: 11-two-modules — two core modules + lifted exports.
// -------------------------------------------------------------------

test("fixture 11-two-modules exposes both core modules as compilable wasm", async (t) => {
    const p = resolve(REPO_ROOT, "tests/fixtures/11-two-modules/component.wasm");
    if (!existsSync(p)) { t.skip(`fixture missing: ${p}`); return; }
    const bytes = new Uint8Array(await readFile(p));
    const decoded = decodeComponent(bytes);

    assert.equal(decoded.coreModules.length, 2, "should extract two core modules");

    // Each core module must start with the core wasm preamble (\0asm\1\0\0\0).
    for (const [i, mod] of decoded.coreModules.entries()) {
        assert.deepEqual(
            Array.from(mod.subarray(0, 8)),
            [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00],
            `core module ${i} preamble`,
        );
        const compiled = await WebAssembly.compile(mod);
        assert.ok(compiled instanceof WebAssembly.Module, `core module ${i} compiles`);
    }

    // Both exports lifted at the component level.
    const names = decoded.exports.map((e) => e.key).sort();
    assert.deepEqual(names, ["compute", "increment"]);

    // At least one canon lift entry per export.
    const lifts = decoded.canon.filter((c) => c.kind === "lift");
    assert.ok(lifts.length >= 2, `expected two lifts, got ${lifts.length}: ${JSON.stringify(decoded.canon)}`);
});

// -------------------------------------------------------------------
// Fixture: 06-record — imports/exports with typed values.
// -------------------------------------------------------------------

test("fixture 06-record: decodes without hitting deferred features", async (t) => {
    const p = resolve(REPO_ROOT, "tests/fixtures/06-record/component.wasm");
    if (!existsSync(p)) { t.skip(`fixture missing: ${p}`); return; }
    const bytes = new Uint8Array(await readFile(p));
    const decoded = decodeComponent(bytes);
    assert.ok(decoded.coreModules.length >= 1);
    // Any recognized top-level export has a `key`.
    for (const ex of decoded.exports) {
        assert.equal(typeof ex.key, "string");
    }
});

// -------------------------------------------------------------------
// Real target: adapter_wasm_cm.component.wasm (built by wasmos).
// This is the primary consumer the JSPI e2e agent flagged.
// -------------------------------------------------------------------

test("adapter_wasm_cm.component.wasm decodes and first core module compiles", async (t) => {
    const p = process.env.WASMCM_ADAPTER_WASM
        ?? resolve(REPO_ROOT, "../wasmos/target/wasm32-unknown-unknown/release/adapter_wasm_cm.component.wasm");
    if (!existsSync(p)) { t.skip(`adapter component missing at ${p}`); return; }
    const bytes = new Uint8Array(await readFile(p));
    const decoded = decodeComponent(bytes);

    assert.equal(decoded.kind, "component");
    assert.ok(decoded.coreModules.length >= 1,
        `expected at least one core module in adapter component, got ${decoded.coreModules.length}`);

    // Verify the core module compiles with WebAssembly.compile — this
    // is the property JSPI e2e's report identified as blocking.
    const module0 = await compileCoreModule(decoded, 0);
    assert.ok(module0 instanceof WebAssembly.Module,
        "adapter's first core module must be a valid core wasm blob");

    // Compile all modules for good measure.
    const allModules = await compileAllCoreModules(decoded);
    assert.equal(allModules.length, decoded.coreModules.length);
    for (const m of allModules) {
        assert.ok(m instanceof WebAssembly.Module);
    }

    // Report shape wit-js-bindgen-side handoff will read.
    // Adapter component should have imports (its consumed WITs) and
    // exports (its produced WITs). We don't assert counts because the
    // adapter world can evolve; we do assert every entry has a name.
    for (const im of decoded.imports) {
        assert.equal(typeof im.key, "string");
        assert.ok(im.key.length > 0, "import name must be non-empty");
    }
    for (const ex of decoded.exports) {
        assert.equal(typeof ex.key, "string");
        assert.ok(ex.key.length > 0, "export name must be non-empty");
    }

    // Section directory should include at least CORE_MODULE.
    const ids = new Set(decoded.sections.map((s) => s.id));
    assert.ok(ids.has(SECTION.CORE_MODULE), "must have a core-module section");

    // The adapter exercises the async / streams / waitables canon
    // families. Post the async-canon decoder work, the tail-opaque
    // marker must not appear and every canon entry must have a real
    // kind (not the retired "opaque" sentinel).
    assert.ok(!decoded.features.has("canon-tail-opaque"),
        `adapter still reports canon-tail-opaque: ${JSON.stringify([...decoded.features])}`);
    for (const c of decoded.canon) {
        assert.notEqual(c.kind, "opaque",
            "no canon entry should remain opaque now that async ops decode");
    }
    // Any residual "canon-op-0x??" bucket flags mean an opaque path
    // silently produced a feature tag — fail loudly.
    for (const f of decoded.features) {
        assert.ok(!f.startsWith("canon-op-0x"),
            `residual per-op feature bucket ${f} means an op wasn't fully decoded`);
    }
});

// -------------------------------------------------------------------
// Synthetic canon-section fixtures covering every discriminant in
// design/mvp/Binary.md → Canonical Definitions. These construct
// minimal components with only a preamble + canon (id 8) section, so
// the tests exercise the decoder without depending on a real component
// toolchain being installed.
// -------------------------------------------------------------------

// LEB128 (unsigned) encoder — matches the Reader in decoder.mjs.
function uleb(n) {
    const bytes = [];
    do {
        let b = n & 0x7f;
        n >>>= 7;
        if (n !== 0) b |= 0x80;
        bytes.push(b);
    } while (n !== 0);
    return bytes;
}

// Build a component whose only content is a canon section wrapping the
// given per-entry byte sequences.
function componentWithCanonEntries(entries) {
    const canonPayload = [...uleb(entries.length), ...entries.flat()];
    const section = [8, ...uleb(canonPayload.length), ...canonPayload];
    return new Uint8Array([
        0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00, // preamble
        ...section,
    ]);
}

test("canon: task.cancel / subtask.cancel / subtask.drop / backpressure.*", () => {
    const bytes = componentWithCanonEntries([
        [0x05],                    // task.cancel
        [0x06, 0x00],              // subtask.cancel (sync)
        [0x06, 0x01],              // subtask.cancel (async)
        [0x0d],                    // subtask.drop
        [0x08],                    // backpressure.set (removed, still recognized)
        [0x24],                    // backpressure.inc
        [0x25],                    // backpressure.dec
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon.map((c) => c.kind), [
        "task.cancel",
        "subtask.cancel",
        "subtask.cancel",
        "subtask.drop",
        "backpressure.set",
        "backpressure.inc",
        "backpressure.dec",
    ]);
    assert.equal(d.canon[1].async, false);
    assert.equal(d.canon[2].async, true);
    assert.ok(d.features.has("async"));
    assert.ok(d.features.has("backpressure-set-removed"));
    assert.ok(!d.features.has("canon-tail-opaque"));
});

test("canon: task.return decodes resultlist (single + empty)", () => {
    const bytes = componentWithCanonEntries([
        // task.return with single-result u32, opts=[] .
        // 0x09 <resultlist=0x00 valtype=0x79> <opts count=0>
        [0x09, 0x00, 0x79, 0x00],
        // task.return with empty result, opts=[] .
        // 0x09 <resultlist=0x01 0x00> <opts count=0>
        [0x09, 0x01, 0x00, 0x00],
        // task.return with typeidx=7 result, opts=[realloc=f42].
        [0x09, 0x00, ...uleb(7), ...uleb(1), 0x04, ...uleb(42)],
    ]);
    const d = decodeComponent(bytes);
    assert.equal(d.canon[0].kind, "task.return");
    assert.deepEqual(d.canon[0].result, { kind: "prim", prim: "u32" });
    assert.deepEqual(d.canon[0].opts, []);
    assert.equal(d.canon[1].result, null);
    assert.deepEqual(d.canon[2].result, { kind: "typeidx", typeIdx: 7 });
    assert.deepEqual(d.canon[2].opts, [{ kind: "realloc", coreFuncIdx: 42 }]);
});

test("canon: context.{get,set} decode valtype + slot", () => {
    const bytes = componentWithCanonEntries([
        [0x0a, 0x79, ...uleb(0)],  // context.get u32 slot=0
        [0x0b, 0x7a, ...uleb(3)],  // context.set s32 slot=3
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon[0], { kind: "context.get", valType: { kind: "prim", prim: "u32" }, slot: 0 });
    assert.deepEqual(d.canon[1], { kind: "context.set", valType: { kind: "prim", prim: "s32" }, slot: 3 });
});

test("canon: stream.* full family", () => {
    const t = 5;
    const bytes = componentWithCanonEntries([
        [0x0e, ...uleb(t)],                                  // stream.new
        [0x0f, ...uleb(t), ...uleb(1), 0x03, ...uleb(0)],   // stream.read opts=[memory 0]
        [0x10, ...uleb(t), ...uleb(0)],                      // stream.write opts=[]
        [0x11, ...uleb(t), 0x00],                            // stream.cancel-read sync
        [0x12, ...uleb(t), 0x01],                            // stream.cancel-write async
        [0x13, ...uleb(t)],                                  // stream.drop-readable
        [0x14, ...uleb(t)],                                  // stream.drop-writable
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon.map((c) => c.kind), [
        "stream.new", "stream.read", "stream.write",
        "stream.cancel-read", "stream.cancel-write",
        "stream.drop-readable", "stream.drop-writable",
    ]);
    for (const c of d.canon) assert.equal(c.typeIdx, t);
    assert.deepEqual(d.canon[1].opts, [{ kind: "memory", coreMemIdx: 0 }]);
    assert.equal(d.canon[3].async, false);
    assert.equal(d.canon[4].async, true);
    assert.ok(d.features.has("streams"));
});

test("canon: future.* full family", () => {
    const t = 9;
    const bytes = componentWithCanonEntries([
        [0x15, ...uleb(t)],
        [0x16, ...uleb(t), ...uleb(0)],
        [0x17, ...uleb(t), ...uleb(0)],
        [0x18, ...uleb(t), 0x01],
        [0x19, ...uleb(t), 0x00],
        [0x1a, ...uleb(t)],
        [0x1b, ...uleb(t)],
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon.map((c) => c.kind), [
        "future.new", "future.read", "future.write",
        "future.cancel-read", "future.cancel-write",
        "future.drop-readable", "future.drop-writable",
    ]);
    for (const c of d.canon) assert.equal(c.typeIdx, t);
    assert.equal(d.canon[3].async, true);
    assert.equal(d.canon[4].async, false);
    assert.ok(d.features.has("futures"));
});

test("canon: error-context.* full family", () => {
    const bytes = componentWithCanonEntries([
        [0x1c, ...uleb(0)],
        [0x1d, ...uleb(0)],
        [0x1e],
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon.map((c) => c.kind), [
        "error-context.new", "error-context.debug-message", "error-context.drop",
    ]);
    assert.ok(d.features.has("error-context"));
});

test("canon: waitable-set.* + waitable.join", () => {
    const bytes = componentWithCanonEntries([
        [0x1f],                                     // waitable-set.new
        [0x20, 0x00, ...uleb(0)],                   // waitable-set.wait cancel? memidx
        [0x21, 0x01, ...uleb(0)],                   // waitable-set.poll cancel? memidx
        [0x22],                                     // waitable-set.drop
        [0x23],                                     // waitable.join
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon.map((c) => c.kind), [
        "waitable-set.new", "waitable-set.wait", "waitable-set.poll",
        "waitable-set.drop", "waitable.join",
    ]);
    assert.equal(d.canon[1].cancel, false);
    assert.equal(d.canon[2].cancel, true);
    assert.equal(d.canon[1].coreMemIdx, 0);
    assert.ok(d.features.has("waitables"));
});

test("canon: thread.* (non-shared) full family", () => {
    const bytes = componentWithCanonEntries([
        [0x0c, 0x00],                                     // thread.yield (sync)
        [0x26],                                           // thread.index
        [0x27, ...uleb(1), ...uleb(2)],                   // thread.new-indirect (coretypeidx=1, tableidx=2)
        [0x28],                                           // thread.resume-later
        [0x29, 0x01],                                     // thread.suspend cancellable
        [0x2a, 0x00],                                     // thread.suspend-then-resume
        [0x2b, 0x01],                                     // thread.yield-then-resume
        [0x2c, 0x00],                                     // thread.suspend-then-promote
        [0x2d, 0x01],                                     // thread.yield-then-promote
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon.map((c) => c.kind), [
        "thread.yield", "thread.index", "thread.new-indirect",
        "thread.resume-later", "thread.suspend",
        "thread.suspend-then-resume", "thread.yield-then-resume",
        "thread.suspend-then-promote", "thread.yield-then-promote",
    ]);
    assert.deepEqual(d.canon[2], {
        kind: "thread.new-indirect", coreTypeIdx: 1, coreTableIdx: 2,
    });
    assert.ok(d.features.has("threads"));
});

test("canon: thread.spawn-* (shared-everything)", () => {
    const bytes = componentWithCanonEntries([
        [0x40, 0x00, ...uleb(3)],                         // thread.spawn-ref (unshared)
        [0x41, 0x01, ...uleb(3), ...uleb(4)],             // thread.spawn-indirect (shared)
        [0x42, 0x00],                                     // thread.available-parallelism (unshared)
    ]);
    const d = decodeComponent(bytes);
    assert.deepEqual(d.canon[0], { kind: "thread.spawn-ref", shared: false, coreTypeIdx: 3 });
    assert.deepEqual(d.canon[1], {
        kind: "thread.spawn-indirect", shared: true, coreTypeIdx: 3, coreTableIdx: 4,
    });
    assert.deepEqual(d.canon[2], { kind: "thread.available-parallelism", shared: false });
    assert.ok(d.features.has("threads-shared"));
});

test("canon: unknown discriminant throws DecoderError (no silent tail)", () => {
    // 0x99 is not assigned in the current spec.
    const bytes = componentWithCanonEntries([[0x99]]);
    assert.throws(() => decodeComponent(bytes), DecoderError);
});
