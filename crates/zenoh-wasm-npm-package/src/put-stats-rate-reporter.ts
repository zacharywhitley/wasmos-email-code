// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 22 — canonical rate helper on top of `Session.putStats()`.
//
// M17-bc / M18 / M19 / M20 shipped the raw put-counter surface; M21
// wrapped it as `Session.putStats()` returning the enriched `PutStats`
// shape (dropsBySubscriber, dropsByReason). Every ops user then wrote
// the SAME six lines of code: capture a snapshot, sleep, capture
// another, subtract, divide by the window. This module ships that
// loop once, with a stable interface, so consumers writing a
// Prometheus exporter / dashboard don't have to re-derive the
// diff-and-divide themselves.
//
// See docs/milestone-22-observability.md for the design rationale and
// the recommended usage patterns (single snapshot vs. sliding-window
// smoothing vs. continuous `rates()` iterator).

import type { PutStats } from './session.js';
import type { Session } from './session.js';

/**
 * Per-window rate snapshot produced by `PutStatsRateReporter.snapshot()`
 * (or yielded by `rates()`). Rates are computed as
 * `Number(afterCounter - beforeCounter) / (windowMs / 1000)`.
 *
 * The bigint deltas (`dropsBySubscriberDelta`, `dropsByReasonDelta`)
 * are kept as bigints because the underlying counters are u64; a busy
 * publisher can accumulate values above `Number.MAX_SAFE_INTEGER` over
 * a long-lived Session. Consumers that need to plot them as numbers
 * should convert per data point (`Number(delta)`) and accept the
 * precision floor.
 */
export interface PutStatsRate {
    /**
     * Wall-clock duration over which the rate was measured, in ms.
     * Equals `Date.now()` between the two snapshots — NOT necessarily
     * the `windowMs` you configured, because scheduler jitter and
     * mutex contention may stretch the actual interval past the
     * requested one. Rates are always computed against THIS observed
     * window, not the requested one.
     */
    windowMs: number;
    /** Wall-clock ms at the START of the window (older snapshot). */
    startMs: number;
    /** Wall-clock ms at the END of the window (newer snapshot). */
    endMs: number;
    /** `(totalPuts_after - totalPuts_before) / (windowMs / 1000)`. */
    putsPerSec: number;
    /**
     * `(dropped_after - dropped_before) / (windowMs / 1000)`. Includes
     * both client-side outbound drops AND router-side re-broadcast
     * drops (i.e., the aggregate `dropped` counter — see
     * `PutStats.dropped` doc-comment for the composition).
     */
    dropsPerSec: number;
    /**
     * `(subscriberDrops_after - subscriberDrops_before) /
     * (windowMs / 1000)`. Isolates the router-side re-broadcast subset
     * — compare with `dropsPerSec` to see whether drops are dominated
     * by fan-out or client-outbound congestion.
     */
    subscriberDropsPerSec: number;
    /**
     * Per-subscriber drop delta over the window. Keys are ZID lowercase
     * hex strings (matching the underlying `PutStats.dropsBySubscriber`
     * shape). Only ZIDs whose drop count CHANGED during the window
     * appear; a subscriber with zero drops in the window is elided
     * even if it accrued drops on prior windows.
     *
     * NOTE: reset-across-window is subtle — if a caller invoked
     * `session.resetPutStats()` between the two snapshots, the
     * per-subscriber map on the second snapshot may be SMALLER than
     * the first. In that case the wrapper computes `after - before`
     * per ZID, treating a missing entry on the "after" side as `0n`;
     * a negative delta is clamped to `0n` in the returned map so
     * consumers plotting the value don't see spurious downward
     * spikes. If you need the raw pre/post counters, use `snapshot()`
     * twice and diff yourself.
     */
    dropsBySubscriberDelta: Map<string, bigint>;
    /**
     * Per-reason drop delta over the window. Slot names track
     * upstream's `DropReason` enum (patch 0029). Same clamp-to-zero
     * semantics as `dropsBySubscriberDelta` when a reset happens
     * mid-window.
     */
    dropsByReasonDelta: {
        queueFull: bigint;
        faceClosed: bigint;
        unknownSubscriber: bigint;
        timeout: bigint;
        other: bigint;
    };
    /**
     * The AFTER snapshot's absolute `PutStats`. Consumers who want
     * the raw counters (e.g. to emit them alongside the rates as
     * gauge metrics) don't need a separate `session.putStats()` call.
     */
    absolutePutStats: PutStats;
    /**
     * Convenience mirror of `absolutePutStats.resetEpoch` — the
     * cursor stamped by the most recent
     * `Session.resetPutStatsAtEpoch()` call (or `0n` if only the
     * plain `resetPutStats()` variant was used, or no reset has
     * been issued). Surfaced at the top level so a metrics exporter
     * can label a rate line with the epoch without reaching into
     * `absolutePutStats`.
     *
     * See `PutStats.resetEpoch` (session.ts) for the full contract,
     * including the `0n` "unset" sentinel convention.
     */
    resetEpoch: bigint;
}

