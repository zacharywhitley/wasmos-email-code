// Phase 3 form-workspace example — boots the runtime-guest, mounts
// the form-workspace guest component under the tab's `sessionStorage`
// identity, wires per-keystroke commands, and rides IndexedDB for the
// freeze/restore round-trip.
//
// The capsule is the source of truth. This file only:
//   1. Bootstraps the session id (sessionStorage — identity, not data).
//   2. On mount, checks IndexedDB for an envelope keyed by that id.
//      If one exists, immediately dispatches a `hydrate` command with
//      the envelope bytes as payload. The capsule replaces state and
//      emits SetProperty patches; the DOM catches up through the
//      normal patch stream — no separate restore wire.
//   3. Attaches oninput/onchange handlers that map to typed commands.
//   4. Freeze reads the envelope-json element's textContent (which the
//      capsule keeps fresh on every command), writes bytes to
//      IndexedDB, detaches the session, and blanks the mount.
//   5. Restore re-mounts the same session id (so the capsule can
//      restore the workload from the envelope), waits for the fresh
//      envelope to arrive via the initial snapshot, and lets the
//      hydrate command re-populate everything.

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";
import { installCore } from "@vela/components-core";
import { registerTheme, setTheme } from "@wasmos/styling";
import { lightTheme } from "@vela/theme-light";
import { darkTheme } from "@vela/theme-dark";
import { highContrastTheme } from "@vela/theme-high-contrast";

// Styling IR bootstrap. The Phase 1 acceptance test — this file —
// installs @vela/components-core and applies the light theme against
// the resolved bundle. Every button on this page is a <vela-button>
// whose visual layer resolves through the IR (see docs/vela-styling-ir.md).
// The dark / high-contrast themes are registered too so the theme
// picker at the bottom of the page can swap them at runtime with
// no unmounts.
registerTheme(darkTheme);
registerTheme(highContrastTheme);
installCore({ theme: lightTheme });

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_URL = "/components/form-workspace.component.wasm";
const COMPONENT_IDENT = "form-workspace";
const PROJECTION = "form-workspace";
const SESSION_STORAGE_KEY = "wasmos-form-workspace:session-id";
const DB_NAME = "wasmos-form-workspace";
const DB_STORE = "envelopes";
const DB_VERSION = 1;

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};
const mountEl = el("mount");
const statusEl = el("status");
const versionEl = el("version");
const viewIdEl = el("view-id");
const sessionIdEl = el("session-id");
const envelopeDbEl = el("envelope-db");
const btnFreeze = el("btn-freeze");
const btnRestore = el("btn-restore");
const btnClearStorage = el("btn-clear-storage");

function setStatus(text) {
    statusEl.textContent = text;
}

// ---- session id -----------------------------------------------------

function bootstrapSessionId() {
    let id = sessionStorage.getItem(SESSION_STORAGE_KEY);
    if (!id) {
        id = crypto.randomUUID();
        sessionStorage.setItem(SESSION_STORAGE_KEY, id);
    }
    return id;
}

// ---- IndexedDB ------------------------------------------------------

function openDb() {
    return new Promise((resolve, reject) => {
        const req = indexedDB.open(DB_NAME, DB_VERSION);
        req.onupgradeneeded = () => {
            const db = req.result;
            if (!db.objectStoreNames.contains(DB_STORE)) {
                db.createObjectStore(DB_STORE, { keyPath: "sessionId" });
            }
        };
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
    });
}

async function loadEnvelope(sessionId) {
    const db = await openDb();
    return new Promise((resolve, reject) => {
        const tx = db.transaction(DB_STORE, "readonly");
        const req = tx.objectStore(DB_STORE).get(sessionId);
        req.onsuccess = () => resolve(req.result ?? null);
        req.onerror = () => reject(req.error);
        tx.oncomplete = () => db.close();
        tx.onerror = () => db.close();
    });
}

async function saveEnvelope(sessionId, bytes) {
    const db = await openDb();
    return new Promise((resolve, reject) => {
        const tx = db.transaction(DB_STORE, "readwrite");
        const req = tx.objectStore(DB_STORE).put({
            sessionId,
            bytes,
            createdAt: Date.now(),
        });
        req.onsuccess = () => resolve();
        req.onerror = () => reject(req.error);
        tx.oncomplete = () => db.close();
        tx.onerror = () => db.close();
    });
}

