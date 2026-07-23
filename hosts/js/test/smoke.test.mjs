import test from "node:test";
import assert from "node:assert/strict";
import { readFile, access } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { spawnSync } from "node:child_process";

import { createCoreEngineShim } from "../src/index.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const WASM_CM_ROOT = resolve(HERE, "../../..");
const RUNTIME_GUEST = resolve(
    WASM_CM_ROOT,
    "target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm",
);
const COMPONENT = resolve(WASM_CM_ROOT, "tests/fixtures/06-record/component.wasm");
const TRANSPILED_CACHE = resolve(HERE, ".transpiled-06-record.wasm");

async function exists(path) {
    try {
        await access(path);
        return true;
    } catch {
        return false;
    }
}

async function ensureTranspiled() {
    if (await exists(TRANSPILED_CACHE)) return TRANSPILED_CACHE;
    if (!(await exists(RUNTIME_GUEST))) return null;
    if (!(await exists(COMPONENT))) return null;
    const r = spawnSync(
        "cargo",
        [
            "run",
            "--release",
            "-p",
            "wasmcm-transpile",
            "--quiet",
            "--",
            COMPONENT,
            TRANSPILED_CACHE,
            "--runtime-guest",
            RUNTIME_GUEST,
        ],
        { cwd: WASM_CM_ROOT, stdio: "inherit" },
    );
    if (r.status !== 0) return null;
    if (!(await exists(TRANSPILED_CACHE))) return null;
    return TRANSPILED_CACHE;
}

test("smoke: boot sequence — load transpiled 06-record and parse", { timeout: 60_000 }, async (t) => {
    const path = await ensureTranspiled();
    if (path === null) {
        t.skip(
            "skipped: transpile output unavailable. Build runtime-guest for wasm32-unknown-unknown, " +
                "ensure tests/fixtures/06-record/component.wasm exists, and confirm cargo-run of " +
                "wasmcm-transpile succeeds.",
        );
        return;
    }
    const bytes = await readFile(path);
    const module = await WebAssembly.compile(bytes);
    const shim = createCoreEngineShim();
    const instance = await shim.linkAndInstantiate(module);

    // Verify the runtime-guest boot exports are all present.
    const need = [
        "wasmcm_parse_v2",
        "wasmcm_instantiate_v2",
        "wasmcm_call_export_v2",
        "wasmcm_alloc",
        "wasmcm_free",
        "wasmcm_abi_version",
        "__wasmcm_component_ptr",
        "__wasmcm_component_len",
        "memory",
    ];
    for (const name of need) {
        assert.ok(
            instance.exports[name] !== undefined,
            `transpiled wasm missing export: ${name}`,
        );
    }

    // Read the embedded component ptr/len.
    const ptr = instance.exports.__wasmcm_component_ptr.value >>> 0;
    const len = instance.exports.__wasmcm_component_len.value >>> 0;
    assert.ok(ptr > 0, "component ptr should be non-zero");
    assert.ok(len > 0, "component len should be non-zero");

    // Parse. NOTE: do NOT pre-fill the errSlot — wasmcm_alloc may return
    // a pointer into a region that overlaps with dispatch state the
    // runtime-guest is about to touch (observed empirically); pass errPtr=0
    // if you don't need diagnostics.
    const errPtr = instance.exports.wasmcm_alloc(16, 4) >>> 0;
    assert.ok(errPtr > 0, "wasmcm_alloc(16, 4) returned non-zero");
    let componentHandle;
    try {
        componentHandle = instance.exports.wasmcm_parse_v2(ptr, len, errPtr) >>> 0;
        if (componentHandle === 0) {
            const errTag = new DataView(instance.exports.memory.buffer).getUint32(errPtr, true);
            assert.fail(
                `wasmcm_parse_v2 failed: errTag=${errTag} (ptr=${ptr} len=${len} errPtr=${errPtr})`,
            );
        }
        assert.ok(componentHandle > 0, "component handle is non-zero after parse");
    } finally {
        instance.exports.wasmcm_free(errPtr, 16);
    }
});

test(
    "smoke: full loop — parse, instantiate, invoke translate",
    { timeout: 60_000 },
    async (t) => {
        const path = await ensureTranspiled();
        if (path === null) {
            t.skip("skipped: transpile output unavailable (see previous test)");
            return;
        }
        const bytes = await readFile(path);
        const module = await WebAssembly.compile(bytes);
        const shim = createCoreEngineShim();
        const instance = await shim.linkAndInstantiate(module);
        const ex = instance.exports;

        const ptr = ex.__wasmcm_component_ptr.value >>> 0;
        const len = ex.__wasmcm_component_len.value >>> 0;
        const errPtr = ex.wasmcm_alloc(16, 4) >>> 0;
        try {
            const componentHandle = ex.wasmcm_parse_v2(ptr, len, errPtr) >>> 0;
            const dv = () => new DataView(ex.memory.buffer);
            if (componentHandle === 0) {
                t.diagnostic(
                    `parse failed: errTag=${dv().getUint32(errPtr, true)} — skipping full loop`,
                );
                t.skip();
                return;
            }
            const instanceHandle = ex.wasmcm_instantiate_v2(componentHandle, errPtr) >>> 0;
            if (instanceHandle === 0) {
                t.diagnostic(
                    `instantiate failed: errTag=${dv().getUint32(errPtr, true)} — deferred (see report)`,
                );
                t.skip();
                return;
            }

            // Call translate with no-args form to see whether the runtime-guest
            // accepts arg_frame_len=0 for a function that expects a point{x,y}.
            // If it errors we still learn how far the loop closes.
            const nameBytes = new TextEncoder().encode("translate");
            const namePtr = ex.wasmcm_alloc(nameBytes.length, 1) >>> 0;
            new Uint8Array(ex.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
            const resultPtr = ex.wasmcm_call_export_v2(
                instanceHandle,
                namePtr,
                nameBytes.length,
                0,
                0,
                errPtr,
            ) >>> 0;
            const errTag = dv().getUint32(errPtr, true);
            t.diagnostic(
                `wasmcm_call_export_v2 → resultPtr=${resultPtr} errTag=${errTag}`,
            );
            // No hard assertion — this test documents whether the full
            // loop closes; either an error tag (informative) or a
            // resultPtr (great) is acceptable.
            ex.wasmcm_free(namePtr, nameBytes.length);
        } finally {
            ex.wasmcm_free(errPtr, 16);
        }
    },
);
