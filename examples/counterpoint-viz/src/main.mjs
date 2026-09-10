// Entry point — wires the Phase-1 pieces together.
//
// Flow:
//   1. Build the canonical mutation-wave trace (§53 target sequence).
//   2. Establish circular layout from the VertexDeclared events'
//      declaration order.
//   3. Render loop: playback controller advances the cursor;
//      reducer computes visual state at the cursor; renderer
//      paints; UI updates counters + event log.
//
// No live telemetry, no CounterPoint, no WasmOS boot (spec §50).

import { EVENT_KIND } from "./schema.mjs";
import { PlaybackController } from "./playback.mjs";
import { Renderer } from "./renderer.mjs";
import { reduce } from "./reducer.mjs";
import {
    EventLog,
    HeaderBadges,
    MetricsPanel,
    PlaybackControls,
} from "./ui.mjs";
import { buildMutationWaveTrace } from "./traces/mutation-wave.mjs";
import { buildTwoWorkerTrace } from "./traces/two-worker-partition.mjs";
import {
    downloadJson,
    loadTraceFromFile,
    loadTraceFromUrl,
    normalizeTrace,
    serializeTrace,
} from "./trace.mjs";
import { Inspector } from "./inspector.mjs";

function extractVertexIds(events) {
    const ids = [];
    for (const e of events) {
        if (e.payload.kind === EVENT_KIND.VertexDeclared) {
            ids.push(e.payload.vertex_id);
        }
    }
    return ids;
}

function sortEvents(events) {
    return events.slice().sort((a, b) => {
        if (a.monotonic_ns !== b.monotonic_ns) {
            return a.monotonic_ns - b.monotonic_ns;
        }
        return a.worker_sequence - b.worker_sequence;
    });
}

/**
 * The visualizer state — replaced whenever a new trace is loaded.
 * The render loop reads `state.trace` and `state.controller` on
 * every frame, so swapping this object is enough to switch traces
 * without tearing down the DOM.
 */
const view = {
    trace: null,           // normalized trace object
    controller: null,      // PlaybackController
    reducerState: null,    // last reduced snapshot (used by inspector)
};

const canvas = document.getElementById("canvas");
const renderer = new Renderer(canvas);
const badges = new HeaderBadges();
const metrics = new MetricsPanel(document);
const eventLog = new EventLog(document.getElementById("log-body"));
const inspector = new Inspector(
    document.getElementById("inspector"),
    canvas,
    renderer,
);

// Escape clears selection.
window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") inspector.clearSelection();
});

let controlsWrapper = null;

function installTrace(rawTrace, opts = {}) {
    const trace = rawTrace.events && rawTrace.totalDurationNs !== undefined
        ? { ...rawTrace, events: sortEvents(rawTrace.events) }
        : normalizeTrace(rawTrace, opts.sourceLabel ?? "?");

    view.trace = trace;
    const vertexIds = extractVertexIds(trace.events);
    renderer.setVertexIds(vertexIds);

    const controller = new PlaybackController(trace.totalDurationNs);
    view.controller = controller;

    badges.setMode(opts.mode ?? "TRACE");
    badges.setRun(
        trace.computationId,
        trace.vertexCount,
    );
    badges.setLoss(false);

    if (!controlsWrapper) {
        controlsWrapper = new PlaybackControls(controller);
    } else {
        controlsWrapper.replaceController(controller);
    }

    controller.play();
}

const FIXTURES = {
    "mutation-wave": {
        label: "mutation-wave",
        build: buildMutationWaveTrace,
    },
    "two-worker": {
        label: "two-worker",
        build: buildTwoWorkerTrace,
    },
};

function main() {
    // Fixture is always available as fallback.
    const fixture = buildMutationWaveTrace();
    installTrace(fixture, { sourceLabel: "in-page:mutation-wave" });

    const fixtureSel = document.getElementById("fixture-select");
    if (fixtureSel) {
        fixtureSel.addEventListener("change", async (e) => {
            const key = e.target.value;
            const spec = FIXTURES[key];
            if (spec) {
                const t = spec.build();
                installTrace(t, { sourceLabel: `in-page:${spec.label}` });
                return;
            }
            // Unknown key → try loading from public/traces/<key>.json.
            try {
                const t = await loadTraceFromUrl(`/traces/${key}.json`);
                installTrace(t, { sourceLabel: `url:/traces/${key}.json` });
            } catch (err) {
                console.error("[cpviz] fixture load failed:", err);
                badges.setRun(
                    `load-failed: ${err.message || err}`,
                    fixture.vertexCount,
                );
            }
        });
    }

    // ?trace=<url> loads a JSON trace from an HTTP path.
    const params = new URLSearchParams(window.location.search);
    const traceUrl = params.get("trace");
    if (traceUrl) {
        loadTraceFromUrl(traceUrl)
            .then((t) => installTrace(t, { sourceLabel: traceUrl }))
            .catch((err) => {
                console.error("[cpviz] load trace failed:", err);
                badges.setRun(
                    `load-failed: ${err.message || err}`,
                    fixture.vertexCount,
                );
            });
    }

    // Drag-drop a .json file anywhere onto the page.
    document.addEventListener("dragover", (e) => {
        e.preventDefault();
    });
    document.addEventListener("drop", async (e) => {
        e.preventDefault();
        const f = e.dataTransfer?.files?.[0];
        if (!f) return;
        try {
            const t = await loadTraceFromFile(f);
            installTrace(t, { sourceLabel: `drop:${f.name}` });
        } catch (err) {
            console.error("[cpviz] drop trace parse failed:", err);
            badges.setRun(
                `parse-failed: ${err.message || err}`,
                fixture.vertexCount,
            );
        }
    });

    // "Save trace" button — appears in the header.
    const saveBtn = document.getElementById("btn-save");
    if (saveBtn) {
        saveBtn.addEventListener("click", () => {
            if (!view.trace) return;
            const name = `${view.trace.computationId || "trace"}.json`;
            downloadJson(name, serializeTrace(view.trace));
        });
    }

    function frame(now) {
        const controller = view.controller;
        const trace = view.trace;
        if (!controller || !trace) {
            requestAnimationFrame(frame);
            return;
        }
        controller.tick(now);
        const state = reduce(trace.events, controller.cursorNs, {
            totalDurationNs: trace.totalDurationNs,
        });
        view.reducerState = state;
        renderer.setSelection(inspector.selection);
        renderer.render(state);
        metrics.update(state);
        eventLog.update(state.logRows);
        badges.setQuiescent(state.quiescent);
        badges.setLoss(state.telemetryLoss);
        controlsWrapper.update();
        inspector.render(state, trace);
        requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);

    // Test hook.
    window.__cpviz = Object.freeze({
        getController: () => view.controller,
        getTrace: () => view.trace,
        installTrace,
    });
    document.documentElement.setAttribute("data-cpviz-ready", "");
}

main();