/**
 * Options accepted by `PutStatsRateReporter`'s constructor.
 */
export interface PutStatsRateReporterOptions {
    /**
     * Nominal window duration in ms for the FIRST `snapshot()` call.
     * The FIRST call has no prior snapshot to diff against, so the
     * reporter takes a synthetic baseline snapshot, sleeps
     * `windowMs`, and returns the delta. Subsequent `snapshot()`
     * calls diff against the previous call's AFTER-snapshot regardless
     * of wall-clock time between them.
     *
     * Default `1000` ms (1 second). Only affects the FIRST call.
     */
    windowMs?: number;
    /**
     * Number of prior snapshots to average across when computing
     * `putsPerSec` / `dropsPerSec` on `snapshot()`. `1` (default) is
     * a straight diff against the immediately-prior snapshot; higher
     * values yield a sliding-window smoothing:
     *
     *   * `history: 1` — instantaneous rate, sensitive to scheduler
     *     jitter (a `snapshot()` call that took an extra 200 ms
     *     produces a rate ~17% lower than the "true" rate).
     *   * `history: 5` — smoothed over the last 5 windows;
     *     dashboards look calmer.
     *   * `history: N` — bounded ring; older snapshots are dropped.
     *
     * `absolutePutStats` and the per-subscriber / per-reason deltas
     * on the returned `PutStatsRate` are still computed against the
     * IMMEDIATELY-PRIOR snapshot (i.e., delta semantics don't average);
     * only the scalar rate fields (`putsPerSec`, `dropsPerSec`,
     * `subscriberDropsPerSec`) use the smoothing window.
     */
    history?: number;
    /**
     * Optional clock override — useful in tests. Default `Date.now`.
     * Must return wall-clock ms as a `number`.
     */
    now?: () => number;
}

interface HistoryEntry {
    stats: PutStats;
    tsMs: number;
}

