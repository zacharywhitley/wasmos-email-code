// <cognition-vlm> — image + prompt → streaming text via libllama + libmtmd.

import { getVlmWebgpuService } from "@cognition/adopt/vlm-webgpu.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    id: "smolvlm-256m-q8",
    label: "SmolVLM-256M-Instruct Q8_0",
    hfRepo: "ggml-org/SmolVLM-256M-Instruct-GGUF",
    textFile: "SmolVLM-256M-Instruct-Q8_0.gguf",
    mmprojFile: "mmproj-SmolVLM-256M-Instruct-Q8_0.gguf",
};

const IMAGE_SIZE = 512;

async function loadImageAsRgb(file, size) {
    const bitmap = await createImageBitmap(file);
    const canvas = document.createElement("canvas");
    canvas.width = size; canvas.height = size;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    const scale = Math.max(size / bitmap.width, size / bitmap.height);
    ctx.drawImage(bitmap, (size - bitmap.width * scale) / 2, (size - bitmap.height * scale) / 2,
        bitmap.width * scale, bitmap.height * scale);
    const { data } = ctx.getImageData(0, 0, size, size);
    const rgb = new Uint8Array(size * size * 3);
    for (let i = 0, j = 0; i < data.length; i += 4, j += 3) {
        rgb[j] = data[i]; rgb[j + 1] = data[i + 1]; rgb[j + 2] = data[i + 2];
    }
    bitmap.close?.();
    return { rgbBytes: rgb, width: size, height: size };
}

export class CognitionVlmElement extends HTMLElement {
    constructor() { super(); this._ready = null; this._abort = null; this._buildDom(); }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }
    async run() { await this.ready; return this._runOnce(); }
    cancel() { if (this._abort) this._abort.abort(); }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        const iRow = document.createElement("div"); iRow.className = "row";
        const iLbl = document.createElement("div"); iLbl.className = "label"; iLbl.textContent = "Image";
        iRow.appendChild(iLbl);
        this._imgEl = document.createElement("input"); this._imgEl.type = "file"; this._imgEl.accept = "image/*";
        iRow.appendChild(this._imgEl); root.appendChild(iRow);

        const pRow = document.createElement("div"); pRow.className = "row";
        const pLbl = document.createElement("div"); pLbl.className = "label"; pLbl.textContent = "Prompt";
        pRow.appendChild(pLbl);
        this._promptEl = document.createElement("textarea"); this._promptEl.rows = 2; this._promptEl.value = "Describe the image.";
        pRow.appendChild(this._promptEl); root.appendChild(pRow);

        const oRow = document.createElement("div"); oRow.className = "row inline";
        const mL = document.createElement("label"); mL.textContent = "Max tokens ";
        this._maxEl = document.createElement("input"); this._maxEl.type = "number"; this._maxEl.min = "1"; this._maxEl.max = "256"; this._maxEl.value = "64"; this._maxEl.style.width = "5rem";
        mL.appendChild(this._maxEl); oRow.appendChild(mL); root.appendChild(oRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Generate"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => this.run().catch(() => {}));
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
                artifacts: [
                    { runtime: "text", path: MODEL.textFile },
                    { runtime: "mmproj", path: MODEL.mmprojFile },
                ],
                namespace: `cognition-${MODEL.id}`,
                progress: this._progress, setStatus: this._setStatus,
            });
            if (!bytes.text || !bytes.mmproj) throw new Error("xet missing text or mmproj bytes");
            this._setStatus("booting VLM composed wasm…"); this._progress.warm("Booting VLM composed wasm…");
            await paintYield();
            this._service = await getVlmWebgpuService({
                modelId: MODEL.id, textGgufBytes: bytes.text, mmprojGgufBytes: bytes.mmproj,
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

    async _runOnce() {
        if (!this._imgEl.files || this._imgEl.files.length === 0) { this._setStatus("choose an image first", true); return; }
        this._runBtn.disabled = true; this._cancelBtn.disabled = false;
        this._outEl.textContent = ""; this._statsEl.textContent = "";
        this._setStatus("loading image…");
        emit(this, "cognition-run-start", {});
        this._abort = new AbortController();
        const t0 = performance.now();
        try {
            const image = await loadImageAsRgb(this._imgEl.files[0], IMAGE_SIZE);
            this._setStatus("generating…");
            let out = ""; let n = 0;
            for await (const piece of this._service.generateStream({
                prompt: this._promptEl.value, imageRgb: image.rgbBytes,
                imageWidth: image.width, imageHeight: image.height,
                maxTokens: Number(this._maxEl.value), signal: this._abort.signal,
            })) {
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

if (!customElements.get("cognition-vlm")) {
    customElements.define("cognition-vlm", CognitionVlmElement);
}
