// <cognition-opencv> — image ops via wasm-opencv.

import { decode, encodePng, resize, toGrayscale, canny } from "@cognition/runtime/opencv.js";
import { emit, initShell } from "./_shared.mjs";

async function drawPngIntoCanvas(canvas, pngBytes) {
    const url = URL.createObjectURL(new Blob([pngBytes], { type: "image/png" }));
    try {
        const img = new Image();
        img.src = url; await img.decode();
        canvas.width = img.naturalWidth; canvas.height = img.naturalHeight;
        canvas.getContext("2d").drawImage(img, 0, 0);
    } finally { URL.revokeObjectURL(url); }
}

export class CognitionOpencvElement extends HTMLElement {
    constructor() { super(); this._buildDom(); }
    connectedCallback() {
        // No boot phase — the composed opencv wasm loads on the
        // first decode() call.
        this._setStatus("ready — choose an image and pick an op");
    }
    get ready() { return Promise.resolve(); }

    _buildDom() {
        const { root, statusEl, setStatus } = initShell(this);
        this._setStatus = setStatus;

        const iRow = document.createElement("div"); iRow.className = "row";
        const iLbl = document.createElement("div"); iLbl.className = "label"; iLbl.textContent = "Image";
        iRow.appendChild(iLbl);
        this._imgEl = document.createElement("input"); this._imgEl.type = "file"; this._imgEl.accept = "image/*";
        iRow.appendChild(this._imgEl); root.appendChild(iRow);

        const oRow = document.createElement("div"); oRow.className = "row inline";
        const opL = document.createElement("label"); opL.textContent = "Op ";
        this._opEl = document.createElement("select");
        for (const o of ["grayscale", "canny", "resize"]) { const opt = document.createElement("option"); opt.value = o; opt.textContent = o; this._opEl.appendChild(opt); }
        opL.appendChild(this._opEl); oRow.appendChild(opL);

        const clL = document.createElement("label"); clL.textContent = "Canny low ";
        this._clEl = document.createElement("input"); this._clEl.type = "number"; this._clEl.value = "80"; this._clEl.style.width = "5rem"; clL.appendChild(this._clEl); oRow.appendChild(clL);
        const chL = document.createElement("label"); chL.textContent = "Canny high ";
        this._chEl = document.createElement("input"); this._chEl.type = "number"; this._chEl.value = "160"; this._chEl.style.width = "5rem"; chL.appendChild(this._chEl); oRow.appendChild(chL);
        const wL = document.createElement("label"); wL.textContent = "W ";
        this._wEl = document.createElement("input"); this._wEl.type = "number"; this._wEl.value = "256"; this._wEl.style.width = "5rem"; wL.appendChild(this._wEl); oRow.appendChild(wL);
        const hL = document.createElement("label"); hL.textContent = "H ";
        this._hEl = document.createElement("input"); this._hEl.type = "number"; this._hEl.value = "256"; this._hEl.style.width = "5rem"; hL.appendChild(this._hEl); oRow.appendChild(hL);
        root.appendChild(oRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Run";
        this._runBtn.addEventListener("click", () => { this._runOnce().catch(() => {}); });
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl); root.appendChild(rRow);

        this._canvasRow = document.createElement("div"); this._canvasRow.className = "row";
        this._canvas = document.createElement("canvas"); this._canvas.className = "image-out";
        this._canvasRow.appendChild(this._canvas); root.appendChild(this._canvasRow);
    }

    async _runOnce() {
        if (!this._imgEl.files || this._imgEl.files.length === 0) {
            this._setStatus("choose an image first", true);
            return;
        }
        this._runBtn.disabled = true; this._setStatus("running…");
        emit(this, "cognition-run-start", {});
        const t0 = performance.now();
        try {
            const inputBytes = new Uint8Array(await this._imgEl.files[0].arrayBuffer());
            let img = await decode(inputBytes, "rgba8");
            switch (this._opEl.value) {
                case "grayscale": img = await toGrayscale(img); break;
                case "canny": img = await canny(img, Number(this._clEl.value), Number(this._chEl.value)); break;
                case "resize": img = await resize(img, Number(this._wEl.value), Number(this._hEl.value)); break;
            }
            const pngBytes = await encodePng(img);
            await drawPngIntoCanvas(this._canvas, pngBytes);
            const ms = performance.now() - t0;
            this._setStatus(`${img.width}×${img.height} · ${pngBytes.length} B PNG · ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { pngBytes, width: img.width, height: img.height, ms });
            return { pngBytes, width: img.width, height: img.height };
        } catch (err) {
            this._setStatus(`op failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally { this._runBtn.disabled = false; }
    }
}

if (!customElements.get("cognition-opencv")) {
    customElements.define("cognition-opencv", CognitionOpencvElement);
}
