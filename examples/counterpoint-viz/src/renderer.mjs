// Canvas 2D renderer for the CounterPoint execution visualizer.
//
// Reads a visual state produced by ../reducer.mjs and paints:
//   - nodes at their stable circular positions
//   - node pulses (short-lived kind-tinted rings)
//   - in-flight signal chords with a moving pulse head
//   - quiescent-state hush overlay
//
// The renderer never queries the trace directly — it operates
// purely on the reduced visual state. Playback speed and pause
// are handled upstream; the renderer is oblivious.

import {
    bezierPoint,
    chordControlPoint,
    computeCircularLayout,
    pixelPosition,
} from "./layout.mjs";
import { CONSTS } from "./reducer.mjs";

const MS = 1_000_000;

// Palette — kept in sync with index.html's :root vars.
const COLOR = {
    idle: "#3a4859",
    activated: "#ffb547",
    collect: "#6fd0d0",
    stateChange: "#66d97a",
    suppressed: "#b06a90",
    signal: "#7fb3ff",
    crossWorker: "#d97a66",
    quiescent: "#66d97a",
    labelIdle: "#9dabbd",
    labelHot: "#f4e9dc",
    ring: "#4b5c72",
    background: "#121821",
};

const NODE_RADIUS = 12;
const LABEL_OFFSET = 22;

export class Renderer {
    constructor(canvas) {
        this.canvas = canvas;
        this.ctx = canvas.getContext("2d");
        this.dpr = window.devicePixelRatio || 1;
        this._layout = null;
        this._vertexIds = [];
        this._resize();
        window.addEventListener("resize", () => {
            this._resize();
        });
    }

    setVertexIds(ids) {
        this._vertexIds = ids;
        this._layout = computeCircularLayout(ids);
    }

    /**
     * Renderer-side selection so the render() call can highlight
     * without waiting for the reducer pass.
     */
    setSelection(selection) {
        this._selection = selection;
    }

    _resize() {
        const rect = this.canvas.getBoundingClientRect();
        this.canvas.width = rect.width * this.dpr;
        this.canvas.height = rect.height * this.dpr;
        this._rect = rect;
    }

    /**
     * Hit-test a canvas-local (px, py) point against the last-
     * rendered frame's nodes and in-flight messages. Returns a
     * selection descriptor or null.
     *
     * Called by the inspector's click handler.
     */
    hitTest(px, py) {
        // Nodes first — they win over overlapping message heads.
        if (this._lastPositions) {
            for (const [id, p] of this._lastPositions) {
                if (dist(px, py, p.x, p.y) <= NODE_RADIUS + 3) {
                    return { kind: "vertex", id };
                }
            }
        }
        if (this._lastMessageHeads) {
            let best = null;
            let bestD = Infinity;
            for (const m of this._lastMessageHeads) {
                const d = dist(px, py, m.head.x, m.head.y);
                if (d < bestD && d < 8) {
                    bestD = d;
                    best = m;
                }
            }
            if (best) return { kind: "signal", signal_id: best.signal_id };
        }
        return null;
    }

