import test from "node:test";
import assert from "node:assert/strict";
import { readFile, access } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createShim } from "../src/index.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const WASM_PATH = resolve(HERE, "../../../target/wasm32-unknown-unknown/release/wasi_p2_clocks.wasm");

async function loadOrSkip() {
    try {
        await access(WASM_PATH);
    } catch {
        return null;
    }
    return await readFile(WASM_PATH);
}

test("wasi_p2_clocks.wasm: monotonic clock advances between two calls", async (t) => {
    const bytes = await loadOrSkip();
    if (!bytes) {
        t.skip("wasi_p2_clocks.wasm not present — run `just build-wasm`");
        return;
    }
    const module = await WebAssembly.compile(bytes);
    const shim = createShim();
    const instance = await shim.linkAndInstantiate(module);

    const first = instance.exports.wasi_clocks_monotonic_now();
    const deadline = Date.now() + 5;
    while (Date.now() < deadline) {}
    const second = instance.exports.wasi_clocks_monotonic_now();

    assert.equal(typeof first, "bigint");
    assert.equal(typeof second, "bigint");
    assert.ok(second > first, `expected second (${second}) > first (${first})`);
});

test("wasi_p2_clocks.wasm: monotonic resolution is positive", async (t) => {
    const bytes = await loadOrSkip();
    if (!bytes) {
        t.skip("wasi_p2_clocks.wasm not present — run `just build-wasm`");
        return;
    }
    const module = await WebAssembly.compile(bytes);
    const shim = createShim();
    const instance = await shim.linkAndInstantiate(module);

    const r = instance.exports.wasi_clocks_monotonic_resolution();
    assert.equal(typeof r, "bigint");
    assert.ok(r > 0n, `expected positive resolution, got ${r}`);
});
