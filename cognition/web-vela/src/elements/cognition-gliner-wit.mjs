// <cognition-gliner-wit> — zero-shot NER through the WIT-components path.
//
// Cluster B Session 1 of docs/browser-wasi-wit-components-remaining-
// 2026-10-01.md: real end-to-end inference through the native-shape
// gliner.composed.wasm composed with wasi-browser-*, not just an
// instantiate smoke.  Panel UX mirrors cognition-gliner.mjs
// (adopt-wasm path) so a user comparing the two sees equivalent
// behaviour.

import { getGlinerWitService } from "@cognition/runtime/gliner-wit.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    name: "gliner_medium-v2.1",
    hfRepo: "onnx-community/gliner_medium-v2.1",
    artifacts: [
        { runtime: "onnx", path: "onnx/model_q4.onnx" },
        { runtime: "tokenizer", path: "tokenizer.json" },
    ],
    namespace: "cognition-gliner_medium-v2.1",
};

const DEFAULT_TEXT = "Bill Gates founded Microsoft in Albuquerque in 1975.";
const DEFAULT_LABELS = "person, company, location, date";

export class CognitionGlinerWitElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._buildDom();
    }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }
    async run() { await this.ready; return this._runOnce(); }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus;
        this._progress = progress;
        this._progressWrap = progressWrap;

        const info = document.createElement("div");
        info.className = "label";
        info.innerHTML = `
            <strong>WIT-composed GLiNER (Cluster B wiring).</strong>
            Boots native-shape <code>gliner.composed.wasm</code>
            through <code>@wasmos/browser-primitives</code> + real
            ORT router.  Model bytes fetched via Xet.
        `;
        root.appendChild(info);

        this._textEl = document.createElement("textarea");
        this._textEl.rows = 2;
        this._textEl.value = DEFAULT_TEXT;
        this._textEl.style.width = "100%";
        root.appendChild(this._textEl);

        const row = document.createElement("div"); row.className = "row";
        const labelsLabel = document.createElement("label");
        labelsLabel.textContent = "Labels (comma-separated): ";
        this._labelsEl = document.createElement("input");
        this._labelsEl.type = "text";
        this._labelsEl.value = DEFAULT_LABELS;
        this._labelsEl.style.flex = "1";
        labelsLabel.appendChild(this._labelsEl);
        row.appendChild(labelsLabel);
        root.appendChild(row);

        const row2 = document.createElement("div"); row2.className = "row";
        const threshLabel = document.createElement("label");
        threshLabel.textContent = "Threshold: ";
        this._threshEl = document.createElement("input");
        this._threshEl.type = "number";
        this._threshEl.min = "0";
        this._threshEl.max = "1";
        this._threshEl.step = "0.05";
        this._threshEl.value = "0.5";
        this._threshEl.style.width = "6em";
        threshLabel.appendChild(this._threshEl);
        row2.appendChild(threshLabel);
        root.appendChild(row2);

        const rowRun = document.createElement("div"); rowRun.className = "row";
        this._runBtn = document.createElement("button");
        this._runBtn.textContent = "Extract entities";
        this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this._runOnce().catch(() => {}); });
        rowRun.appendChild(this._runBtn);
        rowRun.appendChild(statusEl);
        root.appendChild(rowRun);
        root.appendChild(progressWrap);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row";
        root.appendChild(this._resultEl);
    }

    async _boot() {
        try {
            const bytes = await fetchModel({
                hfRepo: MODEL.hfRepo, artifacts: MODEL.artifacts,
                namespace: MODEL.namespace,
                progress: this._progress, setStatus: this._setStatus,
            });
            // Patch tokenizer.json identical to the adopt-wasm panel —
            // promote <<ENT>>/<<SEP>> to special:true + normalized:false
            // so stringcheese's Unigram loader keeps them intact.
            // See cognition-gliner.mjs for the full rationale.
            const tokJson = JSON.parse(new TextDecoder("utf-8").decode(bytes.tokenizer));
            let patched = 0;
            for (const at of tokJson.added_tokens ?? []) {
                if (at.content === "<<ENT>>" || at.content === "<<SEP>>") {
                    const before = { special: at.special, normalized: at.normalized };
                    at.special = true;
                    at.normalized = false;
                    if (before.special !== true || before.normalized !== false) patched += 1;
                }
            }
            const hasEnt = (tokJson.added_tokens ?? []).some((at) => at.content === "<<ENT>>");
            const hasSep = (tokJson.added_tokens ?? []).some((at) => at.content === "<<SEP>>");
            if (!hasEnt || !hasSep) {
                throw new Error(
                    `tokenizer.json missing GLiNER markers (<<ENT>>=${hasEnt}, <<SEP>>=${hasSep})`,
                );
            }
            // eslint-disable-next-line no-console
            console.info(`[cognition-gliner-wit] tokenizer promoted ${patched} special tokens`);
            bytes.tokenizer = new TextEncoder().encode(JSON.stringify(tokJson));

            this._setStatus("warming ONNX session…");
            this._progress.warm("Warming ONNX Runtime session…");
            await paintYield();
            const svc = await getGlinerWitService();
            await svc.configure({ onnxBytes: bytes.onnx, tokenizerBytes: bytes.tokenizer });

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

    async _runOnce() {
        this._runBtn.disabled = true;
        this._setStatus("extracting…");
        emit(this, "cognition-run-start", {});
        const t0 = performance.now();
        try {
            const svc = await getGlinerWitService();
            const labels = this._labelsEl.value.split(",").map((s) => s.trim()).filter(Boolean);
            if (labels.length === 0) throw new Error("labels list is empty");
            const input = this._textEl.value;
            const spans = await svc.predictEntities(input, labels, {
                threshold: Number(this._threshEl.value),
                debugDump: false,
            });
            const enriched = spans.map((s) => ({ ...s, text: input.slice(s.start, s.end) }));
            const ms = performance.now() - t0;

            this._resultEl.replaceChildren();
            if (enriched.length === 0) {
                const d = document.createElement("div"); d.className = "label";
                d.textContent = "(no entities above threshold)";
                this._resultEl.appendChild(d);
            } else {
                const table = document.createElement("table");
                table.innerHTML = "<thead><tr><th>label</th><th>span</th><th class='p'>score</th></tr></thead>";
                const tbody = document.createElement("tbody");
                for (const s of enriched) {
                    const tr = document.createElement("tr");
                    const lc = document.createElement("td"); lc.className = "p"; lc.textContent = s.label;
                    const tc = document.createElement("td"); tc.textContent = s.text;
                    const sc = document.createElement("td"); sc.className = "p"; sc.textContent = s.score.toFixed(3);
                    tr.appendChild(lc); tr.appendChild(tc); tr.appendChild(sc);
                    tbody.appendChild(tr);
                }
                table.appendChild(tbody);
                this._resultEl.appendChild(table);
            }
            this._setStatus(`${enriched.length} span(s) · ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { spans: enriched, ms });
            return enriched;
        } catch (err) {
            // eslint-disable-next-line no-console
            console.error("[cognition-gliner-wit] extract failed:", err);
            this._setStatus(`extract failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._runBtn.disabled = false;
        }
    }
}

if (!customElements.get("cognition-gliner-wit")) {
    customElements.define("cognition-gliner-wit", CognitionGlinerWitElement);
}
