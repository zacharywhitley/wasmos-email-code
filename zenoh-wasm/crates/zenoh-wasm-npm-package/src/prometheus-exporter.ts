// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23 — canonical Prometheus text-format exporter built on
// `Session.putStats()` + `PutStatsRateReporter`.
//
// M22 shipped the diff-and-divide helper (`PutStatsRateReporter`); the
// remaining boilerplate every ops user still has to write is the
// text-format serializer — the `# HELP` / `# TYPE` interleave, the
// per-label escape rules, the counter-vs-gauge distinction. This
// module ships that once, so a wasm publisher's `/metrics` endpoint
// is a two-liner:
//
// ```ts
// const exporter = new PrometheusExporter({ session, sessionId: 'pub-1' });
// exporter.start();
// // ...later, from an HTTP handler:
// return new Response(exporter.render(), {
//     headers: { 'content-type': 'text/plain; version=0.0.4' },
// });
// ```
//
// The exporter is deliberately Node-free: no `process.hrtime`, no
// `Buffer`, no filesystem. It runs in the browser (behind e.g. a
// Service Worker `/metrics` handler) and in Node identically. The
// only runtime dependency is the wrapper's own `PutStatsRateReporter`.

import type { Session, PutStats } from './session.js';
import {
    PutStatsRateReporter,
    type PutStatsRate,
} from './put-stats-rate-reporter.js';

/**
 * Options for `PrometheusExporter`. All fields except `session` have
 * sensible defaults so `new PrometheusExporter({ session })` produces
 * a working exporter with no further configuration.
 */
export interface PrometheusExporterOptions {
    /** Session whose `putStats()` counters are being exported. */
    session: Session;
    /**
     * Snapshot loop period in milliseconds. Each tick reads
     * `session.putStats()` via `PutStatsRateReporter.snapshot()` and
     * refreshes the cached render state. Default `1000` ms.
     *
     * The first tick sleeps `intervalMs` internally (the reporter's
     * bootstrap window); subsequent ticks are pure counter reads.
     */
    intervalMs?: number;
    /**
     * Prefix applied to every metric name. Must match the Prometheus
     * metric-name regex `[a-zA-Z_:][a-zA-Z0-9_:]*` when concatenated
     * with the family suffix (`puts_total`, `drops_total`, etc.).
     * Default `'zenoh_wasm_'` — includes the trailing underscore.
     */
    prefix?: string;
    /**
     * Static label set applied to every emitted metric line. Useful
     * for `{instance="pub-1",region="us-east-1"}` style tags that
     * apply uniformly across families. Label names must match
     * `[a-zA-Z_][a-zA-Z0-9_]*`; values are escaped for backslash /
     * quote / newline per the Prometheus text-format spec.
     */
    labels?: Record<string, string>;
    /**
     * Convenience shortcut for the common case of "tag every metric
     * with `session=<zid>`". When set, the exporter emits
     * `session="<sessionId>"` as an additional label on every line
     * (merged with `labels`; `labels.session` wins if both are set).
     */
    sessionId?: string;
}

