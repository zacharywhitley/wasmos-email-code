// <cognition-flow-editor> — editable node canvas via @xyflow/vela.

import "@xyflow/vela/base.css";
import "@xyflow/vela/style.css";
import { defineVelaFlow } from "@xyflow/vela";
import { emit, initShell } from "./_shared.mjs";

defineVelaFlow();

const STORAGE_KEY = "cognition-flow-editor-v1";
const DEFAULT = {
    nodes: [
        { id: "1", type: "input", position: { x: 20, y: 40 }, data: { label: "input" } },
        { id: "2", position: { x: 260, y: 40 }, data: { label: "transform" } },
        { id: "3", type: "output", position: { x: 500, y: 40 }, data: { label: "output" } },
    ],
    edges: [{ id: "e1-2", source: "1", target: "2" }, { id: "e2-3", source: "2", target: "3" }],
    seq: 3,
};

function loadState() {
    try {
        const raw = localStorage.getItem(STORAGE_KEY);
        if (raw) { const p = JSON.parse(raw); if (p?.nodes && p?.edges) return p; }
    } catch { /* fall through */ }
    return { ...DEFAULT };
}

export class CognitionFlowEditorElement extends HTMLElement {
    constructor() {
        super();
        this._state = loadState();
        this._buildDom();
    }

    connectedCallback() {
        this._flow.nodes = this._state.nodes;
        this._flow.edges = this._state.edges;
        this._flow.fitViewOnInit = true;
        this._updateStatus();
    }

    _persist() {
        try { localStorage.setItem(STORAGE_KEY, JSON.stringify(this._state)); } catch { /* noop */ }
    }
    _updateStatus() {
        this._setStatus(`${this._state.nodes.length} nodes · ${this._state.edges.length} edges`);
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

        const sync = () => {
            this._state.nodes = Array.isArray(this._flow.nodes) ? this._flow.nodes : this._state.nodes;
            this._state.edges = Array.isArray(this._flow.edges) ? this._flow.edges : this._state.edges;
            this._persist();
            this._updateStatus();
            emit(this, "cognition-graph-change", { nodes: this._state.nodes, edges: this._state.edges });
        };
        for (const evt of ["nodeschange", "edgeschange", "connect", "nodedragstop"]) {
            this._flow.addEventListener(evt, sync);
        }

        const bRow = document.createElement("div"); bRow.className = "row inline";
        const addBtn = document.createElement("button"); addBtn.textContent = "Add node";
        addBtn.addEventListener("click", () => {
            this._state.seq = (this._state.seq ?? 0) + 1;
            const nid = String(this._state.seq);
            this._state.nodes = [...this._state.nodes, {
                id: nid,
                position: { x: 80 + (this._state.seq % 5) * 40, y: 160 + (this._state.seq % 3) * 30 },
                data: { label: `node ${nid}` },
            }];
            this._flow.nodes = this._state.nodes;
            this._persist(); this._updateStatus();
        });
        const clearBtn = document.createElement("button"); clearBtn.textContent = "Clear";
        clearBtn.addEventListener("click", () => {
            this._state.nodes = []; this._state.edges = []; this._state.seq = 0;
            this._flow.nodes = []; this._flow.edges = [];
            this._persist(); this._updateStatus();
        });
        const fitBtn = document.createElement("button"); fitBtn.textContent = "Fit view";
        fitBtn.addEventListener("click", () => { if (typeof this._flow.fitView === "function") this._flow.fitView(); });
        bRow.appendChild(addBtn); bRow.appendChild(clearBtn); bRow.appendChild(fitBtn); bRow.appendChild(statusEl); root.appendChild(bRow);
    }
}

if (!customElements.get("cognition-flow-editor")) {
    customElements.define("cognition-flow-editor", CognitionFlowEditorElement);
}
