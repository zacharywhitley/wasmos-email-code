// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Subscription — async-iterable wrapper around the raw jco
// subscription resource.
//
// The raw surface is poll-based: `nextSample()` returns
// `Promise<Sample | undefined>`, `undefined` meaning "no sample
// buffered right now, try again later". This class hides the polling
// loop behind an `AsyncIterable<Sample>` so consumers can just:
//
// ```ts
// for await (const sample of sub) {
//     console.log(sample.keyExpr, sample.payload);
// }
// ```
//
// Poll interval: 5 ms by default (see POLL_INTERVAL_MS below). Empty
// polls yield to the event loop via `setTimeout(0)` if a JSPI-capable
// runtime is present, else via `setTimeout(interval)`. Overridable
// via `Session.subscribe(keyExpr, { pollIntervalMs })`.

import type { RawSubscription } from './raw.js';
import type { Sample } from './sample.js';
import type { SessionGate } from './session.js';
import { wrapAsync, wrapSessionError } from './errors.js';

/**
 * @internal — no-op gate for legacy call sites that construct
 * `Subscription` without going through a `Session` (tests, adapters
 * mocking the raw surface). Real Sessions always pass a real gate.
 */
const NOOP_GATE: SessionGate = {
    async runGuarded<T>(_label: string, fn: () => Promise<T>): Promise<T> {
        return fn();
    },
};

const DEFAULT_POLL_INTERVAL_MS = 5;

/**
 * Milestone 17-bc — default batch size for the async iterator's
 * per-tick drain. 64 was empirically the flat point of the
 * amortization curve on our M11 shape (see
 * `docs/milestone-17bc-backpressure-batch.md`): halving to 32 costs
 * ~half the throughput unlock at the same wake budget; doubling to
 * 128 only nets a further 5-10% throughput because per-drain
 * latency ends up dominated by the wake window, not the drain size.
 */
const DEFAULT_BATCH_SIZE = 64;

/**
 * Milestone 18 — adaptive empty-poll backoff cap. When the async
 * iterator gets an empty batch (`nextSampleBatch` returned []), it
 * sleeps to give the pump (system priority) breathing room. On
 * subsequent empty polls the sleep grows exponentially up to
 * `MAX_EMPTY_BACKOFF_MS`; the moment a non-empty batch arrives, the
 * counter resets and we return to `pollIntervalMs`.
 *
 * The exponent applies AFTER the caller-supplied `pollIntervalMs`
 * (default 5): 5 → 10 → 20 → 40 → 80 → 160 → 200. Consumers can
 * override the base via `SubscriptionOptions.pollIntervalMs`; the
 * cap is fixed because it exists to bound worst-case single-sample
 * latency after a lull.
 *
 * Cap chosen at 200ms — matches the pump interval (500ms) at about
 * 40% of a cycle, so a sleeping sub wakes up before the next pump
 * cycle in most cases. Lower values (80ms) empirically caused the
 * sub to spin-poll during the tail-drain window on M17-bc high-rate
 * runs. Higher values (500ms+) sat through the pump's active
 * scheduler window and missed the drain opportunity.
 *
 * Motivation: M17-bc's high-rate flake was fast batch polling
 * contesting the mutex hard enough that the pump's `tryRunExclusive`
 * skipped every tick. M18 fixes the pump side (priority band); the
 * adaptive backoff is defense-in-depth on the sub side so the same
 * bimodal starvation doesn't reappear if some future workload swaps
 * a differently-shaped scheduler contention pattern in.
 */
const MAX_EMPTY_BACKOFF_MS = 200;

/** Options for a subscription's iteration loop. */
export interface SubscriptionOptions {
    /**
     * Milliseconds to wait between empty polls. Default 5. Lower =
     * more responsive but more CPU; higher = less CPU but more
     * latency. The JSPI-marked `nextSample` already suspends the wasm
     * while waiting for data, so this interval only kicks in when the
     * poll returned undefined (no data buffered yet AND JSPI's suspend
     * side already resumed). In practice, most polls hit data on the
     * first call.
     */
    pollIntervalMs?: number;
    /**
     * Milestone 17-bc — batch size for the async iterator's
     * internal per-tick drain. Default 64. Larger = more samples per
     * WIT crossing (higher throughput ceiling); smaller = lower
     * per-batch latency (better if the consumer processes each
     * sample slowly).
     *
     * Only used when the raw runtime exposes `nextSampleBatch`
     * (M17-bc+). On pre-M17-bc runtimes the iterator falls back
     * to per-sample polling and this option is ignored — a warning
     * is emitted once per Subscription. See
     * `Subscription.batchIterator` if you want to observe the batch
     * boundaries explicitly.
     */
    batchSize?: number;
    /**
     * Milestone 19 — override the adaptive-backoff cap (in ms). See
     * `OpenOptions.adaptiveBackoffMaxMs` for the design rationale
     * and semantics. Values:
     *   * `undefined` → 200 ms cap (M18 default).
     *   * positive number → cap at this value.
     *   * `0`         → adaptive backoff disabled; sleep exactly
     *     `pollIntervalMs` on every empty poll.
     *
     * The Session-level option is used when this per-subscription
     * option is unset; per-subscription overrides win.
     */
    adaptiveBackoffMaxMs?: number;
}

