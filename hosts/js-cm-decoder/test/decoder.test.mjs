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
});