/**
 * Prometheus text-format exporter for `Session.putStats()`.
 *
 * Runs a background snapshot loop that periodically reads the
 * session's put counters (via `PutStatsRateReporter`) and caches a
 * pre-formatted metric text block. `render()` returns that cached
 * text — synchronous, safe to call from any HTTP handler.
 *
 * ### Metric families
 *
 * All names below are shown WITHOUT the configurable `prefix` (default
 * `zenoh_wasm_`) — the actual metric name is `${prefix}${family}`.
 *
 * | Family | Type | Label(s) | Source |
 * | --- | --- | --- | --- |
 * | `puts_total` | counter | (none) | `putStats.totalPuts` |
 * | `put_errors_total` | counter | (none) | `putStats.putErrors` |
 * | `drops_total` | counter | `side="client\|router"` | `dropped - subscriberDrops` (client) + `subscriberDrops` (router) |
 * | `drops_by_reason_total` | counter | `reason="queue_full\|face_closed\|unknown_subscriber\|timeout\|other"` | `putStats.dropsByReason.*` |
 * | `drops_by_subscriber_total` | counter | `subscriber="<zid>"` | `putStats.dropsBySubscriber` entries |
 * | `puts_per_second` | gauge | (none) | last `PutStatsRate.putsPerSec` |
 * | `drops_per_second` | gauge | `side="client\|router"` | last rate's `dropsPerSec - subscriberDropsPerSec` + `subscriberDropsPerSec` |
 *
 * Every line additionally carries the exporter's static `labels` +
 * (if set) `session="<sessionId>"`.
 *
 * ### Epoch label (M24-rate-reset)
 *
 * When the most recent snapshot carries a non-zero
 * `PutStatsRate.resetEpoch` (i.e., a caller has issued
 * `PutStatsRateReporter.resetAtEpoch()` or
 * `Session.resetPutStatsAtEpoch()`), the exporter surfaces the epoch
 * as an additional `epoch="<n>"` label on the rate families
 * (`puts_per_second`, `drops_per_second`). This lets a Prometheus
 * consumer correlate a rate line with the specific workload-phase
 * reset it followed. When `resetEpoch === 0n` (unset sentinel — no
 * epoch-anchored reset has ever landed), the label is omitted so a
 * consumer that never uses epoch resets sees the pre-M24 output
 * shape unchanged.
 *
 * The label ONLY tags the RATE families — absolute counter families
 * (`puts_total`, `drops_total`, etc.) are cumulative and are
 * intentionally NOT epoch-tagged; an epoch reset does not clear
 * `totalPuts` / `putErrors` (see the `Session.resetPutStats` doc
 * for the exhaustive list of what a reset clears).
 *
 * Cardinality: this label only changes on `resetAtEpoch()` calls,
 * which by convention are a per-workload-phase event (start/stop,
 * config swap) — not per snapshot. A caller who stamps a fresh
 * epoch on every tick will produce one new time-series per tick;
 * that's a valid but unusual pattern, and Prometheus will handle
 * it (with the corresponding storage cost).
 *
 * ### Render behaviour before first tick
 *
 * If `render()` is called BEFORE the first snapshot lands (i.e., inside
 * the first `intervalMs` after `start()`, or before `start()` was ever
 * called), the counter families emit `0` values and the rate families
 * are omitted (Prometheus treats an absent gauge as "stale" rather
 * than "zero"). Once the first snapshot returns, every family is
 * populated.
 *
 * ### Lifecycle
 *
 * `start()` is idempotent — calling twice is a no-op after the first.
 * `stop()` is idempotent as well; stop-then-start restarts the loop
 * with a fresh reporter (the previous rate history is discarded).
 */
export class PrometheusExporter {
    private readonly session: Session;
    private readonly intervalMs: number;
    private readonly prefix: string;
    private readonly staticLabels: Array<[string, string]>;
    private reporter: PutStatsRateReporter | null = null;
    private lastRate: PutStatsRate | null = null;
    private lastStats: PutStats | null = null;
    private running = false;
    private loopPromise: Promise<void> | null = null;

    constructor(options: PrometheusExporterOptions) {
        if (!options || !options.session) {
            throw new TypeError('PrometheusExporter: `session` is required');
        }
        this.session = options.session;
        this.intervalMs = Math.max(1, options.intervalMs ?? 1000);
        this.prefix = options.prefix ?? 'zenoh_wasm_';
        // Merge sessionId + labels into one ordered list so render()
        // emits labels in a stable order (Prometheus does not care but
        // deterministic output makes scrape diffs easier to read).
        const merged: Record<string, string> = {};
        if (options.sessionId !== undefined) {
            merged['session'] = options.sessionId;
        }
        if (options.labels) {
            for (const [k, v] of Object.entries(options.labels)) {
                merged[k] = v;
            }
        }
        this.staticLabels = Object.entries(merged).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
        for (const [k] of this.staticLabels) {
            if (!/^[a-zA-Z_][a-zA-Z0-9_]*$/.test(k)) {
                throw new TypeError(
                    `PrometheusExporter: label name '${k}' violates ` +
                    `Prometheus name regex [a-zA-Z_][a-zA-Z0-9_]*`,
                );
            }
        }
    }

    /**
     * Start the snapshot loop. Idempotent — subsequent calls while
     * already running are no-ops. Uses `PutStatsRateReporter.rates()`
     * internally, which sleeps `intervalMs` for the FIRST tick to
     * build a baseline and then yields on every subsequent
     * `intervalMs` boundary.
     */
    start(): void {
        if (this.running) return;
        this.running = true;
        this.reporter = new PutStatsRateReporter(this.session, {
            windowMs: this.intervalMs,
        });
        this.loopPromise = this.runLoop();
    }

    /**
     * Stop the snapshot loop. Idempotent — safe to call before
     * `start()` or after a prior `stop()`. Returns immediately; the
     * in-flight tick (if any) is allowed to finish silently.
     */
    stop(): void {
        this.running = false;
        this.reporter = null;
        // loopPromise resolves once the running iterator observes
        // `this.running === false` and exits its loop. We don't
        // `await` it here — `stop()` is sync per the API contract.
    }

