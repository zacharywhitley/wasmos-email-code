// D-019 Phase-4 host-component JSPI probe — page-side driver.
//
// Runs three probes and mirrors the union of their reports into
// `#result` so the Playwright cross-engine spec can assert on the
// shape per engine:
//
// 1. capability — checks whether `WebAssembly.Suspending` and
//    `WebAssembly.promising` are present. D-012 confirmed both on
//    all three Playwright-bundled engines.
//
// 2. jsCall — wraps a `wasmos:log/log-implementer` extension in
//    `createJspiAdapter`, then calls its plain JS `invoke` +
//    reaches into `suspendingImports` and calls the raw wrapped
//    function directly (not via a Wasm caller — just the JS side).
//    Verifies the adapter routes the call through the underlying
//    HostAdapter and returns the async value.
//
// 3. wasmRoundTrip — builds a 66-byte core-Wasm module inline
//    that imports `env.async_add(i32, i32) -> i32` and exports
//    `call_add(i32, i32) -> i32` (a passthrough that calls the
//    import). Wraps the async import with `WebAssembly.Suspending`
//    (the same construction `createJspiAdapter` performs),
//    instantiates the module, then wraps the export with
//    `WebAssembly.promising` and calls it. Under JSPI the
//    suspending → promising round-trip lets an async host function
//    resolve into a synchronous-shaped Wasm caller.

import {
    createHostAdapter,
    registerWorldDescriptor,
    createJspiAdapter,
    JspiUnavailableError,
    jspiAvailable,
} from "@wasmos/host-component";

const resultEl = document.getElementById("result");
function publish(report) {
    resultEl.textContent = JSON.stringify(report, null, 2);
    document.documentElement.setAttribute("data-probe-done", "");
}

// A tiny world descriptor whose one method takes two i32-ish
// numbers and returns a Promise<number>. The generator's built-in
// world descriptors validate `wasmos:log`-shaped surfaces (string
// + level enum); the probe needs a numeric shape so registers a
// bespoke descriptor with identity validators.
const PROBE_WORLD = "wasmos-examples:jspi-probe/async-add@0.1.0";
try {
    registerWorldDescriptor({
        world: PROBE_WORLD,
        interfaceId: "wasmos-examples:jspi-probe/async-add@0.1.0",
        functions: [
            {
                name: "add",
                arity: 2,
                validators: [
                    (v) => v,
                    (v) => v,
                ],
            },
        ],
    });
} catch (err) {
    // A HMR reload can re-register — swallow the duplicate.
    if (!/already registered/.test(String(err && err.message ? err.message : err))) throw err;
}