async function clearEnvelope(sessionId) {
    const db = await openDb();
    return new Promise((resolve, reject) => {
        const tx = db.transaction(DB_STORE, "readwrite");
        const req = tx.objectStore(DB_STORE).delete(sessionId);
        req.onsuccess = () => resolve();
        req.onerror = () => reject(req.error);
        tx.oncomplete = () => db.close();
        tx.onerror = () => db.close();
    });
}

async function refreshEnvelopeDbLabel(sessionId) {
    try {
        const rec = await loadEnvelope(sessionId);
        if (rec) {
            envelopeDbEl.textContent = `${rec.bytes.byteLength} bytes @ ${new Date(rec.createdAt).toLocaleTimeString()}`;
        } else {
            envelopeDbEl.textContent = "— (empty)";
        }
    } catch (err) {
        envelopeDbEl.textContent = `db error: ${err && err.message ? err.message : String(err)}`;
    }
}

// ---- runtime + view boot -------------------------------------------

let runtimeHandle = null;
let currentSession = null;
let currentPatcher = null;
let currentPumpAbort = null;
let currentVersion = 0;

async function boot() {
    const bootStartedAt = Date.now();
    const sessionId = bootstrapSessionId();
    sessionIdEl.textContent = shortSessionId(sessionId);

    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );

    setStatus("booting runtime…");
    runtimeHandle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch(COMPONENT_URL);
            if (!res.ok) {
                throw new Error(
                    `form-workspace fetch failed: ${res.status} ${res.statusText}`,
                );
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    await mountFreshSession(sessionId);
    await refreshEnvelopeDbLabel(sessionId);

    // If we already have an envelope in IndexedDB for this session id,
    // restore it automatically. This is the "app resumes execution
    // rather than reconstructs it" moment — the tab reopened and the
    // capsule picked up where it left off without the page having to
    // touch its own state.
    const existing = await loadEnvelope(sessionId);
    if (existing) {
        setStatus(
            `resuming from IndexedDB (${existing.bytes.byteLength} bytes)…`,
        );
        await dispatchHydrate(existing.bytes);
    }

    wireFieldHandlers(sessionId);
    wireControls(sessionId);
    wireThemePicker();
    wireConfirmClear(sessionId);
    stampShowcaseTable(bootStartedAt, Date.now());

    setStatus("ready");
    document.documentElement.setAttribute("data-wasmos-ready", "");
    // Playwright test hook. Deliberately narrow — only what the spec
    // asserts on.
    window.__formWorkspace = Object.freeze({
        sessionId,
        getVersion: () => currentVersion,
        readEnvelopeJson: () => readEnvelopeJson(),
        ready: true,
    });
}

async function mountFreshSession(sessionId) {
    const session = await runtimeHandle.mountView({
        component: COMPONENT_IDENT,
        projection: PROJECTION,
        parameters: [],
        continuation: undefined,
        instanceName: sessionId,
    });
    currentSession = session;

    const snapshot = await session.snapshot();
    // Replace the mount's boot placeholder with a fresh render.
    mountEl.innerHTML = "";
    currentPatcher = DomPatcher.mount(mountEl, snapshot);
    currentVersion = snapshot.version;

    viewIdEl.textContent = session.viewId;
    versionEl.textContent = String(currentVersion);

    // Pump the patch stream. Every command in this app rides this
    // stream — including the SetText patches that keep the envelope
    // element in sync.
    currentPumpAbort = new AbortController();
    const originalApply = currentPatcher.applyPatch.bind(currentPatcher);
    currentPatcher.applyPatch = (patch) => {
        const applyResult = originalApply(patch);
        currentPatcher.flush();
        if (applyResult.ok) {
            currentVersion = patch.toVersion;
            versionEl.textContent = String(currentVersion);
        }
        return applyResult;
    };
    void startPump(
        session,
        currentPatcher,
        currentPumpAbort.signal,
        (result) => setStatus(`patch rejected: ${result.kind}`),
        (err) =>
            setStatus(
                `patch pump error: ${err && err.message ? err.message : String(err)}`,
            ),
    );
}

function readEnvelopeJson() {
    const node = mountEl.querySelector('[data-testid="envelope-json"]');
    return node ? node.textContent : null;
}

// ---- command dispatch ---------------------------------------------

