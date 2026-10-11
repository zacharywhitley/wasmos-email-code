// <cognition-embed-minilm-wit> — text → f32 vector via
// sentence-transformers-all-MiniLM-L6-v2 through the WIT-components
// path.  Cluster B Session 2.

import { getEmbedMinilmWitService } from "@cognition/runtime/embed-minilm-wit.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    name: "all-MiniLM-L6-v2",
    hfRepo: "sentence-transformers/all-MiniLM-L6-v2",
    artifacts: [
        { runtime: "onnx", path: "onnx/model.onnx" },
        { runtime: "tokenizer", path: "tokenizer.json" },
    ],
    namespace: "cognition-all-minilm-l6-v2",
};

const DEFAULT_TEXT = "A quick brown fox jumps over the lazy dog.";

function fmtVec(v, take = 8) {
    if (!v || v.length === 0) return "(empty)";
    return `[${Array.from(v.slice(0, take)).map((x) => x.toFixed(4)).join(", ")}${v.length > take ? `, …+${v.length - take}` : ""}]`;
}

export class CognitionEmbedMinilmWitElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._buildDom();
    }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }
    async run(text = this._textEl.value) { await this.ready; return this._runOnce(text); }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        const tRow = document.createElement("div"); tRow.className = "row";
        const tLbl = document.createElement("div"); tLbl.className = "label"; tLbl.textContent = "Text";
        tRow.appendChild(tLbl);
        this._textEl = document.createElement("textarea"); this._textEl.rows = 2; this._textEl.value = DEFAULT_TEXT;
        tRow.appendChild(this._textEl); root.appendChild(tRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Embed (WIT path)"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this._runOnce(this._textEl.value).catch(() => {}); });
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl); root.appendChild(rRow);
        root.appendChild(progressWrap);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row"; root.appendChild(this._resultEl);
    }

    async _boot() {
        try {
            const bytes = await fetchModel({
                hfRepo: MODEL.hfRepo, artifacts: MODEL.artifacts,
                namespace: MODEL.namespace, progress: this._progress, setStatus: this._setStatus,
            });
            this._setStatus("warming ONNX session…");
            this._progress.warm("Warming ONNX Runtime session…");
            await paintYield();
            const svc = await getEmbedMinilmWitService();
            await svc.configure({ onnxBytes: bytes.onnx, tokenizerBytes: bytes.tokenizer });
            this._progress.done();
            this._setStatus("ready"); this._runBtn.disabled = false;
            emit(this, "cognition-ready", {});
        } catch (err) {
            this._progress.fail();
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "boot" });
            throw err;
        }
    }

    async _runOnce(text) {
        this._runBtn.disabled = true; this._setStatus("embedding…");
        emit(this, "cognition-run-start", { text });
        const t0 = performance.now();
        try {
            const { embed } = await getEmbedMinilmWitService();
            const { vector } = await embed(text, "query", undefined);
            const ms = performance.now() - t0;
            const norm = Math.sqrt(vector.reduce((s, x) => s + x * x, 0));
            this._resultEl.replaceChildren();
            const d = document.createElement("div"); d.className = "label";
            d.textContent = `dim=${vector.length} · norm=${norm.toFixed(4)}`;
            const pre = document.createElement("pre"); pre.className = "output"; pre.textContent = fmtVec(vector);
            this._resultEl.appendChild(d); this._resultEl.appendChild(pre);
            this._setStatus(`done in ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { vector, dim: vector.length, norm, ms });
            return { vector, dim: vector.length, norm };
        } catch (err) {
            this._setStatus(`embed failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._runBtn.disabled = false;
        }
    }
}

if (!customElements.get("cognition-embed-minilm-wit")) {
    customElements.define("cognition-embed-minilm-wit", CognitionEmbedMinilmWitElement);
}