/**
 * Canonical helper on top of `Session.putStats()` — takes snapshots
 * at intervals, reports deltas + rates. See
 * `docs/milestone-22-observability.md` for the design rationale.
 *
 * Three usage shapes:
 *
 *   * **One-shot `snapshot()`** — takes an initial baseline on the
 *     FIRST call (sleeping `windowMs`), then diffs against the prior
 *     snapshot on subsequent calls. Good for a caller who is already
 *     running its own polling timer and just wants the diff logic.
 *
 *   * **Continuous `rates(intervalMs)`** — an async iterator that
 *     yields one `PutStatsRate` every `intervalMs`. Ideal for a
 *     Prometheus exporter that loops "wait for tick, publish
 *     current rate". `for await ... of` respects backpressure — a
 *     slow consumer stretches the interval.
 *
 *   * **Manual — bypass**: call `session.putStats()` yourself if the
 *     canonical shape doesn't fit. This class is opt-in sugar; nothing
 *     stops a consumer from re-implementing the diff loop.
 *
 * Two reset flavours are exposed:
 *
 *   * `reset()` — clears the reporter ring AND calls plain
 *     `session.resetPutStats()`. The epoch cursor slot (surfaced by
 *     `PutStatsRate.resetEpoch`) is preserved untouched.
 *   * `resetAtEpoch(epoch)` — clears the reporter ring AND calls
 *     `session.resetPutStatsAtEpoch(epoch)`, stamping `epoch` on the
 *     cursor slot so subsequent snapshots carry
 *     `resetEpoch === epoch` for correlation with a workload phase
 *     tag by a downstream metrics pipeline.
 *
 * @example
 * ```ts
 * const reporter = new PutStatsRateReporter(sess, { windowMs: 500 });
 * for await (const rate of reporter.rates(500)) {
 *     console.log(`puts=${rate.putsPerSec.toFixed(1)}/s drops=${rate.dropsPerSec}/s`);
 *     if (rate.dropsBySubscriberDelta.size > 0) {
 *         for (const [zid, delta] of rate.dropsBySubscriberDelta) {
 *             console.log(`  subscriber ${zid} dropped ${delta}`);
 *         }
 *     }
 * }
 * ```
 */
export class PutStatsRateReporter {
    private readonly session: Session;
    private readonly windowMs: number;
    private readonly historyDepth: number;
    private readonly now: () => number;
    /**
     * @internal — ring buffer of prior snapshots for the smoothing
     * window. `history[0]` is the OLDEST retained snapshot; the last
     * entry is the most recent snapshot returned by `snapshot()`.
     */
    private history: HistoryEntry[] = [];

    constructor(session: Session, options: PutStatsRateReporterOptions = {}) {
        this.session = session;
        this.windowMs = options.windowMs ?? 1000;
        this.historyDepth = Math.max(1, options.history ?? 1);
        this.now = options.now ?? Date.now;
    }

    /**
     * Take a snapshot. On the FIRST call, captures a baseline
     * snapshot, sleeps `windowMs`, captures a second, and returns
     * the delta. On SUBSEQUENT calls, captures a snapshot and diffs
     * against the previous call's snapshot without sleeping —
     * the caller controls the poll interval.
     *
     * Idempotent from the session's perspective: `putStats()` is a
     * cheap counter read and does not perturb put throughput.
     */
    async snapshot(): Promise<PutStatsRate> {
        // First-call bootstrap — no prior snapshot to diff against.
        if (this.history.length === 0) {
            const before = await this.captureEntry();
            await sleep(this.windowMs);
            const after = await this.captureEntry();
            this.pushHistory(after);
            // History depth honoured for the smoothing window — we
            // also retain the BEFORE snapshot so a `history: 1`
            // caller's next call has a valid predecessor.
            //
            // For `history >= 2` the caller's second snapshot() call
            // will grow the ring to 2 (the initial after + the new
            // one); we don't include the synthetic `before` in the
            // smoothing history because it lives entirely in the
            // first-call window and would double-count.
            return this.deltaBetween(before, after);
        }
        // Steady-state — diff against the previous snapshot.
        const previous = this.history[this.history.length - 1]!;
        const after = await this.captureEntry();
        this.pushHistory(after);
        return this.deltaBetween(previous, after);
    }

