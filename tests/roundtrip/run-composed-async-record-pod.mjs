// Node driver for the C8-stacking-a POD-aggregate round-trip harness.
// Imports the emitted .mjs bindings for fixture 46-composed-async-record-
// pod-runtime, invokes exported async `do-work()`, awaits its returned
// Promise<{x:u32, y:u32}>, and prints `ROUNDTRIP_OK 42,100` on success
// or `ROUNDTRIP_FAIL <reason>` on any failure path.
//
// Usage: node tests/roundtrip/run-composed-async-record-pod.mjs <emitted-mjs>
// Success sentinel (stdout, exit 0): ROUNDTRIP_OK 42,100
// Failure sentinels (stderr, non-zero exit): ROUNDTRIP_FAIL <reason>
// See docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md
// §5 Fence #SA-11.

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-composed-async-record-pod.mjs <emitted-mjs>");
    process.exit(2);
}

process.on("unhandledRejection", (reason) => {
    console.error(`ROUNDTRIP_FAIL unhandled rejection: ${reason?.stack ?? reason}`);
    process.exit(3);
});

function withTimeout(promise, ms, label) {
    let timer;
    const timeout = new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`timeout after ${ms}ms: ${label}`)), ms);
    });
    return Promise.race([
        Promise.resolve(promise).finally(() => clearTimeout(timer)),
        timeout,
    ]);
}

try {
    const mod = await import(pathToFileURL(mjsPath).href);
    if (typeof mod.instantiate !== "function") {
        console.error("ROUNDTRIP_FAIL emitted mjs did not export `instantiate`");
        process.exit(4);
    }

    const exports = await withTimeout(mod.instantiate({}), 5000, "instantiate");

    // Fence #SA-12 — diagnostic: prove distinct memories.
    // NOTE: The G-indices of the two component instances SHIFT relative
    // to fixture 45-runtime because the memory-host modules occupy
    // additional slots. We scan for ANY pair of `_instances[N]` entries
    // with `memory` properties that differ (layout-independent check).
    const instArr = exports._instances;
    if (!instArr) {
        console.error("ROUNDTRIP_FAIL exports._instances missing");
        process.exit(5);
    }
    const memHolders = Object.values(instArr).filter(i => i && i.memory);
    if (memHolders.length < 2) {
        console.error(`ROUNDTRIP_FAIL fewer than 2 memory-carrying instances (got ${memHolders.length})`);
        process.exit(5);
    }
    const distinct = new Set(memHolders.map(i => i.memory)).size;
    if (distinct < 2) {
        console.error("ROUNDTRIP_FAIL all core-instances share one WebAssembly.Memory — cross-memory pump would not be exercised");
        process.exit(6);
    }

    if (typeof exports["do-work"] !== "function") {
        console.error(`ROUNDTRIP_FAIL exports["do-work"] not a function (got: ${typeof exports["do-work"]})`);
        process.exit(7);
    }

    const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
    const value = await withTimeout(Promise.resolve(outer), 5000, "future<tuple<u32,u32>> resolve");

    // The lifted tuple shape depends on the emit; expect [42, 100] (array)
    // or { 0: 42, 1: 100 } (indexable object) — accept both.
    const x = Array.isArray(value) ? value[0] : value?.[0] ?? value?.x;
    const y = Array.isArray(value) ? value[1] : value?.[1] ?? value?.y;
    if (x !== 42 || y !== 100) {
        console.error(`ROUNDTRIP_FAIL expected (42,100), got ${JSON.stringify(value)} (x=${x}, y=${y})`);
        process.exit(8);
    }
    console.log(`ROUNDTRIP_OK ${x},${y}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
