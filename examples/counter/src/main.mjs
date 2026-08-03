// Phase 1 counter example — boots the runtime-guest in-page, mounts
// the counter component, and wires the Increment/Decrement/Reset
// buttons.
//
// Why we don't use the @wasmos/elena WasmOSView mixin here yet:
// `ViewConnection.subscribePatches()` currently returns an empty
// AsyncIterable (see the TODO on packages/browser/src/connection.ts:127
// — wasm-cm's runtime-guest has no stream-read API today, so the
// PatchSet stream from the guest can't be surfaced to JS). The mixin's
// patch pump would therefore never see the SetText patch the guest
// emits. Until stream-read lands (or a companion `poll-patch` sync
// export is added), we drive updates by:
//
//   1. Rendering the initial `snapshot()` into `#counter-root` with
//      `DomPatcher.mount()` — same call the mixin makes.
//   2. On each button click, calling `session.command(...)`, then
//      re-`snapshot()`ing to read the guest's authoritative new
//      display value.
//   3. Handing the resulting change to `DomPatcher.applyPatch()` as
//      a synthetic `set-text` PatchSet — the exact `PatchOperation`
//      shape the counter guest produces in
//      wasmos-ui-test-components/src/lib.rs::command.
//
// The DOM-patcher path (validate → resolve → rAF-batch → mutate) is
// exercised end-to-end; only the transport for the patch is
// short-circuited. Swapping in `session.subscribePatches()` once it
// works is a one-line change.

import { init } from "@wasmos/browser";
import { DomPatcher } from "@wasmos/dom-patcher";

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
function findDisplayText(snap) {
    for (const node of snap.tree.nodes) {
        if (node.tag === "text" && node.val.id === "counter:display:text") {
            return node.val.value;
        }
    }
    throw new Error(
        "counter example: snapshot missing 'counter:display:text' text node",
    );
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
    viewIdEl.textContent = session.viewId;
    versionEl.textContent = String(currentVersion);
    setStatus("ready");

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
            const snap = await session.snapshot();
            const value = findDisplayText(snap);
            const applyResult = patcher.applyPatch({
                view: session.viewId,
                fromVersion: currentVersion,
                toVersion: snap.version,
                operations: [
                    {
                        tag: "set-text",
                        val: { node: "counter:display:text", value },
                    },
                ],
            });
            // Drain synchronously so the next click's fromVersion
            // check sees a stable committedVersion. Browser callers
            // that don't need this determinism can drop `flush()`
            // and let rAF batch.
            patcher.flush();
            if (!applyResult.ok) {
                setStatus(`patch rejected: ${applyResult.kind}`);
                return;
            }
            currentVersion = snap.version;
            versionEl.textContent = String(currentVersion);
            lastCmdEl.textContent = `${label} → ${value} (cmd=${result.val.commandId})`;
            setStatus("ready");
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
    window.__wasmos = Object.freeze({
        viewId: session.viewId,
        getVersion: () => currentVersion,
        getDisplayValue: () =>
            rootEl.querySelector('[data-wasmos-node="counter:display"]')
                ?.textContent ?? null,
        ready: true,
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