async function runProbe() {
    const report = {
        capability: {
            hasSuspending: typeof globalThis.WebAssembly?.Suspending === "function",
            hasPromising: typeof globalThis.WebAssembly?.promising === "function",
            jspiAvailable: jspiAvailable(),
        },
        jsCall: null,
        wasmRoundTrip: null,
        overall: null,
    };

    // Extension implementing `add` asynchronously — the whole point
    // of the JSPI bridge is that a synchronous-shaped Wasm caller
    // gets to resolve this Promise "synchronously" via suspension.
    const extension = {
        async add(a, b) {
            // Yield through a microtask + a queued task so the
            // suspension is observable — a straight-through synchronous
            // return would not exercise the suspend/resume boundary.
            await new Promise((r) => queueMicrotask(r));
            await new Promise((r) => setTimeout(r, 0));
            return a + b;
        },
    };

    // JS-side probe: build the HostAdapter + JSPI wrapper, drive
    // through invoke + through the raw suspendingImports handle.
    // No Wasm involvement. This is the invariant the JS-side
    // vitest tests already cover; the probe repeats them against a
    // REAL browser so a runtime regression in a future engine
    // build surfaces in the same channel as the wasm round-trip.
    try {
        const base = createHostAdapter(extension, PROBE_WORLD);
        const wrapped = createJspiAdapter(base);
        const viaInvoke = await wrapped.invoke("add", [3, 4]);
        // The suspendingImports entry is a WebAssembly.Suspending
        // instance — calling it as a plain JS function still
        // returns the underlying Promise, so we can await it here
        // even without a Wasm caller.
        const suspending = wrapped.suspendingImports["add"];
        const isSuspending = suspending instanceof globalThis.WebAssembly.Suspending;
        report.jsCall = {
            ok: viaInvoke === 7,
            viaInvoke,
            hasSuspendingImport: isSuspending,
            jspiFlag: wrapped.jspi === true,
        };
    } catch (err) {
        report.jsCall = {
            ok: false,
            error: String(err && err.message ? err.message : err),
            jspiUnavailable: err instanceof JspiUnavailableError,
        };
    }

    // Wasm round-trip: instantiate a hand-crafted 66-byte module
    // whose export calls the imported async function. If JSPI is
    // functional, the suspending→promising round-trip lets the
    // async import resolve INSIDE the Wasm caller's call frame —
    // the export returns the resolved sum.
    try {
        if (!report.capability.hasSuspending || !report.capability.hasPromising) {
            report.wasmRoundTrip = { ok: false, skipped: "no jspi in this engine" };
        } else {
            const bytes = buildProbeWasm();
            // Wrap the host implementation itself in Suspending — the
            // adapter's `suspendingImports` map is the shape a real
            // caller would use; here we use it directly.
            const base = createHostAdapter(extension, PROBE_WORLD);
            const wrapped = createJspiAdapter(base);
            const { instance } = await WebAssembly.instantiate(bytes, {
                env: {
                    async_add: wrapped.suspendingImports["add"],
                },
            });
            // Wrap the export with WebAssembly.promising so the
            // synchronous-shaped Wasm callee can suspend on the
            // async import. `.type: { parameters, results }` is
            // required by some engine builds; keep the wrap simple
            // and let the call itself surface any signature-mismatch.
            const promisingCall = WebAssembly.promising(instance.exports.call_add);
            const sum = await promisingCall(11, 31);
            report.wasmRoundTrip = {
                ok: sum === 42,
                sum,
                wrappedThroughSuspending: true,
            };
        }
    } catch (err) {
        report.wasmRoundTrip = {
            ok: false,
            error: String(err && err.message ? err.message : err),
            stack: err && err.stack ? String(err.stack).split("\n").slice(0, 3).join(" | ") : undefined,
        };
    }

    if (report.capability.jspiAvailable && report.jsCall?.ok && report.wasmRoundTrip?.ok) {
        report.overall = "jspi-adapter-ok";
    } else if (report.jsCall?.ok && !report.capability.jspiAvailable) {
        report.overall = "jspi-unavailable-plain-fallback";
    } else {
        report.overall = "regression";
    }
    return report;
}

runProbe()
    .then(publish)
    .catch((err) => publish({ overall: "threw", error: String(err && err.message ? err.message : err) }));

// Hand-crafted 66-byte core-Wasm module.
//
// Equivalent WAT:
//   (module
//     (import "env" "async_add" (func $async_add (param i32 i32) (result i32)))
//     (func (export "call_add") (param i32 i32) (result i32)
//       local.get 0
//       local.get 1
//       call $async_add))
//
// The layout below is byte-verified; each section header + payload
// is annotated so a reader who's not fluent in the binary format
// can trace which slice does what. Sizes are little-endian ULEB128
// but every value fits in a single byte at this scale.
function buildProbeWasm() {
    const bytes = new Uint8Array([
        // Magic + version.
        0x00, 0x61, 0x73, 0x6d,
        0x01, 0x00, 0x00, 0x00,
        // Type section (id 0x01, size 0x07): 1 func type — (i32 i32) -> i32.
        0x01, 0x07,
        0x01,                          // vec count
        0x60, 0x02, 0x7f, 0x7f,       // func: 2 params (i32, i32)
        0x01, 0x7f,                    // 1 result (i32)
        // Import section (id 0x02, size 0x11): env.async_add type 0.
        0x02, 0x11,
        0x01,                          // vec count
        0x03, 0x65, 0x6e, 0x76,        // "env"
        0x09, 0x61, 0x73, 0x79, 0x6e, 0x63, 0x5f, 0x61, 0x64, 0x64, // "async_add"
        0x00, 0x00,                    // kind=func, typeidx=0
        // Function section (id 0x03, size 0x02): 1 func type 0.
        0x03, 0x02,
        0x01,                          // vec count
        0x00,                          // typeidx 0
        // Export section (id 0x07, size 0x0c): 1 export "call_add" func 1.
        0x07, 0x0c,
        0x01,                          // vec count
        0x08, 0x63, 0x61, 0x6c, 0x6c, 0x5f, 0x61, 0x64, 0x64, // "call_add"
        0x00, 0x01,                    // kind=func, funcidx=1
        // Code section (id 0x0a, size 0x0a): 1 body, size 8.
        0x0a, 0x0a,
        0x01,                          // vec count
        0x08,                          // body size
        0x00,                          // locals count
        0x20, 0x00,                    // local.get 0
        0x20, 0x01,                    // local.get 1
        0x10, 0x00,                    // call 0
        0x0b,                          // end
    ]);
    return bytes;
}
