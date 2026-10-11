// <cognition-llama-webgpu> — streaming text generation.

import { getLlamaWebgpuService } from "@cognition/adopt/llama-webgpu.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    id: "qwen2.5-0.5b-q8_0",
    label: "Qwen2.5-0.5B Instruct Q8_0",
    hfRepo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF",
    hfFile: "qwen2.5-0.5b-instruct-q8_0.gguf",
};

export class CognitionLlamaWebgpuElement extends HTMLElement {
    constructor() { super(); this._ready = null; this._abort = null; this._buildDom(); }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }
    async run(prompt = this._promptEl.value, maxTokens = Number(this._maxEl.value)) {
        await this.ready;
        return this._runOnce(prompt, maxTokens);
    }
    cancel() { if (this._abort) this._abort.abort(); }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        const pRow = document.createElement("div"); pRow.className = "row";
        const pLbl = document.createElement("div"); pLbl.className = "label"; pLbl.textContent = "Prompt";
        pRow.appendChild(pLbl);
        this._promptEl = document.createElement("textarea"); this._promptEl.rows = 3; this._promptEl.value = "The capital of France is";
        pRow.appendChild(this._promptEl); root.appendChild(pRow);

        const oRow = document.createElement("div"); oRow.className = "row inline";
        const mL = document.createElement("label"); mL.textContent = "Max tokens ";
        this._maxEl = document.createElement("input"); this._maxEl.type = "number"; this._maxEl.min = "1"; this._maxEl.max = "256"; this._maxEl.value = "48"; this._maxEl.style.width = "5rem";
        mL.appendChild(this._maxEl); oRow.appendChild(mL); root.appendChild(oRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Generate"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this.run().catch(() => {}); });
        this._cancelBtn = document.createElement("button"); this._cancelBtn.textContent = "Cancel"; this._cancelBtn.disabled = true;
        this._cancelBtn.addEventListener("click", () => this.cancel());
        rRow.appendChild(this._runBtn); rRow.appendChild(this._cancelBtn); rRow.appendChild(statusEl); root.appendChild(rRow);
        root.appendChild(progressWrap);

        this._outEl = document.createElement("pre"); this._outEl.className = "output"; this._outEl.textContent = "(no output yet)";
        root.appendChild(this._outEl);
        this._statsEl = document.createElement("div"); this._statsEl.className = "label"; root.appendChild(this._statsEl);
    }

    async _boot() {
        try {
            const bytes = await fetchModel({
                hfRepo: MODEL.hfRepo,
                artifacts: [{ runtime: "gguf", path: MODEL.hfFile }],
                namespace: `cognition-${MODEL.id}`,
                progress: this._progress, setStatus: this._setStatus,
            });
            const ggufBytes = bytes.gguf;
            if (!ggufBytes) throw new Error("xet returned no gguf bytes");
            this._setStatus("booting ggml-webgpu shim…"); this._progress.warm("Booting ggml-webgpu shim…");
            await paintYield();
            this._service = await getLlamaWebgpuService({
                modelId: MODEL.id, ggufBytes,
                onProgress: (evt) => this._setStatus(`boot: ${evt.stage ?? ""}`),
            });
            this._progress.done();
            this._setStatus(`ready — ${MODEL.label}`); this._runBtn.disabled = false;
            emit(this, "cognition-ready", { model: MODEL });
        } catch (err) {
            this._progress.fail();
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "boot" });
            throw err;
        }
    }

    async _runOnce(prompt, maxTokens) {
        this._runBtn.disabled = true; this._cancelBtn.disabled = false;
        this._outEl.textContent = ""; this._statsEl.textContent = "";
        this._setStatus("generating…");
        emit(this, "cognition-run-start", { prompt, maxTokens });
        this._abort = new AbortController();
        const t0 = performance.now();
        try {
            let out = ""; let n = 0;
            for await (const piece of this._service.generateStream(prompt, { maxTokens, signal: this._abort.signal })) {
                out += piece; n += 1;
                this._outEl.textContent = out;
                emit(this, "cognition-token", { piece, index: n });
            }
            const ms = performance.now() - t0;
            this._statsEl.textContent = `${n} tokens · ${ms.toFixed(0)} ms · ${(n / (ms / 1000)).toFixed(1)} tok/s`;
            this._setStatus("done");
            emit(this, "cognition-result", { output: out, tokens: n, ms });
            return { output: out, tokens: n };
        } catch (err) {
            this._setStatus(`generate failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._runBtn.disabled = false; this._cancelBtn.disabled = true; this._abort = null;
        }
    }
}

if (!customElements.get("cognition-llama-webgpu")) {
    customElements.define("cognition-llama-webgpu", CognitionLlamaWebgpuElement);
}