/**
 * A live Zenoh subscription. Async-iterable — call
 * `for await (const s of sub)` to consume samples. `close()` is
 * idempotent; dropping the object without calling `close()` also
 * closes (via the wrapped session's teardown cascade), but explicit
 * close is preferred.
 */
export class Subscription implements AsyncIterable<Sample> {
    /** @internal — kept for downstream escape-hatches. */
    raw: RawSubscription;
    private closed = false;
    private readonly pollIntervalMs: number;
    private readonly batchSize: number;
    /**
     * @internal — M19 — effective adaptive-backoff cap. Resolved from
     * (per-subscription `adaptiveBackoffMaxMs` ??
     *  session-level `adaptiveBackoffMaxMs` ??
     *  MAX_EMPTY_BACKOFF_MS default of 200 ms).
     *
     * Special value `0` means adaptive backoff is disabled — the
     * iterator sleeps exactly `pollIntervalMs` between every empty
     * poll (pre-M18 behaviour).
     */
    private readonly adaptiveBackoffMaxMs: number;
    /**
     * @internal — M21 — live snapshot of the adaptive-backoff sleep
     * this subscription's iterator is currently using between empty
     * polls. Updated inside every async iterator's poll loop:
     *   * Reset to `pollIntervalMs` when a batch arrives.
     *   * Doubled (capped by `adaptiveBackoffMaxMs`) on empty polls.
     *   * Held between iterations (the iterator's local variable is
     *     mirrored here so external observers can read it without
     *     racing the loop).
     * Publicly readable via the `currentBackoffMs` getter for
     * observability (see `Session.subscriptionBackoffStats`).
     */
    private _currentBackoffMs: number;
    private warnedNoBatch = false;
    /**
     * @internal — the parent Session's `runGuarded` hook, so every
     * `nextSample` / `close` call this subscription makes into wasm
     * serializes through the same per-Session mutex that the Session
     * uses for `put` / `subscribe` / `get`. See
     * docs/milestone-10-interim-concurrency-guard.md.
     */
    private readonly gate: SessionGate;

    /** @internal — do not construct directly; use `Session.subscribe`. */
    constructor(raw: RawSubscription, opts: SubscriptionOptions = {}, gate: SessionGate = NOOP_GATE) {
        this.raw = raw;
        this.pollIntervalMs = opts.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
        this.batchSize = Math.max(1, opts.batchSize ?? DEFAULT_BATCH_SIZE);
        // M19 — resolve the effective adaptive-backoff cap. Falls back
        // through per-subscription opt → session-level opt (via the
        // gate, if it exposes one) → the module-level default.
        const gateWithBackoff = gate as SessionGate & { adaptiveBackoffMaxMs?: number };
        const sessionOverride = gateWithBackoff.adaptiveBackoffMaxMs;
        const explicit = opts.adaptiveBackoffMaxMs;
        this.adaptiveBackoffMaxMs = explicit !== undefined
            ? Math.max(0, explicit)
            : (sessionOverride !== undefined
                ? Math.max(0, sessionOverride)
                : MAX_EMPTY_BACKOFF_MS);
        this.gate = gate;
        // Prime the observable backoff mirror; the iterator loop
        // seeds a local from pollIntervalMs on entry — before that
        // consumers observing `currentBackoffMs` see the same value.
        this._currentBackoffMs = this.pollIntervalMs;
    }

    /**
     * Milestone 21 — live snapshot of this subscription's adaptive-
     * backoff sleep between empty polls (in ms). Starts at
     * `pollIntervalMs`; doubles per empty poll up to
     * `adaptiveBackoffMaxMs`; resets to `pollIntervalMs` on the next
     * non-empty batch.
     *
     * Cheap: a plain field read; no wasm crossing, no mutex. Useful
     * for a dashboard readout ("subscription X is sleeping N ms
     * between polls right now") or for correlating a batch stall
     * with the pump's schedule.
     *
     * Reads the last value the iterator loop mirrored — if no
     * iterator has started yet, returns `pollIntervalMs` (the value
     * the loop would seed on entry).
     */
    get currentBackoffMs(): number {
        return this._currentBackoffMs;
    }

