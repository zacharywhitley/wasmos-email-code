// <cognition-decision> — llama.cpp WebGPU + candidate-logits.
//
// Attributes:
//   model="qwen2.5-0.5b-q8_0"
//   scenarios="choose:ticket score:urgency judge:refund"
//
// Methods:
//   el.ready → Promise<void>
//   el.run(scenarioKey?)
//
// Events:
//   cognition-ready, cognition-run-start,
//   cognition-result { scenarioKey, result, ms },
//   cognition-error  { error, phase }

import { getLlamaWebgpuService } from "@cognition/adopt/llama-webgpu.js";
import { createShimDecisionClient } from "@cognition/decision/shim-client.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODELS = {
    "qwen2.5-0.5b-q8_0": {
        id: "qwen2.5-0.5b-q8_0",
        label: "Qwen2.5-0.5B Instruct Q8_0",
        hfRepo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF",
        hfFile: "qwen2.5-0.5b-instruct-q8_0.gguf",
    },
};

const SCENARIOS = {
    "choose:ticket": {
        label: "Route a support ticket",
        op: "choose",
        state: {
            tag: "text",
            val:
                "Customer wants to change the credit card on their subscription "
                + "but the update form on the billing page keeps failing with a "
                + "generic \"please try later\" message.",
        },
        question: {
            instructions: "Which department should handle this ticket?",
            candidates: [
                { id: "billing", description: "Refunds, invoices, subscription changes." },
                { id: "technical", description: "Bugs, broken features, integration help." },
                { id: "sales", description: "New purchases, upgrades, product questions." },
            ],
        },
    },
    "score:urgency": {
        label: "Score urgency 0..4",
        op: "score",
        state: {
            tag: "text",
            val:
                "The production API has been returning 500s for the last "
                + "15 minutes and every customer request is failing.",
        },
        instructions: "How urgent is this incident?",
        rungs: [
            { id: "r0", description: "Not urgent — can wait a day" },
            { id: "r1", description: "Low — this week" },
            { id: "r2", description: "Medium — today" },
            { id: "r3", description: "High — within the hour" },
            { id: "r4", description: "Critical — page oncall now" },
        ],
    },
    "judge:refund": {
        label: "Judge: is this refund-eligible?",
        op: "judge",
        state: {
            tag: "text",
            val:
                "Customer purchased 3 months ago, has used the product "
                + "once, and asks for a full refund citing \"changed my mind\".",
        },
        proposition:
            "This request qualifies for a full refund under our 30-day return policy.",
    },
};

function fmtPct(p) { return `${(p * 100).toFixed(1)}%`; }

export class CognitionDecisionElement extends HTMLElement {
    static get observedAttributes() { return ["model", "scenarios"]; }

    constructor() {
        super();
        this._ready = null;
        this._model = MODELS["qwen2.5-0.5b-q8_0"];
        this._scenarioKeys = Object.keys(SCENARIOS);
        this._buildDom();
    }

    connectedCallback() {
        if (!this._ready) this._ready = this._boot();
    }

