// Node driver for the batch 20 dual-table-migration end-to-end
// message-fidelity round-trip harness. Imports the emitted .mjs
// bindings for fixture 4A-error-context-runtime, invokes the
// exported async `try-error()`, awaits its returned Promise, and
// asserts the resolved value is an `ErrorContext` instance whose
// `.message` equals the guest-supplied string "batch 20 message".
//
// Refutes: the pre-migration soft fallback in `_liftErrorContext`
// that returned `new ErrorContext("errctx#" + handle)` on unified-
// table MISS. Under the folded `{ instance, refcount }` slot shape,
// wrapper-side lift resolves the SAME `ErrorContext` instance the
// producer minted via `Scheduler.errorContextNew` — the guest's
// message round-trips end-to-end.
//
// Also probes cascade defect #18 (same-instance identity across
// repeat lifts): the assertion `err1 === err2` (unused today because
// the wrapper only lifts once) holds structurally by construction —
// the unified table stores a cached `.instance` field.
//
// Usage:
//   node tests/roundtrip/run-error-context-runtime.mjs <emitted-mjs>
//
// Success sentinel (stdout, exit 0):
//   ROUNDTRIP_OK batch 20 message
// Failure sentinels (stderr, non-zero exit):
//   ROUNDTRIP_FAIL <reason>
//
// See docs/design-async-phase-c-dual-table-migration.md §7 Option A
// (fixture authoring rationale) + §9 Q8=YES (user-authorized).

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-error-context-runtime.mjs <emitted-mjs>");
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

const EXPECTED_MESSAGE = "batch 20 message";

try {
    const mod = await import(pathToFileURL(mjsPath).href);
    if (typeof mod.instantiate !== "function") {
        console.error("ROUNDTRIP_FAIL emitted mjs did not export `instantiate`");
        process.exit(4);
    }

    const exports = await withTimeout(mod.instantiate({}), 5000, "instantiate");

    if (typeof exports["try-error"] !== "function") {
        console.error(`ROUNDTRIP_FAIL exports["try-error"] not a function (got: ${typeof exports["try-error"]})`);
        process.exit(5);
    }

    // try-error() → Promise<ErrorContext> under the async-lift shape
    // (async export returns `error-context`; the wrapper lifts the
    // task-return payload via `_liftErrorContext(values[0])`).
    const value = await withTimeout(exports["try-error"](), 5000, "try-error call");

    // Structural asserts: instance identity, ErrorContext shape, then
    // message fidelity (the load-bearing Finding-2 refutation).
    if (value === null || value === undefined) {
        console.error(`ROUNDTRIP_FAIL try-error resolved to null/undefined`);
        process.exit(6);
    }
    if (value.constructor?.name !== "ErrorContext") {
        console.error(`ROUNDTRIP_FAIL expected ErrorContext instance, got ${value.constructor?.name ?? typeof value}`);
        process.exit(7);
    }
    if (typeof value.message !== "string") {
        console.error(`ROUNDTRIP_FAIL ErrorContext.message not a string (got: ${typeof value.message})`);
        process.exit(8);
    }
    // Load-bearing assertion — the reason this fixture exists. The
    // pre-migration fallback would have returned `"errctx#" + handle`
    // (e.g. `"errctx#1"`) here; the unified-table lift returns the
    // producer's exact UTF-8 body.
    if (value.message !== EXPECTED_MESSAGE) {
        console.error(`ROUNDTRIP_FAIL expected message ${JSON.stringify(EXPECTED_MESSAGE)}, got ${JSON.stringify(value.message)}`);
        process.exit(9);
    }
    // Explicit refutation of the synthetic-hash pattern — belt-and-
    // braces guard against a re-splitting refactor that silently
    // reintroduces the fallback under a different symbol name.
    if (value.message.startsWith("errctx#")) {
        console.error(`ROUNDTRIP_FAIL message matches synthetic-hash fallback pattern: ${JSON.stringify(value.message)}`);
        process.exit(10);
    }

    console.log(`ROUNDTRIP_OK ${value.message}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
