// Phase-3 next-consumer settings-pane example — hydrates the SSR'd
// subtree via @wasmos/sdk's hydrate(), wires the form controls to
// capsule commands, and pairs <vela-button> with <vela-dialog> +
// <vela-select> for the multi-component composition assertion.
//
// The dark-first-load lever is entirely in the vite plugin — this
// file just:
//   1. Reads the SSR-emitted `<script id="wasmos-settings-boot">`
//      block to learn which theme the server picked, then registers
//      exactly that theme as the active one before installCore()
//      runs. That way installCore()'s per-bundle applyBundle() calls
//      find the pre-emitted <style data-vela-bundle="…"> elements and
//      overwrite them with byte-identical content, rather than
//      creating fresh ones.
//   2. Boots the runtime, hydrates the mount subtree WITHOUT a
//      snapshot round-trip (D-008 §2).
//   3. Attaches oninput/onchange handlers on the SSR'd form controls
//      that dispatch typed commands to the capsule.
//   4. Wires the Save + Reset buttons; Reset opens the vela-dialog
//      whose Confirm dispatches the reset command.
//   5. Wires the theme picker so a user override goes through
//      setTheme() AND dispatches set-theme-preference to the capsule.

import { init, readResumeDescriptorFromDocument } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { installCore } from "@vela/components-core";
import { registerTheme, setTheme } from "@wasmos/styling";
import { lightTheme } from "@vela/theme-light";
import { darkTheme } from "@vela/theme-dark";
import { highContrastTheme } from "@vela/theme-high-contrast";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_URL = "/components/settings-pane.component.wasm";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};

// ---- theme bootstrap ----------------------------------------------------
//
// Read the SSR boot hint to pick the active theme. The vite plugin
// emits <script id="wasmos-settings-boot"> with { theme }; we default
// to "light" if the block is absent (dev fallback via index.html).
function readBootTheme() {
    const el = document.getElementById("wasmos-settings-boot");
    if (!el) return "light";
    try {
        const parsed = JSON.parse(el.textContent ?? "{}");
        return parsed.theme === "dark" ||
            parsed.theme === "high-contrast" ||
            parsed.theme === "light"
            ? parsed.theme
            : "light";
    } catch {
        return "light";
    }
}

const THEMES = {
    light: lightTheme,
    dark: darkTheme,
    "high-contrast": highContrastTheme,
};

const bootTheme = readBootTheme();

// Register every theme so the picker can swap between them; register
// the SSR-chosen theme LAST so registerTheme's "no active theme yet →
// this becomes the initial theme" clause picks it. installCore()
// below calls setTheme(bootTheme.name) explicitly anyway, so the
// order is defensive.
registerTheme(lightTheme);
registerTheme(darkTheme);
registerTheme(highContrastTheme);
installCore({ theme: THEMES[bootTheme] });

// ---- DOM handles ---------------------------------------------------------

const mountEl = el("mount");
const statusEl = el("status");
const versionEl = el("version");
const viewIdEl = el("view-id");
const instanceEl = el("instance-name");
const btnSave = el("btn-save");
const btnReset = el("btn-reset");
const dialogConfirmReset = el("confirm-reset");
const btnConfirmResetCancel = el("confirm-reset-cancel");
const btnConfirmResetConfirm = el("confirm-reset-confirm");
const themePicker = el("theme-picker");

function setStatus(text) {
    statusEl.textContent = text;
}