    // ---- Milestone 8 — reconnect hooks (private, exposed as
    //      __-prefixed for the Session state machine to call across
    //      module boundaries). ----

    /** @internal — Session's reconnect swaps the raw handle here. */
    __replaceRaw(newRaw: RawSubscription): void {
        this.raw = newRaw;
        this.closed = false;
    }
    /** @internal — Session's teardown marks this closed. */
    markClosed(): void {
        this.closed = true;
    }

    /**
     * Try to receive one sample, returning `undefined` if none is
     * buffered right now. Rarely useful directly — use the async
     * iterator instead. Exposed for consumers that need
     * fine-grained polling (e.g. driving from a UI event loop).
     */
    async nextSample(): Promise<Sample | undefined> {
        if (this.closed) return undefined;
        return await this.gate.runGuarded(
            'subscription.nextSample',
            async () => wrapAsync(async () => await this.raw.nextSample()),
        );
    }

    /**
     * Milestone 17-bc — drain up to `maxCount` currently-buffered
     * samples in a single wasm crossing. Returns immediately with
     * whatever is buffered right now; never waits for more. Returns
     * an empty array when nothing is ready (equivalent to
     * `nextSample() === undefined`).
     *
     * Motivation: M16-a friction #3 — the per-Session mutex plus
     * the wake-window bound (~800ms max) capped single-sample
     * throughput at ~10 samples/sec. Draining N samples in one
     * wasm crossing amortizes those costs across N, lifting the
     * ceiling by roughly N× for high-rate workloads.
     *
     * On pre-M17-bc runtimes that don't expose the batch WIT method,
     * falls back to looping `nextSample()` up to `maxCount` times.
     * The fallback loses the throughput unlock (one wasm crossing
     * per sample) but preserves API compatibility. A warning fires
     * once per Subscription to signal the mismatch.
     *
     * @example
     * ```ts
     * const sub = await sess.subscribe('demo/**');
     * for (;;) {
     *   const batch = await sub.nextSampleBatch(64);
     *   if (batch.length === 0) {
     *     await new Promise(r => setTimeout(r, 5));
     *     continue;
     *   }
     *   for (const s of batch) process(s);
     * }
     * ```
     */
    async nextSampleBatch(maxCount: number): Promise<Sample[]> {
        if (this.closed || maxCount <= 0) return [];
        if (typeof this.raw.nextSampleBatch === 'function') {
            const rawFn = this.raw.nextSampleBatch.bind(this.raw);
            try {
                return await this.gate.runGuarded(
                    'subscription.nextSampleBatch',
                    async () => await rawFn(maxCount),
                );
            } catch (e) {
                throw wrapSessionError(e);
            }
        }
        // Pre-M17-bc fallback: loop nextSample under a single mutex
        // acquisition so the drain is still atomic w.r.t. other
        // callers on the same Session. Bounded by maxCount so a
        // caller passing Infinity can't stall the mutex.
        if (!this.warnedNoBatch) {
            this.warnedNoBatch = true;
            // eslint-disable-next-line no-console
            console.warn(
                '[zenoh-wasm] Subscription.nextSampleBatch: raw runtime is pre-M17-bc; ' +
                'falling back to per-sample nextSample loop (no throughput unlock). ' +
                'Re-run regen-runtime.sh to enable batch drain.',
            );
        }
        try {
            return await this.gate.runGuarded(
                'subscription.nextSampleBatch [fallback]',
                async () => {
                    const out: Sample[] = [];
                    for (let i = 0; i < maxCount; i++) {
                        const s = await this.raw.nextSample();
                        if (!s) break;
                        out.push(s);
                    }
                    return out;
                },
            );
        } catch (e) {
            throw wrapSessionError(e);
        }
    }

