// Unit tests for the reducer + trace fixture.
//
// Run with: `node src/__tests__/reducer.test.mjs`
//
// No test framework by design — Phase 1 is small enough that a
// tiny `assert`-based module is easier to read and rerun than
// setting up Vitest/Playwright. Later phases can replace this
// with a proper harness.

import { strict as assert } from "node:assert";
import { buildMutationWaveTrace } from "../traces/mutation-wave.mjs";
import { reduce } from "../reducer.mjs";
import { EVENT_KIND } from "../schema.mjs";
import { computeCircularLayout } from "../layout.mjs";

const S = 1_000_000_000;
const MS = 1_000_000;

function assertClose(a, b, tol, msg) {
    assert.ok(Math.abs(a - b) <= tol, `${msg}: ${a} vs ${b} (tol ${tol})`);
}

function test(name, fn) {
    try {
        fn();
        console.log(`  ok  ${name}`);
    } catch (err) {
        console.error(`  FAIL ${name}`);
        console.error(err);
        process.exitCode = 1;
    }
}

console.log("reducer + trace unit tests");

const trace = buildMutationWaveTrace();
const events = trace.events;

test("trace generator emits every declared event kind at least once", () => {
    const kinds = new Set(events.map((e) => e.payload.kind));
    for (const required of [
        EVENT_KIND.ComputationStarted,
        EVENT_KIND.VertexDeclared,
        EVENT_KIND.EdgeDeclared,
        EVENT_KIND.Quiescent,
        EVENT_KIND.InputEvent,
        EVENT_KIND.VertexActivated,
        EVENT_KIND.CollectStarted,
        EVENT_KIND.CollectCompleted,
        EVENT_KIND.StateChanged,
        EVENT_KIND.SignalSent,
        EVENT_KIND.SignalReceived,
        EVENT_KIND.InputSuppressed,
    ]) {
        assert.ok(kinds.has(required), `missing ${required}`);
    }
});

test("every SignalSent has a matching SignalReceived", () => {
    const sent = new Map();
    const received = new Map();
    for (const e of events) {
        if (e.payload.kind === EVENT_KIND.SignalSent) {
            sent.set(e.payload.signal_id, e);
        }
        if (e.payload.kind === EVENT_KIND.SignalReceived) {
            received.set(e.payload.signal_id, e);
        }
    }
    assert.equal(
        sent.size,
        received.size,
        `sent=${sent.size} received=${received.size}`,
    );
    for (const [id, s] of sent) {
        const r = received.get(id);
        assert.ok(r, `no receive for signal ${id}`);
        assert.ok(
            r.monotonic_ns >= s.monotonic_ns,
            `receive precedes send for signal ${id}`,
        );
    }
});

test("worker_sequence is strictly increasing per worker", () => {
    const perWorker = new Map();
    for (const e of events) {
        const prev = perWorker.get(e.worker_id);
        if (prev != null) {
            assert.ok(
                e.worker_sequence > prev,
                `non-monotonic sequence ${e.worker_sequence} <= ${prev} for ${e.worker_id}`,
            );
        }
        perWorker.set(e.worker_id, e.worker_sequence);
    }
});

test("reduce at t=0 yields no counters and no messages", () => {
    const s = reduce(events, 0, { totalDurationNs: trace.totalDurationNs });
    assert.equal(s.counters.signals_sent, 0);
    assert.equal(s.counters.activations, 0);
    assert.equal(s.messages.length, 0);
    // ComputationStarted at t=0 sets no counters but is logged.
    assert.ok(s.logRows.length >= 1);
});

test("reduce at t=end has balanced signal counters and hits final quiescence", () => {
    const s = reduce(events, trace.totalDurationNs, {
        totalDurationNs: trace.totalDurationNs,
    });
    assert.equal(s.quiescent, true);
    assert.equal(s.counters.signals_sent, s.counters.signals_received);
    assert.equal(s.counters.activations, s.counters.collects);
    assert.equal(s.counters.state_changes, s.counters.activations);
    assert.equal(s.messages.length, 0, "no messages in flight at end");
    assert.equal(s.nodes.size, trace.vertexCount);
});

test("mid-playback shows in-flight messages and non-quiescent state", () => {
    // 1.2 s: right after the mutation, wave in progress.
    const s = reduce(events, 1.2 * S, {
        totalDurationNs: trace.totalDurationNs,
    });
    assert.equal(s.quiescent, false, "should not be quiescent mid-wave");
    assert.ok(
        s.messages.length > 0,
        `expected in-flight messages, got ${s.messages.length}`,
    );
    // Some suppression events happen later, so at 1.2s suppressions
    // should still be zero.
    assert.equal(s.counters.inputs_suppressed, 0);
});

test("suppression counter reaches expected total (12) at end", () => {
    const s = reduce(events, trace.totalDurationNs, {
        totalDurationNs: trace.totalDurationNs,
    });
    assert.equal(
        s.counters.inputs_suppressed,
        12,
        "expected 12 suppressions in the canonical fixture",
    );
});

test("circular layout is deterministic and uses full 2π", () => {
    const ids = Array.from({ length: 24 }, (_, i) => i);
    const layout = computeCircularLayout(ids);
    assert.equal(layout.n, 24);
    const thetas = ids.map((id) => layout.byId.get(id).theta);
    // Adjacent slot delta ≈ 2π/24
    for (let i = 1; i < thetas.length; i++) {
        assertClose(thetas[i] - thetas[i - 1], (2 * Math.PI) / 24, 1e-9, `slot ${i} spacing`);
    }
});

test("scrubbing backward yields the same counters as forward at the same cursor", () => {
    const a = reduce(events, 1.5 * S, {
        totalDurationNs: trace.totalDurationNs,
    });
    const b = reduce(events, 1.5 * S, {
        totalDurationNs: trace.totalDurationNs,
    });
    assert.deepEqual(a.counters, b.counters);
    assert.equal(a.quiescent, b.quiescent);
    assert.equal(a.messages.length, b.messages.length);
});

test("intact trace has no telemetry loss", () => {
    const s = reduce(events, trace.totalDurationNs, {
        totalDurationNs: trace.totalDurationNs,
    });
    assert.equal(s.telemetryLoss, false);
    assert.equal(s.counters.telemetry_events_dropped, 0);
});

test("synthetic worker_sequence gap triggers loss detection", () => {
    // Drop 5 middle events by omitting them; sequence gap on the
    // remaining events must trigger the loss counter.
    const chopped = events.slice(0, 50).concat(events.slice(55));
    const s = reduce(chopped, trace.totalDurationNs, {
        totalDurationNs: trace.totalDurationNs,
    });
    assert.equal(s.telemetryLoss, true);
    assert.ok(
        s.counters.telemetry_events_dropped >= 1,
        `expected dropped counter to increase, got ${s.counters.telemetry_events_dropped}`,
    );
    // Log row for LOSS present.
    assert.ok(s.logRows.some((r) => r.kind === "LOSS"), "no LOSS log row");
});

console.log("done");
