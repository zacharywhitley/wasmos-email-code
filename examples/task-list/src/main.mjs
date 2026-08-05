// Phase-2 task-list example — hydrates the SSR'd subtree via
// @wasmos/sdk's hydrate(), then wires the add form and per-item
// toggle/remove buttons.
//
// The DOM the browser sees at first paint was rendered by
// wasmos-ui-ssr; the ResumeDescriptor embedded in the same document
// carries the D-006 instance-name so hydrate() attaches to the same
// capsule-side instance the server used. No snapshot round-trip.

import { init, readResumeDescriptorFromDocument } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";

const mountEl = document.getElementById("mount");
const statusEl = document.getElementById("status");
const versionEl = document.getElementById("version");
const viewIdEl = document.getElementById("view-id");
const instanceEl = document.getElementById("instance-name");
const addForm = document.getElementById("add-form");
const addInput = document.getElementById("add-input");

function setStatus(text) {
    statusEl.textContent = text;
}

async function boot() {
    const descriptor = readResumeDescriptorFromDocument(document);
    if (!descriptor) {
        setStatus("error: no resume descriptor in document");
        return;
    }

    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );

    setStatus("booting runtime…");
    const handle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/task-list.component.wasm");
            if (!res.ok) {
                throw new Error(
                    `task-list fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("hydrating DOM…");
    // Set up the patcher against the existing DOM.
    const hydrateResult = DomPatcher.hydrate(
        mountEl,
        {
            view: descriptor.view.id,
            version: BigInt(descriptor.view.version),
        },
        descriptor.nodes,
        {
            onAudit: (ev) => {
                if (ev.kind === "poisoned") {
                    console.error("[patcher] poisoned:", ev.message);
                    setStatus(`patcher poisoned: ${ev.message}`);
                }
            },
        },
    );
    if ("ok" in hydrateResult && hydrateResult.ok === false) {
        setStatus(
            `hydrate walk failed: ${hydrateResult.kind}: ${hydrateResult.message}`,
        );
        console.error("hydrate walk failed:", hydrateResult);
        return;
    }
    const patcher = hydrateResult;

    setStatus("opening view session…");
    const session = await handle.hydrate(mountEl, descriptor);

    viewIdEl.textContent = session.viewId;
    instanceEl.textContent = descriptor.instanceName;

    // Mark the shell so the Playwright spec knows we're up.
    document.documentElement.setAttribute("data-wasmos-ready", "");
    setStatus("ready");

    // Patch pump — walks the async iterable and applies each patch.
    // Reuses the counter example's shape without pulling in
    // @wasmos/elena's startPump (which is Elena-flavored).
    (async () => {
        try {
            for await (const patch of session.subscribePatches()) {
                const result = patcher.applyPatch(patch);
                if (result.ok) {
                    versionEl.textContent = String(result.versionApplied);
                } else {
                    console.warn("patch rejected:", result);
                }
            }
        } catch (err) {
            console.error("patch stream fatal:", err);
            setStatus(`patch-stream error: ${String(err)}`);
        }
    })();

    // Add-form → add command.
    addForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        const text = addInput.value.trim();
        if (!text) return;
        await session.command({
            view: session.viewId,
            name: "add",
            target: undefined,
            payload: [{ name: "text", value: { tag: "text", val: text } }],
            expectedVersion: undefined,
            idempotencyKey: `add-${Date.now()}-${Math.random()}`,
        });
        addInput.value = "";
    });

    // Delegated click on items — click toggles, Alt-click removes.
    mountEl.addEventListener("click", async (ev) => {
        const li = ev.target.closest("li[data-task-id]");
        if (!li) return;
        const id = Number(li.getAttribute("data-task-id"));
        const cmdName = ev.altKey ? "remove" : "toggle";
        await session.command({
            view: session.viewId,
            name: cmdName,
            target: undefined,
            payload: [{ name: "id", value: { tag: "integer", val: BigInt(id) } }],
            expectedVersion: undefined,
            idempotencyKey: `${cmdName}-${id}-${Date.now()}`,
        });
    });
}

boot().catch((err) => {
    setStatus(`boot failed: ${String(err)}`);
    console.error(err);
});