async function boot() {
    const descriptor = readResumeDescriptorFromDocument(document);
    if (!descriptor) {
        setStatus("error: no resume descriptor in document");
        return;
    }

    setStatus("fetching runtime-guest...");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );

    setStatus("booting runtime...");
    const handle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch(COMPONENT_URL);
            if (!res.ok) {
                throw new Error(
                    `settings-pane fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("hydrating DOM...");
    // Set up the patcher against the existing DOM. DomPatcher.hydrate
    // adopts elements via data-wnid + text-bracket comment markers;
    // no replaceChildren, no re-render.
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

    setStatus("opening view session...");
    const session = await handle.hydrate(mountEl, descriptor);

    viewIdEl.textContent = session.viewId;
    instanceEl.textContent = descriptor.instanceName;

    // Mark the shell so the Playwright spec knows we're up.
    document.documentElement.setAttribute("data-wasmos-ready", "");
    setStatus("ready");

    // ---- Patch pump -----------------------------------------------------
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

    // ---- Form-control → capsule-command wiring --------------------------
    //
    // The SSR'd form controls carry `data-wnid` attributes AND
    // `data-testid` attributes for the Playwright spec. Delegated
    // handlers on the mount subtree map user input to typed
    // commands. Every command is idempotent-keyed with a
    // monotonically-advancing counter — replaying is safe.
    let cmdCounter = 0;
    const nextIdKey = (name) => `${name}-${++cmdCounter}-${Date.now()}`;

    async function dispatchText(name, value) {
        await session.command({
            view: session.viewId,
            name,
            target: undefined,
            payload: [{ name: "value", value: { tag: "text", val: value } }],
            expectedVersion: undefined,
            idempotencyKey: nextIdKey(name),
        });
    }
    async function dispatchBool(name, value) {
        await session.command({
            view: session.viewId,
            name,
            target: undefined,
            payload: [
                { name: "value", value: { tag: "boolean", val: value } },
            ],
            expectedVersion: undefined,
            idempotencyKey: nextIdKey(name),
        });
    }
    async function dispatchNoop(name) {
        await session.command({
            view: session.viewId,
            name,
            target: undefined,
            payload: [],
            expectedVersion: undefined,
            idempotencyKey: nextIdKey(name),
        });
    }

    // Delegated input event — text fields.
    mountEl.addEventListener("input", async (ev) => {
        const target = ev.target;
        if (!(target instanceof HTMLInputElement)) return;
        if (target.type === "text") {
            const testId = target.getAttribute("data-testid");
            if (testId === "field-display-name") {
                await dispatchText("set-display-name", target.value);
            }
        } else if (target.type === "email") {
            await dispatchText("set-email", target.value);
        }
    });

    // Delegated change event — select + checkbox.
    mountEl.addEventListener("change", async (ev) => {
        const target = ev.target;
        if (target instanceof HTMLSelectElement) {
            const testId = target.getAttribute("data-testid");
            if (testId === "field-language") {
                await dispatchText("set-language", target.value);
            } else if (testId === "field-theme-preference") {
                await dispatchText("set-theme-preference", target.value);
                // Reflect the preference into the client-side styling
                // runtime WITHOUT a mount re-render. `system` means
                // "match the OS query" — for the demo we treat it as
                // "leave whatever theme the server picked in place".
                if (target.value === "light" || target.value === "dark") {
                    setTheme(target.value);
                    document.documentElement.setAttribute(
                        "data-theme",
                        target.value,
                    );
                }
            }
        } else if (
            target instanceof HTMLInputElement &&
            target.type === "checkbox"
        ) {
            const testId = target.getAttribute("data-testid");
            if (testId === "field-notify-email") {
                await dispatchBool("set-notify-email", target.checked);
            } else if (testId === "field-notify-product") {
                await dispatchBool("set-notify-product", target.checked);
            }
        }
    });

    // Save.
    btnSave.addEventListener("click", () => {
        void dispatchNoop("save");
    });

    // Reset — opens the vela-dialog. Confirm dispatches the reset
    // command; Cancel just closes.
    btnReset.addEventListener("click", () => {
        // vela-dialog exposes .show(); the exact API is defined by
        // packages/components-core/src/vela-dialog.ts. Fall back to
        // `open` attribute if .show is unavailable.
        const dlg = dialogConfirmReset;
        if (typeof dlg.show === "function") dlg.show();
        else dlg.setAttribute("open", "");
    });
    btnConfirmResetCancel.addEventListener("click", () => {
        const dlg = dialogConfirmReset;
        if (typeof dlg.close === "function") dlg.close();
        else dlg.removeAttribute("open");
    });
    btnConfirmResetConfirm.addEventListener("click", async () => {
        await dispatchNoop("reset");
        const dlg = dialogConfirmReset;
        if (typeof dlg.close === "function") dlg.close();
        else dlg.removeAttribute("open");
    });

    // The user's theme override picker (in the shell, outside the
    // mount). Swaps the client-side theme AND informs the capsule so
    // a subsequent freeze envelope preserves the preference.
    themePicker.addEventListener("change", async () => {
        const picked = themePicker.value;
        if (picked !== "light" && picked !== "dark" && picked !== "high-contrast") {
            return;
        }
        setTheme(picked);
        document.documentElement.setAttribute("data-theme", picked);
        await dispatchText("set-theme-preference", picked);
    });
}

boot().catch((err) => {
    setStatus(`boot failed: ${String(err)}`);
    console.error(err);
});
