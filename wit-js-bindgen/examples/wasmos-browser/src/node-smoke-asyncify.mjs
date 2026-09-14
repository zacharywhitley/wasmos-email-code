// Node-run sanity check for the asyncify fallback path (task-205).
//
// Deletes WebAssembly.Suspending / promising BEFORE importing the
// loader so the backend picker in `bootRuntimeGuest` selects the
// asyncify path. Then boots the pre-asyncified runtime-guest and
// exercises the same surface the JSPI smoke does — parseComponent
// on form-recovery.wasm, followed by bootComponentGuest +
// callExport.
//
// Success prints every export check plus `ASYNCIFY OK` at the end.
// Failure prints `FAIL ...` and exits non-zero.
//
// Same trick as tests/asyncify/run-consumer.mjs: force-delete JSPI
// globals BEFORE the import. Node 26 exposes both globals natively,
// so without the deletion the backend picker would pick JSPI and
// this smoke would be a duplicate of node-smoke.mjs.

import { readFile } from "node:fs/promises";

if (typeof WebAssembly.Suspending === "function"
    || typeof WebAssembly.promising === "function") {
    delete WebAssembly.Suspending;
    delete WebAssembly.promising;
    if (typeof WebAssembly.Suspending === "function"
        || typeof WebAssembly.promising === "function") {
        console.error("FAIL could not delete JSPI globals — host provides them non-configurably?");
        process.exit(2);
    }
}

const {
    bootRuntimeGuest,
    bootComponentGuest,
    moduleHasAsyncifyExports,
    jspiAvailable,
} = await import("./wasmcm-runtime-guest-loader.mjs");

if (jspiAvailable()) {
    console.error("FAIL jspiAvailable() still returned true after deleting the globals?");
    process.exit(3);
}

// Load the asyncify-instrumented runtime-guest that
// scripts/build-asyncify-guest.sh (in the vtk-wasm consumer repo)
// or an equivalent `wasm-opt --asyncify` invocation produced.
const asyncifyPath = new URL(
    "../runtime-guest/wasmcm_runtime_guest.asyncify.wasm",
    import.meta.url,
);
let bytes;
try {
    bytes = new Uint8Array(await readFile(asyncifyPath));
} catch (err) {
    console.error(
        `FAIL could not read ${asyncifyPath.pathname} — build it first with ` +
        `wasm-opt --asyncify (see vtk-wasm/scripts/build-asyncify-guest.sh).`,
    );
    console.error(err.message);
    process.exit(4);
}

console.log(`asyncify guest: ${bytes.byteLength} bytes`);

// Cross-check via the module inspector helper before booting.
const probeModule = await WebAssembly.compile(bytes);
if (!moduleHasAsyncifyExports(probeModule)) {
    console.error(
        "FAIL moduleHasAsyncifyExports returned false for the asyncify guest — " +
        "either the wasm was not asyncify-instrumented, or the export detector is broken.",
    );
    process.exit(5);
}
console.log("OK  moduleHasAsyncifyExports detected asyncify_* exports");

const boot = await bootRuntimeGuest(bytes);

// The driver should be in asyncify mode.
if (!boot.driver.asyncify) {
    console.error(
        `FAIL driver.asyncify = ${boot.driver.asyncify}, driver.jspi = ${boot.driver.jspi} — ` +
        "backend picker did not select asyncify.",
    );
    process.exit(6);
}
console.log(`OK  driver.asyncify = true (backend picked asyncify, not jspi/sync)`);

// Same required-exports check as node-smoke.mjs — the boot bundle
// should be structurally identical to the JSPI boot bundle.
const required = [
    "wasmcm_alloc",
    "wasmcm_free",
    "wasmcm_parse_v2",
    "wasmcm_register_host_provider",
    "wasmcm_instantiate_with_imports_v2",
    "wasmcm_call_export_v2",
    "cabi_realloc",
    "memory",
];
let ok = true;
for (const name of required) {
    const kind = typeof boot.ex[name];
    const isMem = name === "memory";
    const good = isMem
        ? boot.ex[name] instanceof WebAssembly.Memory
        : kind === "function";
    console.log(`  ${good ? "OK " : "MISS"} export ${name} (${kind})`);
    if (!good) ok = false;
}
console.log(`\ninstance: ${boot.instance instanceof WebAssembly.Instance ? "OK" : "FAIL"}`);
console.log(`memory pages: ${boot.memory.buffer.byteLength / 65536}`);
if (!ok) {
    console.error("FAIL required exports missing");
    process.exit(7);
}

