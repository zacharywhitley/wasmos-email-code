// PR3.5d Implementer-role round-trip harness (deferred follow-up).
//
// Usage:
//   node tests/asyncify/run-implementer.mjs [--no-jspi] <emitted-mjs> <wasm-path>
//
// Mirrors tests/asyncify/run-consumer.mjs but drives the Implementer
// role's `createImportBag()` flow: the caller is responsible for
// running `WebAssembly.instantiate` themselves and for handing the
// generated bindings a `memoryProvider` with `.memory()` / `.realloc` /
// `.driver`.
//
// The Implementer emit's validation gate (PR3.5b) requires
// `memoryProvider.driver.suspend` to be a function at createImportBag
// entry — but the real Asyncify driver needs the instance's exports to
// bind (memory / cabi_realloc / asyncify_* funcs), and instantiate()
// itself needs the import bag. That circular dependency is broken with
// a proxy driver whose `.suspend(asyncFn)` returns a callable that
// installs the real driver's suspending_wrap on first invocation —
// matching the exact shape the Consumer emit uses internally at
// `emit_instantiate` (see tests/expected/9X-consumer-jspi-asyncify/simple.mjs
// line 756 `const _driver = { ... }`).
//
// With --no-jspi we delete WebAssembly.Suspending / .promising BEFORE
// importing the emitted mjs so `_selectSuspensionBackend()` picks
// asyncify (same trick as tests/asyncify/run.mjs and run-consumer.mjs).
// The pre-asyncified fixture carries the asyncify_* exports so
// `SuspensionBackends.asyncify.bindInstance` succeeds.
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
    console.error("usage: run-implementer.mjs [--no-jspi] <emitted-mjs> <wasm-path>");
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
const { createImportBag, SuspensionBackends } = mod;
if (typeof createImportBag !== "function") {
    console.error("FAIL emitted mjs did not export `createImportBag`");
    process.exit(4);
}
if (!SuspensionBackends || typeof SuspensionBackends !== "object") {
    console.error("FAIL emitted mjs did not export `SuspensionBackends`");
    process.exit(5);
}

let observedArg = null;
const impls = {
    "async-double": async (x) => {
        observedArg = x;
        // Microtask tick to force the suspension path.
        await new Promise((r) => setTimeout(r, 1));
        return x * 2;
    },
};

try {
    const bytes = await readFile(wasmPath);

    // Compile up front so we have a WebAssembly.Module for
    // WebAssembly.instantiate below.
    const wasmModule = await WebAssembly.compile(bytes);

    // Pick the suspension backend the same way the emitted
    // `_selectSuspensionBackend` would — JSPI when the host offers it,
    // Asyncify otherwise. Under Asyncify the driver needs the instance
    // (bindInstance reads memory / realloc / asyncify_* exports); under
    // JSPI the driver is instance-agnostic (WebAssembly.Suspending is
    // per-callback, not per-instance) so we can build it eagerly.
    const jspiAvailable = typeof WebAssembly.Suspending === "function"
        && typeof WebAssembly.promising === "function";
    const backendName = jspiAvailable ? "jspi" : "asyncify";

    // `_implDriver` is the real bound driver — assigned eagerly for
    // JSPI (no instance needed) and lazily after WebAssembly.instantiate
    // for Asyncify.
    let _implDriver = jspiAvailable
        ? SuspensionBackends.jspi.bindInstance(null)
        : null;

    // Proxy driver satisfying the Implementer emit's validation gate
    // (needs `.suspend` as a function). Mirrors the Consumer emit's
    // `_driver = { suspend, invoke, abortAndReset }` façade so the
    // wrap-site call shape (`_mp.driver.suspend(asyncFn)`) resolves
    // identically under both backends.
    const driver = {
        suspend(asyncFn) {
            // JSPI's `suspend` returns a fresh Suspending wrapper per
            // asyncFn; matches Consumer emit line 758.
            if (jspiAvailable) return new WebAssembly.Suspending(asyncFn);
            // Asyncify: install the real driver's suspending_wrap on
            // first invocation (the real driver isn't bound until after
            // WebAssembly.instantiate below). Cache the wrap so the
            // second-entry rewind hits the SAME closure state as the
            // first-entry unwind.
            let wrap = null;
            return function () {
                if (wrap === null) {
                    if (_implDriver === null) {
                        throw new Error(
                            "harness: proxy driver invoked before "
                            + "SuspensionBackends.asyncify.bindInstance ran"
                        );
                    }
                    wrap = _implDriver.suspend(asyncFn);
                }
                return wrap.apply(this, arguments);
            };
        },
        invoke(exportFn, callArgs) {
            if (jspiAvailable) {
                // JSPI: `promising(exportFn)` returns a callable that
                // returns a Promise when invoked.
                const wrapped = WebAssembly.promising(exportFn);
                return wrapped.apply(null, callArgs || []);
            }
            if (_implDriver === null) {
                throw new Error(
                    "harness: driver.invoke called before "
                    + "SuspensionBackends.asyncify.bindInstance ran"
                );
            }
            return _implDriver.invoke(exportFn, callArgs);
        },
        abortAndReset() {
            if (_implDriver && typeof _implDriver.abortAndReset === "function") {
                _implDriver.abortAndReset();
            }
        },
    };

    // Late-bound memoryProvider: memory/realloc close over `instance`
    // which we assign after WebAssembly.instantiate. The emit captures
    // `_realloc = _mp.realloc` INSIDE the per-import wrap body (see
    // tests/expected/9X-implementer-jspi-asyncify/simple.impl.mjs line
    // 757), so the wrapper resolves at call time — after the instance
    // exists.
    let instance = null;
    const memoryProvider = {
        memory: () => instance.exports.memory,
        realloc: (...a) => instance.exports.cabi_realloc(...a),
        driver,
    };

    const importBag = createImportBag(impls, memoryProvider);

    instance = await WebAssembly.instantiate(wasmModule, importBag);

    // Bind the real Asyncify driver now that the instance exists — the
    // proxy's `suspend()` wrapper will consult `_implDriver` on first
    // invocation.
    if (!jspiAvailable) {
        _implDriver = SuspensionBackends.asyncify.bindInstance(
            instance, "memory", "cabi_realloc"
        );
    }

    console.log(`BACKEND ${backendName}`);

    // Route the wasm export through the driver's `.invoke(fn, args)` so
    // both backends run the full suspend/rewind cycle. Asyncify's
    // invoke pumps the state machine; JSPI's promising-wrap returns a
    // Promise on the first suspending call.
    const result = await driver.invoke(instance.exports.call, [21]);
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
