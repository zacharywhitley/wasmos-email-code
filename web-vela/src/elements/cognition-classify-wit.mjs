// <cognition-classify-wit> — image classification (LiteRT) through
// the WIT-components path.  Phase 3.2 — see
// docs/browser-wasi-wit-components-plan-2026-10-01.md.

import { getClassifyWitService } from "@cognition/runtime/classify-wit.js";
import { emit, initShell } from "./_shared.mjs";

export class CognitionClassifyWitElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._buildDom();
    }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }

    _buildDom() {
        const { root, statusEl, setStatus } = initShell(this, { booting: true });
        this._setStatus = setStatus;

        const info = document.createElement("div");
        info.className = "label";
        info.innerHTML = `
            <strong>WIT-composed classify (LiteRT) pilot (Phase 3.2 ◐).</strong>
            Boots native-shape classify artifact (no-http model-store variant)
            through the <code>wasi-browser-*</code> components +
            <code>@wasmos/browser-primitives</code>.  Traps on
            LiteRT / image / model-store calls until wired.
        `;
        root.appendChild(info);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._bootBtn = document.createElement("button");
        this._bootBtn.textContent = "Instantiate";
        this._bootBtn.disabled = true;
        this._bootBtn.addEventListener("click", () => { this._runOnce().catch(() => {}); });
        rRow.appendChild(this._bootBtn); rRow.appendChild(statusEl);
        root.appendChild(rRow);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row";
        root.appendChild(this._resultEl);
    }

    async _boot() {
        try {
            this._setStatus("ready — click Instantiate to boot the composed artifact");
            this._bootBtn.disabled = false;
            emit(this, "cognition-ready", {});
        } catch (err) {
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            throw err;
        }
    }

    async _runOnce() {
        this._bootBtn.disabled = true;
        this._setStatus("fetching + instantiating composed artifact…");
        try {
            const svc = await getClassifyWitService();
            const t0 = performance.now();
            const result = await svc.classify();
            const ms = performance.now() - t0;

            this._resultEl.replaceChildren();
            const d1 = document.createElement("div"); d1.className = "label";
            d1.textContent = `instantiated: ${result.instantiated} · composed wasm ${(result.composedBytes / 1e6).toFixed(2)} MB · ${ms.toFixed(0)} ms`;
            this._resultEl.appendChild(d1);
            const d2 = document.createElement("div"); d2.className = "label";
            d2.style.color = "var(--muted, #666)";
            d2.textContent =
                "Full classify inference is Phase 3.2 follow-up (LiteRT WebGPU host + image preprocessing + model-store wiring).";
            this._resultEl.appendChild(d2);

            this._setStatus(`instantiated in ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", result);
        } catch (err) {
            // eslint-disable-next-line no-console
            console.error("[cognition-classify-wit] instantiate failed:", err);
            this._setStatus(`instantiate failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._bootBtn.disabled = false;
        }
    }
}

if (!customElements.get("cognition-classify-wit")) {
    customElements.define("cognition-classify-wit", CognitionClassifyWitElement);
}
