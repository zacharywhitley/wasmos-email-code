// Node driver for the C8 wasmtime-parity round-trip harness. Imports
// the emitted .mjs bindings for fixture 45-runtime, invokes the
// exported async `do-work()`, awaits its returned Promise<u32>, and
// prints ROUNDTRIP_OK <value> on success or ROUNDTRIP_FAIL <reason>
// on any failure path (thrown exception, unhandled rejection, timeout).
//
// Usage:
//   node tests/roundtrip/run-composed-async-scalar.mjs <emitted-mjs>
//
// Success sentinel (stdout, exit 0):
//   ROUNDTRIP_OK 42
// Failure sentinels (stderr, non-zero exit):
//   ROUNDTRIP_FAIL <reason>
//
// See docs/design-async-phase-c8-wasmtime-round-trip.md §1 Fence #C8-8.

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-composed-async-scalar.mjs <emitted-mjs>");
    process.exit(2);
}

// Fence #C8-E3 — any unhandled rejection is a test failure.
process.on("unhandledRejection", (reason) => {
    console.error(`ROUNDTRIP_FAIL unhandled rejection: ${reason?.stack ?? reason}`);
    process.exit(3);
});

// Fence #C8-E4 — bounded wall clock; a deadlocked pump surfaces as
// timeout rather than a stuck test process.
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

    // Fence #C8-E2 — diagnostic: prove the two schedulers actually
    // have distinct memory objects. If they do not, the round-trip
    // trivially "passes" via same-memory copies, hiding the whole
    // point of C6j's cross-memory correctness fix.
    const inst0 = exports._instances?.[0];
    const inst3 = exports._instances?.[3];
    if (!inst0 || !inst3) {
        const keys = exports._instances
            ? Object.keys(exports._instances).join(",")
            : "<missing>";
        console.error(`ROUNDTRIP_FAIL _instances[0]/[3] not present on exports (got: ${keys})`);
        process.exit(5);
    }
    if (inst0.memory === inst3.memory) {
        console.error("ROUNDTRIP_FAIL producer + consumer share one WebAssembly.Memory — cross-memory pump would not be exercised");
        process.exit(6);
    }

    if (typeof exports["do-work"] !== "function") {
        console.error(`ROUNDTRIP_FAIL exports["do-work"] not a function (got: ${typeof exports["do-work"]})`);
        process.exit(7);
    }

    // do-work() → Promise<Promise<u32>> in the P3 emit shape (async
    // export returns a future<u32>, lifted to Promise<u32> on the JS
    // side). Await both layers via Promise.resolve to be idempotent
    // regardless of which layer wraps the payload.
    const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
    const value = await withTimeout(Promise.resolve(outer), 5000, "future<u32> resolve");

    if (value !== 42) {
        console.error(`ROUNDTRIP_FAIL expected 42, got ${JSON.stringify(value)}`);
        process.exit(8);
    }
    // Fence #C8-8 — canonical success sentinel.
    console.log(`ROUNDTRIP_OK ${value}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
