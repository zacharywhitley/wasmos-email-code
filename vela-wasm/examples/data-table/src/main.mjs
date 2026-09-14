// docs/vela-strategy.md's `<DataTable source="customers"/>` demo.
//
// The wasm component owns:
//   * the customer fixture (~30 rows, hardcoded inside the guest);
//   * the current sort;
//   * the current filter set;
//   * the rendered view tree.
//
// This page owns nothing but the buttons that fire commands. Every
// click sends a typed UiCommand; the guest mutates its state, then
// broadcasts a PatchSet that replaces the tbody + refreshes the
// meta row. The Version cell ticking is the visible proof that the
// authoritative version lives in the capsule, not in JS.

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";
import { defineVelaTable, velaTableBundle } from "@vela/components-core";
import { registerBundle, registerTheme, setTheme, applyBundle } from "@wasmos/styling";
import { lightTheme } from "@vela/theme-light";
import { darkTheme } from "@vela/theme-dark";
import { highContrastTheme } from "@vela/theme-high-contrast";

// Styling IR bootstrap. <vela-table> is registered but we don't
// install the whole core (the demo has no vela-button etc.); just
// the table's own bundle. Three themes are registered so the theme
// picker at the top of the page can swap in place.
defineVelaTable();
registerTheme(lightTheme);
registerTheme(darkTheme);
registerTheme(highContrastTheme);
registerBundle("vela-components-core-table", velaTableBundle);
setTheme("light");
applyBundle("vela-components-core-table");

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_URL = "/components/datatable.component.wasm";
const COMPONENT_IDENT = "datatable";
const PROJECTION = "table";

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};

const rootEl = el("dt-root");
const statusEl = el("status");
const versionEl = el("version");
const viewIdEl = el("view-id");
const lastCmdEl = el("last-command");

// Adopted-mode bind. The <vela-table> claims the datatable's mount
// div as its themed presentation surface. DomPatcher still owns the
// exact rootEl element and its subtree — the vela-table only wraps
// and provides the theme-token CSS via a light-DOM stylesheet.
const velaTableEl = document.querySelector('[data-testid="vela-table"]');
velaTableEl.attach(rootEl);

// Theme picker — swaps every registered bundle's host block, which
// re-cascades through the vela-table's light-DOM adopted stylesheet.
document.querySelector('[data-testid="theme-select"]')
    .addEventListener("change", (ev) => {
        const theme = ev.target.value;
        setTheme(theme);
        document.documentElement.setAttribute("data-vela-theme", theme);
    });
document.documentElement.setAttribute("data-vela-theme", "light");

const setStatus = (t) => {
    statusEl.textContent = t;
};

async function boot() {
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
                    `datatable fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("mounting view...");
    const session = await handle.mountView({
        component: COMPONENT_IDENT,
        projection: PROJECTION,
        parameters: [],
        continuation: undefined,
    });

    const snapshot = await session.snapshot();
    const patcher = DomPatcher.mount(rootEl, snapshot);

    let currentVersion = snapshot.version;
    let pendingLabel = null;
    let pendingCommandId = null;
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
            if (pendingLabel !== null) {
                lastCmdEl.textContent = `${pendingLabel}` +
                    (pendingCommandId ? ` (cmd=${pendingCommandId})` : "");
                pendingLabel = null;
                pendingCommandId = null;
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
            pendingLabel = label;
            pendingCommandId = result.val.commandId;
        } catch (err) {
            setStatus(
                `dispatch error: ${err && err.message ? err.message : String(err)}`,
            );
            throw err;
        }
    }

    document.querySelector('[data-testid="btn-sort-name-asc"]')
        .addEventListener("click", () => void dispatch(
            "sort",
            [
                { name: "column", value: { tag: "text", val: "name" } },
                { name: "direction", value: { tag: "text", val: "asc" } },
            ],
            "sort name asc",
        ));
    document.querySelector('[data-testid="btn-sort-name-desc"]')
        .addEventListener("click", () => void dispatch(
            "sort",
            [
                { name: "column", value: { tag: "text", val: "name" } },
                { name: "direction", value: { tag: "text", val: "desc" } },
            ],
            "sort name desc",
        ));
    document.querySelector('[data-testid="btn-sort-spend-desc"]')
        .addEventListener("click", () => void dispatch(
            "sort",
            [
                { name: "column", value: { tag: "text", val: "monthly_spend" } },
                { name: "direction", value: { tag: "text", val: "desc" } },
            ],
            "sort monthly_spend desc",
        ));
    document.querySelector('[data-testid="btn-clear-sort"]')
        .addEventListener("click", () => void dispatch("clear-sort", [], "clear sort"));
    document.querySelector('[data-testid="btn-filter-free"]')
        .addEventListener("click", () => void dispatch(
            "filter-plan",
            [{ name: "plan", value: { tag: "text", val: "free" } }],
            "filter plan=free",
        ));
    document.querySelector('[data-testid="btn-filter-pro"]')
        .addEventListener("click", () => void dispatch(
            "filter-plan",
            [{ name: "plan", value: { tag: "text", val: "pro" } }],
            "filter plan=pro",
        ));
    document.querySelector('[data-testid="btn-clear-filter"]')
        .addEventListener("click", () => void dispatch("clear-filter", [], "clear filter"));

    // Test hook — Playwright reads current state off window.__wasmos
    // to avoid racing against DOM updates.
    window.__wasmos = Object.freeze({
        viewId: session.viewId,
        getVersion: () => currentVersion,
        getRowCount: () => rootEl.querySelectorAll("tbody tr").length,
        getFirstDataRowName: () => {
            const cell = rootEl.querySelector(
                'tbody tr:first-child td[data-column="name"]',
            );
            return cell ? cell.textContent : null;
        },
        getMetaText: (which) => {
            const node = rootEl.querySelector(
                `[data-wasmos-node="dt:meta:${which}"]`,
            );
            return node ? node.textContent : null;
        },
        ready: true,
    });
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[data-table example] boot failed:", err);
    setStatus(`boot failed: ${err && err.message ? err.message : String(err)}`);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
