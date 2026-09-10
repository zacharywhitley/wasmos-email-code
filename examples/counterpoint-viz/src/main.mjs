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

function main() {
    const trace = buildMutationWaveTrace();
    const events = sortEvents(trace.events);
    const vertexIds = extractVertexIds(events);

    const canvas = document.getElementById("canvas");
    const renderer = new Renderer(canvas);
    renderer.setVertexIds(vertexIds);

    const controller = new PlaybackController(trace.totalDurationNs);
    const badges = new HeaderBadges();
    badges.setMode("TRACE");
    badges.setRun(trace.computationId, trace.vertexCount);
    badges.setLoss(false);

    const metrics = new MetricsPanel(document);
    const eventLog = new EventLog(document.getElementById("log-body"));
    const controls = new PlaybackControls(controller);

    controller.play();

    function frame(now) {
        controller.tick(now);
        const state = reduce(events, controller.cursorNs, {
            totalDurationNs: trace.totalDurationNs,
        });
        renderer.render(state);
        metrics.update(state);
        eventLog.update(state.logRows);
        badges.setQuiescent(state.quiescent);
        controls.update();
        requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);

    // Test hook — exposes the pieces so a Playwright test can
    // assert the visualizer's behaviour without touching internals.
    window.__cpviz = Object.freeze({
        controller,
        events,
        totalDurationNs: trace.totalDurationNs,
        vertexIds,
    });
    document.documentElement.setAttribute("data-cpviz-ready", "");
}

main();
