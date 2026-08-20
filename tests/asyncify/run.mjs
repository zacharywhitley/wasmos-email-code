// Runtime driver for the --async-fallback=asyncify tests.
//
// Usage:
//   node tests/asyncify/run.mjs [--no-jspi] <emitted-mjs>
//
// Unlike tests/jspi/run.mjs, this driver takes no <wasm> positional:
// the transpile-role emit embeds the wasm bytes into `_module_bytes_0`
// inside the emitted .mjs, so `instantiate()` needs no external wasm.
//
// With --no-jspi we delete WebAssembly.Suspending and .promising
// BEFORE importing the emitted mjs so the emitted
// `_selectSuspensionBackend()` (run at load time) picks the asyncify
// backend. Without it, both backends stay available and JSPI wins
// by source order (see tests/asyncify.rs::asyncify_precedence_source_order_lock).
//
// On success the driver prints two lines and exits 0:
//   BACKEND <name>
//   OK <value>
// On failure it prints `FAIL ...` on stderr and exits non-zero.

import { pathToFileURL } from "node:url";

const args = process.argv.slice(2);
const noJspi = args[0] === "--no-jspi" && (args.shift(), true);
const mjsPath = args[0];
if (!mjsPath) {
    console.error("usage: run.mjs [--no-jspi] <emitted-mjs>");
    process.exit(2);
}

if (noJspi) {
    // Delete rather than shadow — the emit surface checks
    // `typeof WebAssembly.Suspending === "function"`, and a shadowed
    // const on globalThis still passes the typeof lookup on the
    // intrinsic. Delete strips the property so the selector falls
    // through to asyncify.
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
        // A microtask tick forces the suspension path to actually
        // unwind — a synchronous return would eagerly resolve and
        // never exercise the driver's state machine.
        await new Promise((r) => setTimeout(r, 1));
        return x * 2;
    },
};

try {
    const exports = await instantiate(imports);
    // The chosen backend is a non-enumerable property on the returned
    // exports (mandatory since PR 4 Step 6). A missing value here is
    // a real emit regression — a silent "unknown" fallback would let
    // a broken emit shape pass this harness, so fail loud instead.
    const backendName = exports._activeSuspensionBackend;
    if (typeof backendName !== "string" || backendName.length === 0) {
        console.error(
            `FAIL emitted mjs did not expose \`_activeSuspensionBackend\` `
            + `on instantiate() exports (got ${typeof backendName}: ${backendName}); `
            + `regression against PR 4 Step 6.`
        );
        process.exit(5);
    }
    console.log(`BACKEND ${backendName}`);

    // Route the RAW wasm export through _driver.invoke so the driver
    // pumps the state machine on BOTH backends (Asyncify: unwind →
    // await import promise → rewind; JSPI: WebAssembly.promising wrap).
    // Must pass the raw _instance export (not the emitted JS wrapper)
    // because WebAssembly.promising() requires a wasm function.
    // Follow-up: emit-side auto-wrap as a separate PR (see
    // docs/design-async-phase-b.md §Export-invoke).
    const result = await exports._driver.invoke(exports._instance.exports.call)(21);
    if (observedArg !== 21) {
        console.error(`FAIL async impl received ${observedArg}, expected 21`);
        process.exit(6);
    }
    if (result !== 42) {
        console.error(`FAIL wasm returned ${result}, expected 42`);
        process.exit(7);
    }
    // Print BOTH sentinels: generic `OK <val>` for backend-agnostic
    // callers and a backend-specific `ASYNCIFY_OK`/`JSPI_OK` for tests
    // that assert a specific path was exercised.
    console.log(`OK ${result}`);
    console.log(`${noJspi ? "ASYNCIFY_OK" : "JSPI_OK"} ${result}`);
    process.exit(0);
} catch (e) {
    console.error(`FAIL ${e && e.stack ? e.stack : e}`);
    process.exit(8);
}
