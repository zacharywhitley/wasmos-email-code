// <cognition-gliner> — zero-shot NER.

import { getGlinerService, provideModelBytes } from "@cognition/runtime/gliner.js";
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

export class CognitionGlinerElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._buildDom();
    }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }
    async run() {
        await this.ready;
        return this._runOnce();
    }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        const tRow = document.createElement("div"); tRow.className = "row";
        const tLbl = document.createElement("div"); tLbl.className = "label"; tLbl.textContent = "Text";
        tRow.appendChild(tLbl);
        this._textEl = document.createElement("textarea"); this._textEl.rows = 3; this._textEl.value = DEFAULT_TEXT;
        tRow.appendChild(this._textEl); root.appendChild(tRow);

        const lRow = document.createElement("div"); lRow.className = "row";
        const lLbl = document.createElement("div"); lLbl.className = "label"; lLbl.textContent = "Labels (comma-separated)";
        lRow.appendChild(lLbl);
        this._labelsEl = document.createElement("input"); this._labelsEl.type = "text";
        this._labelsEl.style.width = "100%"; this._labelsEl.style.boxSizing = "border-box";
        this._labelsEl.value = DEFAULT_LABELS;
        lRow.appendChild(this._labelsEl); root.appendChild(lRow);

        const iRow = document.createElement("div"); iRow.className = "row inline";
        const iLbl = document.createElement("label"); iLbl.textContent = "Threshold ";
        this._threshEl = document.createElement("input");
        this._threshEl.type = "number"; this._threshEl.min = "0"; this._threshEl.max = "1"; this._threshEl.step = "0.05";
        this._threshEl.value = "0.5"; this._threshEl.style.width = "5rem";
        iLbl.appendChild(this._threshEl); iRow.appendChild(iLbl); root.appendChild(iRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Extract"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this._runOnce().catch(() => {}); });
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
            // Patch the tokenizer.json before handing it to the
            // wasm.  onnx-community/gliner_medium-v2.1 ships
            // `<<ENT>>` and `<<SEP>>` in `added_tokens` with
            // `special: false, normalized: true`.  stringcheese's
            // Unigram loader (`to_unigram_tokenizer` in
            // stringcheese-tokenizer-hf/src/hf.rs:4416) filters
            // added_tokens to `special: true` for the pre-extraction
            // map, so a `special: false` marker decomposes into
            // subwords at encode time and the model sees zero
            // `<<ENT>>` markers → `num_classes 0 != labels count N`.
            //
            // We also need `normalized: false` — genuine special
            // tokens on SentencePiece Unigram (e.g. `[SEP]` in the
            // same file) are `normalized: false` so the normalizer
            // + Metaspace pre-tokenizer don't touch them; leaving
            // `normalized: true` after promoting to special risks
            // Metaspace injecting `▁` inside the surface at match
            // time.  Match both flags to what a genuine special
            // token looks like.
            const tokJson = JSON.parse(new TextDecoder("utf-8").decode(bytes.tokenizer));
            let patched = 0;
            const patchedContents = [];
            for (const at of tokJson.added_tokens ?? []) {
                if (at.content === "<<ENT>>" || at.content === "<<SEP>>") {
                    const before = { special: at.special, normalized: at.normalized };
                    at.special = true;
                    at.normalized = false;
                    if (before.special !== true || before.normalized !== false) {
                        patched += 1;
                        patchedContents.push(`${at.content}(was special=${before.special}, normalized=${before.normalized})`);
                    }
                }
            }
            const hasEnt = (tokJson.added_tokens ?? []).some((at) => at.content === "<<ENT>>");
            const hasSep = (tokJson.added_tokens ?? []).some((at) => at.content === "<<SEP>>");
            // eslint-disable-next-line no-console
            console.info(
                `[cognition-gliner v2026-09-30b] tokenizer added_tokens: `
                + `<<ENT>>=${hasEnt}, <<SEP>>=${hasSep}, `
                + `promoted=${patched} [${patchedContents.join(", ")}]`,
            );
            if (!hasEnt || !hasSep) {
                throw new Error(
                    `tokenizer.json from ${MODEL.hfRepo} is missing GLiNER `
                    + `markers in added_tokens (<<ENT>>=${hasEnt}, <<SEP>>=${hasSep}) — `
                    + `this variant will not produce non-zero class output.`,
                );
            }
            const patchedBytes = new TextEncoder().encode(JSON.stringify(tokJson));
            // eslint-disable-next-line no-console
            console.info(
                `[cognition-gliner v2026-09-30b] tokenizer bytes: `
                + `${bytes.tokenizer.length} B → ${patchedBytes.length} B (Δ=${patchedBytes.length - bytes.tokenizer.length})`,
            );
            bytes.tokenizer = patchedBytes;
            this._setStatus("warming ONNX session…"); this._progress.warm("Warming ONNX Runtime session…");
            await paintYield();
            await provideModelBytes(MODEL.name, { onnxBytes: bytes.onnx, tokenizerBytes: bytes.tokenizer });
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

    async _runOnce() {
        this._runBtn.disabled = true; this._setStatus("extracting…");
        emit(this, "cognition-run-start", {});
        const t0 = performance.now();
        try {
            const svc = await getGlinerService();
            const labels = this._labelsEl.value.split(",").map((s) => s.trim()).filter(Boolean);
            if (labels.length === 0) throw new Error("labels list is empty");
            // eslint-disable-next-line no-console
            console.info(`[cognition-gliner] text=${JSON.stringify(this._textEl.value)} labels=${JSON.stringify(labels)}`);
            // Debug-dump gets the wasm to print its prompt string
            // and input_ids to stderr as `[gliner-dump] …`.  A
            // `num_classes 0` error under a tokenizer that HAS
            // <<ENT>> means the tokenizer isn't emitting the
            // added-token ID at encode time — the dump lets us
            // see the actual ID sequence.
            const input = this._textEl.value;
            const spans = await svc.predictEntities(input, labels, {
                threshold: Number(this._threshEl.value),
                debugDump: true,
            });
            // The runtime returns { start, end, label, score } —
            // no `text` field.  Slice from the input to fill the
            // span column so the table doesn't render "undefined".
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
                    const labelCell = document.createElement("td"); labelCell.className = "p"; labelCell.textContent = s.label;
                    const textCell = document.createElement("td"); textCell.textContent = s.text;
                    const scoreCell = document.createElement("td"); scoreCell.className = "p"; scoreCell.textContent = s.score.toFixed(3);
                    tr.appendChild(labelCell); tr.appendChild(textCell); tr.appendChild(scoreCell);
                    tbody.appendChild(tr);
                }
                table.appendChild(tbody);
                this._resultEl.appendChild(table);
            }
            this._setStatus(`${enriched.length} span(s) · ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { spans: enriched, ms });
            return enriched;
        } catch (err) {
            this._setStatus(`extract failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally { this._runBtn.disabled = false; }
    }
}

if (!customElements.get("cognition-gliner")) {
    customElements.define("cognition-gliner", CognitionGlinerElement);
}
