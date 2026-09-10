// Semantic events → visual state (spec §44).
//
// Given a trace's events sorted by (monotonic_ns, worker_sequence)
// and a playback cursor in nanoseconds, produce:
//
//   - node state (idle / activated / collecting / state-changed /
//     suppressed / sending — expressed via short-lived pulses)
//   - message animations (chord in flight)
//   - counters
//   - quiescent flag
//   - event log rows visible at this cursor
//
// The reducer is pure: same inputs → same visual state. The
// renderer is separately responsible for turning that state into
// pixels.

import { EVENT_KIND } from "./schema.mjs";

const PULSE_MS = 320;   // duration of every node-pulse effect
const CHORD_MS = 260;   // default transit time when no SignalReceived is present
const MS = 1_000_000;

/**
 * Build the visual snapshot at time `cursorNs` from `events`.
 * Assumes `events` is sorted ascending by (monotonic_ns,
 * worker_sequence).
 *
 * The reducer scans linearly to the cursor. That is fine at
 * Phase-1 event counts (~150). Later phases will maintain an
 * incremental index.
 */
export function reduce(events, cursorNs, meta) {
    const nodes = new Map(); // vertex_id → { lastPulseKind, lastPulseAt, state }
    const messages = []; // in-flight chord animations
    const suppressions = []; // recent per-vertex suppression markers
    const counters = {
        signals_sent: 0,
        signals_received: 0,
        inputs_suppressed: 0,
        outputs_suppressed: 0,
        activations: 0,
        collects: 0,
        state_changes: 0,
        telemetry_events_dropped: 0,
    };
    let quiescent = false;
    let quiescentSince = null;
    const receiveByEventId = new Map(); // helper: unmatched receives
    const sentSignals = new Map(); // signal_id → { source, dest, sentAt, arrivedAt? }
    const logRows = [];
    // Sequence-gap detection per worker (spec §12, §14.1). We
    // expect worker_sequence to be a monotonic run starting at 0
    // for each worker. Any gap counts as dropped telemetry.
    const lastSeqByWorker = new Map();
    let telemetryLoss = false;

    for (const evt of events) {
        if (evt.monotonic_ns > cursorNs) break;
        const t = evt.monotonic_ns;
        const p = evt.payload;

        // Sequence-gap check: prev seq for this worker should be
        // evt.worker_sequence - 1. A gap indicates dropped
        // telemetry from between two received envelopes.
        const prev = lastSeqByWorker.get(evt.worker_id);
        if (prev !== undefined && evt.worker_sequence > prev + 1) {
            const gap = evt.worker_sequence - prev - 1;
            counters.telemetry_events_dropped += gap;
            telemetryLoss = true;
            logRows.push({
                t,
                kind: "LOSS",
                who: evt.worker_id,
                detail: `gap seq ${prev + 1}..${evt.worker_sequence - 1} (${gap} events)`,
            });
        }
        lastSeqByWorker.set(evt.worker_id, evt.worker_sequence);

        switch (p.kind) {
            case EVENT_KIND.ComputationStarted: {
                logRows.push({ t, kind: "STARTED", who: "", detail: p.workload_name });
                break;
            }
            case EVENT_KIND.VertexDeclared: {
                if (!nodes.has(p.vertex_id)) {
                    nodes.set(p.vertex_id, {
                        vertex_id: p.vertex_id,
                        worker_id: p.worker_id,
                        state_summary: p.initial_state_summary,
                        lastPulseKind: null,
                        lastPulseAt: -1e18,
                        activation_count: 0,
                        collect_count: 0,
                        signals_sent: 0,
                        signals_received: 0,
                        inputs_suppressed: 0,
                    });
                }
                break;
            }
            case EVENT_KIND.EdgeDeclared: {
                // Not tracked as visual state (topology chord layer
                // is optional in Phase 1).
                break;
            }
            case EVENT_KIND.Quiescent: {
                quiescent = true;
                quiescentSince = t;
                logRows.push({ t, kind: "QUIESCENT", who: "", detail: "" });
                break;
            }
            case EVENT_KIND.ComputationResumed: {
                quiescent = false;
                quiescentSince = null;
                logRows.push({ t, kind: "RESUMED", who: "", detail: p.reason ?? "" });
                break;
            }
            case EVENT_KIND.InputEvent: {
                if (p.input_kind === "mutation") {
                    logRows.push({
                        t,
                        kind: "MUTATION",
                        who: `v${p.vertex_id}`,
                        detail: p.input_summary ?? "",
                    });
                    pulse(nodes, p.vertex_id, t, "mutation");
                    quiescent = false;
                }
                break;
            }
            case EVENT_KIND.InputSuppressed: {
                counters.inputs_suppressed++;
                const n = nodes.get(p.vertex_id);
                if (n) n.inputs_suppressed++;
                logRows.push({
                    t,
                    kind: "SUPPRESS",
                    who: `v${p.vertex_id}`,
                    detail:
                        p.delta !== undefined && p.threshold !== undefined
                            ? `Δ=${fmtSci(p.delta)} < ε=${fmtSci(p.threshold)}`
                            : (p.criterion ?? ""),
                });
                pulse(nodes, p.vertex_id, t, "suppressed");
                suppressions.push({ vertex_id: p.vertex_id, at: t });
                break;
            }
            case EVENT_KIND.VertexActivated: {
                counters.activations++;
                const n = nodes.get(p.vertex_id);
                if (n) n.activation_count++;
                logRows.push({
                    t,
                    kind: "ACTIVATE",
                    who: `v${p.vertex_id}`,
                    detail: `#${p.activation_id ?? "?"}`,
                });
                pulse(nodes, p.vertex_id, t, "activated");
                break;
            }
            case EVENT_KIND.CollectStarted: {
                counters.collects++;
                const n = nodes.get(p.vertex_id);
                if (n) n.collect_count++;
                pulse(nodes, p.vertex_id, t, "collect");
                logRows.push({
                    t,
                    kind: "COLLECT",
                    who: `v${p.vertex_id}`,
                    detail: `pending=${p.pending_input_count ?? "?"}`,
                });
                break;
            }
            case EVENT_KIND.CollectCompleted: {
                // No pulse (start pulse already covers the collect
                // animation); update state-changed counter here since
                // StateChanged may or may not be present.
                break;
            }
            case EVENT_KIND.StateChanged: {
                counters.state_changes++;
                const n = nodes.get(p.vertex_id);
                if (n) {
                    n.state_summary = p.new_state_summary;
                }
                logRows.push({
                    t,
                    kind: "STATE",
                    who: `v${p.vertex_id}`,
                    detail: `${p.old_state_summary} → ${p.new_state_summary}`,
                });
                pulse(nodes, p.vertex_id, t, "state-changed");
                break;
            }
            case EVENT_KIND.SignalSent: {
                counters.signals_sent++;
                const n = nodes.get(p.source_vertex);
                if (n) n.signals_sent++;
                sentSignals.set(p.signal_id, {
                    signal_id: p.signal_id,
                    source: p.source_vertex,
                    dest: p.destination_vertex,
                    source_worker: p.source_worker,
                    destination_worker: p.destination_worker,
                    sentAt: t,
                    arrivedAt: null,
                });
                logRows.push({
                    t,
                    kind: "SEND",
                    who: `v${p.source_vertex} → v${p.destination_vertex}`,
                    detail: p.payload_summary ?? "",
                });
                pulse(nodes, p.source_vertex, t, "sending");
                break;
            }
            case EVENT_KIND.SignalReceived: {
                counters.signals_received++;
                const n = nodes.get(p.destination_vertex);
                if (n) n.signals_received++;
                const s = sentSignals.get(p.signal_id);
                if (s) s.arrivedAt = t;
                logRows.push({
                    t,
                    kind: "RECV",
                    who: `v${p.destination_vertex}`,
                    detail: `sig#${p.signal_id ?? "?"}`,
                });
                pulse(nodes, p.destination_vertex, t, "receiving");
                break;
            }
            default:
                break;
        }
    }

    // Compute in-flight messages at cursor: signals whose sentAt ≤
    // cursor and either haven't been received yet or received time
    // > cursor (we already stopped at cursor, so unarrived signals
    // are still in flight up to sentAt + CHORD_MS at most).
    for (const s of sentSignals.values()) {
        const arriveAt = s.arrivedAt ?? s.sentAt + CHORD_MS * MS;
        if (arriveAt > cursorNs && s.sentAt <= cursorNs) {
            messages.push({
                signal_id: s.signal_id,
                source: s.source,
                dest: s.dest,
                sentAt: s.sentAt,
                arriveAt,
                cross_worker: s.source_worker !== s.destination_worker,
            });
        }
    }

    return {
        cursorNs,
        nodes,
        messages,
        suppressions,
        counters,
        quiescent,
        quiescentSince,
        telemetryLoss,
        totalDurationNs: meta?.totalDurationNs ?? 0,
        logRows,
    };
}

function pulse(nodes, vertex_id, at, kind) {
    const n = nodes.get(vertex_id);
    if (!n) return;
    // Higher-severity pulses (state-changed, activated) override
    // lower-severity ones within the pulse window; otherwise the
    // most recent pulse wins.
    const priority = {
        "state-changed": 5,
        activated: 4,
        collect: 3,
        sending: 2,
        receiving: 1,
        mutation: 6,
        suppressed: 4,
    };
    if (n.lastPulseKind == null || at - n.lastPulseAt > PULSE_MS * MS) {
        n.lastPulseKind = kind;
        n.lastPulseAt = at;
        return;
    }
    if ((priority[kind] ?? 0) >= (priority[n.lastPulseKind] ?? 0)) {
        n.lastPulseKind = kind;
        n.lastPulseAt = at;
    }
}

function fmtSci(v) {
    if (typeof v !== "number" || !Number.isFinite(v)) return String(v);
    if (v === 0) return "0";
    const abs = Math.abs(v);
    if (abs >= 0.01 && abs < 1000) return v.toFixed(4);
    return v.toExponential(2);
}

export const CONSTS = { PULSE_MS, CHORD_MS };
