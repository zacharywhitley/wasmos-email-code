// Dual-mode pre-compile-picker probe.
//
// Usage:
//   node tests/asyncify/dual-probe.mjs [--no-jspi] <emitted-mjs>
//
// The Dual emit inlines a `_selectBlob()` at module-load time and
// pins the picked backend into `_preferredBackend` before any
// `WebAssembly.compile` runs. Its answer is later reflected on the
// non-enumerable `_activeSuspensionBackend` property of the value
// returned from `instantiate()` (PR 4 Step 6).
//
// This probe exercises Gap 5c (per design PR 4 Step 9): the picker
// must return "jspi" when the JSPI globals are present and
// "asyncify" when they are missing. It NEVER returns "none" — one
// of the two blobs is always compilable.
//
// The probe deletes JSPI globals BEFORE dynamic-import so the
// module-load `_selectBlob()` observes the right host shape. It
// calls `instantiate()` with a stub import so the module runs to
// completion without actually invoking the wasm-side suspending
// export — that's the round-trip driver's job (run.mjs), not this
// probe's.
//
// On success prints one line and exits 0:
//   PREFERRED <name>
// On failure prints `FAIL ...` on stderr and exits non-zero.

import { pathToFileURL } from "node:url";

const args = process.argv.slice(2);
const noJspi = args[0] === "--no-jspi" && (args.shift(), true);
const mjsPath = args[0];
if (!mjsPath) {
    console.error("usage: dual-probe.mjs [--no-jspi] <emitted-mjs>");
    process.exit(2);
}

if (noJspi) {
    // Delete rather than shadow — the emit surface checks
    // `typeof WebAssembly.Suspending === "function"`, and a shadowed
    // global still passes the typeof lookup on the intrinsic. Delete
    // strips the property so the selector falls through to asyncify.
    // Defensive check mirrors run.mjs: if a future Node makes JSPI
    // non-configurable, `delete` becomes a no-op and this probe
    // would silently start reporting "jspi" in the non-JSPI arm —
    // fail loud instead.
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

// Stub import — never actually called by this probe, which only
// reads the picker's decision and does NOT invoke the suspending
// export. The picker fires at module load (already run above via
// the dynamic import), so instantiate() is only here to surface
// `_activeSuspensionBackend` on the returned exports.
const imports = {
    "async-double": async (x) => x * 2,
};

try {
    const exports = await instantiate(imports);
    const backend = exports._activeSuspensionBackend ?? "unknown";
    if (backend === "none") {
        // Dual's picker never returns "none" — one of the two
        // blobs is always compilable. Fail loud so a regression
        // in _selectBlob's fallthrough surfaces immediately.
        console.error("FAIL _preferredBackend was \"none\" — picker fallthrough regression");
        process.exit(5);
    }
    console.log(`PREFERRED ${backend}`);
    process.exit(0);
} catch (e) {
    console.error(`FAIL ${e && e.stack ? e.stack : e}`);
    process.exit(8);
}