    /**
     * Render one frame of the visual state at cursor `cursorNs`.
     */
    render(state) {
        const rect = this.canvas.getBoundingClientRect();
        if (rect.width !== this._rect.width || rect.height !== this._rect.height) {
            this._resize();
        }
        const ctx = this.ctx;
        const W = this.canvas.width;
        const H = this.canvas.height;
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.clearRect(0, 0, W, H);
        ctx.scale(this.dpr, this.dpr);

        const w = this._rect.width;
        const h = this._rect.height;
        const cx = w / 2;
        const cy = h / 2 - 20; // leave space for playback controls at bottom
        const radius = Math.min(cx, cy) - 60;
        if (radius <= 0) return;

        // Ring outline (subtle guide).
        ctx.strokeStyle = "rgba(75, 92, 114, 0.25)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.arc(cx, cy, radius, 0, 2 * Math.PI);
        ctx.stroke();

        if (!this._layout) return;

        // Worker-ownership arcs (spec §27). Assign one arc per
        // contiguous run of vertices belonging to the same worker.
        // On a fixed circular layout with vertices declared in
        // ring order, workers almost always occupy contiguous
        // arcs, so this stays simple.
        const workerColours = [
            "#7fb3ff",
            "#d97a66",
            "#a2c3a4",
            "#e8c07a",
            "#c5a3e0",
            "#7fd0d0",
        ];
        const workerBySlot = new Array(this._vertexIds.length).fill(null);
        for (const [id, slot] of this._layout.byId) {
            const n = state.nodes.get(id);
            if (n && n.worker_id) workerBySlot[slot.angleIndex] = n.worker_id;
        }
        // Draw arcs for each contiguous run.
        const uniqueWorkers = [...new Set(workerBySlot.filter(Boolean))];
        if (uniqueWorkers.length > 1) {
            const arcR = radius + 42;
            const N = this._vertexIds.length;
            const slotHalf = Math.PI / N; // half-slot angular width
            for (let i = 0; i < N; i++) {
                const w = workerBySlot[i];
                if (!w) continue;
                const wIdx = uniqueWorkers.indexOf(w);
                const col = workerColours[wIdx % workerColours.length];
                const theta = (2 * Math.PI * i) / N - Math.PI / 2;
                ctx.strokeStyle = col;
                ctx.globalAlpha = 0.55;
                ctx.lineWidth = 5;
                ctx.beginPath();
                ctx.arc(cx, cy, arcR, theta - slotHalf, theta + slotHalf);
                ctx.stroke();
                ctx.globalAlpha = 1;
            }
            // Worker legend on the top-left of the canvas.
            let lx = 10, ly = 14;
            ctx.font = "11px ui-monospace, monospace";
            ctx.textBaseline = "middle";
            for (let i = 0; i < uniqueWorkers.length; i++) {
                const col = workerColours[i % workerColours.length];
                ctx.fillStyle = col;
                ctx.beginPath();
                ctx.arc(lx + 6, ly, 5, 0, 2 * Math.PI);
                ctx.fill();
                ctx.fillStyle = "#d8e2f0";
                ctx.textAlign = "left";
                ctx.fillText(uniqueWorkers[i], lx + 16, ly);
                ly += 16;
            }
        }

        // Precompute vertex pixel positions.
        const positions = new Map();
        for (const [id, slot] of this._layout.byId) {
            positions.set(id, pixelPosition(slot.theta, cx, cy, radius));
        }
        this._lastPositions = positions;
        this._lastMessageHeads = [];
        // Publish for the inspector: selected-vertex halo below.
        const selectedVertexId =
            this._selection?.kind === "vertex" ? this._selection.id : null;
        const selectedSignalId =
            this._selection?.kind === "signal"
                ? this._selection.signal_id
                : null;

        // Draw chords (in-flight messages). Signals in each
        // (source,dest) direction bow one way; reciprocal (dest,src)
        // signals bow the other way so they don't overlap.
        for (const m of state.messages) {
            const src = positions.get(m.source);
            const dst = positions.get(m.dest);
            if (!src || !dst) continue;
            const sign = (m.source + m.dest) % 2 === 0 ? 1 : -1;
            const ctrl = chordControlPoint(src, dst, cx, cy, sign);
            const totalDur = Math.max(1, m.arriveAt - m.sentAt);
            const t = clamp01(
                (state.cursorNs - m.sentAt) / totalDur,
            );
            // Faint trailing chord curve
            ctx.strokeStyle = m.cross_worker
                ? "rgba(217, 122, 102, 0.20)"
                : "rgba(127, 179, 255, 0.15)";
            ctx.lineWidth = 1.5;
            ctx.beginPath();
            ctx.moveTo(src.x, src.y);
            ctx.quadraticCurveTo(ctrl.x, ctrl.y, dst.x, dst.y);
            ctx.stroke();
            // Bright head pulse traveling along the curve.
            const head = bezierPoint(src, ctrl, dst, t);
            const tail = bezierPoint(src, ctrl, dst, Math.max(0, t - 0.15));
            const grad = ctx.createLinearGradient(tail.x, tail.y, head.x, head.y);
            grad.addColorStop(0, m.cross_worker ? "rgba(217, 122, 102, 0)" : "rgba(127, 179, 255, 0)");
            grad.addColorStop(1, m.cross_worker ? "#d97a66" : "#7fb3ff");
            ctx.strokeStyle = grad;
            ctx.lineWidth = 3.5;
            ctx.beginPath();
            ctx.moveTo(tail.x, tail.y);
            // Straight-line approximation for the short bright tail
            // — the underlying curve is already visible faintly.
            ctx.lineTo(head.x, head.y);
            ctx.stroke();
            // Head dot.
            const isSelectedSignal = m.signal_id === selectedSignalId;
            ctx.fillStyle = m.cross_worker ? "#d97a66" : "#7fb3ff";
            ctx.beginPath();
            ctx.arc(head.x, head.y, isSelectedSignal ? 4.5 : 2.6, 0, 2 * Math.PI);
            ctx.fill();
            if (isSelectedSignal) {
                ctx.strokeStyle = "#f4e9dc";
                ctx.lineWidth = 1.5;
                ctx.beginPath();
                ctx.arc(head.x, head.y, 7, 0, 2 * Math.PI);
                ctx.stroke();
            }
            this._lastMessageHeads.push({
                signal_id: m.signal_id,
                head,
            });
        }

        // Draw nodes.
        for (const [id, slot] of this._layout.byId) {
            const p = positions.get(id);
            const node = state.nodes.get(id);
            const pulseAgeNs =
                node == null ? Infinity : state.cursorNs - node.lastPulseAt;
            const active =
                node != null && pulseAgeNs >= 0 && pulseAgeNs < CONSTS.PULSE_MS * MS;
            const kind = active ? node.lastPulseKind : null;
            const pulseT = active
                ? 1 - pulseAgeNs / (CONSTS.PULSE_MS * MS)
                : 0;

            // Outer ring intensity based on pulse.
            let ringColor = COLOR.ring;
            let ringWidth = 1.5;
            let bodyColor = state.quiescent ? "#1c2e28" : "#1a2331";
            let bodyStroke = COLOR.ring;
            let coreColor = COLOR.idle;

            if (kind === "activated" || kind === "mutation") {
                ringColor = COLOR.activated;
                ringWidth = 2 + pulseT * 4;
                coreColor = COLOR.activated;
            } else if (kind === "collect") {
                ringColor = COLOR.collect;
                ringWidth = 2 + pulseT * 3;
                coreColor = COLOR.collect;
            } else if (kind === "state-changed") {
                ringColor = COLOR.stateChange;
                ringWidth = 2 + pulseT * 4;
                coreColor = COLOR.stateChange;
            } else if (kind === "suppressed") {
                ringColor = COLOR.suppressed;
                ringWidth = 1.5;
                coreColor = COLOR.suppressed;
            } else if (kind === "sending") {
                ringColor = COLOR.signal;
                ringWidth = 2 + pulseT * 2;
                coreColor = COLOR.signal;
            } else if (kind === "receiving") {
                ringColor = COLOR.signal;
                ringWidth = 1.5;
                coreColor = COLOR.signal;
            } else if (state.quiescent) {
                coreColor = COLOR.quiescent;
                ringColor = "rgba(102, 217, 122, 0.4)";
            }

            // Pulse-expanding halo.
            if (active && kind !== "suppressed") {
                const haloR = NODE_RADIUS + 4 + (1 - pulseT) * 22;
                ctx.strokeStyle = withAlpha(ringColor, pulseT * 0.65);
                ctx.lineWidth = 2;
                ctx.beginPath();
                ctx.arc(p.x, p.y, haloR, 0, 2 * Math.PI);
                ctx.stroke();
            }
            // Suppression tick — an inward-shrinking X to signal
            // "this arrived and was rejected."
            if (active && kind === "suppressed") {
                const s = NODE_RADIUS + 2 + (1 - pulseT) * 6;
                ctx.strokeStyle = withAlpha(COLOR.suppressed, 0.7);
                ctx.lineWidth = 1.5;
                ctx.beginPath();
                ctx.moveTo(p.x - s, p.y - s);
                ctx.lineTo(p.x + s, p.y + s);
                ctx.moveTo(p.x + s, p.y - s);
                ctx.lineTo(p.x - s, p.y + s);
                ctx.stroke();
            }

            // Node body.
            ctx.fillStyle = bodyColor;
            ctx.strokeStyle = ringColor;
            ctx.lineWidth = ringWidth;
            ctx.beginPath();
            ctx.arc(p.x, p.y, NODE_RADIUS, 0, 2 * Math.PI);
            ctx.fill();
            ctx.stroke();

            // Selection halo (persistent, does not fade).
            if (id === selectedVertexId) {
                ctx.strokeStyle = "#f4e9dc";
                ctx.lineWidth = 1.5;
                ctx.setLineDash([3, 3]);
                ctx.beginPath();
                ctx.arc(p.x, p.y, NODE_RADIUS + 6, 0, 2 * Math.PI);
                ctx.stroke();
                ctx.setLineDash([]);
            }

            // Core dot.
            ctx.fillStyle = coreColor;
            ctx.beginPath();
            ctx.arc(p.x, p.y, 3.5, 0, 2 * Math.PI);
            ctx.fill();

            // Label — vertex id, moved outward from the ring.
            const labelDir = (slot.theta);
            const lx = cx + Math.cos(labelDir) * (radius + LABEL_OFFSET);
            const ly = cy + Math.sin(labelDir) * (radius + LABEL_OFFSET);
            ctx.fillStyle = active ? COLOR.labelHot : COLOR.labelIdle;
            ctx.font = "11px ui-monospace, monospace";
            ctx.textAlign = "center";
            ctx.textBaseline = "middle";
            ctx.fillText(`v${id}`, lx, ly);
        }

        // Quiescent hush overlay caption.
        if (state.quiescent) {
            ctx.font = "600 12px ui-monospace, monospace";
            ctx.textAlign = "center";
            ctx.textBaseline = "middle";
            ctx.fillStyle = "rgba(102, 217, 122, 0.75)";
            ctx.fillText("QUIESCENT", cx, cy);
        }
    }
}

function dist(ax, ay, bx, by) {
    const dx = ax - bx;
    const dy = ay - by;
    return Math.hypot(dx, dy);
}

function clamp01(v) {
    if (v < 0) return 0;
    if (v > 1) return 1;
    return v;
}

function withAlpha(color, alpha) {
    // Accept hex #rrggbb, hex #rgb, or an rgba(...) pass-through.
    if (color.startsWith("rgba")) return color;
    if (color.startsWith("rgb(")) {
        return color.replace("rgb(", "rgba(").replace(")", `, ${alpha})`);
    }
    if (color.startsWith("#")) {
        const hex = color.slice(1);
        const h = hex.length === 3
            ? hex.split("").map((c) => c + c).join("")
            : hex;
        const r = parseInt(h.slice(0, 2), 16);
        const g = parseInt(h.slice(2, 4), 16);
        const b = parseInt(h.slice(4, 6), 16);
        return `rgba(${r}, ${g}, ${b}, ${alpha})`;
    }
    return color;
}
