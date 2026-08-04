// Cross-tab shared-instance demo.
//
// One page per browser tab. Each tab boots its own runtime-guest
// and mounts the counter with instance-name="shared". Because Phase
// 1's counter guest keeps its instance REGISTRY in a wasm
// thread_local (one map per module), each tab has its own
// independent capsule and its own independent counter state.
//
// The `bridgeSessionAcrossTabs` helper wraps each tab's session:
// user clicks go through `bridge.dispatch(cmd)`, which:
//   1. Runs the command on the LOCAL session (local counter ticks)
//   2. Posts the command to the SSE relay served by Vite
//   3. Peer tabs receive the SSE event and replay the command on
//      their own local session (their counter ticks)
//
// The demo does not use `expectedVersion` — each tab has an
// independent version counter and OCC across tabs would drift.
// Determinism comes from the counter's pure reducer: same input,
// same state transition, same output on every tab.

import { init, bridgeSessionAcrossTabs } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const el = (id) => {
    const n = document.getElementById(id);
    if (!n) throw new Error(`missing #${id}`);
    return n;
};
const status = el("status");
const setStatus = (t) => (status.textContent = t);

const COMPONENT = "counter";
const INSTANCE_NAME = "shared";
const BRIDGE_KEY = `${COMPONENT}#${INSTANCE_NAME}`;
const RELAY_URL = "/_wasmos/cross-tab";

async function boot() {
    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch("/runtime-guest.wasm")).arrayBuffer(),
    );
    setStatus("booting runtime…");
    const handle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/counter.component.wasm");
            if (!res.ok) throw new Error(`counter fetch: ${res.status}`);
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("mounting view…");
    const session = await handle.mountView({
        component: COMPONENT,
        projection: "counter",
        parameters: [{ name: "initial", value: "0" }],
        continuation: undefined,
        instanceName: INSTANCE_NAME,
    });

    const root = el("counter");
    const snap = await session.snapshot();
    const patcher = DomPatcher.mount(root, snap);
    const abort = new AbortController();
    void startPump(session, patcher, abort.signal,
        (r) => setStatus(`patch rejected: ${r.kind}`),
        (e) => setStatus(`pump error: ${e?.message ?? e}`),
    );

    // Peer commands come in as SSE events; when we replay one the
    // count also ticks on this tab's peer-log for a visible signal
    // that the bridge is doing work (not just JS timing).
    let peerCount = 0;
    const peerLog = document.querySelector('[data-testid="peer-log"]');
    const bumpPeerLog = () => {
        peerCount += 1;
        if (peerLog) peerLog.textContent = `peer commands: ${peerCount}`;
    };

    const bridge = bridgeSessionAcrossTabs({
        session,
        key: BRIDGE_KEY,
        relayUrl: RELAY_URL,
        onPeerCommand: (result, cmd) => {
            bumpPeerLog();
            if (result.tag !== "accepted") {
                setStatus(`peer ${cmd.name} ${result.tag}`);
            }
        },
        onError: (err) => setStatus(`bridge error: ${err?.message ?? err}`),
    });

    setStatus(`ready — origin ${bridge.origin.slice(0, 8)}`);
    // Surface the bridge id on the DOM so the Playwright spec can
    // wait for it AND confirm peer tabs got different origins.
    document.documentElement.setAttribute("data-bridge-origin", bridge.origin);

    // Buttons go through the bridge — local + broadcast in one call.
    const dispatch = async (name, payload) => {
        const result = await bridge.dispatch({
            view: session.viewId,
            name,
            target: undefined,
            payload,
            expectedVersion: undefined,
            idempotencyKey: crypto.randomUUID(),
        });
        if (result.tag !== "accepted") setStatus(`${name} ${result.tag}`);
    };

    document.querySelector('[data-testid="btn-increment"]').addEventListener("click", () =>
        void dispatch("increment", [{ name: "by", value: { tag: "integer", val: 1n } }]));
    document.querySelector('[data-testid="btn-reset"]').addEventListener("click", () =>
        void dispatch("reset", [{ name: "to", value: { tag: "integer", val: 0n } }]));

    document.documentElement.setAttribute("data-wasmos-ready", "");

    window.addEventListener("beforeunload", () => {
        try { bridge.close(); } catch { /* best-effort */ }
        try { abort.abort(); } catch { /* best-effort */ }
    });
}

boot().catch((err) => {
    console.error("[counter-multi-tab] boot failed:", err);
    setStatus(`boot failed: ${err?.message ?? err}`);
    document.documentElement.setAttribute("data-wasmos-error", err?.message ?? String(err));
});
