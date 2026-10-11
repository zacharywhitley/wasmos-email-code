// Shared plumbing for `<cognition-*>` elements: shadow-DOM
// stylesheet, xet-fetch + progress helper, and a small event
// helper.  Each element imports this and adds its own
// capability-specific pieces.

import { clearXetCache, fetchModelViaXet } from "@cognition/runtime/xet-model-fetch.js";

export const SHADOW_STYLE = `
    :host { display: block; }
    :host([hidden]) { display: none; }
    .row { margin-top: 0.75rem; }
    .row.inline { display: flex; gap: 1rem; align-items: baseline; flex-wrap: wrap; }
    .row.inline label { display: inline-flex; gap: 0.35rem; align-items: baseline; }
    .label {
        color: var(--muted, #666);
        font-size: 0.85rem;
        font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
        margin-bottom: 0.25rem;
    }
    input, select, button, textarea {
        font: inherit;
        padding: 0.4rem 0.7rem;
        border: 1px solid var(--border, #d4d4d4);
        border-radius: 0.35rem;
        background: var(--bg, #fafafa);
        color: var(--fg, #1a1a1a);
    }
    textarea { font-family: system-ui; resize: vertical; width: 100%; box-sizing: border-box; }
    button {
        cursor: pointer;
        border-color: var(--accent, #2a5db0);
        color: var(--accent, #2a5db0);
        font-weight: 500;
    }
    button:disabled { opacity: 0.4; cursor: not-allowed; }
    .status {
        font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
        font-size: 0.85rem;
        color: var(--muted, #666);
        margin-left: 0.5rem;
        min-height: 1.2em;
    }
    .status.error { color: var(--err, #b52020); }
    table { border-collapse: collapse; margin-top: 0.5rem; font-size: 0.9rem; }
    th, td { padding: 0.3rem 0.75rem 0.3rem 0; text-align: left; }
    th { color: var(--muted, #666); font-weight: normal; }
    td.p { font-variant-numeric: tabular-nums; text-align: right; }
    .bar {
        display: inline-block;
        height: 0.55rem;
        background: var(--accent, #2a5db0);
        border-radius: 0.15rem;
        vertical-align: middle;
    }
    .caps {
        font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
        font-size: 0.8rem;
        color: var(--muted, #666);
    }
    pre.output {
        font-size: 0.85rem;
        background: rgba(0,0,0,0.04);
        padding: 0.6rem 0.8rem;
        border-radius: 0.35rem;
        white-space: pre-wrap;
        max-height: 20rem;
        overflow-y: auto;
        font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    }
    @media (prefers-color-scheme: dark) {
        pre.output { background: rgba(255,255,255,0.06); }
    }
    canvas.image-out {
        max-width: 100%;
        border: 1px solid var(--border, #d4d4d4);
        border-radius: 0.35rem;
    }
    .progress-wrap { display: flex; align-items: center; gap: 0.5rem; margin-top: 0.35rem; }
    .progress-wrap[hidden] { display: none; }
    progress.pbar { flex: 1; height: 0.6rem; accent-color: var(--accent, #2a5db0); }
    .progress-label {
        font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
        font-size: 0.75rem;
        color: var(--muted, #666);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
        max-width: 20rem;
    }
`;

/**
 * Attach a shadow root, install the shared stylesheet, and
 * return the root element callers append their content to.
 *
 * DOM scope decision — read before authoring a new element:
 *   * Default (`shadow: true`) — the element's DOM is isolated from
 *     the host page.  Correct for capabilities that own their own
 *     UI (inputs, outputs, buttons) and don't embed foreign custom
 *     elements.  This is the right default for most cognition
 *     elements.
 *   * `shadow: false` (light DOM) — required when the element
 *     *hosts* a third-party custom element whose stylesheet targets
 *     document scope (e.g. `<vela-flow>` from `@xyflow/vela`).
 *     Those stylesheets cannot cross the shadow boundary; the child
 *     CE will render blank inside a shadow root.  Detect the case
 *     with DevTools: inspect the child CE, and if its computed
 *     styles look like reset defaults, opt out.
 */
export function attachShell(hostEl, opts = {}) {
    const useShadow = opts.shadow !== false;
    let root;
    if (useShadow) {
        const shadow = hostEl.attachShadow({ mode: "open" });
        const style = document.createElement("style");
        style.textContent = SHADOW_STYLE;
        shadow.appendChild(style);
        root = document.createElement("div");
        shadow.appendChild(root);
    } else {
        // Light DOM — inject the stylesheet once at document
        // scope so every light-DOM cognition-* element that
        // opts out of shadow gets the same base styling.
        if (!document.head.querySelector('style[data-cognition-elements-light]')) {
            const style = document.createElement("style");
            style.setAttribute("data-cognition-elements-light", "");
            // Scope the base rules to a wrapper class so we
            // don't repaint host-app CSS.
            style.textContent = SHADOW_STYLE.replace(/:host/g, ".cognition-light");
            document.head.appendChild(style);
        }
        hostEl.replaceChildren();
        root = document.createElement("div");
        root.className = "cognition-light";
        hostEl.appendChild(root);
    }
    return root;
}

/**
 * Create a progress bar with a labeled status area.
 * Returns `{ statusEl, progressWrap, progress: {onProgress, warm, done, fail} }`.
 */
