// Canonical "mutation-wave" fixture.
//
// The scenario the visualizer is designed to make immediately
// intuitive (spec §53):
//
//     computation is quiescent
//       → one state mutation occurs
//       → a localized region wakes up
//       → messages propagate
//       → some inputs are suppressed
//       → necessary vertices collect
//       → state stabilizes
//       → the graph becomes quiet again
//
// The trace is generated programmatically so it is stable across
// runs, small (~150 events), and hand-inspectable. Timing is in
// nanoseconds; visual pacing at 1× is roughly 4-5 seconds total.

import { EVENT_KIND, makeEvent } from "../schema.mjs";

const RUN_ID = "demo-mutation-wave";
const WORKER_ID = "w0";
const N_VERTICES = 24;

// One second in nanoseconds — trace-time base.
const S = 1_000_000_000;
const MS = 1_000_000;

export function buildMutationWaveTrace() {
    const events = [];
    let seq = 0;
    const emit = (monotonicNs, kind, payload) => {
        events.push(
            makeEvent({
                computationId: RUN_ID,
                workerId: WORKER_ID,
                workerSequence: seq++,
                monotonicNs,
                kind,
                payload,
            }),
        );
    };

    // ------------------------------------------------------------------
    // Topology: 24 vertices on a ring. Each vertex has two ring-adjacent
    // neighbours (v±1 mod N) plus one chord partner (v+8) for
    // more-interesting propagation.
    // ------------------------------------------------------------------
    emit(0, EVENT_KIND.ComputationStarted, {
        workload_name: "demo:mutation-wave",
        vertex_count: N_VERTICES,
        edge_count: N_VERTICES * 3, // 2 ring + 1 chord per source
        worker_count: 1,
        started_at: 0,
        metadata: {
            algorithm: "demo:mutation-wave",
            property_class: "Contractive",
            note: "Phase-1 trace fixture — no live runtime",
        },
    });

    // VertexDeclared in ring order → circular layout uses this order.
    for (let i = 0; i < N_VERTICES; i++) {
        emit(1 + i, EVENT_KIND.VertexDeclared, {
            vertex_id: i,
            worker_id: WORKER_ID,
            initial_state_summary: "0.500",
            attributes: {},
        });
    }
    // Directed edges (source, dest). Ring: i → i+1 and i → i-1 (mod N).
    // Chord: i → i+8 mod N (this makes distinct-length chords visible).
    let edgeSeq = 0;
    for (let i = 0; i < N_VERTICES; i++) {
        const right = (i + 1) % N_VERTICES;
        const left = (i + N_VERTICES - 1) % N_VERTICES;
        const chord = (i + 8) % N_VERTICES;
        for (const dst of [right, left, chord]) {
            emit(50 + edgeSeq, EVENT_KIND.EdgeDeclared, {
                source_vertex: i,
                destination_vertex: dst,
                edge_id: edgeSeq++,
                attributes: {},
            });
        }
    }

    // Initial quiescence at t = 400 ms.
    emit(400 * MS, EVENT_KIND.Quiescent, {
        epoch: 0,
        logical_time: 0,
        metrics_snapshot: { signals: 0, collects: 0, state_changes: 0 },
    });

    // ------------------------------------------------------------------
    // Mutation phase.
    //
    // At t = 1.0 s a single external mutation lands at v0. The wave
    // propagates outward via three edges (v0→v1, v0→v23, v0→v8) plus
    // subsequent secondary and tertiary hops. Some late signals arrive
    // with sub-tolerance delta and are suppressed.
    // ------------------------------------------------------------------
    let t = 1_000 * MS;
    let eventCounter = 0;
    const nextEventId = () => ++eventCounter;
    let signalCounter = 0;
    const nextSignalId = () => ++signalCounter;
    let activationCounter = 0;
    const nextActivationId = () => ++activationCounter;
    let collectCounter = 0;
    const nextCollectId = () => ++collectCounter;

    // Helper: emit a full "vertex activated by input event" sequence
    // that either results in a state change + fan-out signals, or in
    // an inbound-suppressed no-op.
    function activateVertex({
        vertex,
        cause_event_id,
        oldState,
        newState,
        signalTargets,
        signalGapMs = 40,
        startAt,
    }) {
        let cursor = startAt;
        const eid = nextEventId();
        emit(cursor, EVENT_KIND.InputEvent, {
            event_id: eid,
            vertex_id: vertex,
            input_kind: "signal",
            source_vertex: null,
            source_worker: null,
            input_summary: `arrived @ v${vertex}`,
            logical_time: cursor,
        });
        cursor += 4 * MS;
        emit(cursor, EVENT_KIND.InputMaterial, {
            event_id: eid,
            vertex_id: vertex,
            material: true,
            reason: `|delta| > tol`,
        });
        cursor += 4 * MS;
        const activation_id = nextActivationId();
        emit(cursor, EVENT_KIND.VertexActivated, {
            vertex_id: vertex,
            activation_id,
            cause_event_id: eid,
        });
        cursor += 6 * MS;
        const collect_id = nextCollectId();
        emit(cursor, EVENT_KIND.CollectStarted, {
            vertex_id: vertex,
            activation_id,
            collect_id,
            pending_input_count: 1,
        });
        cursor += 10 * MS;
        emit(cursor, EVENT_KIND.StateChanged, {
            vertex_id: vertex,
            collect_id,
            old_state_summary: oldState.toFixed(3),
            new_state_summary: newState.toFixed(3),
            delta: newState - oldState,
        });
        cursor += 2 * MS;
        emit(cursor, EVENT_KIND.CollectCompleted, {
            vertex_id: vertex,
            collect_id,
            duration_ns: 16 * MS,
            state_changed: true,
        });
        cursor += 2 * MS;
        emit(cursor, EVENT_KIND.OutputMaterial, {
            vertex_id: vertex,
            collect_id,
            material: true,
        });
        cursor += 4 * MS;

        // Fan out one signal per target.
        const outSignals = [];
        for (const target of signalTargets) {
            const signal_id = nextSignalId();
            emit(cursor, EVENT_KIND.SignalSent, {
                signal_id,
                source_vertex: vertex,
                destination_vertex: target,
                source_worker: WORKER_ID,
                destination_worker: WORKER_ID,
                payload_summary: newState.toFixed(3),
                logical_time: cursor,
            });
            outSignals.push({ signal_id, target, sentAt: cursor });
            cursor += signalGapMs * MS * 0.25;
        }
        return { cursorAfterEmit: cursor, outSignals, newState };
    }

    function suppressAt({ vertex, sourceVertex, delta, at }) {
        // Full sequence for a suppression: the source has to have
        // signalled something the recipient will then reject.
        // Emit SignalSent → SignalReceived so the chord animates,
        // then InputEvent → InputSuppressed so the recipient shows
        // the rejection tick. Counters therefore stay balanced.
        const signal_id = nextSignalId();
        const sendAt = Math.max(0, at - 80 * MS);
        emit(sendAt, EVENT_KIND.SignalSent, {
            signal_id,
            source_vertex: sourceVertex,
            destination_vertex: vertex,
            source_worker: WORKER_ID,
            destination_worker: WORKER_ID,
            payload_summary: "sub-tol",
            logical_time: sendAt,
        });
        emit(at, EVENT_KIND.SignalReceived, {
            signal_id,
            destination_vertex: vertex,
            destination_worker: WORKER_ID,
            receive_time: at,
        });
        const eid = nextEventId();
        emit(at + 2 * MS, EVENT_KIND.InputEvent, {
            event_id: eid,
            vertex_id: vertex,
            input_kind: "signal",
            source_vertex: sourceVertex,
            source_worker: WORKER_ID,
            input_summary: `sub-tolerance from v${sourceVertex}`,
            logical_time: at,
        });
        emit(at + 4 * MS, EVENT_KIND.InputSuppressed, {
            event_id: eid,
            vertex_id: vertex,
            material: false,
            criterion: "|Δpayload| ≤ tolerance",
            delta,
            threshold: 0.001,
        });
    }

    // Signal delivery: emit SignalReceived at destination `arriveAt`.
    function delivery(signalId, dst, arriveAt) {
        emit(arriveAt, EVENT_KIND.SignalReceived, {
            signal_id: signalId,
            destination_vertex: dst,
            destination_worker: WORKER_ID,
            receive_time: arriveAt,
        });
    }

    // ---- Wave step 1: mutation at v0. ----
    const mutationEventId = nextEventId();
    emit(t, EVENT_KIND.ComputationResumed, {
        computation_id: RUN_ID,
        reason: "mutation",
    });
    emit(t + 2 * MS, EVENT_KIND.InputEvent, {
        event_id: mutationEventId,
        vertex_id: 0,
        input_kind: "mutation",
        source_vertex: null,
        source_worker: null,
        input_summary: "extern set 0.500 → 0.900",
        logical_time: t,
    });
    emit(t + 4 * MS, EVENT_KIND.InputMaterial, {
        event_id: mutationEventId,
        vertex_id: 0,
        material: true,
        reason: "external mutation",
    });

    // v0 activates and fans to v1, v23, v8.
    const step0 = activateVertex({
        vertex: 0,
        cause_event_id: mutationEventId,
        oldState: 0.5,
        newState: 0.9,
        signalTargets: [1, 23, 8],
        startAt: t + 6 * MS,
    });
    t = step0.cursorAfterEmit + 40 * MS;

    // Deliver v0's three signals with transport latency, then have
    // each receiver activate.
    const transitMs = 80;
    for (const s of step0.outSignals) {
        delivery(s.signal_id, s.target, s.sentAt + transitMs * MS);
    }

    // ---- Wave step 2: v1, v23, v8 all activate off v0's fan-out.
    const secondWaveStart = step0.outSignals[0].sentAt + transitMs * MS + 4 * MS;
    const step1a = activateVertex({
        vertex: 1,
        oldState: 0.5,
        newState: 0.66,
        signalTargets: [2, 0, 9], // ring right, ring left (back to v0), chord
        startAt: secondWaveStart,
    });
    const step1b = activateVertex({
        vertex: 23,
        oldState: 0.5,
        newState: 0.66,
        signalTargets: [22, 0, 7],
        startAt: secondWaveStart + 20 * MS,
    });
    const step1c = activateVertex({
        vertex: 8,
        oldState: 0.5,
        newState: 0.62,
        signalTargets: [9, 7, 16],
        startAt: secondWaveStart + 40 * MS,
    });
    t = Math.max(
        step1a.cursorAfterEmit,
        step1b.cursorAfterEmit,
        step1c.cursorAfterEmit,
    );

    // Deliver 2nd-wave signals.
    for (const s of [...step1a.outSignals, ...step1b.outSignals, ...step1c.outSignals]) {
        delivery(s.signal_id, s.target, s.sentAt + transitMs * MS);
    }

    // ---- Wave step 3: some 2nd-wave signals cause activations,
    // others land back on already-updated vertices and get suppressed
    // by the inbound-materiality gate. This is the visualisation's
    // key debugging affordance.
    const thirdWaveStart = t + 40 * MS;

    // v0 receives return signals from v1 and v23 — its own belief
    // has already moved to 0.9; incoming 0.66 IS material and would
    // pull v0 back slightly, but for demo purposes we treat those
    // returns as sub-tolerance and suppress them, so the wave dies
    // naturally.
    suppressAt({ vertex: 0, sourceVertex: 1, delta: 0.0004, at: thirdWaveStart });
    suppressAt({
        vertex: 0,
        sourceVertex: 23,
        delta: 0.0003,
        at: thirdWaveStart + 8 * MS,
    });

    // v9 was signaled by both v1 (chord) and v8 (ring). One arrives
    // first and drives an activation; the second is suppressed.
    const v9First = activateVertex({
        vertex: 9,
        oldState: 0.5,
        newState: 0.58,
        signalTargets: [10, 17],
        startAt: thirdWaveStart + 4 * MS,
    });
    suppressAt({
        vertex: 9,
        sourceVertex: 8,
        delta: 0.0006,
        at: thirdWaveStart + 30 * MS,
    });

    // v7 similarly — signaled by both v23 (chord) and v8 (ring).
    const v7First = activateVertex({
        vertex: 7,
        oldState: 0.5,
        newState: 0.57,
        signalTargets: [6, 15],
        startAt: thirdWaveStart + 40 * MS,
    });
    suppressAt({
        vertex: 7,
        sourceVertex: 8,
        delta: 0.0005,
        at: thirdWaveStart + 70 * MS,
    });

    // v2 activates off v1's ring signal.
    const v2 = activateVertex({
        vertex: 2,
        oldState: 0.5,
        newState: 0.55,
        signalTargets: [3],
        startAt: thirdWaveStart + 20 * MS,
    });
    // v22 activates off v23's ring signal.
    const v22 = activateVertex({
        vertex: 22,
        oldState: 0.5,
        newState: 0.55,
        signalTargets: [21],
        startAt: thirdWaveStart + 25 * MS,
    });
    // v16 activates off v8's chord signal.
    const v16 = activateVertex({
        vertex: 16,
        oldState: 0.5,
        newState: 0.55,
        signalTargets: [17, 15],
        startAt: thirdWaveStart + 55 * MS,
    });

    for (const s of [
        ...v9First.outSignals,
        ...v7First.outSignals,
        ...v2.outSignals,
        ...v22.outSignals,
        ...v16.outSignals,
    ]) {
        delivery(s.signal_id, s.target, s.sentAt + transitMs * MS);
    }

    t = Math.max(
        v9First.cursorAfterEmit,
        v7First.cursorAfterEmit,
        v2.cursorAfterEmit,
        v22.cursorAfterEmit,
        v16.cursorAfterEmit,
    );

    // ---- Wave step 4: tail — everything else suppresses.
    const tailStart = t + 80 * MS;
    const tailSuppressions = [
        { vertex: 10, source: 9, delta: 0.0002 },
        { vertex: 17, source: 9, delta: 0.0002 },
        { vertex: 6, source: 7, delta: 0.0002 },
        { vertex: 15, source: 7, delta: 0.0001 },
        { vertex: 3, source: 2, delta: 0.0002 },
        { vertex: 21, source: 22, delta: 0.0002 },
        { vertex: 15, source: 16, delta: 0.0001 },
        { vertex: 17, source: 16, delta: 0.0001 },
    ];
    for (let i = 0; i < tailSuppressions.length; i++) {
        const s = tailSuppressions[i];
        suppressAt({
            vertex: s.vertex,
            sourceVertex: s.source,
            delta: s.delta,
            at: tailStart + i * 25 * MS,
        });
    }

    // Final quiescence.
    const quiescentTime =
        tailStart + tailSuppressions.length * 25 * MS + 100 * MS;
    emit(quiescentTime, EVENT_KIND.Quiescent, {
        epoch: 1,
        logical_time: quiescentTime,
        metrics_snapshot: {
            note: "post-mutation fixed point",
        },
    });

    // Total trace length: emit the terminal wall-time marker so the
    // playback controller knows the end.
    return {
        events,
        totalDurationNs: quiescentTime + 200 * MS,
        computationId: RUN_ID,
        vertexCount: N_VERTICES,
    };
}
