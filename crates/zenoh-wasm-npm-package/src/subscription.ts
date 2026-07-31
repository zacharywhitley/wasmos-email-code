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
        this.gate = gate;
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
     * Async-iterate over samples. Yields until `close()` is called
     * (or until the wrapped session closes). Each iteration awaits
     * at most one JSPI-suspending `nextSample` call plus a small
     * yield when the queue was empty.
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
        while (!this.closed) {
            let sample: Sample | undefined;
            try {
                sample = await this.gate.runGuarded(
                    'subscription.nextSample',
                    async () => await this.raw.nextSample(),
                );
            } catch (e) {
                throw wrapSessionError(e);
            }
            if (sample) {
                yield sample;
            } else {
                if (this.closed) break;
                await new Promise((r) => setTimeout(r, this.pollIntervalMs));
            }
        }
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
