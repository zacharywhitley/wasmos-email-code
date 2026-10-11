// <cognition-embed> — text → f32 vector via nomic-embed-text-v1.5
// under ONNX Runtime WebGPU.

import { getEmbedService, provideModelBytes } from "@cognition/runtime/embed.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    name: "nomic-embed-text-v1.5",
    hfRepo: "nomic-ai/nomic-embed-text-v1.5",
    artifacts: [
        { runtime: "onnx", path: "onnx/model.onnx" },
        { runtime: "tokenizer", path: "tokenizer.json" },
    ],
    namespace: "cognition-nomic-embed-text-v1.5",
};

const TASKS = ["document", "query", "classification", "clustering"];
const DEFAULT_TEXT = "The quick brown fox jumps over the lazy dog.";

function fmtVec(v, take = 8) {
    if (!v || v.length === 0) return "(empty)";
    const head = Array.from(v.slice(0, take)).map((x) => x.toFixed(4)).join(", ");
    return `[${head}${v.length > take ? `, …+${v.length - take}` : ""}]`;
}

export class CognitionEmbedElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._buildDom();
    }

    connectedCallback() {
        if (!this._ready) this._ready = this._boot();
    }

    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }

    async run(text = this._textEl.value) {
        await this.ready;
        return this._runOnce(text);
    }

    _buildDom() {
        const { root, runRow, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        const tRow = document.createElement("div"); tRow.className = "row";
        const tLbl = document.createElement("div"); tLbl.className = "label"; tLbl.textContent = "Text";
        tRow.appendChild(tLbl);
        this._textEl = document.createElement("textarea");
        this._textEl.rows = 3;
        this._textEl.value = DEFAULT_TEXT;
        tRow.appendChild(this._textEl);
        root.appendChild(tRow);

        const optRow = document.createElement("div"); optRow.className = "row inline";
        const tl = document.createElement("label"); tl.textContent = "Task ";
        this._taskEl = document.createElement("select");
        for (const t of TASKS) { const o = document.createElement("option"); o.value = t; o.textContent = t; this._taskEl.appendChild(o); }
        tl.appendChild(this._taskEl); optRow.appendChild(tl);

        const dl = document.createElement("label"); dl.textContent = "Target dim ";
        this._dimEl = document.createElement("select");
        for (const d of ["none", "64", "128", "256", "512"]) { const o = document.createElement("option"); o.value = d; o.textContent = d === "none" ? "full (768)" : d; this._dimEl.appendChild(o); }
        dl.appendChild(this._dimEl); optRow.appendChild(dl);
        root.appendChild(optRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Embed"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this._runOnce(this._textEl.value).catch(() => {}); });
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl); root.appendChild(rRow);
        root.appendChild(progressWrap);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row";
        root.appendChild(this._resultEl);
    }

    async _boot() {
        try {
            const bytesByRuntime = await fetchModel({
                hfRepo: MODEL.hfRepo, artifacts: MODEL.artifacts,
                namespace: MODEL.namespace,
                progress: this._progress, setStatus: this._setStatus,
            });
            this._setStatus("warming ONNX session…");
            this._progress.warm("Warming ONNX Runtime session…");
            await paintYield();
            await provideModelBytes(MODEL.name, {
                onnxBytes: bytesByRuntime.onnx,
                tokenizerBytes: bytesByRuntime.tokenizer,
            });
            this._progress.done();
            this._setStatus("ready");
            this._runBtn.disabled = false;
            emit(this, "cognition-ready", {});
        } catch (err) {
            this._progress.fail();
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "boot" });
            throw err;
        }
    }

    async _runOnce(text) {
        this._runBtn.disabled = true;
        this._setStatus("embedding…");
        emit(this, "cognition-run-start", { text });
        const t0 = performance.now();
        try {
            const { embed } = await getEmbedService();
            const targetDim = this._dimEl.value === "none" ? undefined : Number(this._dimEl.value);
            const { vector } = await embed(text, this._taskEl.value, targetDim);
            const ms = performance.now() - t0;
            const norm = Math.sqrt(vector.reduce((s, x) => s + x * x, 0));
            this._resultEl.replaceChildren();
            const d = document.createElement("div"); d.className = "label";
            d.textContent = `dim=${vector.length} · norm=${norm.toFixed(4)}`;
            const pre = document.createElement("pre"); pre.className = "output";
            pre.textContent = fmtVec(vector);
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

if (!customElements.get("cognition-embed")) {
    customElements.define("cognition-embed", CognitionEmbedElement);
}
