// <cognition-classify> — image classification via wasi-nn-image-classify-litert
// (MobileNet V2 1.0 224, ImageNet-1k).
//
// Flow: xet-fetch the MobileNet .tflite + labels on connect →
// user picks an image → runtime wrapper boots the composed wasm
// with an in-memory FS (two preopens: /inputs + /models) +
// wasmos:image browser impl, then calls `tester#classify` which
// returns {argmax, argmax-value, sample-count}.
//
// Model repo: `imacdonald/mobilenet_v2_1.0_224-tflite` — ships
// `model.tflite` (14 MB) + `labels.txt` (ImageNet-1k, 1001 lines
// with background at line 0).

import { getClassifyService } from "@cognition/runtime/classify-litert.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    name: "mobilenet-v2-1.0-224-litert",
    hfRepo: "imacdonald/mobilenet_v2_1.0_224-tflite",
    artifacts: [
        { runtime: "tflite", path: "model.tflite" },
        { runtime: "labels", path: "labels.txt" },
    ],
    namespace: "cognition-mobilenet-v2-1.0-224-litert",
};

export class CognitionClassifyElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._modelBytes = null;
        this._labels = null;
        this._buildDom();
    }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        const iRow = document.createElement("div"); iRow.className = "row";
        const iLbl = document.createElement("div"); iLbl.className = "label";
        iLbl.textContent = "Image (JPEG / PNG)";
        iRow.appendChild(iLbl);
        this._imgEl = document.createElement("input");
        this._imgEl.type = "file"; this._imgEl.accept = "image/*";
        iRow.appendChild(this._imgEl); root.appendChild(iRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button");
        this._runBtn.textContent = "Classify"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this._runOnce().catch(() => {}); });
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl);
        root.appendChild(rRow);
        root.appendChild(progressWrap);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row";
        root.appendChild(this._resultEl);
    }

    async _boot() {
        try {
            const bytes = await fetchModel({
                hfRepo: MODEL.hfRepo, artifacts: MODEL.artifacts,
                namespace: MODEL.namespace, progress: this._progress, setStatus: this._setStatus,
            });
            this._modelBytes = bytes.tflite;
            // labels.txt is one class per line; keep as array
            // indexed by output-class-id.  MobileNet's output is
            // 1001-wide with background at index 0 for the ILSVRC
            // 2012 taxonomy.
            const labelsText = new TextDecoder("utf-8").decode(bytes.labels);
            this._labels = labelsText.split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
            // eslint-disable-next-line no-console
            console.info(`[cognition-classify] fetched model=${this._modelBytes.length}B labels=${this._labels.length}`);
            this._progress.done();
            this._setStatus(`ready — ${this._labels.length} ImageNet classes loaded`);
            this._runBtn.disabled = false;
            emit(this, "cognition-ready", {});
        } catch (err) {
            this._progress.fail();
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "boot" });
            throw err;
        }
    }

    async _runOnce() {
        const imgFile = this._imgEl.files?.[0];
        if (!imgFile) { this._setStatus("choose an image first", true); return; }
        if (!this._modelBytes) { this._setStatus("model not loaded", true); return; }

        this._runBtn.disabled = true; this._setStatus("preparing bytes…");
        emit(this, "cognition-run-start", {});
        try {
            const imageBytes = new Uint8Array(await imgFile.arrayBuffer());
            await paintYield();

            const svc = await getClassifyService();
            await svc.configure({
                modelBytes: this._modelBytes,
                imageBytes,
                modelName: "model.tflite",
                imageName: imgFile.name,
            });
            this._setStatus("classifying…");
            const { argmax, argmaxValue, sampleCount, ms } = await svc.classify();
            const humanLabel = this._labels?.[argmax] ?? `<idx ${argmax}>`;

            this._resultEl.replaceChildren();
            const summary = document.createElement("div"); summary.className = "label";
            summary.textContent = `${humanLabel}  ·  score ${argmaxValue.toFixed(4)}  ·  ${ms.toFixed(0)} ms`;
            this._resultEl.appendChild(summary);
            const detail = document.createElement("div"); detail.className = "label";
            detail.style.color = "var(--muted, #666)";
            detail.textContent = `class index ${argmax} of ${sampleCount}`;
            this._resultEl.appendChild(detail);

            this._setStatus(`done · ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { argmax, argmaxValue, sampleCount, label: humanLabel, ms });
            return { argmax, argmaxValue, sampleCount, label: humanLabel };
        } catch (err) {
            // eslint-disable-next-line no-console
            console.error("[cognition-classify] run failed:", err);
            this._setStatus(`classify failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._runBtn.disabled = false;
        }
    }
}

if (!customElements.get("cognition-classify")) {
    customElements.define("cognition-classify", CognitionClassifyElement);
}
