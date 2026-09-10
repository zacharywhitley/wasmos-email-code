// DOM wiring for the counters, event log, and playback controls.
//
// Renderer draws Canvas. Everything text-shaped is DOM here.

const MS = 1_000_000;
const S = 1_000_000_000;

export class MetricsPanel {
    constructor(root) {
        this.els = {
            signals: root.querySelector("#m-signals"),
            suppressed: root.querySelector("#m-suppressed"),
            activations: root.querySelector("#m-activations"),
            collects: root.querySelector("#m-collects"),
            stateChanges: root.querySelector("#m-state-changes"),
            inFlight: root.querySelector("#m-in-flight"),
            dropped: root.querySelector("#m-dropped"),
        };
    }
    update(state) {
        const c = state.counters;
        this.els.signals.textContent = fmt(c.signals_sent);
        this.els.suppressed.textContent = fmt(c.inputs_suppressed);
        this.els.activations.textContent = fmt(c.activations);
        this.els.collects.textContent = fmt(c.collects);
        this.els.stateChanges.textContent = fmt(c.state_changes);
        this.els.inFlight.textContent = fmt(state.messages.length);
        if (this.els.dropped) {
            this.els.dropped.textContent = fmt(c.telemetry_events_dropped);
            this.els.dropped.style.color = c.telemetry_events_dropped > 0
                ? "var(--danger)"
                : "";
        }
    }
}

export class HeaderBadges {
    constructor() {
        this.modeBadge = document.getElementById("mode-badge");
        this.quiescentBadge = document.getElementById("quiescent-badge");
        this.runBadge = document.getElementById("run-badge");
        this.lossBadge = document.getElementById("loss-badge");
    }
    setMode(mode) {
        this.modeBadge.textContent = mode;
    }
    setQuiescent(q) {
        this.quiescentBadge.textContent = q ? "QUIESCENT: YES" : "QUIESCENT: NO";
        this.quiescentBadge.classList.toggle("quiescent", !!q);
    }
    setRun(id, vertexCount) {
        this.runBadge.textContent = `${id} · ${vertexCount} vertices`;
    }
    setLoss(hasLoss) {
        this.lossBadge.style.display = hasLoss ? "" : "none";
    }
}

export class EventLog {
    /**
     * @param {HTMLElement} rootEl
     * @param {number} maxRows
     */
    constructor(rootEl, maxRows = 400) {
        this.el = rootEl;
        this.maxRows = maxRows;
        this._renderedCount = 0;
    }
    update(logRows) {
        // Rebuild only when the visible-row count changed or the
        // last row changed — we replay pipes on scrub so any change
        // could invalidate the tail.
        if (logRows.length === this._renderedCount && logRows.length > 0) {
            return;
        }
        this._renderedCount = logRows.length;
        const rows = logRows.slice(-this.maxRows);
        const frag = document.createDocumentFragment();
        for (const r of rows) {
            const div = document.createElement("div");
            div.className = `row ${kindCssClass(r.kind)}`;
            const tSec = (r.t / S).toFixed(3);
            div.innerHTML =
                `<span class="t">${tSec}</span>` +
                `<span class="kind">${escape(r.kind)}</span>` +
                `<span class="who">${escape(r.who)}</span>` +
                `<span class="detail">${escape(r.detail)}</span>`;
            frag.appendChild(div);
        }
        this.el.replaceChildren(frag);
        // Scroll to bottom (most recent).
        this.el.scrollTop = this.el.scrollHeight;
    }
}

function kindCssClass(kind) {
    switch (kind) {
        case "SUPPRESS": return "suppressed";
        case "STATE": return "state-changed";
        case "ACTIVATE": return "activated";
        case "COLLECT": return "collect";
        case "SEND": return "signal-sent";
        case "RECV": return "signal-received";
        case "QUIESCENT": return "quiescent";
        case "STARTED": return "computation-started";
        case "RESUMED": return "computation-started";
        case "MUTATION": return "activated";
        case "LOSS": return "loss";
        default: return "";
    }
}

function escape(s) {
    return String(s).replace(/[&<>]/g, (c) => (
        c === "&" ? "&amp;" : c === "<" ? "&lt;" : "&gt;"
    ));
}

function fmt(n) {
    if (typeof n !== "number") return String(n);
    return n.toLocaleString();
}

export class PlaybackControls {
    /**
     * @param {import("./playback.mjs").PlaybackController} controller
     */
    constructor(controller) {
        this.controller = controller;
        // DOM binds once; the controller can be swapped later via
        // replaceController() so trace-load doesn't require
        // re-attaching every listener.
        this.playBtn = document.getElementById("btn-play");
        this.restartBtn = document.getElementById("btn-restart");
        this.stepBtn = document.getElementById("btn-step");
        this.stepBackBtn = document.getElementById("btn-step-back");
        this.speedSel = document.getElementById("speed");
        this.timeEl = document.getElementById("time-display");

        this.playBtn.addEventListener("click", () => this.controller.toggle());
        this.stepBtn.addEventListener("click", () => this.controller.step(1));
        this.stepBackBtn.addEventListener("click", () => this.controller.step(-1));
        this.restartBtn.addEventListener("click", () => this.controller.restart());
        this.speedSel.addEventListener("change", (e) =>
            this.controller.setSpeed(e.target.value),
        );

        // A late-binding indirection through `this.controller`
        // means we can swap controllers on trace-load without
        // rewiring every callback.

        window.addEventListener("keydown", (e) => {
            // Ignore modifier combinations.
            if (e.ctrlKey || e.metaKey || e.altKey) return;
            switch (e.key) {
                case " ":
                    e.preventDefault();
                    this.controller.toggle();
                    break;
                case "ArrowRight":
                    e.preventDefault();
                    this.controller.step(1);
                    break;
                case "ArrowLeft":
                    e.preventDefault();
                    this.controller.step(-1);
                    break;
                case "r":
                case "R":
                    this.controller.restart();
                    break;
                default:
                    if (/^[0-9]$/.test(e.key)) {
                        const map = {
                            "0": 0.01,
                            "1": 0.1,
                            "2": 0.25,
                            "3": 0.5,
                            "4": 1,
                            "5": 2,
                            "6": 4,
                            "7": 10,
                            "8": 10,
                            "9": 10,
                        };
                        const v = map[e.key];
                        this.controller.setSpeed(v);
                        this.speedSel.value = String(v);
                    }
                    break;
            }
        });
    }
    replaceController(controller) {
        this.controller = controller;
        // Reflect the new controller's speed choice in the select.
        const s = String(controller.speed);
        if ([...this.speedSel.options].some((o) => o.value === s)) {
            this.speedSel.value = s;
        }
    }

    update() {
        this.playBtn.textContent = this.controller.isPlaying ? "⏸" : "▶";
        const cur = (this.controller.cursorNs / S).toFixed(3);
        const total = (this.controller.totalDurationNs / S).toFixed(3);
        this.timeEl.textContent = `${cur} s / ${total} s`;
    }
}
