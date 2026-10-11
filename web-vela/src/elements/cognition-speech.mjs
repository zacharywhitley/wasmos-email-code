// <cognition-speech> — text → WAV via Inflect TTS.

import { synthesize, configureRuntimePipeline } from "@cognition/runtime/speech.js";
import { createFetchFsProvider } from "@cognition/runtime/wasi-fs-impl.js";
import espeakDataManifest from "@cognition/runtime/espeak-data-manifest.json";
import { pcmToWav } from "/@fs/Users/zacharywhitley/git/cognition/web/src/wav.js";
import { emit, initShell } from "./_shared.mjs";

const INFLECT_FILES = ["encoder.onnx", "decoder.onnx", "config.json"];
const INFLECT_XET_NAMESPACE = "cognition-inflect-nano";
const ESPEAK_XET_NAMESPACE = "cognition-espeak-ng-data";

let _fsBootPromise = null;
function ensureAdoptFsProvider() {
    if (_fsBootPromise) return _fsBootPromise;
    _fsBootPromise = (async () => {
        const provider = await createFetchFsProvider([
            { virtualPath: "/models/inflect-nano", baseUrl: "/models/inflect-nano", files: INFLECT_FILES, xetNamespace: INFLECT_XET_NAMESPACE },
            { virtualPath: "/espeak-ng-data", baseUrl: "/espeak-ng-data", files: espeakDataManifest.files, xetNamespace: ESPEAK_XET_NAMESPACE },
        ]);
        configureRuntimePipeline({
            fsProvider: provider,
            primitivesNames: [
                "fs-open", "fs-close", "fs-stat", "fs-preopen-count", "fs-preopen-name",
                "fs-pread", "fs-pwrite", "fs-stat-at",
                "args-count", "args-get", "env-count", "env-get-at", "proc-exit",
                "clock-monotonic-now-ns", "clock-wall-now-ns", "clock-monotonic-resolution-ns",
                "stream-stdin-read", "stream-stdout-write", "stream-stderr-write",
                "fs-read", "fs-write", "random-get-bytes",
            ],
            skipInterfaces: [
                "wasi:cli/terminal-input@0.2.3", "wasi:cli/terminal-output@0.2.3",
                "wasi:cli/terminal-stdin@0.2.3", "wasi:cli/terminal-stdout@0.2.3", "wasi:cli/terminal-stderr@0.2.3",
            ],
        });
    })();
    return _fsBootPromise;
}

export class CognitionSpeechElement extends HTMLElement {
    constructor() { super(); this._buildDom(); }
    connectedCallback() {
        // FS provider is lazy — the first `synthesize()` call
        // triggers the actual model + espeak-data download.
        // Report ready so the button isn't gated behind a boot
        // step that doesn't exist.
        this._setStatus("ready — click Synthesize");
    }
    get ready() { return Promise.resolve(); }
    async run(text = this._textEl.value) { return this._runOnce(text); }

    _buildDom() {
        const { root, statusEl, setStatus } = initShell(this);
        this._setStatus = setStatus;

        const tRow = document.createElement("div"); tRow.className = "row";
        const tLbl = document.createElement("div"); tLbl.className = "label"; tLbl.textContent = "Text";
        tRow.appendChild(tLbl);
        this._textEl = document.createElement("textarea"); this._textEl.rows = 2;
        this._textEl.value = "A small voice can still have something meaningful to say.";
        tRow.appendChild(this._textEl); root.appendChild(tRow);

        const oRow = document.createElement("div"); oRow.className = "row inline";
        const sL = document.createElement("label"); sL.textContent = "Speed ";
        this._speedEl = document.createElement("input"); this._speedEl.type = "number"; this._speedEl.min = "0.5"; this._speedEl.max = "2"; this._speedEl.step = "0.05"; this._speedEl.value = "1"; this._speedEl.style.width = "5rem";
        sL.appendChild(this._speedEl); oRow.appendChild(sL);
        const dL = document.createElement("label"); dL.textContent = "Seed ";
        this._seedEl = document.createElement("input"); this._seedEl.type = "number"; this._seedEl.value = "7"; this._seedEl.style.width = "5rem";
        dL.appendChild(this._seedEl); oRow.appendChild(dL); root.appendChild(oRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Synthesize";
        this._runBtn.addEventListener("click", () => this.run().catch(() => {}));
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl); root.appendChild(rRow);

        this._audioRow = document.createElement("div"); this._audioRow.className = "row"; root.appendChild(this._audioRow);
        this._statsEl = document.createElement("div"); this._statsEl.className = "label"; root.appendChild(this._statsEl);
    }

    async _runOnce(text) {
        this._runBtn.disabled = true; this._setStatus("preparing fs provider…");
        this._audioRow.replaceChildren(); this._statsEl.textContent = "";
        emit(this, "cognition-run-start", { text });
        const t0 = performance.now();
        try {
            await ensureAdoptFsProvider();
            this._setStatus("running Inflect TTS…");
            const audio = await synthesize(text, { speed: Number(this._speedEl.value), seed: Number(this._seedEl.value) });
            const wav = pcmToWav(audio.samples, audio.sampleRate, audio.channels);
            const url = URL.createObjectURL(new Blob([wav], { type: "audio/wav" }));
            const audioEl = document.createElement("audio");
            audioEl.controls = true; audioEl.src = url; audioEl.autoplay = true;
            this._audioRow.appendChild(audioEl);
            const ms = performance.now() - t0;
            const secs = audio.samples.length / audio.sampleRate;
            this._statsEl.textContent = `${secs.toFixed(2)}s audio · ${ms.toFixed(0)} ms wall · ${audio.sampleRate} Hz`;
            this._setStatus("done");
            emit(this, "cognition-result", { audio, url, ms });
            return { audio, url };
        } catch (err) {
            this._setStatus(`synth failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally { this._runBtn.disabled = false; }
    }
}

if (!customElements.get("cognition-speech")) {
    customElements.define("cognition-speech", CognitionSpeechElement);
}