async function dispatch(name, payload) {
    if (!currentSession) return;
    const cmd = {
        view: currentSession.viewId,
        name,
        target: undefined,
        payload,
        expectedVersion: undefined,
        idempotencyKey: `${name}-${Date.now()}-${Math.random()}`,
    };
    const result = await currentSession.command(cmd);
    if (result.tag !== "accepted") {
        setStatus(
            `command '${name}' ${result.tag}: ${JSON.stringify(result.val ?? {})}`,
        );
    }
}

async function dispatchSetText(cmd, value) {
    await dispatch(cmd, [{ name: "value", value: { tag: "text", val: value } }]);
}
async function dispatchSetBool(cmd, value) {
    await dispatch(cmd, [
        { name: "value", value: { tag: "boolean", val: !!value } },
    ]);
}
async function dispatchHydrate(bytesOrArray) {
    const bytes =
        bytesOrArray instanceof Uint8Array
            ? bytesOrArray
            : new Uint8Array(bytesOrArray);
    await dispatch("hydrate", [
        { name: "envelope", value: { tag: "bytes", val: Array.from(bytes) } },
    ]);
}

// ---- field wiring --------------------------------------------------

function wireFieldHandlers(_sessionId) {
    // One `input` listener handles every editable field. Select and
    // checkbox controls fire `change`, not `input`, in some browsers —
    // but Chromium also fires `input` on both — so folding the two
    // shapes into one handler keyed off `data-testid` avoids missing
    // events if a future browser flips which one it dispatches. The
    // handler idempotently sends one command per event; the runtime
    // dedupes by `idempotency-key` (each dispatch mints a fresh one,
    // so this is a fire-and-forget stream, not a dedup).
    const forward = (ev) => {
        const t = ev.target;
        if (!(t instanceof Element)) return;
        const testid = t.getAttribute("data-testid");
        switch (testid) {
            case "field-name":
                void dispatchSetText("set-name", t.value);
                break;
            case "field-email":
                void dispatchSetText("set-email", t.value);
                break;
            case "field-message":
                void dispatchSetText("set-message", t.value);
                break;
            case "field-category":
                void dispatchSetText("set-category", t.value);
                break;
            case "field-subscribe":
                void dispatchSetBool("set-subscribe", t.checked);
                break;
        }
    };
    mountEl.addEventListener("input", forward);
    mountEl.addEventListener("change", forward);
}

// ---- control-panel wiring -----------------------------------------

function wireControls(sessionId) {
    btnFreeze.addEventListener("click", async () => {
        const envelopeText = readEnvelopeJson();
        if (envelopeText == null) {
            setStatus("freeze: envelope element not found");
            return;
        }
        const bytes = new TextEncoder().encode(envelopeText);
        try {
            await saveEnvelope(sessionId, bytes);
        } catch (err) {
            setStatus(
                `freeze: IndexedDB write failed: ${err && err.message ? err.message : String(err)}`,
            );
            return;
        }
        // Detach the session so the capsule releases its writers; the
        // in-guest state stays alive under `sessionId` (same-tab
        // reattach still recovers it), but the demo blanks the mount
        // to make the freeze boundary visible.
        try {
            currentPumpAbort?.abort();
            currentSession?.detach?.();
        } catch (_err) {
            // detach is idempotent + best-effort.
        }
        currentSession = null;
        currentPatcher = null;
        mountEl.innerHTML =
            '<p class="cleared" data-testid="mount-cleared">frozen — click <b>Restore</b> to bring it back.</p>';
        await refreshEnvelopeDbLabel(sessionId);
        setStatus(`froze ${bytes.byteLength} bytes to IndexedDB`);
    });

    btnRestore.addEventListener("click", async () => {
        const rec = await loadEnvelope(sessionId);
        if (!rec) {
            setStatus("restore: no envelope in IndexedDB for this session id");
            return;
        }
        setStatus(`restoring from ${rec.bytes.byteLength} bytes…`);
        // Re-mount (either because we detached on freeze, or because
        // hydrate needs a live session to receive the command).
        if (!currentSession) {
            await mountFreshSession(sessionId);
        }
        await dispatchHydrate(rec.bytes);
        setStatus("restored");
    });

    btnClearStorage.addEventListener("click", async () => {
        try {
            await clearEnvelope(sessionId);
        } catch (err) {
            setStatus(
                `clear: IndexedDB delete failed: ${err && err.message ? err.message : String(err)}`,
            );
            return;
        }
        await refreshEnvelopeDbLabel(sessionId);
        setStatus("cleared envelope for this session id");
    });
}

