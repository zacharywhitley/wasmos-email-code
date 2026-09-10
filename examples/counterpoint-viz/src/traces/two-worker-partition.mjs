// Two-worker partition fixture (spec §27, §28).
//
// 24 vertices split across two workers, w0 and w1. Cross-worker
// chords appear in a distinctive colour; the outer arc labels each
// worker's half of the ring. Same mutation-wave shape as the
// single-worker fixture so the visual grammar transfers.
//
// Partition:
//   w0 owns v0-v11
//   w1 owns v12-v23
//
// Chord edges cross the partition (v0 → v8 is intra-w0; v0 → v16
// is added as a cross-worker chord). The mutation at v0 propagates
// through both workers, letting the cross-worker chord colour be
// exercised.

import { EVENT_KIND, makeEvent } from "../schema.mjs";

const RUN_ID = "demo-two-worker";
const N = 24;
const MS = 1_000_000;

function workerOf(v) {
    return v < 12 ? "w0" : "w1";
}

export function buildTwoWorkerTrace() {
    const events = [];
    const seqByWorker = { w0: 0, w1: 0 };
    const emit = (workerId, monotonicNs, kind, payload) => {
        events.push(
            makeEvent({
                computationId: RUN_ID,
                workerId,
                workerSequence: seqByWorker[workerId]++,
                monotonicNs,
                kind,
                payload,
            }),
        );
    };

    // Emit ComputationStarted from w0 (any single worker suffices;
    // the browser doesn't require all workers to signal
    // ComputationStarted — one is enough for the badge).
    emit("w0", 0, EVENT_KIND.ComputationStarted, {
        workload_name: "demo:two-worker-partition",
        vertex_count: N,
        edge_count: N * 3,
        worker_count: 2,
        started_at: 0,
        metadata: { algorithm: "demo:mutation-wave", partition: "w0=0..11, w1=12..23" },
    });

    for (let i = 0; i < N; i++) {
        const w = workerOf(i);
        emit(w, 1 + i, EVENT_KIND.VertexDeclared, {
            vertex_id: i,
            worker_id: w,
            initial_state_summary: "0.500",
            attributes: {},
        });
    }

    let edgeSeq = 0;
    for (let i = 0; i < N; i++) {
        const right = (i + 1) % N;
        const left = (i + N - 1) % N;
        const chord = (i + 8) % N;
        for (const dst of [right, left, chord]) {
            emit(workerOf(i), 50 + edgeSeq, EVENT_KIND.EdgeDeclared, {
                source_vertex: i,
                destination_vertex: dst,
                edge_id: edgeSeq++,
                attributes: {},
            });
        }
    }

    // Initial quiescence.
    emit("w0", 400 * MS, EVENT_KIND.Quiescent, {
        epoch: 0,
        logical_time: 0,
        metrics_snapshot: {},
    });
    emit("w1", 400 * MS, EVENT_KIND.Quiescent, {
        epoch: 0,
        logical_time: 0,
        metrics_snapshot: {},
    });

    let t = 1_000 * MS;
    let signalCounter = 0;
    const nextSignal = () => ++signalCounter;
    let activationCounter = 0;
    let collectCounter = 0;
    let eventCounter = 0;

    function activateVertex({ vertex, oldState, newState, signalTargets, startAt }) {
        const w = workerOf(vertex);
        let cursor = startAt;
        const eid = ++eventCounter;
        emit(w, cursor, EVENT_KIND.InputEvent, {
            event_id: eid,
            vertex_id: vertex,
            input_kind: "signal",
            source_vertex: null,
            source_worker: null,
            input_summary: `arrived @ v${vertex}`,
            logical_time: cursor,
        });
        cursor += 4 * MS;
        emit(w, cursor, EVENT_KIND.InputMaterial, {
            event_id: eid,
            vertex_id: vertex,
            material: true,
        });
        cursor += 4 * MS;
        const aid = ++activationCounter;
        emit(w, cursor, EVENT_KIND.VertexActivated, {
            vertex_id: vertex,
            activation_id: aid,
            cause_event_id: eid,
        });
        cursor += 6 * MS;
        const cid = ++collectCounter;
        emit(w, cursor, EVENT_KIND.CollectStarted, {
            vertex_id: vertex,
            activation_id: aid,
            collect_id: cid,
            pending_input_count: 1,
        });
        cursor += 10 * MS;
        emit(w, cursor, EVENT_KIND.StateChanged, {
            vertex_id: vertex,
            collect_id: cid,
            old_state_summary: oldState.toFixed(3),
            new_state_summary: newState.toFixed(3),
            delta: newState - oldState,
        });
        cursor += 2 * MS;
        emit(w, cursor, EVENT_KIND.CollectCompleted, {
            vertex_id: vertex,
            collect_id: cid,
            duration_ns: 16 * MS,
            state_changed: true,
        });
        cursor += 2 * MS;
        emit(w, cursor, EVENT_KIND.OutputMaterial, {
            vertex_id: vertex,
            collect_id: cid,
            material: true,
        });
        cursor += 4 * MS;

        const outSignals = [];
        for (const dst of signalTargets) {
            const dstWorker = workerOf(dst);
            const sid = nextSignal();
            emit(w, cursor, EVENT_KIND.SignalSent, {
                signal_id: sid,
                source_vertex: vertex,
                destination_vertex: dst,
                source_worker: w,
                destination_worker: dstWorker,
                payload_summary: newState.toFixed(3),
                logical_time: cursor,
            });
            outSignals.push({ sid, dst, dstWorker, sentAt: cursor });
            cursor += 8 * MS;
        }
        return { cursor, outSignals };
    }

    function delivery(sid, dst, dstWorker, arriveAt) {
        emit(dstWorker, arriveAt, EVENT_KIND.SignalReceived, {
            signal_id: sid,
            destination_vertex: dst,
            destination_worker: dstWorker,
            receive_time: arriveAt,
        });
    }

    function suppressAt({ vertex, sourceVertex, delta, at }) {
        const w = workerOf(vertex);
        const wSrc = workerOf(sourceVertex);
        const sid = nextSignal();
        const sendAt = Math.max(0, at - 80 * MS);
        emit(wSrc, sendAt, EVENT_KIND.SignalSent, {
            signal_id: sid,
            source_vertex: sourceVertex,
            destination_vertex: vertex,
            source_worker: wSrc,
            destination_worker: w,
            payload_summary: "sub-tol",
            logical_time: sendAt,
        });
        emit(w, at, EVENT_KIND.SignalReceived, {
            signal_id: sid,
            destination_vertex: vertex,
            destination_worker: w,
            receive_time: at,
        });
        const eid = ++eventCounter;
        emit(w, at + 2 * MS, EVENT_KIND.InputEvent, {
            event_id: eid,
            vertex_id: vertex,
            input_kind: "signal",
            source_vertex: sourceVertex,
            source_worker: wSrc,
            input_summary: `sub-tolerance from v${sourceVertex}`,
            logical_time: at,
        });
        emit(w, at + 4 * MS, EVENT_KIND.InputSuppressed, {
            event_id: eid,
            vertex_id: vertex,
            material: false,
            criterion: "|Δpayload| ≤ tolerance",
            delta,
            threshold: 0.001,
        });
    }

    // Cross-partition topology: v0's chord signal targets v16 (in
    // w1), turning v0 → v8 → v16 into an intra-w0 → cross-worker
    // chain. Mutation at v0.
    const mut = ++eventCounter;
    emit("w0", t, EVENT_KIND.ComputationResumed, {
        computation_id: RUN_ID,
        reason: "mutation",
    });
    emit("w0", t + 2 * MS, EVENT_KIND.InputEvent, {
        event_id: mut,
        vertex_id: 0,
        input_kind: "mutation",
        source_vertex: null,
        source_worker: null,
        input_summary: "extern set 0.500 → 0.900",
        logical_time: t,
    });
    emit("w0", t + 4 * MS, EVENT_KIND.InputMaterial, {
        event_id: mut,
        vertex_id: 0,
        material: true,
    });

    const s0 = activateVertex({
        vertex: 0,
        oldState: 0.5,
        newState: 0.9,
        signalTargets: [1, 23, 16], // ring right, ring left (cross-worker!), and cross-worker chord
        startAt: t + 6 * MS,
    });
    const transit = 80 * MS;
    for (const s of s0.outSignals) delivery(s.sid, s.dst, s.dstWorker, s.sentAt + transit);

    const waveStart = s0.outSignals[0].sentAt + transit + 4 * MS;
    const s1a = activateVertex({
        vertex: 1,
        oldState: 0.5,
        newState: 0.66,
        signalTargets: [2, 0, 9],
        startAt: waveStart,
    });
    const s1b = activateVertex({
        vertex: 23,
        oldState: 0.5,
        newState: 0.66,
        signalTargets: [22, 0, 7], // v23→v7 crosses w1→w0
        startAt: waveStart + 20 * MS,
    });
    const s1c = activateVertex({
        vertex: 16,
        oldState: 0.5,
        newState: 0.62,
        signalTargets: [17, 15, 0], // v16→v0 crosses w1→w0
        startAt: waveStart + 40 * MS,
    });

    for (const s of [...s1a.outSignals, ...s1b.outSignals, ...s1c.outSignals]) {
        delivery(s.sid, s.dst, s.dstWorker, s.sentAt + transit);
    }

    const tail = waveStart + 200 * MS;
    // Return signals suppressed at v0.
    suppressAt({ vertex: 0, sourceVertex: 1, delta: 0.0004, at: tail });
    suppressAt({ vertex: 0, sourceVertex: 23, delta: 0.0003, at: tail + 10 * MS });
    suppressAt({ vertex: 0, sourceVertex: 16, delta: 0.0004, at: tail + 20 * MS });

    // Some 3rd wave.
    const s2a = activateVertex({
        vertex: 2,
        oldState: 0.5,
        newState: 0.55,
        signalTargets: [3],
        startAt: tail + 40 * MS,
    });
    const s2b = activateVertex({
        vertex: 22,
        oldState: 0.5,
        newState: 0.55,
        signalTargets: [21],
        startAt: tail + 60 * MS,
    });
    const s2c = activateVertex({
        vertex: 17,
        oldState: 0.5,
        newState: 0.55,
        signalTargets: [18],
        startAt: tail + 80 * MS,
    });
    for (const s of [...s2a.outSignals, ...s2b.outSignals, ...s2c.outSignals]) {
        delivery(s.sid, s.dst, s.dstWorker, s.sentAt + transit);
    }

    // Final tail suppressions.
    const suppTail = tail + 220 * MS;
    for (let i = 0; i < 6; i++) {
        suppressAt({
            vertex: [3, 21, 18, 10, 8, 14][i],
            sourceVertex: [2, 22, 17, 9, 0, 15][i],
            delta: 0.0002,
            at: suppTail + i * 25 * MS,
        });
    }

    const qtime = suppTail + 6 * 25 * MS + 100 * MS;
    emit("w0", qtime, EVENT_KIND.Quiescent, {
        epoch: 1,
        logical_time: qtime,
        metrics_snapshot: {},
    });
    emit("w1", qtime, EVENT_KIND.Quiescent, {
        epoch: 1,
        logical_time: qtime,
        metrics_snapshot: {},
    });

    return {
        events,
        totalDurationNs: qtime + 200 * MS,
        computationId: RUN_ID,
        vertexCount: N,
        workerCount: 2,
    };
}
