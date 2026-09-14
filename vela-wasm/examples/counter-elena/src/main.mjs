// Counter demo, wired as an Elena custom element via
// @wasmos/elena's WasmOSView mixin. This example exists primarily
// to exercise the mixin's D-005 reconnect path: remove the element
// from the DOM (disconnectedCallback -> session.detach() ->
// refcount hits zero -> SDK schedules delayed teardown), then
// re-insert it (connectedCallback -> mountViewIdempotent with the
// same key -> SDK cancels the sweep and returns the cached
// session). Same viewId, no re-mount cost, no new capsule
// instance.
//
// The wasm counter guest doesn't emit any data-wasmos-command
// elements in its subtree, so the mixin's click delegation has
// nothing to fire — this page shows a bare display and lets the
// test drive mount/unmount from JS.

import { Elena } from "@elenajs/core";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";
import { instances as listInstances } from "@wasmos/sdk/dev";
import { WasmOSView } from "@wasmos/elena";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_IDENT = "counter";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};

const statusEl = el("status");
const lastViewIdEl = el("last-view-id");
const mountCallsEl = el("mount-calls");
const instanceCountEl = el("instance-count");

const setStatus = (t) => (statusEl.textContent = t);

// Spy state: `mountViewIdempotent` invocations recorded before the
// element (or JS) fires. The test asserts len(viewIds) grows on
// every mount while `new Set(viewIds).size` stays at 1 across a
// disconnect/reconnect within the retain window.
const mountLog = {
    calls: 0,
    viewIds: [],
    lastKey: null,
};

async function boot() {
    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );

    setStatus("booting runtime…");
    // Prime the shared() singleton the mixin will pull from. The
    // mixin calls `shared()` inside its own connectedCallback; by
    // priming here with our componentFetcher we make sure both the
    // spy and the mixin see the SAME handle. First caller's opts
    // win — sharedWasmOSBrowser({...}) called later just returns
    // the already-booted handle.
    const handle = await sharedWasmOSBrowser({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/counter.component.wasm");
            if (!res.ok) {
                throw new Error(
                    `counter fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    // Wrap mountViewIdempotent so the test can observe key + viewId
    // pairs. We deliberately do NOT proxy the returned connection —
    // the SDK's own wrapper (packages/sdk/src/handle.ts:wrapWithRelease)
    // must remain intact so detach()/[Symbol.dispose] hit the refcount
    // release path.
    const originalMount = handle.mountViewIdempotent.bind(handle);
    handle.mountViewIdempotent = async (key, req) => {
        const conn = await originalMount(key, req);
        mountLog.calls += 1;
        mountLog.lastKey = key;
        mountLog.viewIds.push(conn.viewId);
        mountCallsEl.textContent = String(mountLog.calls);
        lastViewIdEl.textContent = conn.viewId;
        return conn;
    };

    // Define the mixin-driven custom element. Same wasmos config on
    // every instance so the D-005 key is stable across
    // mount/unmount/remount cycles.
    class CounterMixin extends WasmOSView(Elena(HTMLElement)) {
        static tagName = "counter-mixin";
        static wasmos = {
            component: COMPONENT_IDENT,
            projection: "counter",
            parameters: { initial: "0" },
        };
    }
    CounterMixin.define();

    setStatus("ready");

    // Test hooks — Playwright reads/drives these off `window.__mixinTest`.
    // The DOM buttons wire the same operations for manual inspection.
    const slot = document.getElementById("mixin-slot");
    function unmount() {
        const existing = slot.querySelector("counter-mixin");
        if (existing) existing.remove();
    }
    function remount() {
        // If one is still in the DOM (e.g. someone clicked Remount
        // twice), remove it first so the connectedCallback fires
        // deterministically.
        unmount();
        const fresh = document.createElement("counter-mixin");
        fresh.setAttribute("data-testid", "mixin-instance");
        slot.appendChild(fresh);
    }
    async function refreshInstanceCount() {
        const names = await listInstances(handle, COMPONENT_IDENT);
        instanceCountEl.textContent = String(names.length);
        return names;
    }

    el("btn-unmount").addEventListener("click", () => {
        unmount();
        void refreshInstanceCount();
    });
    el("btn-remount").addEventListener("click", () => {
        remount();
        void refreshInstanceCount();
    });

    // Resume-lane hook — the Playwright spec drives this to prove
    // the SDK's `resumeView` re-attaches an existing instance via
    // its continuation descriptor instead of minting a new one.
    // Shape mirrors the counter guest's descriptor:
    // `resume:<instance-name>`. The guest resolves the descriptor
    // against its REGISTRY; the SDK just plumbs it through
    // `mount-request.continuation`.
    async function resumeInstance(instanceName) {
        const conn = await handle.resumeView({
            component: COMPONENT_IDENT,
            projection: "counter",
            continuation: `resume:${instanceName}`,
            parameters: [],
        });
        try {
            const meta = await conn.metadata();
            return {
                viewId: conn.viewId,
                applicationInstance: meta.applicationInstance,
                version: String(meta.version),
            };
        } finally {
            await conn.detach();
        }
    }
    async function resumeUnknown() {
        try {
            await handle.resumeView({
                component: COMPONENT_IDENT,
                projection: "counter",
                continuation: "resume:definitely-does-not-exist",
                parameters: [],
            });
            return { rejected: false };
        } catch (err) {
            const cause = err && err.cause;
            return {
                rejected: true,
                message: err && err.message ? err.message : String(err),
                causeTag: cause && cause.tag ? cause.tag : null,
            };
        }
    }

    window.__mixinTest = Object.freeze({
        mountLog,
        unmount,
        remount,
        listInstances: () => listInstances(handle, COMPONENT_IDENT),
        resumeInstance,
        resumeUnknown,
        handle,
    });

    await refreshInstanceCount();
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[counter-elena example] boot failed:", err);
    setStatus(`boot failed: ${err && err.message ? err.message : String(err)}`);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