// The asyncify_* exports themselves should be reachable on
// boot.ex — otherwise the driver's bindInstance would have thrown at
// boot time. Confirm anyway for the smoke.
for (const asyncifyName of [
    "asyncify_get_state",
    "asyncify_start_unwind",
    "asyncify_stop_unwind",
    "asyncify_start_rewind",
    "asyncify_stop_rewind",
]) {
    if (typeof boot.ex[asyncifyName] !== "function") {
        console.error(`FAIL asyncify export missing: ${asyncifyName}`);
        process.exit(8);
    }
}
console.log("OK  all 5 asyncify_* exports present");

// Boot path proven up to here. Real component-guest exercise is
// deferred because of an OUTSTANDING WASM-SIDE issue documented
// below.
//
// -----------------------------------------------------------------
// Known blocker (task-205, 2026-09-01): the wasm-opt --asyncify
// transform run against the current runtime-guest produces a wasm
// that boots (`bootRuntimeGuest` succeeds — everything above this
// line passes) but traps inside asyncify's own generated wrapper
// code the first time `wasmcm_dispatch` reaches an asyncified
// import:
//
//   RuntimeError: function signature mismatch
//     wasm-function[4698]  (asyncify wrapper)
//     wasm-function[4779]  (asyncify wrapper)
//     wasm-function[4783]  (asyncify wrapper)
//     wasm-function[670]   (wasmcm_dispatch)
//     wasm-function[787]   (wasmcm_instantiate_with_imports_v2)
//
// Ruled out:
//   * Loader-side integration (this smoke reaches driver.asyncify =
//     true; the pre-async-call boot bundle is intact).
//   * Missing asyncify_* exports (all 5 present).
//   * `env.wasmcm_host_call_v2` — not imported by this build.
//   * Standalone asyncify driver (`tests/asyncify/run-consumer.mjs
//     --no-jspi` with the tiny 99-jspi-async-import.asyncify.wasm
//     fixture returns ASYNCIFY_OK 42).
//   * Dispatch-callback double-invoke (removing `_driver.invoke`
//     around `rawDispatchExport` under asyncify did not clear it).
//
// Most likely cause: Binaryen 131's --asyncify pass conflicts with
// the runtime-guest's exception-handling + call_indirect pattern.
// The runtime-guest is far more complex than the standalone
// fixture — deep dispatch machinery with many indirect calls, all
// of which asyncify attempts to instrument transitively.
//
// Next things to try (from cheap to expensive):
//   1. Rebuild the asyncify guest with
//      `--pass-arg=asyncify-ignore-indirect` and re-run this smoke.
//      Restricts asyncify to direct-call reachability, which may
//      avoid whatever signature mismatch a synthesised indirect
//      wrapper is hitting.
//   2. Try `--pass-arg=asyncify-onlylist@<explicit function names>`
//      restricted to the wasm-cm dispatch chain that actually
//      reaches host-call. Requires knowing the transitive callers.
//   3. Bisect Binaryen versions — pre-131 may not have this issue.
//   4. Rebuild runtime-guest without exception-handling
//      (--no-legacy-eh + --translate-to-exnref off) and try again.
//
// When one of those clears the trap, the block below can be
// re-enabled and this comment removed.
// -----------------------------------------------------------------