    attributeChangedCallback(name, _old, next) {
        if (name === "model" && next && MODELS[next]) this._model = MODELS[next];
        if (name === "scenarios" && next) {
            this._scenarioKeys = next.split(/\s+/).filter((k) => SCENARIOS[k]);
            this._rebuildScenarioOptions();
        }
    }

    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }

    async run(scenarioKey) {
        await this.ready;
        return this._runScenario(scenarioKey ?? this._selectEl.value);
    }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus; this._progress = progress;

        this._capsEl = document.createElement("div");
        this._capsEl.className = "caps";
        this._capsEl.hidden = true;
        root.appendChild(this._capsEl);

        const selRow = document.createElement("div"); selRow.className = "row";
        const selL = document.createElement("div"); selL.className = "label"; selL.textContent = "Scenario";
        selRow.appendChild(selL);
        this._selectEl = document.createElement("select");
        selRow.appendChild(this._selectEl);
        root.appendChild(selRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button"); this._runBtn.textContent = "Run scenario"; this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => {
            this._runScenario(this._selectEl.value).catch(() => {});
        });
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl); root.appendChild(rRow);
        root.appendChild(progressWrap);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row";
        root.appendChild(this._resultEl);

        this._rebuildScenarioOptions();
    }

    _rebuildScenarioOptions() {
        if (!this._selectEl) return;
        this._selectEl.replaceChildren();
        for (const key of this._scenarioKeys) {
            const opt = document.createElement("option");
            opt.value = key; opt.textContent = SCENARIOS[key].label;
            this._selectEl.appendChild(opt);
        }
    }

    async _boot() {
        try {
            const bytes = await fetchModel({
                hfRepo: this._model.hfRepo,
                artifacts: [{ runtime: "gguf", path: this._model.hfFile }],
                namespace: `cognition-${this._model.id}`,
                progress: this._progress, setStatus: this._setStatus,
            });
            const ggufBytes = bytes.gguf;
            if (!ggufBytes) throw new Error("xet returned no gguf bytes");

            this._setStatus("booting ggml-webgpu shim…");
            this._progress.warm("Booting ggml-webgpu shim (llama.cpp on WebGPU)…");
            await paintYield();
            const service = await getLlamaWebgpuService({
                modelId: this._model.id, ggufBytes,
                onProgress: (evt) => this._setStatus(`boot: ${evt.stage ?? ""}`),
            });
            this._progress.done();

            this._client = createShimDecisionClient(service, { modelLabel: this._model.label });
            const caps = this._client.describe();
            this._capsEl.hidden = false;
            this._capsEl.textContent = `Backend: ${caps.id} · calibration=${caps.calibration} · `
                + `confidence=${caps.confidence} · max_candidates=${caps.maxCandidates}`;
            this._setStatus(`ready — ${this._model.label}`);
            this._runBtn.disabled = false;
            emit(this, "cognition-ready", { capabilities: caps });
        } catch (err) {
            this._progress.fail();
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "boot" });
            throw err;
        }
    }

    async _runScenario(scenarioKey) {
        const scenario = SCENARIOS[scenarioKey];
        if (!scenario) throw new Error(`unknown scenario: ${scenarioKey}`);
        if (!this._client) throw new Error("client not ready");

        this._runBtn.disabled = true;
        this._resultEl.replaceChildren();
        this._setStatus(`running ${scenarioKey}…`);
        emit(this, "cognition-run-start", { scenarioKey });
        const t0 = performance.now();

        try {
            let out;
            switch (scenario.op) {
                case "choose": {
                    const r = await this._client.choose(scenario.state, scenario.question);
                    out = { summary: `winner = "${r.winner}"  ·  confidence=${r.confidence.toFixed(4)}`, distribution: r.distribution };
                    break;
                }
                case "score": {
                    const r = await this._client.score(scenario.state, scenario.instructions, scenario.rungs);
                    out = { summary: `expected = ${r.expectedValue.toFixed(3)}  ·  confidence=${r.confidence.toFixed(4)}`, distribution: r.distribution };
                    break;
                }
                case "judge": {
                    const r = await this._client.judge(scenario.state, scenario.proposition);
                    out = { summary: `P(true) = ${fmtPct(r.pTrue)}  ·  confidence=${r.confidence.toFixed(4)}`, distribution: r.distribution };
                    break;
                }
                default: throw new Error(`unknown op ${scenario.op}`);
            }
            const ms = performance.now() - t0;
            this._renderResult(out);
            this._setStatus(`done in ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { scenarioKey, result: out, ms });
            return out;
        } catch (err) {
            const kind = err.kind ? `${err.kind}: ` : "";
            this._setStatus(`${kind}${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run", scenarioKey });
            throw err;
        } finally { this._runBtn.disabled = false; }
    }

    _renderResult({ summary, distribution }) {
        this._resultEl.replaceChildren();
        const s = document.createElement("div"); s.className = "label"; s.textContent = summary;
        this._resultEl.appendChild(s);

        const table = document.createElement("table");
        const thead = document.createElement("thead");
        thead.innerHTML = "<tr><th>id</th><th class='p'>P</th><th>bar</th></tr>";
        table.appendChild(thead);
        const tbody = document.createElement("tbody");
        for (const entry of distribution) {
            const tr = document.createElement("tr");
            const idTd = document.createElement("td"); idTd.textContent = entry.id;
            const pTd = document.createElement("td"); pTd.className = "p"; pTd.textContent = fmtPct(entry.probability);
            const barTd = document.createElement("td");
            const bar = document.createElement("span"); bar.className = "bar";
            bar.style.width = `${Math.max(2, Math.round(entry.probability * 180))}px`;
            barTd.appendChild(bar);
            tr.appendChild(idTd); tr.appendChild(pTd); tr.appendChild(barTd);
            tbody.appendChild(tr);
        }
        table.appendChild(tbody);
        this._resultEl.appendChild(table);
    }
}

if (!customElements.get("cognition-decision")) {
    customElements.define("cognition-decision", CognitionDecisionElement);
}
