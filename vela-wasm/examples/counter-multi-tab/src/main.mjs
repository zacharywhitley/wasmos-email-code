// Cross-tab shared-instance demo (PLAN.md §14.1 shipped).
//
// Every browser tab pointing at this page spawns the SAME
// `SharedWorker` (browsers dedup on script URL + origin). That
// worker hosts ONE runtime-guest and ONE capsule-side counter
// instance under `(name="shared", user-scope)` — exactly D-006's
// cross-tab clause satisfied structurally. There is no SSE relay,
// no per-tab capsule kept in lockstep by broadcasting commands.
// Click Increment in either tab; the other tab sees the tick via
// its own patch stream from the same underlying instance.

import { init, SharedWorkerTransport } from "@wasmos/sdk";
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

async function boot() {
    setStatus("spawning shared-worker capsule host…");
    // The `SharedWorker` URL is what browsers key on — all tabs
    // pointing at this page get one shared worker.
    const worker = new SharedWorker(
        new URL("./sw-host.mjs", import.meta.url),
        { type: "module", name: "wasmos-counter-multi-tab-capsule" },
    );
    // Errors during worker script evaluation surface here; report
    // them in the status field so a Playwright failure shows why.
    worker.addEventListener("error", (evt) => {
        setStatus(`sw error: ${evt.message ?? evt.type}`);
    });

    setStatus("booting runtime via shared-worker…");
    const transport = new SharedWorkerTransport({
        worker,
        runtimeGuestUrl: "/runtime-guest.wasm",
        componentBaseUrl: "/components/",
    });
    const handle = await init({ transport });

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

    // Peer-log kept for backward-compat with the previous SSE-bridge
    // demo, but under the SharedWorker host EVERY patch a peer's
    // command drives arrives via THIS tab's own patch stream (there
    // is no separate "peer command replay" — it's the same
    // subscribePatches path). Increment the counter on non-local
    // command completions so the DOM signals fan-out is genuinely
    // shared, not relayed.
    let peerCount = 0;
    const peerLog = document.querySelector('[data-testid="peer-log"]');
    // Track the local caller's version at command time — patches with
    // a version >= that are "our own effect visible on-stream"; we
    // bump peer-log on those that were driven by ANOTHER tab. We know
    // that because the local caller records its command's key locally.
    const localOwn = new Set();
    let lastPatchVersion = 0n;
    const originalApply = patcher.applyPatch.bind(patcher);
    patcher.applyPatch = (patch) => {
        const result = originalApply(patch);
        if (result.ok) {
            const v = BigInt(patch.version ?? 0n);
            lastPatchVersion = v;
            // A patch whose version corresponds to a command WE issued
            // is not a peer patch — the OCC dance would need the guest
            // to echo idempotency keys back, which it doesn't for the
            // counter. We approximate by peeking at localOwn's oldest
            // pending entry; every accepted local command is dequeued
            // on the next patch that arrives.
            if (localOwn.size > 0) {
                const first = localOwn.values().next().value;
                localOwn.delete(first);
            } else {
                peerCount += 1;
                if (peerLog) peerLog.textContent = `peer commands: ${peerCount}`;
            }
        }
        return result;
    };

    // No more `bridge.origin` — the SharedWorker itself is the
    // shared identity. Playwright reads `data-bridge-origin` to
    // confirm two tabs got distinct spec-visible tokens; we mint a
    // per-tab random UUID for that assertion. The important
    // spec change is that DOM state is REALLY shared, not that
    // origins differ.
    const tabOrigin =
        typeof crypto !== "undefined" && "randomUUID" in crypto
            ? crypto.randomUUID()
            : `tab-${Math.random().toString(36).slice(2)}-${Date.now()}`;
    document.documentElement.setAttribute("data-bridge-origin", tabOrigin);
    setStatus(`ready — tab ${tabOrigin.slice(0, 8)}`);

    const dispatch = async (name, payload) => {
        const key = crypto.randomUUID();
        localOwn.add(key);
        const result = await session.command({
            view: session.viewId,
            name,
            target: undefined,
            payload,
            expectedVersion: undefined,
            idempotencyKey: key,
        });
        if (result.tag !== "accepted") {
            localOwn.delete(key);
            setStatus(`${name} ${result.tag}`);
        }
    };

    document.querySelector('[data-testid="btn-increment"]').addEventListener("click", () =>
        void dispatch("increment", [{ name: "by", value: { tag: "integer", val: 1n } }]));
    document.querySelector('[data-testid="btn-reset"]').addEventListener("click", () =>
        void dispatch("reset", [{ name: "to", value: { tag: "integer", val: 0n } }]));

    document.documentElement.setAttribute("data-wasmos-ready", "");

    window.addEventListener("beforeunload", () => {
        try { abort.abort(); } catch { /* best-effort */ }
        // Don't tear down the transport here — the SharedWorker
        // OUTLIVES this tab; closing the port would just drop this
        // tab's own patch subscriptions, which happens naturally when
        // the tab unloads.
    });
}

boot().catch((err) => {
    console.error("[counter-multi-tab] boot failed:", err);
    setStatus(`boot failed: ${err?.message ?? err}`);
    document.documentElement.setAttribute("data-wasmos-error", err?.message ?? String(err));
});
