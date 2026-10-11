// <cognition-segment> — object segmention (RT-DETR), Phase 3.2 scaffold.
//
// Boots the WIT-components composition at
// `/runtime/segment.wit-composed.wasm`, which is `cognition/dist/
// segment.composed.wasm` composed with the 5 wasi-browser-*
// implementor components in `wasmos/components/`.  See
// `cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md`.
//
// Current depth: composition instantiates end-to-end through the
// new path.  Inference (full segment(image, model) -> segmentions)
// is Phase 3.2 follow-up — needs OPFS backing for the model file +
// the host:onnx-runtime router wired for ORT inference.  Both are
// bounded chunks of work in a future session.

import { getSegmentService } from "@cognition/runtime/segment.js";
import { emit, initShell } from "./_shared.mjs";

export class CognitionSegmentElement extends HTMLElement {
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
            <strong>WIT-composed segment pilot (Phase 3.1 ☑ · 3.2 ◐).</strong>
            This panel boots the native-shape <code>segment.composed.wasm</code>
            composed with the <code>wasi-browser-*</code> Rust components
            (see <code>wasmos/components/</code>) via <code>wac compose</code>.
            Instantiation goes through
            <code>@wasmos/browser-primitives</code> for the 6 JS primitive
            seams and traps on <code>host:onnx-runtime</code> + OPFS
            calls until the Phase 3.2 follow-up wires them in.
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
            const svc = await getSegmentService();
            // Minimum config — the composition instantiates
            // without real model/image bytes.  Real segment inference
            // waits on 3.2 follow-up (OPFS wire + ORT router).
            await svc.configure({
                modelBytes: new Uint8Array([0, 1, 2, 3]),
                imageBytes: new Uint8Array([4, 5, 6, 7]),
            });
            const t0 = performance.now();
            const result = await svc.segment();
            const ms = performance.now() - t0;

            this._resultEl.replaceChildren();
            const d1 = document.createElement("div"); d1.className = "label";
            d1.textContent = `instantiated: ${result.instantiated} · composed wasm ${(result.composedBytes / 1e6).toFixed(2)} MB · ${ms.toFixed(0)} ms`;
            this._resultEl.appendChild(d1);
            const d2 = document.createElement("div"); d2.className = "label";
            d2.style.color = "var(--muted, #666)";
            d2.textContent =
                "The native-shape composed wasm booted through the WIT-components path. "
                + "Full segment inference is Phase 3.2 follow-up.";
            this._resultEl.appendChild(d2);

            this._setStatus(`instantiated in ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", result);
        } catch (err) {
            // eslint-disable-next-line no-console
            console.error("[cognition-segment] instantiate failed:", err);
            this._setStatus(`instantiate failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._bootBtn.disabled = false;
        }
    }
}

if (!customElements.get("cognition-segment")) {
    customElements.define("cognition-segment", CognitionSegmentElement);
}
