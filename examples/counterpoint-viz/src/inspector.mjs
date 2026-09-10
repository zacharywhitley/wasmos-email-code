// Vertex + message inspector (spec §25, §26).
//
// The renderer publishes vertex and in-flight-message pixel
// positions each frame; this module owns click-hit-testing,
// selection state, and the DOM panel that renders the selected
// object's telemetry-derived attributes.

const S = 1_000_000_000;
const MS = 1_000_000;

export class Inspector {
    /**
     * @param {HTMLElement} rootEl   Container to render into.
     * @param {HTMLCanvasElement} canvas The stage canvas.
     * @param {import("./renderer.mjs").Renderer} renderer
     */
    constructor(rootEl, canvas, renderer) {
        this.el = rootEl;
        this.canvas = canvas;
        this.renderer = renderer;
        this.selection = null; // { kind: 'vertex', id } | { kind: 'signal', signal_id } | null
        this.canvas.addEventListener("click", (e) => this._onClick(e));
        this.render(null, null);
    }

    _onClick(e) {
        const rect = this.canvas.getBoundingClientRect();
        const x = e.clientX - rect.left;
        const y = e.clientY - rect.top;
        const hit = this.renderer.hitTest(x, y);
        if (!hit) {
            this.selection = null;
        } else {
            this.selection = hit;
        }
    }

    /**
     * Redraw the inspector panel from the current reducer state.
     * Called every animation frame — cheap when the selection
     * hasn't changed.
     */
    render(state, trace) {
        if (!this.selection || !state) {
            this.el.innerHTML = this._legendHtml();
            return;
        }
        if (this.selection.kind === "vertex") {
            const node = state.nodes.get(this.selection.id);
            if (!node) {
                this.el.innerHTML = this._legendHtml();
                return;
            }
            this.el.innerHTML = this._vertexHtml(node, state);
        } else if (this.selection.kind === "signal") {
            const msg = state.messages.find(
                (m) => m.signal_id === this.selection.signal_id,
            );
            if (!msg) {
                // The signal may already have completed; look it up
                // via the raw trace.
                const details = signalDetailsFromTrace(
                    trace,
                    this.selection.signal_id,
                );
                if (!details) {
                    this.selection = null;
                    this.el.innerHTML = this._legendHtml();
                    return;
                }
                this.el.innerHTML = this._signalHtml(details);
                return;
            }
            this.el.innerHTML = this._signalHtml({
                signal_id: msg.signal_id,
                source: msg.source,
                dest: msg.dest,
                sentAt: msg.sentAt,
                arriveAt: msg.arriveAt,
                cross_worker: msg.cross_worker,
                inFlight: true,
            });
        }
    }

    _legendHtml() {
        return `
<h3>Legend</h3>
<div><span class="legend-swatch" style="background: var(--idle)"></span>idle</div>
<div><span class="legend-swatch" style="background: var(--activated)"></span>activated</div>
<div><span class="legend-swatch" style="background: var(--collect)"></span>collect</div>
<div><span class="legend-swatch" style="background: var(--state-change)"></span>state change</div>
<div><span class="legend-swatch" style="background: var(--suppressed)"></span>inbound suppressed</div>
<div><span class="legend-swatch" style="background: var(--signal)"></span>signal chord</div>
<div><span class="legend-swatch" style="background: var(--cross-worker)"></span>cross-worker chord</div>
<div style="margin-top: 10px; color: var(--muted)">
  Click a vertex or an in-flight chord for details.<br />
  Keys: <b>space</b> play/pause · <b>→/←</b> step · <b>0-9</b> speed · <b>r</b> restart · <b>esc</b> clear.
</div>`;
    }

    _vertexHtml(node, state) {
        const rows = [
            row("vertex", `v${node.vertex_id}`),
            row("worker", node.worker_id),
            row("state", node.state_summary ?? "?"),
            row("activations", fmt(node.activation_count)),
            row("collects", fmt(node.collect_count)),
            row("signals sent", fmt(node.signals_sent)),
            row("signals received", fmt(node.signals_received)),
            row("inputs suppressed", fmt(node.inputs_suppressed)),
            row(
                "last pulse",
                node.lastPulseKind
                    ? `${node.lastPulseKind} @ ${(node.lastPulseAt / S).toFixed(3)} s`
                    : "—",
            ),
        ];
        return `<h3>Vertex v${node.vertex_id}</h3>${rows.join("")}`;
    }

    _signalHtml(m) {
        const transitNs = m.arriveAt - m.sentAt;
        const rows = [
            row("signal", `#${m.signal_id}`),
            row("source", `v${m.source}`),
            row("destination", `v${m.dest}`),
            row("sent at", `${(m.sentAt / S).toFixed(3)} s`),
            row("arrives at", `${(m.arriveAt / S).toFixed(3)} s`),
            row("transit", `${(transitNs / MS).toFixed(1)} ms`),
            row("cross-worker", m.cross_worker ? "yes" : "no"),
            row("status", m.inFlight ? "in flight" : "delivered"),
        ];
        return `<h3>Signal #${m.signal_id}</h3>${rows.join("")}`;
    }

    clearSelection() {
        this.selection = null;
    }
}

function signalDetailsFromTrace(trace, signal_id) {
    if (!trace) return null;
    let sent = null;
    let recv = null;
    for (const e of trace.events) {
        const p = e.payload;
        if (
            (p.kind === "signal_sent" && p.signal_id === signal_id)
        ) sent = { e, p };
        if (
            (p.kind === "signal_received" && p.signal_id === signal_id)
        ) recv = { e, p };
        if (sent && recv) break;
    }
    if (!sent) return null;
    return {
        signal_id,
        source: sent.p.source_vertex,
        dest: sent.p.destination_vertex,
        sentAt: sent.e.monotonic_ns,
        arriveAt: recv ? recv.e.monotonic_ns : sent.e.monotonic_ns,
        cross_worker: sent.p.source_worker !== sent.p.destination_worker,
        inFlight: false,
    };
}

function row(k, v) {
    return `<div style="display: grid; grid-template-columns: 1fr auto; gap: 12px; padding: 1px 0"><span style="color: var(--muted)">${escape(k)}</span><span>${escape(v)}</span></div>`;
}

function fmt(n) {
    if (typeof n !== "number") return String(n);
    return n.toLocaleString();
}

function escape(s) {
    return String(s).replace(/[&<>]/g, (c) => (
        c === "&" ? "&amp;" : c === "<" ? "&lt;" : "&gt;"
    ));
}
