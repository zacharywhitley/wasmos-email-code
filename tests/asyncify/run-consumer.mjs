// PR3.5d Consumer-role round-trip harness.
//
// Usage:
//   node tests/asyncify/run-consumer.mjs [--no-jspi] <emitted-mjs> <wasm-path>
//
// Unlike tests/asyncify/run.mjs (transpile-role harness which embeds
// the wasm bytes), the Consumer role expects the caller to supply a
// core module at instantiate() time. This harness compiles the
// pre-asyncified fixture, hands it to the emitted instantiate(), and
// exercises the async import via the exported `call`.
//
// With --no-jspi we delete WebAssembly.Suspending / .promising BEFORE
// importing the emitted mjs so `_selectSuspensionBackend()` picks
// asyncify (same trick as tests/asyncify/run.mjs). The pre-asyncified
// fixture carries the asyncify_* exports so the driver's bindInstance
// succeeds.
//
// Success prints (exit 0):
//   BACKEND <name>
//   OK <value>
//   ASYNCIFY_OK <value>   (only under --no-jspi)
//   JSPI_OK <value>       (only when JSPI is present)
// Failure prints `FAIL ...` on stderr and exits non-zero.

import { pathToFileURL } from "node:url";
import { readFile } from "node:fs/promises";

const args = process.argv.slice(2);
const noJspi = args[0] === "--no-jspi" && (args.shift(), true);
const mjsPath = args[0];
const wasmPath = args[1];
if (!mjsPath || !wasmPath) {
    console.error("usage: run-consumer.mjs [--no-jspi] <emitted-mjs> <wasm-path>");
    process.exit(2);
}

if (noJspi) {
    delete WebAssembly.Suspending;
    delete WebAssembly.promising;
    if (typeof WebAssembly.Suspending === "function"
        || typeof WebAssembly.promising === "function") {
        console.error("FAIL failed to delete JSPI globals — host provides them non-configurably?");
        process.exit(3);
    }
}

const mod = await import(pathToFileURL(mjsPath).href);
const { instantiate } = mod;
if (typeof instantiate !== "function") {
    console.error("FAIL emitted mjs did not export `instantiate`");
    process.exit(4);
}

let observedArg = null;
const imports = {
    "async-double": async (x) => {
        observedArg = x;
        // Microtask tick to force the suspension path.
        await new Promise((r) => setTimeout(r, 1));
        return x * 2;
    },
};

try {
    const bytes = await readFile(wasmPath);
    // Consumer's instantiate() accepts Uint8Array | ArrayBuffer |
    // Response | Module | Promise<Module> under --async-imports (see
    // PR3.5a widened first-arg accept-list). Pass raw bytes to
    // exercise the wide-accept path.
    const exports = await instantiate(bytes, imports);

    // Unlike the transpile-role emit (which exposes
    // `_activeSuspensionBackend` on the returned exports via PR 4
    // Step 6 in src/emit/transpile.rs), the Consumer emit
    // (src/emit/js.rs) currently exposes only `_instance` and
    // `_driver` — no backend seam. Fall back to "unknown" here rather
    // than fail-loud; the follow-up fix (mirroring PR 4 Step 6 into
    // the Consumer emit) is out of scope for this harness change.
    // See the NIT 3 commit body for the audit and follow-up marker.
    const backendName = exports._activeSuspensionBackend
        ?? exports._instance?.exports?._activeSuspensionBackend
        ?? "unknown";
    console.log(`BACKEND ${backendName}`);

    // Task #16: `_exports["call"]` is auto-wrapped through
    // `_driver.invoke(...)` at emit time (see
    // docs/design-async-phase-b-export-autowrap.md §Emit shape),
    // so callers can `await exports.call(21)` directly on both JSPI
    // and Asyncify hosts. The prior double-hop through
    // `exports._driver.invoke(exports._instance.exports.call)` is
    // no longer required — dropping it here is the harness half of
    // the auto-wrap acceptance criterion.
    const result = await exports.call(21);
    if (observedArg !== 21) {
        console.error(`FAIL async impl received ${observedArg}, expected 21`);
        process.exit(6);
    }
    if (result !== 42) {
        console.error(`FAIL wasm returned ${result}, expected 42`);
        process.exit(7);
    }
    console.log(`OK ${result}`);
    console.log(`${noJspi ? "ASYNCIFY_OK" : "JSPI_OK"} ${result}`);
    process.exit(0);
} catch (e) {
    console.error(`FAIL ${e && e.stack ? e.stack : e}`);
    process.exit(8);
}