    /**
     * Render the current metrics in the Prometheus text exposition
     * format (v0.0.4 — the format understood by every scraper
     * released in the last ~decade, including Prometheus itself,
     * Grafana Agent, VictoriaMetrics, and OpenMetrics parsers in
     * compatibility mode).
     *
     * Synchronous; returns the cached text produced by the most
     * recent snapshot tick. Before the first tick lands, absolute
     * counters read `0` and rate gauges are omitted.
     */
    render(): string {
        const stats = this.lastStats;
        const rate = this.lastRate;
        const parts: string[] = [];

        // --- counter families (always emitted, `0` before first tick) ---
        const totalPuts = stats?.totalPuts ?? 0n;
        const putErrors = stats?.putErrors ?? 0n;
        parts.push(this.family(
            'puts_total',
            'counter',
            'Total puts issued through this session since open.',
            [{ value: totalPuts.toString() }],
        ));
        parts.push(this.family(
            'put_errors_total',
            'counter',
            'Puts whose promise rejected since session open.',
            [{ value: putErrors.toString() }],
        ));

        // Drops split by side. `dropped` is the aggregate; the
        // router-side subset lives in `subscriberDrops`; the residual
        // is the pure client-outbound wire-drop count.
        const dropped = stats?.dropped ?? 0n;
        const subDrops = stats?.subscriberDrops ?? 0n;
        // Guard the subtraction — on a pre-M19 runtime `subscriberDrops`
        // is 0n so `client == dropped` naturally, but on a runtime that
        // returned inconsistent counters (patch skew) `dropped` could
        // legally be smaller for a single scrape while the atomics
        // catch up; clamp to 0.
        const clientDrops = dropped > subDrops ? dropped - subDrops : 0n;
        parts.push(this.family(
            'drops_total',
            'counter',
            'Puts dropped since session open, split by drop side ' +
            '(client=session TX queue full, router=downstream fan-out reject).',
            [
                { labels: [['side', 'client']], value: clientDrops.toString() },
                { labels: [['side', 'router']], value: subDrops.toString() },
            ],
        ));

        // Per-reason breakdown (M22-upstream patch 0030). Slot names
        // are mapped from camelCase (JS side) to snake_case (Prometheus
        // convention).
        const dbr = stats?.dropsByReason;
        parts.push(this.family(
            'drops_by_reason_total',
            'counter',
            'Puts dropped since session open, split by DropReason.',
            [
                { labels: [['reason', 'queue_full']], value: (dbr?.queueFull ?? 0n).toString() },
                { labels: [['reason', 'face_closed']], value: (dbr?.faceClosed ?? 0n).toString() },
                { labels: [['reason', 'unknown_subscriber']], value: (dbr?.unknownSubscriber ?? 0n).toString() },
                { labels: [['reason', 'timeout']], value: (dbr?.timeout ?? 0n).toString() },
                { labels: [['reason', 'other']], value: (dbr?.other ?? 0n).toString() },
            ],
        ));

        // Per-subscriber map. Only emitted when there is at least one
        // entry — an always-empty family adds noise to scrape output
        // and Prometheus explicitly allows a family with zero series.
        // The HELP/TYPE lines are always present so scrapers see the
        // family exists (aids alerting-rule dev where the metric might
        // not yet have fired).
        const perSub = stats?.dropsBySubscriber;
        const subLines: MetricLine[] = [];
        if (perSub && perSub.size > 0) {
            // Sort for deterministic scrape output.
            const entries = [...perSub.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
            for (const [zid, count] of entries) {
                subLines.push({
                    labels: [['subscriber', zid]],
                    value: count.toString(),
                });
            }
        }
        parts.push(this.family(
            'drops_by_subscriber_total',
            'counter',
            'Puts dropped since session open, split by destination subscriber ZID.',
            subLines,
        ));

        // --- gauge families (skipped before first rate tick) ---
        if (rate) {
            // Epoch label: only surfaced when a non-zero epoch has
            // been stamped by a `resetPutStatsAtEpoch(...)` call
            // (either via `Session` directly or via the reporter's
            // `resetAtEpoch()` companion). `0n` is the "unset"
            // sentinel — see `PutStats.resetEpoch` for the contract.
            const epochLabels: Array<[string, string]> = rate.resetEpoch !== 0n
                ? [['epoch', rate.resetEpoch.toString()]]
                : [];
            parts.push(this.family(
                'puts_per_second',
                'gauge',
                'Puts per second measured over the last snapshot window.',
                [{ labels: epochLabels, value: formatRate(rate.putsPerSec) }],
            ));
            const routerRate = rate.subscriberDropsPerSec;
            const clientRate = Math.max(0, rate.dropsPerSec - routerRate);
            parts.push(this.family(
                'drops_per_second',
                'gauge',
                'Drops per second measured over the last snapshot window, ' +
                'split by drop side.',
                [
                    { labels: [...epochLabels, ['side', 'client']], value: formatRate(clientRate) },
                    { labels: [...epochLabels, ['side', 'router']], value: formatRate(routerRate) },
                ],
            ));
        }

        return parts.join('');
    }

    /**
     * @internal — used by tests to force a snapshot without waiting
     * for the loop timer. Not part of the public API.
     */
    async forceSnapshot(): Promise<void> {
        if (this.reporter === null) {
            // No loop running — take a one-shot stats read so
            // `render()` has absolute counters even without start().
            this.lastStats = await this.session.putStats();
            return;
        }
        const rate = await this.reporter.snapshot();
        this.lastRate = rate;
        this.lastStats = rate.absolutePutStats;
    }

    private async runLoop(): Promise<void> {
        // Kick off an immediate stats read so `render()` returns
        // populated counters as soon as start() is called, without
        // waiting for the reporter's first bootstrap window. The
        // rate fields still populate on the first reporter tick.
        try {
            this.lastStats = await this.session.putStats();
        } catch {
            // Session may be mid-teardown; the tick loop below will
            // surface the same error and stop() will clean up.
        }
        const reporter = this.reporter;
        if (reporter === null) return;
        try {
            for await (const rate of reporter.rates(this.intervalMs)) {
                if (!this.running) break;
                this.lastRate = rate;
                this.lastStats = rate.absolutePutStats;
            }
        } catch (err) {
            // Session closed / put counter fetch failed. Swallow when
            // the caller already stopped us; otherwise re-throw on the
            // microtask queue so the failure is visible via an
            // `unhandledRejection` handler rather than silently lost.
            if (this.running) {
                this.running = false;
                // eslint-disable-next-line no-console
                console.error('[zenoh-wasm] PrometheusExporter loop error:', err);
            }
        }
    }

    private family(
        suffix: string,
        type: 'counter' | 'gauge',
        help: string,
        lines: MetricLine[],
    ): string {
        const name = this.prefix + suffix;
        // HELP escapes: backslash -> \\, newline -> \n (quote is
        // literal in HELP). See Prometheus text-format spec.
        const escapedHelp = help.replace(/\\/g, '\\\\').replace(/\n/g, '\\n');
        let out = `# HELP ${name} ${escapedHelp}\n# TYPE ${name} ${type}\n`;
        for (const line of lines) {
            const labels = line.labels ?? [];
            const labelText = this.formatLabels(labels);
            out += `${name}${labelText} ${line.value}\n`;
        }
        return out;
    }

    private formatLabels(extra: Array<[string, string]>): string {
        // Merge in a stable order: staticLabels first, then the family-
        // specific extras (extras win on conflict). Deterministic
        // ordering keeps scrape output diff-friendly.
        const map = new Map<string, string>();
        for (const [k, v] of this.staticLabels) map.set(k, v);
        for (const [k, v] of extra) map.set(k, v);
        if (map.size === 0) return '';
        const entries = [...map.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
        const rendered = entries
            .map(([k, v]) => `${k}="${escapeLabelValue(v)}"`)
            .join(',');
        return `{${rendered}}`;
    }
}

interface MetricLine {
    /**
     * Extra label pairs beyond the exporter's static labels. Empty /
     * omitted for a metric with no per-line labels.
     */
    labels?: Array<[string, string]>;
    /** Stringified metric value — integer, float, or `NaN`. */
    value: string;
}

/**
 * Prometheus label-value escape: backslash -> `\\`, double-quote ->
 * `\"`, newline -> `\n`. Carriage returns are stripped (the text
 * format forbids raw CR in label values).
 */
function escapeLabelValue(v: string): string {
    return v
        .replace(/\\/g, '\\\\')
        .replace(/"/g, '\\"')
        .replace(/\n/g, '\\n')
        .replace(/\r/g, '');
}

/**
 * Format a numeric rate. Prometheus text format accepts standard
 * JS Number.toString() output for integers and finite floats, and
 * the special tokens `+Inf` / `-Inf` / `NaN` for the non-finite
 * cases. We cap decimals to keep scrape lines short.
 */
function formatRate(v: number): string {
    if (!Number.isFinite(v)) {
        if (Number.isNaN(v)) return 'NaN';
        return v > 0 ? '+Inf' : '-Inf';
    }
    // Two-decimal formatting is enough for a dashboard; consumers who
    // need higher resolution can hand-roll their own exporter on the
    // same PutStatsRateReporter primitive.
    return v.toFixed(2);
}
