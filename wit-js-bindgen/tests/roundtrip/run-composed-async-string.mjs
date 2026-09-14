// Node driver for the C8-runtime-fixup-9 String round-trip harness.
// Imports the emitted .mjs bindings for fixture 48-composed-async-
// string-runtime, invokes the exported async `do-work()`, awaits its
// returned Promise<string>, and prints ROUNDTRIP_OK <value> on success
// or ROUNDTRIP_FAIL <reason> on any failure path (thrown exception,
// unhandled rejection, timeout, or the _liftFuture fallback path
// never firing — the whole point of fixup-9 is exercising THAT path
// against a String payload for the first time).
//
// Usage:
//   node tests/roundtrip/run-composed-async-string.mjs <emitted-mjs>
//
// Success sentinel (stdout, exit 0):
//   ROUNDTRIP_OK hello
// Failure sentinels (stderr, non-zero exit):
//   ROUNDTRIP_FAIL <reason>
//
// See docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point C
// (driver body) and §8 (`Q4` — the fallback-path activation probe
// made permanent in JS_RUNTIME).

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-composed-async-string.mjs <emitted-mjs>");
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

    // Diagnostic: prove the two schedulers actually have distinct memory
    // objects. Same guardrail as run-composed-async-scalar.mjs; the
    // cross-memory pump is what exercises the C6j/C8-fixup-9 lift path.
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

    // do-work() → Promise<Promise<string>> in the P3 emit shape (async
    // export returns a future<string>, lifted to Promise<string> on the
    // JS side via _liftFuture → rec.deserialize → _liftString).
    const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
    const value = await withTimeout(Promise.resolve(outer), 5000, "future<string> resolve");

    if (typeof value !== "string" || value !== "hello") {
        console.error(`ROUNDTRIP_FAIL expected "hello", got ${JSON.stringify(value)}`);
        process.exit(8);
    }

    // Q4 gate — the un-thrown deserialize path is what fixup-9 lands.
    // If the fast _futureTable path masked the test (fallback never
    // fired), the whole activation probe is moot; refute here.
    if (!globalThis.__liftFutureFallbackCount || globalThis.__liftFutureFallbackCount === 0) {
        console.error("ROUNDTRIP_FAIL fallback path never fired — fast _futureTable path masked the test");
        process.exit(9);
    }

    console.log(`ROUNDTRIP_OK ${value}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
