// Lightweight span-tracking surface for model-lifecycle stages
// (docs/model-lifecycle-plan-2026-10-03.md Phase 0).  Each span is a
// (name, start, end, attrs) tuple; runs are a flat list of spans.
//
// Named stages the plan calls out:
//   acquire.remote           — HF fetch via xet-model-fetch
//   acquire.cache-hit        — xet cache hit on load
//   materialize.parse        — model-format parse (ORT loads from bytes)
//   materialize.session-build — ort.InferenceSession.create(…)
//   prepare.device           — EP selection / WebGPU buffer upload
//   infer.first              — first inference against the warmed session
//   infer.steady             — subsequent inferences
//
// Backends can emit additional spans with any name; the UI dev readout
// renders them in order under the capability they came from.
//
// A `run` is scoped to a `cognition.load(ref)` call plus its first
// inference.  Subsequent inferences are tagged `infer.steady` and
// grouped onto the same ref.

const MAX_RUNS = 32;
const _runs = [];
const _subscribers = new Set();

function _now() {
    return (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
}

function _notify() {
    for (const sub of _subscribers) {
        try { sub(_runs); } catch { /* best-effort */ }
    }
}

export function startRun({ ref = null, capability = null } = {}) {
    const run = {
        id: _runs.length === 0 ? 1 : _runs[_runs.length - 1].id + 1,
        ref,
        capability,
        startedAt: _now(),
        endedAt: null,
        spans: [],
    };
    _runs.push(run);
    while (_runs.length > MAX_RUNS) _runs.shift();
    _notify();
    return run;
}

export function endRun(run) {
    if (!run || run.endedAt != null) return;
    run.endedAt = _now();
    _notify();
}

export function span(run, name, attrs = {}) {
    if (!run) {
        return {
            end: () => {}, finish: () => {}, cancel: () => {}, name,
        };
    }
    const start = _now();
    const entry = { name, start, end: null, duration: null, attrs: { ...attrs } };
    run.spans.push(entry);
    _notify();
    return {
        name,
        end: (moreAttrs = {}) => {
            if (entry.end != null) return entry;
            entry.end = _now();
            entry.duration = entry.end - entry.start;
            Object.assign(entry.attrs, moreAttrs);
            _notify();
            return entry;
        },
        finish: (moreAttrs = {}) => entry.end != null ? entry : (
            entry.end = _now(),
            entry.duration = entry.end - entry.start,
            Object.assign(entry.attrs, moreAttrs),
            _notify(),
            entry
        ),
        cancel: () => {
            const i = run.spans.indexOf(entry);
            if (i >= 0) run.spans.splice(i, 1);
            _notify();
        },
    };
}

export async function withSpan(run, name, fn, attrs = {}) {
    const s = span(run, name, attrs);
    try {
        const r = await fn();
        s.end();
        return r;
    } catch (e) {
        s.end({ error: String(e?.message ?? e) });
        throw e;
    }
}

export function lastRun() {
    return _runs[_runs.length - 1] ?? null;
}

export function allRuns() {
    return _runs.slice();
}

export function clearRuns() {
    _runs.length = 0;
    _notify();
}

export function subscribe(fn) {
    _subscribers.add(fn);
    try { fn(_runs); } catch { /* best-effort */ }
    return () => _subscribers.delete(fn);
}

// Format a run as compact text — one line per span, "name  12.3 ms".
//
// Two totals land at the bottom:
//   load-total  — sum of acquire / materialize / prepare spans (model
//                 lifecycle up to and including device-residence).
//   wall-total  — min start → max end across every span, i.e. the
//                 full wall-clock the user felt from load() call to
//                 the latest infer this run emitted.
export function formatRun(run) {
    if (!run) return '(no run)';
    const header = `run #${run.id} ref=${run.ref ?? '?'} cap=${run.capability ?? '?'}`;
    const lines = run.spans.map((s) => {
        const dur = s.duration == null ? '…' : `${s.duration.toFixed(1)} ms`;
        const attrs = Object.keys(s.attrs).length
            ? ' { ' + Object.entries(s.attrs).map(([k, v]) => `${k}=${v}`).join(', ') + ' }'
            : '';
        return `  ${s.name.padEnd(26)} ${dur}${attrs}`;
    });
    const loadPrefixes = ['acquire.', 'materialize.', 'prepare.'];
    const loadTotal = run.spans
        .filter((s) => s.duration != null && loadPrefixes.some((p) => s.name.startsWith(p)))
        .reduce((n, s) => n + s.duration, 0);
    const finishedSpans = run.spans.filter((s) => s.end != null);
    const wallMin = finishedSpans.length ? Math.min(...finishedSpans.map((s) => s.start)) : run.startedAt;
    const wallMax = finishedSpans.length ? Math.max(...finishedSpans.map((s) => s.end)) : (run.endedAt ?? run.startedAt);
    return [
        header,
        ...lines,
        `  load-total                 ${loadTotal.toFixed(1)} ms`,
        `  wall-total                 ${(wallMax - wallMin).toFixed(1)} ms`,
    ].join('\n');
}

// Namespace handle for `import { metrics } from './runtime/metrics.js'`.
export const metrics = {
    startRun,
    endRun,
    span,
    withSpan,
    lastRun,
    allRuns,
    clearRuns,
    subscribe,
    formatRun,
};

export default metrics;