    /**
     * Continuous rate iterator. Yields a `PutStatsRate` every
     * `intervalMs` ms. The first yielded value follows the same
     * "sleep-then-diff" bootstrap as the FIRST `snapshot()` call
     * (so `intervalMs` also seeds the first window). Subsequent
     * yields diff against the immediately-prior yield.
     *
     * Terminates cleanly on `break` / `return` inside the loop
     * (the generator's `return` handler closes the iterator).
     * There is no explicit `stop()` method — use `break`.
     *
     * @example
     * ```ts
     * const it = reporter.rates(500);
     * for await (const r of it) {
     *     if (r.dropsPerSec > 100) break;
     *     console.log(r.putsPerSec);
     * }
     * ```
     */
    async *rates(intervalMs: number): AsyncGenerator<PutStatsRate, void, void> {
        // Snapshot the first tick via the same bootstrap the standalone
        // snapshot() uses — this ensures `for await (const r of
        // reporter.rates(500))` produces its first value after
        // ~intervalMs ms with a real delta, not 0/0.
        const originalWindow = this.windowMs;
        // The bootstrap uses `this.windowMs`; align it to the caller's
        // intervalMs for the first tick only. We restore it below.
        // (Only relevant on the FIRST call; subsequent snapshots don't
        // sleep.)
        // NB: reporter is not re-entrant — a caller running two
        // concurrent `rates()` iterators on the same reporter would
        // race the window. Documented in the class doc-comment.
        (this as unknown as { windowMs: number }).windowMs = intervalMs;
        try {
            yield await this.snapshot();
        } finally {
            (this as unknown as { windowMs: number }).windowMs = originalWindow;
        }
        for (;;) {
            await sleep(intervalMs);
            yield await this.snapshot();
        }
    }

    /**
     * Reset. Clears the reporter's history AND calls
     * `session.resetPutStats()` so both the guest-side drop counters
     * and the reporter's diff baseline zero together. See
     * `Session.resetPutStats()` for the WIT reset contract — the
     * lifetime counters (`totalPuts`, `putErrors`,
     * `lastPutTimestampNs`) are NOT cleared; the next `snapshot()`
     * will still see them growing.
     */
    async reset(): Promise<void> {
        this.history = [];
        await this.session.resetPutStats();
    }

    /**
     * Cursor-anchored companion to `reset()`. Calls
     * `Session.resetPutStatsAtEpoch(epoch)` on the underlying
     * session, then clears the reporter's internal snapshot ring
     * so the next `snapshot()` / `rates()` yield starts a fresh
     * baseline.
     *
     * Enables metrics pipelines to correlate exported rate deltas
     * with a workload-phase tag: on phase change, call
     * `reporter.resetAtEpoch(newEpoch)`; every subsequent
     * `snapshot()` carries `resetEpoch === newEpoch` (mirrored at
     * both the top level and inside `absolutePutStats`), so the
     * exporter / dashboard can label rate lines by the epoch that
     * generated them.
     *
     * The clamp-to-zero rate semantics from the plain `reset()`
     * apply here too — a snapshot straddling this call sees
     * `putsPerSec` / `dropsPerSec` clamp non-negative if the
     * counters zeroed mid-window, so metric plots don't show a
     * spurious downward spike.
     *
     * @param epoch Opaque u64. Convention: wall-clock ms,
     *              seconds-since-startup, or an application-defined
     *              logical clock. `0` is the "unset" sentinel — do
     *              not use as a live epoch (a snapshot reading
     *              `resetEpoch === 0n` cannot be distinguished from
     *              "no epoch reset ever issued").
     */
    async resetAtEpoch(epoch: bigint | number): Promise<void> {
        this.history = [];
        await this.session.resetPutStatsAtEpoch(epoch);
    }

    /**
     * The current retained history depth (number of snapshots
     * retained for smoothing). Useful for tests and debugging.
     */
    get historyLength(): number {
        return this.history.length;
    }

    private async captureEntry(): Promise<HistoryEntry> {
        const stats = await this.session.putStats();
        return { stats, tsMs: this.now() };
    }

    private pushHistory(entry: HistoryEntry): void {
        this.history.push(entry);
        // Trim to the smoothing-window depth. `historyDepth == 1`
        // keeps only the most recent snapshot; `>1` keeps that many
        // prior snapshots for the smoothed rate calculation below.
        while (this.history.length > this.historyDepth) {
            this.history.shift();
        }
    }