export function makeStatusArea(root, opts = {}) {
    const row = document.createElement("div");
    row.className = "row";
    const runRow = document.createElement("div");
    // caller appends buttons into runRow; we host it inline
    const statusEl = document.createElement("span");
    statusEl.className = "status";
    // Default state is idle (no text).  Elements that fetch weights
    // opt in by passing `{ booting: true }` or by calling
    // `setStatus('booting…')` themselves.  Prior default of
    // 'booting…' left panels with no fetch phase (Speech, OpenCV)
    // stuck reporting boot forever — that class of bug is gone
    // once the default is idle.
    statusEl.textContent = opts.booting ? "booting…" : "";
    const progressWrap = document.createElement("div");
    progressWrap.className = "progress-wrap";
    progressWrap.hidden = true;
    const pbar = document.createElement("progress");
    pbar.className = "pbar";
    pbar.max = 100;
    const pLabel = document.createElement("span");
    pLabel.className = "progress-label";
    progressWrap.appendChild(pbar);
    progressWrap.appendChild(pLabel);

    let started = false;
    const show = (label, { indeterminate = false, value = 0 } = {}) => {
        progressWrap.hidden = false;
        pLabel.textContent = label;
        if (indeterminate) pbar.removeAttribute("value");
        else pbar.value = value;
        started = true;
    };
    const progress = {
        onProgress(evt) {
            const p = evt.path ?? "";
            switch (evt.phase) {
                case "open-store":
                case "hf-tree": show("Reading Hugging Face metadata…", { value: 5 }); break;
                case "metadata": show(`Reading metadata for ${p}…`, { value: 15 }); break;
                case "register-manifest": show("Registering manifest…", { value: 20 }); break;
                case "resolve": show(`Downloading ${p || "artifact"}…`, { indeterminate: true }); break;
                case "resolved": show(`Fetched ${p} (${(evt.received ?? 0).toLocaleString()} B)`, { value: 100 }); break;
                default: show(`${evt.phase}${p ? ` — ${p}` : ""}`, { indeterminate: true }); break;
            }
        },
        warm(label) { show(label, { indeterminate: true }); },
        done() { progressWrap.hidden = true; pbar.value = 100; pLabel.textContent = ""; started = false; },
        fail() { progressWrap.hidden = true; pLabel.textContent = ""; started = false; },
    };
    return { runRow, statusEl, progressWrap, progress, row };
}

/**
 * Convenience — attach the shell, build a status area, and
 * return `{root, runRow, statusEl, progress}` plus a setStatus
 * helper the caller drives.
 *
 * @param {HTMLElement} hostEl
 * @param {{shadow?: boolean, booting?: boolean}} [opts]  set
 *   `shadow: false` to render into light DOM (required when the
 *   element hosts third-party custom elements whose CSS targets
 *   document scope).  Set `booting: true` if the element starts
 *   an async fetch on connect — the status area then reads
 *   `booting…` until the element calls `setStatus`.  Default is
 *   idle (empty status) for elements that are ready on connect.
 */
export function initShell(hostEl, opts = {}) {
    const root = attachShell(hostEl, opts);
    const { runRow, statusEl, progressWrap, progress } = makeStatusArea(root, opts);
    const setStatus = (msg, err = false) => {
        statusEl.textContent = msg;
        statusEl.classList.toggle("error", err);
    };
    return { root, runRow, statusEl, progressWrap, progress, setStatus };
}

/**
 * Fire a CustomEvent scoped to the element, bubbling and
 * composed so listeners on the light-DOM side see it.
 */
export function emit(hostEl, name, detail) {
    hostEl.dispatchEvent(new CustomEvent(name, {
        detail, bubbles: true, composed: true,
    }));
}

/**
 * Yield the event loop for one full paint frame so an
 * indeterminate progress bar has time to render before the
 * caller's synchronous CPU work begins.
 */
export function paintYield() {
    return new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
}

/**
 * Fetch a model via xet with progress bar wired.  Returns the
 * `bytesByRuntime` object; the caller picks whichever runtimes
 * it needs (`onnx`, `tokenizer`, `gguf`, `text`, `mmproj`, …).
 *
 * The fetcher itself refuses zero-byte materialization and clears
 * the cache on that class of failure, so this wrapper only has to
 * retry once for the rare case where a digest-mismatch fires
 * despite that (e.g. LFS metadata went stale between calls).
 */
export async function fetchModel({
    hfRepo, artifacts, namespace, progress, setStatus,
}) {
    const modelRef = {
        namespace: hfRepo.split("/")[0],
        name: hfRepo.split("/")[1],
        revision: "main",
    };
    async function doFetch() {
        setStatus(`fetching ${hfRepo} via xet…`);
        const fetched = await fetchModelViaXet({
            namespace,
            modelRef,
            repo: hfRepo,
            artifacts,
            onProgress: (evt) => progress.onProgress(evt),
        });
        for (const [k, v] of Object.entries(fetched.bytesByRuntime)) {
            // eslint-disable-next-line no-console
            console.info(`[cognition] fetched ${namespace}/${k}: ${v.length} B`);
        }
        return fetched.bytesByRuntime;
    }
    try {
        return await doFetch();
    } catch (err) {
        const msg = err?.message ?? String(err);
        // The fetcher handles zero-byte on its own; retry here only
        // for digest-mismatch, which points at stale LFS metadata
        // rather than corrupted cache.
        if (/digest mismatch/i.test(msg)) {
            // eslint-disable-next-line no-console
            console.warn(`[cognition] digest mismatch in ${namespace}; clearing OPFS and retrying: ${msg}`);
            setStatus("clearing OPFS cache and retrying…");
            try { await clearXetCache(namespace); } catch { /* best effort */ }
            await new Promise((r) => requestAnimationFrame(() => setTimeout(r, 100)));
            return await doFetch();
        }
        throw err;
    }
}
