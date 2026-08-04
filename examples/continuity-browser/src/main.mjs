// Ladder step 3 — browser restore.
//
// Loads the wasm-bindgen shim built by
// `just build-continuity-restore-wasm` from the sibling
// wasm-continuity checkout, fetches the pre-computed envelope fixture,
// and hands the bytes to the shim's `restore(envelope)` function. The
// shim runs the same `Substrate::restore` + `Counter::hydrate` pipeline
// the native `cross_process_restore` example runs, but on
// `wasm32-unknown-unknown` under wasm-bindgen — no wasm-cm
// runtime-guest, no wit-bindgen scaffolding.
//
// See ../../../docs/continuity-demo.md for how the fixture was frozen.

// The shim's JS module is served by the Vite middleware from
// /pkg/wasm_continuity_example_counter_wasm.js — that path only
// exists at request time, not on the filesystem under this
// example's root, so Vite's static import analysis cannot resolve
// it. Use a `/* @vite-ignore */` dynamic import to opt out of
// import analysis and let the browser fetch the URL directly at
// runtime.
const SHIM_URL = "/pkg/wasm_continuity_example_counter_wasm.js";
const FIXTURE_URL = "/fixtures/counter-envelope.json";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};
const setText = (id, text) => {
    el(id).textContent = text;
};

function setStatus(text) {
    setText("status", text);
}

async function boot() {
    setStatus("loading wasm shim…");
    const shim = await import(/* @vite-ignore */ SHIM_URL);
    const init = shim.default;
    const { restore } = shim;
    // The default init URL resolves relative to the shim's own JS
    // module (which lives under /pkg/), so no explicit path is
    // needed here.
    await init();

    setStatus(`fetching envelope from ${FIXTURE_URL}…`);
    const res = await fetch(FIXTURE_URL);
    if (!res.ok) {
        throw new Error(
            `fetching ${FIXTURE_URL} failed: ${res.status} ${res.statusText}`,
        );
    }
    const envelopeBytes = new Uint8Array(await res.arrayBuffer());

    setStatus(`restoring counter from ${envelopeBytes.byteLength} bytes…`);
    const restored = restore(envelopeBytes);

    // BigInts come out of the serde-wasm-bindgen bridge for the
    // counter's u64 fields; convert to strings for display but keep
    // the raw values reachable via `window.__continuity` for tests.
    setText("counter-value", String(restored.counterValue));
    setText("envelope-version", String(restored.envelopeVersion));
    setText("component", restored.component);
    setText("workload-id", restored.workloadId);
    setText("source-generation", `gen-${restored.sourceGeneration}`);
    setText(
        "activated-generation",
        `gen-${restored.activatedGeneration}`,
    );
    setText("pending", restored.pending ? "yes" : "no");
    setText(
        "audit-count",
        String(restored.destinationAuditEventCount),
    );
    setText("reconciliation-count", String(restored.reconciliationCount));

    setStatus(
        `ok — restored counter = ${restored.counterValue} (${restored.component})`,
    );

    // Playwright hook. Uses plain values only — the spec asserts on
    // both DOM text (data-testid attributes) and this object so a
    // future refactor of the display shape doesn't silently loosen
    // the assertion surface.
    window.__continuity = Object.freeze({
        counterValue: String(restored.counterValue),
        activatedGeneration: String(restored.activatedGeneration),
        sourceGeneration: String(restored.sourceGeneration),
        envelopeVersion: restored.envelopeVersion,
        workloadId: restored.workloadId,
        component: restored.component,
        pending: restored.pending,
        destinationAuditEventCount: restored.destinationAuditEventCount,
        reconciliationCount: restored.reconciliationCount,
        ready: true,
    });
    document.documentElement.setAttribute("data-continuity-ready", "");
}

boot().catch((err) => {
    console.error("[continuity-browser] boot failed:", err);
    setStatus(
        `boot failed: ${err && err.message ? err.message : String(err)}`,
    );
    document.documentElement.setAttribute(
        "data-continuity-error",
        err && err.message ? err.message : String(err),
    );
});