    /**
     * Async-iterate over samples. Yields until `close()` is called
     * (or until the wrapped session closes).
     *
     * Milestone 17-bc — internally drains up to `batchSize` samples
     * per wasm crossing (default 64) and yields each one to the
     * consumer. Consumer code does NOT change — the for-await loop
     * still sees one sample at a time — but throughput ceiling
     * unlocks ~10× because each mutex acquire + JSPI boundary
     * crossing now amortizes across the whole batch.
     *
     * On pre-M17-bc runtimes the iterator falls back to per-sample
     * polling automatically (with the one-shot warning documented
     * on `nextSampleBatch`).
     *
     * @example
     * ```ts
     * const sub = await sess.subscribe('demo/**');
     * for await (const sample of sub) {
     *     console.log(sample.keyExpr, new TextDecoder().decode(sample.payload));
     *     if (someCondition) break;
     * }
     * await sub.close();
     * ```
     */
    async *[Symbol.asyncIterator](): AsyncIterator<Sample> {
        // M18: adaptive backoff on consecutive empty polls. Starts at
        // `pollIntervalMs` (default 5ms), doubles on each empty
        // polling cycle up to `adaptiveBackoffMaxMs` (default 200ms,
        // consumer-tunable via `OpenOptions.adaptiveBackoffMaxMs` or
        // per-subscription `SubscriptionOptions.adaptiveBackoffMaxMs`
        // as of M19). Resets to `pollIntervalMs` the moment a
        // non-empty batch arrives. Defense-in-depth against pump
        // starvation — a runaway sub that never sees samples
        // eventually stops hammering the mutex and the pump wins its
        // slot easily. See MAX_EMPTY_BACKOFF_MS doc-comment for design
        // rationale.
        //
        // M19: `adaptiveBackoffMaxMs === 0` disables adaptive backoff
        // — sleep exactly `pollIntervalMs` per empty poll (pre-M18
        // behaviour).
        let currentBackoffMs = this.pollIntervalMs;
        this._currentBackoffMs = currentBackoffMs;
        while (!this.closed) {
            let batch: Sample[];
            try {
                batch = await this.nextSampleBatch(this.batchSize);
            } catch (e) {
                throw wrapSessionError(e);
            }
            if (batch.length > 0) {
                currentBackoffMs = this.pollIntervalMs;
                this._currentBackoffMs = currentBackoffMs;
                for (const s of batch) {
                    yield s;
                    // Cooperative check: if the consumer called
                    // close() mid-batch, don't keep yielding after
                    // teardown. Prevents a slow consumer from
                    // observing samples the caller intended to
                    // stop draining.
                    if (this.closed) return;
                }
            } else {
                if (this.closed) break;
                await new Promise((r) => setTimeout(r, currentBackoffMs));
                if (this.adaptiveBackoffMaxMs > 0) {
                    currentBackoffMs = Math.min(currentBackoffMs * 2, this.adaptiveBackoffMaxMs);
                    this._currentBackoffMs = currentBackoffMs;
                }
            }
        }
    }

    /**
     * Milestone 17-bc — async-iterate over batches of samples.
     * Yields `Sample[]` chunks of up to `size` (default 64) per
     * tick; consumers who want to observe batch boundaries
     * explicitly (rate-limiting, bulk-insert into a downstream sink,
     * telemetry counters) can use this instead of the sample-at-a-
     * time iterator.
     *
     * Each yielded array is non-empty (empty polls are swallowed
     * with the same `pollIntervalMs` back-off the sample iterator
     * uses). The array is fresh — mutating it is safe; the
     * wrapper does not retain a reference.
     *
     * @example
     * ```ts
     * for await (const batch of sub.batchIterator(128)) {
     *     console.log(`got ${batch.length} samples in one crossing`);
     *     // bulk-process
     * }
     * ```
     */
    batchIterator(size: number = DEFAULT_BATCH_SIZE): AsyncIterable<Sample[]> {
        // eslint-disable-next-line @typescript-eslint/no-this-alias
        const self = this;
        const drainSize = Math.max(1, size);
        return {
            [Symbol.asyncIterator]: async function* (): AsyncIterator<Sample[]> {
                // M18 — adaptive backoff (same rationale as the
                // sample iterator; see that method's comment).
                // M19 — cap tunable per subscription / session.
                let currentBackoffMs = self.pollIntervalMs;
                self._currentBackoffMs = currentBackoffMs;
                while (!self.closed) {
                    let batch: Sample[];
                    try {
                        batch = await self.nextSampleBatch(drainSize);
                    } catch (e) {
                        throw wrapSessionError(e);
                    }
                    if (batch.length > 0) {
                        currentBackoffMs = self.pollIntervalMs;
                        self._currentBackoffMs = currentBackoffMs;
                        yield batch;
                    } else {
                        if (self.closed) break;
                        await new Promise((r) => setTimeout(r, currentBackoffMs));
                        if (self.adaptiveBackoffMaxMs > 0) {
                            currentBackoffMs = Math.min(currentBackoffMs * 2, self.adaptiveBackoffMaxMs);
                            self._currentBackoffMs = currentBackoffMs;
                        }
                    }
                }
            },
        };
    }

    /**
     * Close this subscription. Idempotent — second call is a no-op.
     * The underlying wasm resource is dropped; upstream Zenoh's own
     * Subscriber::Drop handles the undeclare.
     */
    async close(): Promise<void> {
        if (this.closed) return;
        this.closed = true;
        await this.gate.runGuarded(
            'subscription.close',
            async () => wrapAsync(async () => await this.raw.close()),
        );
    }

    /** True after `close()` (or session cascade) has torn this down. */
    get isClosed(): boolean {
        return this.closed;
    }
}
