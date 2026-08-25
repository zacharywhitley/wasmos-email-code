// Node driver for the C8-runtime-fixup-11 end-to-end round-trip
// harness. Imports the emitted .mjs bindings for fixture
// 49-composed-async-list-handle-string-runtime, pre-inserts a host
// `T` resource via `_hostResources.insertT({})` (populating BOTH the
// JS-instance table `_ht_root_iface_host__T` AND the cross-scope-
// registered resource table `_rt_root_iface_host__T` per fixup-11
// Touch-point A), invokes the exported async `do-work()`, awaits its
// returned `Promise<Promise<Array<[handle:number, string]>>>`, and
// asserts the round-tripped shape `[[1, "hi"]]`.
//
// This is the FIRST fixture that exercises the bridge-pump list-of-
// handle-tuple cross-mint path over a `list<tuple<own<T>, string>>`
// payload. Without the dual-insert in `_hostResources.insertT`, the
// bridge pump's `_translateHandle(0, 0, 1, false)` throws
// "resource handle 1 not present in scope 0 (freed or out-of-range)"
// on the first per-element cross-copy — see design §4 execution
// trace.
//
// Usage:
//   node tests/roundtrip/run-composed-async-list-handle-string-runtime.mjs <emitted-mjs>
//
// Success sentinel (stdout, exit 0):
//   ROUNDTRIP_OK [[1,"hi"]]
// Failure sentinels (stderr, non-zero exit):
//   ROUNDTRIP_FAIL <reason>
//
// See docs/design-async-phase-c8-runtime-fixup-11.md §5 Touch-point C
// + §10 Q4 (handle-number lift shape) + §10 Q5 (positional assertion
// shape).

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-composed-async-list-handle-string-runtime.mjs <emitted-mjs>");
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

    // Diagnostic: prove the two schedulers actually have distinct
    // memory objects. Fixture 49-runtime places scope-0's guest at
    // _instances[0] and scope-1's guest at _instances[4] — the
    // cross-memory bridge pump is what fixup-11 makes load-bearing.
    const inst0 = exports._instances?.[0];
    const inst4 = exports._instances?.[4];
    if (!inst0 || !inst4) {
        const keys = exports._instances
            ? Object.keys(exports._instances).join(",")
            : "<missing>";
        console.error(`ROUNDTRIP_FAIL _instances[0]/[4] not present on exports (got: ${keys})`);
        process.exit(5);
    }
    if (inst0.memory === inst4.memory) {
        console.error("ROUNDTRIP_FAIL producer + consumer share one WebAssembly.Memory — cross-memory pump would not be exercised");
        process.exit(6);
    }

    if (!exports._hostResources || typeof exports._hostResources.insertT !== "function") {
        console.error(`ROUNDTRIP_FAIL exports._hostResources.insertT not a function (got: ${typeof exports._hostResources?.insertT})`);
        process.exit(7);
    }

    // Fixup-11 load-bearing pre-call: allocates handle 1 in BOTH
    // `_ht_root_iface_host__T` (JS-instance table) AND
    // `_rt_root_iface_host__T` (cross-scope resource table). The
    // guest hardcodes handle=1 in its emitted list body; without
    // this dual-insert the bridge pump's `_translateHandle` throws
    // on the first per-element cross-mint.
    const HOST_T = { name: "host-T-instance-for-fixup-11" };
    const insertedHandle = exports._hostResources.insertT(HOST_T);
    if (insertedHandle !== 1) {
        console.error(`ROUNDTRIP_FAIL expected insertT to return 1 (first insert), got ${insertedHandle}`);
        process.exit(8);
    }

    if (typeof exports["do-work"] !== "function") {
        console.error(`ROUNDTRIP_FAIL exports["do-work"] not a function (got: ${typeof exports["do-work"]})`);
        process.exit(9);
    }

    // do-work() → Promise<Promise<Array<[handle:number, string]>>>
    // in the P3 emit shape. Async export returns
    // `future<list<tuple<own<T>, string>>>`, lifted by _liftFuture →
    // rec.deserialize → _liftListOfHandleStringTuple on the JS side.
    const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
    const value = await withTimeout(
        Promise.resolve(outer),
        5000,
        "future<list<tuple<own<T>, string>>> resolve",
    );

    // Q5-shape assertions — positional `Array<[handleNumber, string]>`
    // per design §10 Q5 default (keeps handle number, not JS instance,
    // per Q4 default).
    if (!Array.isArray(value)) {
        console.error(`ROUNDTRIP_FAIL expected Array, got ${typeof value}: ${JSON.stringify(value)}`);
        process.exit(10);
    }
    if (value.length !== 1) {
        console.error(`ROUNDTRIP_FAIL expected 1 element, got ${value.length}: ${JSON.stringify(value)}`);
        process.exit(11);
    }
    const first = value[0];
    if (!Array.isArray(first) || first.length !== 2) {
        console.error(`ROUNDTRIP_FAIL expected element to be [handle, string] tuple, got ${JSON.stringify(first)}`);
        process.exit(12);
    }
    const [h, s] = first;
    if (h !== 1 || s !== "hi") {
        console.error(`ROUNDTRIP_FAIL expected [[1,"hi"]], got ${JSON.stringify(value)}`);
        process.exit(13);
    }

    // Q4 gate — the un-thrown deserialize path is what fixup-9 lands
    // and what fixup-11 keeps load-bearing here. If the fast
    // `_futureTable` path masked the test (fallback never fired), the
    // whole activation probe is moot; refute here per fixup-9 pattern.
    if (!globalThis.__liftFutureFallbackCount || globalThis.__liftFutureFallbackCount === 0) {
        console.error("ROUNDTRIP_FAIL fallback path never fired — fast _futureTable path masked the test");
        process.exit(14);
    }

    console.log(`ROUNDTRIP_OK ${JSON.stringify(value)}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
