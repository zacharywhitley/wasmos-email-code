import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { bootRuntimeGuest, RuntimeGuest } from "../src/runtime_guest.mjs";
import { createComponentRuntime } from "../src/component_runtime.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));

function resolveRuntimeGuest() {
    const envOverride = process.env.WASMCM_RUNTIME_GUEST_WASM;
    if (envOverride) return envOverride;
    return resolve(HERE, "../../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");
}

function resolve06Record() {
    // Prefer the raw component — componentRuntime.compile expects Component
    // Model binary bytes, not wasmcm-transpile output (the .transpiled-*.wasm
    // in hosts/js/test/ is a self-contained wasm blob embedding runtime-guest
    // as data + code; wasmparser inside runtime-guest rejects it as
    // non-component-shaped, surfacing as "function signature mismatch").
    const primary = resolve(HERE, "../../../tests/fixtures/06-record/component.wasm");
    if (existsSync(primary)) return primary;
    return resolve(HERE, "../../js/test/.transpiled-06-record.wasm");
}

test("smoke: boot runtime-guest + expose component-runtime impl shape", async (t) => {
    const rtgPath = resolveRuntimeGuest();
    if (!existsSync(rtgPath)) {
        t.skip(`runtime-guest wasm not built at ${rtgPath}`);
        return;
    }
    let booted;
    try {
        booted = await bootRuntimeGuest(new Uint8Array(await readFile(rtgPath)));
    } catch (e) {
        if (String(e.message ?? e).includes("refusing to link")) {
            t.skip(`layer-1 hosts/js gap: ${e.message}. Add missing env.host_* stubs to hosts/js/src/primitives.mjs to unblock.`);
            return;
        }
        throw e;
    }
    const rg = new RuntimeGuest(booted);
    const { componentRuntime } = createComponentRuntime({ runtimeGuest: rg });

    assert.equal(typeof componentRuntime.compile, "function");
    assert.equal(typeof componentRuntime.instantiate, "function");
    assert.equal(typeof componentRuntime.invoke, "function");
    assert.equal(typeof componentRuntime.componentExportNames, "function");
    assert.equal(typeof componentRuntime.instanceExportNames, "function");
});

test("smoke: compile a fixture component through runtime-guest", async (t) => {
    const rtgPath = resolveRuntimeGuest();
    if (!existsSync(rtgPath)) { t.skip(`runtime-guest not built at ${rtgPath}`); return; }
    const fixturePath = resolve06Record();
    if (!existsSync(fixturePath)) { t.skip(`fixture not present at ${fixturePath}`); return; }
    const rtgBytes = await readFile(rtgPath);
    const fixtureBytes = await readFile(fixturePath);
    let booted;
    try {
        booted = await bootRuntimeGuest(new Uint8Array(rtgBytes));
    } catch (e) {
        if (String(e.message ?? e).includes("refusing to link")) {
            t.skip(`layer-1 hosts/js gap: ${e.message}`);
            return;
        }
        throw e;
    }
    const rg = new RuntimeGuest(booted);
    const { componentRuntime } = createComponentRuntime({ runtimeGuest: rg });

    const compiled = componentRuntime.compile([...new Uint8Array(fixtureBytes)]);
    assert.equal(compiled.tag, "ok", `compile err: ${JSON.stringify(compiled.val)}`);
    assert.ok(compiled.val instanceof Object);
});

test("smoke: instantiate non-empty caps → unsupported-feature", async (t) => {
    const rtgPath = resolveRuntimeGuest();
    if (!existsSync(rtgPath)) { t.skip(`runtime-guest not built`); return; }
    const fixturePath = resolve06Record();
    if (!existsSync(fixturePath)) { t.skip(`fixture not present`); return; }
    let booted;
    try {
        booted = await bootRuntimeGuest(new Uint8Array(await readFile(rtgPath)));
    } catch (e) {
        if (String(e.message ?? e).includes("refusing to link")) {
            t.skip(`layer-1 hosts/js gap: ${e.message}`);
            return;
        }
        throw e;
    }
    const rg = new RuntimeGuest(booted);
    const { componentRuntime } = createComponentRuntime({ runtimeGuest: rg });

    const compiled = componentRuntime.compile([...new Uint8Array(await readFile(fixturePath))]);
    assert.equal(compiled.tag, "ok");
    const instr = componentRuntime.instantiate(compiled.val, [{ name: "wasi:filesystem", scope: "/tmp" }]);
    assert.equal(instr.tag, "err");
    assert.equal(instr.val.tag, "unsupported-feature");
});
