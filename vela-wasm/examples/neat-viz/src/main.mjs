// neat-viz example — boots the Vela runtime-guest in-page, mounts
// the neat-viz component, and drives it with a `tick` interval
// instead of a user button.
//
// Same shape as examples/counter — the only differences are the
// component ident, the projection name, and that the "tick" is
// time-driven rather than click-driven.

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_IDENT = "neat-viz";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};
const rootEl = el("neat-viz-root");
const statusEl = el("status");
const versionEl = el("version");
const viewIdEl = el("view-id");
const lastCmdEl = el("last-command");
const btnTick = el("btn-tick");
const btnAuto = el("btn-autotick");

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
            const res = await fetch("/components/neat-viz.component.wasm");
            if (!res.ok) {
                throw new Error(
                    `neat-viz fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("mounting view…");
    const session = await handle.mountView({
        component: COMPONENT_IDENT,
        projection: "neat-viz",
        parameters: [],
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

    const pumpAbort = new AbortController();
    const originalApply = patcher.applyPatch.bind(patcher);
    patcher.applyPatch = (patch) => {
        const applyResult = originalApply(patch);
        patcher.flush();
        if (applyResult.ok) {
            currentVersion = patch.toVersion;
            versionEl.textContent = String(currentVersion);
            if (lastLabel !== null) {
                const genVal =
                    rootEl.querySelector('[data-wasmos-node="neat-viz:gen"]')
                        ?.textContent ?? "?";
                lastCmdEl.textContent =
                    `${lastLabel} → gen ${genVal}` +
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
        (err) =>
            setStatus(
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
            lastLabel = label;
            lastCommandId = result.val.commandId;
        } catch (err) {
            setStatus(
                `dispatch error: ${err && err.message ? err.message : String(err)}`,
            );
            throw err;
        }
    }

    btnTick.addEventListener("click", () => {
        void dispatch("tick", [], "tick");
    });

    let autotickTimer = null;
    btnAuto.addEventListener("click", () => {
        if (autotickTimer === null) {
            autotickTimer = setInterval(() => {
                void dispatch("tick", [], "auto");
            }, 200);
            btnAuto.textContent = "auto-tick off";
        } else {
            clearInterval(autotickTimer);
            autotickTimer = null;
            btnAuto.textContent = "auto-tick on";
        }
    });

    // Test hook — Playwright reads window.__wasmos.
    window.__wasmos = Object.freeze({
        viewId: session.viewId,
        getVersion: () => currentVersion,
        getGeneration: () =>
            rootEl.querySelector('[data-wasmos-node="neat-viz:gen"]')
                ?.textContent ?? null,
        getBestFitness: () =>
            rootEl.querySelector(
                '[data-wasmos-node="neat-viz:best-fitness"]',
            )?.textContent ?? null,
        tickOnce: async () => dispatch("tick", [], "programmatic-tick"),
        ready: true,
        handle,
    });
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[neat-viz example] boot failed:", err);
    setStatus(`boot failed: ${err && err.message ? err.message : String(err)}`);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