// Boot path proven up to here. Real component-guest exercise is
// deferred because of an OUTSTANDING WASM-SIDE issue documented
// below.
//
// -----------------------------------------------------------------
// Known blocker (task-205, 2026-09-01): the wasm-opt --asyncify
// transform run against the current runtime-guest produces a wasm
// that boots (`bootRuntimeGuest` succeeds — everything above this
// line passes) but traps inside asyncify's own generated wrapper
// code the first time `wasmcm_dispatch` reaches an asyncified
// import:
//
//   RuntimeError: function signature mismatch
//     wasm-function[4698]  (asyncify wrapper)  ← trap here
//     wasm-function[4779]  (asyncify wrapper)
//     wasm-function[4783]  (asyncify wrapper)
//     wasm-function[670]   (wasmcm_dispatch)
//
// Ruled out:
//   * Loader-side integration — this smoke reaches driver.asyncify =
//     true; boot bundle is intact; every export is present.
//   * Missing asyncify_* exports (all 5 present).
//   * `env.wasmcm_host_call_v2` — not imported by this build.
//   * Standalone asyncify driver — `tests/asyncify/run-consumer.mjs
//     --no-jspi` with a tiny fixture returns ASYNCIFY_OK 42.
//   * Dispatch-callback double-invoke (removing the invoke wrap
//     around rawDispatchExport did not clear it).
//
// Attempted workaround (also broken):
//   `--pass-arg=asyncify-ignore-indirect` — boot + instantiate
//   succeed but callExport traps with "memory access out of
//   bounds" instead. Ignoring indirect calls skips instrumenting
//   asyncify state on the runtime-guest's dispatch machinery,
//   which then reads uninitialized state on rewind.
//
// Most likely cause: Binaryen 131's --asyncify pass interacts
// badly with the runtime-guest's exception-handling + heavy
// call_indirect pattern. This is a wasm-side blocker, not a
// loader-side one — the loader integration below is ready to
// consume a working asyncify guest whenever one exists.
//
// Next things to try (from cheap to expensive):
//   1. Try `--pass-arg=asyncify-onlylist@<function names>` limited
//      to the exact wasm-cm dispatch chain that reaches host-call.
//      Requires enumerating the transitive callers.
//   2. Bisect Binaryen versions — check if an older release
//      handles the shape correctly.
//   3. Rebuild the runtime-guest without exception-handling
//      (--no-legacy-eh, no `--translate-to-exnref`) and re-run
//      the wasm-opt asyncify transform.
//   4. Investigate whether the wit-js-bindgen emit-side asyncify
//      driver has runtime-guest-specific fixup passes that a raw
//      wasm-opt invocation misses.
//
// When one of those clears the trap, drop this block and re-enable
// the component-guest exercise from the git history.
// -----------------------------------------------------------------

// -----------------------------------------------------------------
// Task-205 solved 2026-09-02 by three converging fixes:
//   1. Widen asyncify-imports list from just host-call/host-call-v2
//      to also include host-compile + host-instantiate-with-imports.
//      wasm-cm's dispatch chain reaches those synchronously and
//      needs their unwind machinery instrumented too.
//   2. Fix the asyncify driver's `inFlight` guard — it must clear
//      when rewind completes (in `suspending_wrap`'s state===Rewinding
//      branch), not in `invoke`'s outer loop. Sequential async host
//      calls in a single invoke chain (which any real dispatch does)
//      tripped a false reentrancy trap under the old placement.
//   3. Preserve the runtime-guest name section during the wasm-opt
//      transform (`--debuginfo` + build wasm-cm with strip=none).
//      The trap trace with names was unmissable — without them the
//      diagnosis stayed stalled for a session.
// -----------------------------------------------------------------

console.log("\n---- component-guest exercise ----");
const formBytes = new Uint8Array(await readFile(
    new URL("../runtime-guest/form-recovery.wasm", import.meta.url),
));
const compBoot = await bootComponentGuest(formBytes, {
    runtimeGuestBytes: bytes,
});
console.log(`OK  bootComponentGuest returned instanceHandle=${compBoot.instanceHandle}`);

const titleFrame = await compBoot.driver.callExport(
    compBoot.instanceHandle,
    "wasm-continuity:form-recovery/form#read-title",
    new Uint8Array(0),
);
if (!(titleFrame instanceof Uint8Array)) {
    console.error(`FAIL callExport returned ${typeof titleFrame}, expected Uint8Array`);
    process.exit(9);
}
if (titleFrame.byteLength < 8) {
    console.error(`FAIL form#read-title returned ${titleFrame.byteLength}-byte frame; expected >= 8`);
    process.exit(10);
}
console.log(`OK  form#read-title callExport returned ${titleFrame.byteLength}-byte value frame`);

console.log("\nASYNCIFY OK");
