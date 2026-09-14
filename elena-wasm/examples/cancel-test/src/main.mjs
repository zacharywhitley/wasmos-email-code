// D-009 partial-cancel example.
//
// Boots the runtime-guest, mounts wasmos-cancel-test-component's
// `slow` projection, and exposes buttons + test hooks the browser
// spec uses to exercise ViewConnection.cancel(key).
//
// The key demonstration: `session.command(slowTick)` returns a
// promise that normally resolves after the guest's iteration loop
// finishes; calling `session.cancel(key)` mid-loop resolves that
// promise IMMEDIATELY with a synthetic Rejected("cancelled"), and
// the still-running guest's later SetText patches keep arriving as
// normal patches (D-009's acknowledged partial-cancel leak).

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_IDENT = "cancel-test";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};
const rootEl = el("cancel-test-root");
const statusEl = el("status");
const versionEl = el("version");
const viewIdEl = el("view-id");
const lastOutcomeEl = el("last-outcome");
const cancelLatencyEl = el("cancel-latency");
const patchesAfterCancelEl = el("patches-after-cancel");

function setStatus(text) {
    statusEl.textContent = text;
}

async function boot() {
    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );

    setStatus("booting runtime…");
    const handle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/cancel-test.component.wasm");
            if (!res.ok) {
                throw new Error(
                    `cancel-test fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("mounting view…");
    const session = await handle.mountView({
        component: COMPONENT_IDENT,
        projection: "slow",
        parameters: [],
        continuation: undefined,
    });

    const snapshot = await session.snapshot();
    const patcher = DomPatcher.mount(rootEl, snapshot);

    let currentVersion = snapshot.version;
    let cancelAtVersion = null;
    let patchesAfterCancel = 0;
    viewIdEl.textContent = session.viewId;
    versionEl.textContent = String(currentVersion);
    setStatus("ready");

    const pumpAbort = new AbortController();
    const originalApply = patcher.applyPatch.bind(patcher);
    patcher.applyPatch = (patch) => {
        const applyResult = originalApply(patch);
        patcher.flush();
        if (applyResult.ok) {
            currentVersion = patch.toVersion;
            versionEl.textContent = String(currentVersion);
            if (cancelAtVersion !== null && patch.toVersion > cancelAtVersion) {
                patchesAfterCancel += 1;
                patchesAfterCancelEl.textContent = String(patchesAfterCancel);
            }
        }
        return applyResult;
    };
    void startPump(
        session,
        patcher,
        pumpAbort.signal,
        (result) => setStatus(`patch rejected: ${result.kind}`),
        (err) => setStatus(
            `patch pump error: ${err && err.message ? err.message : String(err)}`,
        ),
    );

    // Track the current slow-tick's idempotency-key so the Cancel
    // button knows what to cancel. Set on start; cleared on
    // completion/cancel.
    let inflightKey = null;
    let inflightPromise = null;

    async function startSlow(iterations = 60) {
        if (inflightKey !== null) {
            setStatus(`slow-tick already in flight (key=${inflightKey})`);
            return;
        }
        const key = `slow-${crypto.randomUUID()}`;
        inflightKey = key;
        // Reset the "patches after cancel" counter and cancel-at
        // marker for this run.
        cancelAtVersion = null;
        patchesAfterCancel = 0;
        patchesAfterCancelEl.textContent = "0";
        cancelLatencyEl.textContent = "";
        lastOutcomeEl.textContent = `dispatching slow-tick (key=${key})`;
        setStatus(`slow-tick dispatched, key=${key}`);
        const cmd = {
            view: session.viewId,
            name: "slow-tick",
            target: undefined,
            payload: [
                { name: "iterations", value: { tag: "integer", val: BigInt(iterations) } },
            ],
            expectedVersion: undefined,
            idempotencyKey: key,
        };
        inflightPromise = session.command(cmd);
        try {
            const result = await inflightPromise;
            lastOutcomeEl.textContent = `slow-tick → ${result.tag}${
                result.val ? " " + JSON.stringify(result.val) : ""
            }`;
        } catch (err) {
            lastOutcomeEl.textContent = `slow-tick threw: ${
                err && err.message ? err.message : String(err)
            }`;
        } finally {
            if (inflightKey === key) {
                inflightKey = null;
                inflightPromise = null;
            }
        }
    }

    async function cancelSlow() {
        if (inflightKey === null) {
            setStatus("no slow-tick in flight");
            return;
        }
        const key = inflightKey;
        // Mark the current version so patches arriving AFTER the
        // cancel are counted separately from ones already in flight
        // before it. This is the D-009 partial-cancel-leak counter.
        cancelAtVersion = currentVersion;
        const t0 = performance.now();
        const observed = await session.cancel(key);
        const t1 = performance.now();
        const latency = Math.round(t1 - t0);
        cancelLatencyEl.textContent = String(latency);
        setStatus(`cancel(${key}) observed=${observed} latency=${latency}ms`);
    }

    async function fastTick() {
        const key = `fast-${crypto.randomUUID()}`;
        const cmd = {
            view: session.viewId,
            name: "fast-tick",
            target: undefined,
            payload: [],
            expectedVersion: undefined,
            idempotencyKey: key,
        };
        try {
            const result = await session.command(cmd);
            setStatus(`fast-tick → ${result.tag}`);
        } catch (err) {
            setStatus(
                `fast-tick threw: ${err && err.message ? err.message : String(err)}`,
            );
        }
    }

    el("btn-start-slow").addEventListener("click", () => void startSlow(60));
    el("btn-cancel").addEventListener("click", () => void cancelSlow());
    el("btn-fast").addEventListener("click", () => void fastTick());

    // Test hooks the browser spec drives directly — Playwright uses
    // these to control the timing precisely (start slow, wait for a
    // patch to prove the loop is running, cancel, measure latency).
    window.__wasmos = Object.freeze({
        viewId: session.viewId,
        getVersion: () => currentVersion,
        getPatchesAfterCancel: () => patchesAfterCancel,
        getCancelLatency: () => {
            const t = cancelLatencyEl.textContent;
            return t.length > 0 ? Number.parseInt(t, 10) : null;
        },
        startSlow,
        cancelSlow,
        fastTick,
        handle,
        session,
        ready: true,
    });
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[cancel-test example] boot failed:", err);
    setStatus(`boot failed: ${err && err.message ? err.message : String(err)}`);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
