// <cognition-pipeline-graph> — read-only viewer for a
// wac→xyflow JSON emit. Uses @xyflow/vela's browser-native
// <vela-flow> web component.

import "@xyflow/vela/base.css";
import "@xyflow/vela/style.css";
import { defineVelaFlow } from "@xyflow/vela";
import dagre from "dagre";
import { emit, initShell } from "./_shared.mjs";

defineVelaFlow();

const NODE_W = 220;
const NODE_H = 72;

function layout(nodes, edges) {
    const g = new dagre.graphlib.Graph();
    g.setDefaultEdgeLabel(() => ({}));
    g.setGraph({ rankdir: "LR", nodesep: 40, ranksep: 96 });
    nodes.forEach((n) => g.setNode(n.id, { width: NODE_W, height: NODE_H }));
    edges.forEach((e) => g.setEdge(e.source, e.target));
    dagre.layout(g);
    return nodes.map((n) => {
        const p = g.node(n.id);
        return {
            ...n,
            position: { x: p.x - NODE_W / 2, y: p.y - NODE_H / 2 },
            style: { width: `${NODE_W}px`, minHeight: `${NODE_H}px`, padding: "8px", borderRadius: "6px", fontSize: "12px" },
            data: { ...n.data, label: n.data?.label ?? n.id },
        };
    });
}

export class CognitionPipelineGraphElement extends HTMLElement {
    constructor() {
        super();
        this._buildDom();
    }

    connectedCallback() {
        // Default source: the demo's wac emit.  Callers override
        // by setting the `src` attribute to another URL.
        const src = this.getAttribute("src") ?? "/wasi-stack.xyflow.json";
        this._load(src);
    }

    static get observedAttributes() { return ["src"]; }
    attributeChangedCallback(name, _o, next) {
        if (name === "src" && next && this.isConnected) this._load(next);
    }

    /** Load a graph object directly. */
    setGraph(raw) {
        if (!raw || !Array.isArray(raw.nodes) || !Array.isArray(raw.edges)) {
            this._setStatus("invalid graph shape", true);
            return;
        }
        this._flow.nodes = layout(raw.nodes, raw.edges);
        this._flow.edges = raw.edges;
        this._flow.fitViewOnInit = true;
        this._setStatus(`${raw.nodes.length} nodes · ${raw.edges.length} edges`);
        emit(this, "cognition-graph-loaded", { raw });
    }

    async _load(url) {
        this._setStatus(`fetching ${url}…`);
        try {
            const res = await fetch(url);
            if (!res.ok) throw new Error(`fetch ${res.status}`);
            const raw = await res.json();
            this.setGraph(raw);
        } catch (err) {
            this._setStatus(`fetch failed: ${err.message ?? err} — upload above`, true);
            emit(this, "cognition-error", { error: err, phase: "load" });
        }
    }

    _buildDom() {
        // Light DOM — <vela-flow> stylesheets target document
        // scope; they won't cross a shadow boundary.
        const { root, statusEl, setStatus } = initShell(this, { shadow: false });
        this._setStatus = setStatus;

        this._flow = document.createElement("vela-flow");
        Object.assign(this._flow.style, {
            display: "block", width: "100%", height: "30rem",
            border: "1px solid var(--border, #d4d4d4)", borderRadius: "0.5rem",
            position: "relative", overflow: "hidden",
        });
        root.appendChild(this._flow);

        const uRow = document.createElement("div"); uRow.className = "row";
        const uLbl = document.createElement("div"); uLbl.className = "label"; uLbl.textContent = "Upload a wac xyflow JSON";
        uRow.appendChild(uLbl);
        const upload = document.createElement("input"); upload.type = "file"; upload.accept = "application/json";
        upload.addEventListener("change", async (e) => {
            const f = e.target.files?.[0]; if (!f) return;
            try { this.setGraph(JSON.parse(await f.text())); }
            catch (err) { this._setStatus(`parse failed: ${err.message ?? err}`, true); }
        });
        uRow.appendChild(upload); uRow.appendChild(statusEl); root.appendChild(uRow);
    }
}

if (!customElements.get("cognition-pipeline-graph")) {
    customElements.define("cognition-pipeline-graph", CognitionPipelineGraphElement);
}
