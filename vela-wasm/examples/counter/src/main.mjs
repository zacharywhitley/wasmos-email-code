// Phase 1 counter example — boots the runtime-guest in-page, mounts
// the counter component, and wires the Increment/Decrement/Reset
// buttons.
//
// This example drives updates through the REAL stream returned by
// `session.subscribePatches()` — no re-snapshot bridge. The patch
// pump uses `@wasmos/elena`'s `startPump` helper so the pump logic
// (subscribe → apply-patch → onGap / onFatal escalation) doesn't
// need to be reinvented per example. The full WasmOSView mixin
// isn't used here — it wraps the whole page as a custom element,
// which is more restructuring than this counter needs — but the
// mixin's underlying pump is reusable in isolation.

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_IDENT = "counter";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};
const rootEl = el("counter-root");
const statusEl = el("status");
const versionEl = el("version");
const viewIdEl = el("view-id");
const lastCmdEl = el("last-command");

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
            const res = await fetch("/components/counter.component.wasm");
            if (!res.ok) {
                throw new Error(
                    `counter fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("mounting view…");
    const session = await handle.mountView({
        component: COMPONENT_IDENT,
        projection: "counter",
        parameters: [{ name: "initial", value: "0" }],
        continuation: undefined,
    });

    const snapshot = await session.snapshot();
    const patcher = DomPatcher.mount(rootEl, snapshot);

    let currentVersion = snapshot.version;
    let lastLabel = null;
    let lastCommandId = null;
    viewIdEl.textContent = session.viewId;
    versionEl.textContent = String(currentVersion);
    setStatus("ready");

    // Patch pump via @wasmos/elena. startPump owns the subscribe →
    // apply-patch loop; we intercept applyPatch results only
    // indirectly, so wrap the DomPatcher to trigger UI-label
    // updates on successful apply.
    const pumpAbort = new AbortController();
    const originalApply = patcher.applyPatch.bind(patcher);
    patcher.applyPatch = (patch) => {
        const applyResult = originalApply(patch);
        patcher.flush();
        if (applyResult.ok) {
            currentVersion = patch.toVersion;
            versionEl.textContent = String(currentVersion);
            if (lastLabel !== null) {
                const displayVal = rootEl.querySelector(
                    '[data-wasmos-node="counter:display"]',
                )?.textContent ?? "?";
                lastCmdEl.textContent = `${lastLabel} → ${displayVal}` +
                    (lastCommandId ? ` (cmd=${lastCommandId})` : "");
                lastLabel = null;
                lastCommandId = null;
            }
            setStatus("ready");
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

    async function dispatch(name, payload, label) {
        try {
            const cmd = {
                view: session.viewId,
                name,
                target: undefined,
                payload,
                expectedVersion: undefined,
                idempotencyKey: crypto.randomUUID(),
            };
            const result = await session.command(cmd);
            if (result.tag !== "accepted") {
                setStatus(
                    `command '${name}' ${result.tag}: ${JSON.stringify(result.val ?? {})}`,
                );
                return;
            }
            // Remember what to label the next patch with — the patch
            // pump updates the UI when the stream fires.
            lastLabel = label;
            lastCommandId = result.val.commandId;
        } catch (err) {
            setStatus(
                `dispatch error: ${err && err.message ? err.message : String(err)}`,
            );
            throw err;
        }
    }

    el("btn-increment").addEventListener("click", () => {
        void dispatch(
            "increment",
            [{ name: "by", value: { tag: "integer", val: 1n } }],
            "+1",
        );
    });
    el("btn-decrement").addEventListener("click", () => {
        void dispatch(
            "decrement",
            [{ name: "by", value: { tag: "integer", val: 1n } }],
            "-1",
        );
    });
    el("btn-reset").addEventListener("click", () => {
        void dispatch(
            "reset",
            [{ name: "to", value: { tag: "integer", val: 0n } }],
            "reset",
        );
    });

    // Test hook — Playwright reads these off `window.__wasmos` to
    // avoid racing against DOM updates. Not part of the shipped
    // public API; the example page is the only consumer.
    //
    // `handle` is exposed so the shutdown spec can drive
    // `handle.shutdown()` and then assert `mountView` throws the
    // documented "after shutdown" error. Not intended for adapter
    // consumers — real apps hold their own reference from `init()`.
    window.__wasmos = Object.freeze({
        viewId: session.viewId,
        getVersion: () => currentVersion,
        getDisplayValue: () =>
            rootEl.querySelector('[data-wasmos-node="counter:display"]')
                ?.textContent ?? null,
        ready: true,
        handle,
    });
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[counter example] boot failed:", err);
    setStatus(`boot failed: ${err && err.message ? err.message : String(err)}`);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