    /**
     * Compute the returned rate. When `historyDepth > 1` and the
     * ring holds `>1` prior snapshots, `putsPerSec` etc. are averaged
     * across the whole retained window (oldest → newest) instead of
     * just the immediate pair. Deltas (per-subscriber, per-reason)
     * are always diffed against the IMMEDIATE predecessor `before`.
     */
    private deltaBetween(before: HistoryEntry, after: HistoryEntry): PutStatsRate {
        const windowMs = Math.max(1, after.tsMs - before.tsMs);
        const windowSec = windowMs / 1000;
        // Smoothed rates: if the ring holds more than the pair we
        // were passed, average against the oldest retained snapshot.
        // This is a straight diff against the ring-head, not a true
        // per-window average — but the semantics are what dashboards
        // want ("what's the average rate over the last N windows")
        // and the code is a one-liner.
        const scalarBase = this.history.length >= 2
            ? this.history[0]!
            : before;
        const scalarWindowMs = Math.max(1, after.tsMs - scalarBase.tsMs);
        const scalarWindowSec = scalarWindowMs / 1000;
        const putsPerSec = safeRate(
            after.stats.totalPuts - scalarBase.stats.totalPuts,
            scalarWindowSec,
        );
        const dropsPerSec = safeRate(
            after.stats.dropped - scalarBase.stats.dropped,
            scalarWindowSec,
        );
        const subscriberDropsPerSec = safeRate(
            after.stats.subscriberDrops - scalarBase.stats.subscriberDrops,
            scalarWindowSec,
        );

        const dropsBySubscriberDelta = diffSubscriberMap(
            before.stats.dropsBySubscriber,
            after.stats.dropsBySubscriber,
        );
        const dropsByReasonDelta = {
            queueFull: clampNonNeg(after.stats.dropsByReason.queueFull - before.stats.dropsByReason.queueFull),
            faceClosed: clampNonNeg(after.stats.dropsByReason.faceClosed - before.stats.dropsByReason.faceClosed),
            unknownSubscriber: clampNonNeg(after.stats.dropsByReason.unknownSubscriber - before.stats.dropsByReason.unknownSubscriber),
            timeout: clampNonNeg(after.stats.dropsByReason.timeout - before.stats.dropsByReason.timeout),
            other: clampNonNeg(after.stats.dropsByReason.other - before.stats.dropsByReason.other),
        };

        return {
            windowMs,
            startMs: before.tsMs,
            endMs: after.tsMs,
            putsPerSec,
            dropsPerSec,
            subscriberDropsPerSec,
            dropsBySubscriberDelta,
            dropsByReasonDelta,
            absolutePutStats: after.stats,
            resetEpoch: after.stats.resetEpoch,
        };
    }
}

function sleep(ms: number): Promise<void> {
    return new Promise((r) => setTimeout(r, Math.max(0, ms)));
}

function safeRate(deltaBigInt: bigint, windowSec: number): number {
    // Negative delta means a reset happened between snapshots; clamp
    // to 0 so downstream metric plots don't show a spurious downward
    // spike. Same clamping applies to per-map / per-reason deltas.
    const clamped = deltaBigInt < 0n ? 0n : deltaBigInt;
    // Number() precision floor: 2^53 puts over the window is
    // (2^53 / windowSec) puts per second — a rate a wasm publisher
    // will never approach.
    return Number(clamped) / windowSec;
}

function clampNonNeg(delta: bigint): bigint {
    return delta < 0n ? 0n : delta;
}

function diffSubscriberMap(
    before: Map<string, bigint>,
    after: Map<string, bigint>,
): Map<string, bigint> {
    const out = new Map<string, bigint>();
    // Iterate over ALL keys present in either side. A ZID that
    // appeared in `before` but not in `after` implies a reset
    // happened mid-window (the DashMap was drained) — we clamp to
    // zero rather than emit a negative delta.
    const zids = new Set<string>([...before.keys(), ...after.keys()]);
    for (const zid of zids) {
        const b = before.get(zid) ?? 0n;
        const a = after.get(zid) ?? 0n;
        const delta = a - b;
        if (delta > 0n) {
            out.set(zid, delta);
        }
    }
    return out;
}
