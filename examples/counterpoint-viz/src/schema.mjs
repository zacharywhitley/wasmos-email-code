// CounterPoint telemetry event schema — Phase 1 shape.
//
// Spec §6-8. Every event carries a common envelope; the `payload`
// field discriminates on `kind`. Names are the stable identity of
// each event class; visualization decides the rendering, not the
// runtime.
//
// The runtime that produces these events does NOT know about
// visualization concepts (spec §4.2, §52). This module is the
// shared vocabulary between producers and consumers.

export const SCHEMA_VERSION = 1;

export const EVENT_KIND = Object.freeze({
    ComputationStarted: "computation_started",
    ComputationCompleted: "computation_completed",
    ComputationResumed: "computation_resumed",
    VertexDeclared: "vertex_declared",
    EdgeDeclared: "edge_declared",
    InputEvent: "input_event",
    InputMerged: "input_merged",
    InputMaterial: "input_material",
    InputSuppressed: "input_suppressed",
    VertexActivated: "vertex_activated",
    CollectStarted: "collect_started",
    CollectCompleted: "collect_completed",
    StateChanged: "state_changed",
    OutputMaterial: "output_material",
    OutputSuppressed: "output_suppressed",
    SignalSent: "signal_sent",
    SignalReceived: "signal_received",
    Quiescent: "quiescent",
    TelemetryLoss: "telemetry_loss",
});

/**
 * Priority classes (spec §13). Lower = never intentionally drop.
 */
export const PRIORITY = Object.freeze({
    [EVENT_KIND.ComputationStarted]: 0,
    [EVENT_KIND.ComputationCompleted]: 0,
    [EVENT_KIND.ComputationResumed]: 0,
    [EVENT_KIND.Quiescent]: 0,
    [EVENT_KIND.TelemetryLoss]: 0,
    [EVENT_KIND.StateChanged]: 1,
    [EVENT_KIND.InputSuppressed]: 1,
    [EVENT_KIND.OutputSuppressed]: 1,
    [EVENT_KIND.VertexActivated]: 2,
    [EVENT_KIND.CollectCompleted]: 2,
    [EVENT_KIND.VertexDeclared]: 2,
    [EVENT_KIND.EdgeDeclared]: 2,
    [EVENT_KIND.InputEvent]: 3,
    [EVENT_KIND.InputMerged]: 3,
    [EVENT_KIND.InputMaterial]: 3,
    [EVENT_KIND.OutputMaterial]: 3,
    [EVENT_KIND.SignalSent]: 3,
    [EVENT_KIND.SignalReceived]: 3,
    [EVENT_KIND.CollectStarted]: 3,
});

/**
 * Envelope factory — matches spec §8. Every event a runtime emits
 * goes through here so the shape is uniform.
 *
 * @param {object} args
 * @param {string} args.computationId
 * @param {string} args.workerId
 * @param {number} args.workerSequence   monotonic per worker
 * @param {number} args.monotonicNs      time-since-start on the worker
 * @param {string} args.kind             one of EVENT_KIND
 * @param {object} args.payload
 * @param {?number} [args.logicalEpoch]
 * @param {?string} [args.wallTime]
 */
export function makeEvent({
    computationId,
    workerId,
    workerSequence,
    monotonicNs,
    kind,
    payload,
    logicalEpoch = null,
    wallTime = null,
}) {
    return {
        schema_version: SCHEMA_VERSION,
        computation_id: computationId,
        worker_id: workerId,
        worker_sequence: workerSequence,
        monotonic_ns: monotonicNs,
        wall_time: wallTime,
        logical_epoch: logicalEpoch,
        payload: { kind, ...payload },
    };
}