function shortSessionId(id) {
    return id.length > 8 ? id.slice(0, 8) : id;
}

// ---- theme picker --------------------------------------------------

function wireThemePicker() {
    // The theme picker is now a <vela-select>. The custom element
    // re-dispatches native `change` events on the host so this
    // listener works identically to the pre-Vela version — the
    // element handles slotting the light-DOM <option>s into its
    // internal <select>.
    const sel = document.getElementById("theme-select");
    if (!sel) return;
    sel.addEventListener("change", () => {
        const applied = setTheme(sel.value);
        if (!applied) {
            setStatus(`theme '${sel.value}' is not registered`);
            return;
        }
        setStatus(`theme applied: ${sel.value}`);
    });
}

// ---- Phase 2 showcase — confirm-clear dialog wiring ---------------
//
// The Phase 2 showcase adds a <vela-checkbox> that toggles a
// <vela-dialog> confirmation flow around the Clear IndexedDB
// button. When the checkbox is checked, clicking Clear IndexedDB
// opens the dialog; Confirm inside the dialog performs the actual
// clear. This exercises vela-checkbox + vela-dialog + vela-button
// together and is asserted by the Playwright specs.
function wireConfirmClear(sessionId) {
    const dialog = document.getElementById("confirm-clear");
    const cancel = document.getElementById("confirm-clear-cancel");
    const confirm = document.getElementById("confirm-clear-confirm");
    const gate = document.getElementById("showcase-checkbox");
    if (!dialog || !cancel || !confirm || !gate) return;

    async function doClear() {
        try {
            await clearEnvelope(sessionId);
        } catch (err) {
            setStatus(
                `clear: IndexedDB delete failed: ${err && err.message ? err.message : String(err)}`,
            );
            return;
        }
        await refreshEnvelopeDbLabel(sessionId);
        setStatus("cleared envelope for this session id");
    }

    // Intercept clicks on Clear IndexedDB in capture phase so the
    // existing direct-clear handler (registered in wireControls)
    // doesn't run when the confirmation gate is on. We add this
    // listener AFTER wireControls so the capture-phase interception
    // still wins.
    btnClearStorage.addEventListener(
        "click",
        (ev) => {
            if (!gate.hasAttribute("checked")) return; // fall-through
            ev.stopImmediatePropagation();
            ev.preventDefault();
            dialog.open();
        },
        { capture: true },
    );

    cancel.addEventListener("click", () => dialog.close());
    confirm.addEventListener("click", async () => {
        dialog.close();
        await doClear();
    });
}

// ---- Phase 2 showcase — timestamps into the vela-table ----------
//
// Rows are BUILT programmatically because the HTML parser strips
// <tr>/<td> that appear outside a <table> ancestor. Using
// createElement avoids that behaviour — the browser accepts the
// elements as-is and the slots inside <vela-table>'s shadow root
// project them into the internal <thead>/<tbody> at render time.
function stampShowcaseTable(bootTs, readyTs) {
    const table = document.querySelector('[data-testid="showcase-table"]');
    if (!table) return;
    // Idempotent — clear any previous rows on re-invocation.
    while (table.firstChild) table.removeChild(table.firstChild);

    const header = document.createElement("tr");
    header.setAttribute("slot", "header");
    for (const label of ["event", "timestamp"]) {
        const th = document.createElement("th");
        th.setAttribute("part", "header-cell");
        th.textContent = label;
        header.appendChild(th);
    }
    table.appendChild(header);

    const rows = [
        {
            id: "showcase-boot-ts",
            label: "boot",
            ts: new Date(bootTs).toLocaleTimeString(),
        },
        {
            id: "showcase-ready-ts",
            label: "ready",
            ts: new Date(readyTs).toLocaleTimeString(),
        },
    ];
    for (const row of rows) {
        const tr = document.createElement("tr");
        tr.setAttribute("part", "row");
        const c1 = document.createElement("td");
        c1.setAttribute("part", "cell");
        c1.textContent = row.label;
        const c2 = document.createElement("td");
        c2.setAttribute("part", "cell");
        c2.setAttribute("data-testid", row.id);
        c2.textContent = row.ts;
        tr.appendChild(c1);
        tr.appendChild(c2);
        table.appendChild(tr);
    }
}

boot().catch((err) => {
    console.error("[form-workspace] boot failed:", err);
    setStatus(
        `boot failed: ${err && err.message ? err.message : String(err)}`,
    );
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
