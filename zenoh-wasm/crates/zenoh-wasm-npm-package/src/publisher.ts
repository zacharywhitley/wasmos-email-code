// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 44 — Publisher wrapper around the raw jco publisher
// resource. Unlike Subscription/Queryable, a publisher is not
// iterated — it's a factory for repeat put/delete on a fixed key
// expression, backed by upstream `zenoh::pubsub::Publisher` which
// caches the resolved WireExpr for cheaper per-publish cost than
// `session.put(keyExpr, ...)` repeated on the same key.
//
// Usage:
//
// ```ts
// const pub = await sess.declarePublisher('demo/telemetry');
// await pub.put(new TextEncoder().encode('hello'));
// await pub.put(new TextEncoder().encode('world'));
// await pub.delete();
// await pub.undeclare();
// ```
//
// Publisher-scoped builder options (congestion-control, priority,
// express, reliability, encoding, allowed-destination) are followup
// milestones.

import type { RawPublisher } from './raw.js';
import type { SessionGate } from './session.js';
import { MatchingListener } from './matching-listener.js';
import { wrapAsync, wrapSessionError } from './errors.js';

/**
 * @internal — no-op gate used when a Publisher is constructed
 * without a parent Session (test helpers). Real
 * `Session.declarePublisher` always supplies its own gate.
 */
const NOOP_GATE: SessionGate = {
    async runGuarded<T>(_label: string, fn: () => Promise<T>): Promise<T> {
        return fn();
    },
};

/**
 * A live Zenoh publisher. Cheaper than repeated `session.put(...)`
 * on the same key — upstream caches the resolved WireExpr.
 * `undeclare()` is idempotent; dropping the object without calling
 * `undeclare()` also undeclares (via the wrapped session's teardown
 * cascade + upstream `Publisher::Drop`), but explicit `undeclare()`
 * is preferred.
 */
export class Publisher {
    private raw: RawPublisher;
    private gate: SessionGate;
    private undeclared = false;

    /**
     * @internal — call `Session.declarePublisher(...)` instead.
     */
    constructor(raw: RawPublisher, gate: SessionGate = NOOP_GATE) {
        this.raw = raw;
        this.gate = gate;
    }

    /**
     * Milestone 62 — this publisher's key expression.
     */
    keyExpr(): string {
        if (this.undeclared || typeof this.raw.keyExpr !== 'function') {
            return '';
        }
        return this.raw.keyExpr();
    }

    /**
     * Milestone 62 — this publisher's EntityGlobalId as "zid/eid".
     */
    id(): string {
        if (this.undeclared || typeof this.raw.id !== 'function') {
            return '';
        }
        return this.raw.id();
    }

    /**
     * Publish a Put sample on this publisher's key. Awaits upstream
     * `Publisher::put(payload).await`. Rejects with a `SessionError`
     * on transport failure (session closed, key-expr rejected, etc.).
     *
     * Milestone 51 — optional per-call `attachment` + `encoding`
     * overrides. Publisher-scoped defaults (set at declare time)
     * still apply for priority / congestion-control / reliability /
     * express.
     */
    async put(
        payload: Uint8Array,
        options?: { attachment?: Uint8Array; encoding?: string },
    ): Promise<void> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Publisher already undeclared'));
        }
        if (options && (options.attachment !== undefined || options.encoding !== undefined)) {
            if (typeof this.raw.putWithOptions !== 'function') {
                throw new Error(
                    'publisher.put(payload, options) unavailable — wasm baseline predates M51.',
                );
            }
            return this.gate.runGuarded('publisher.put', async () =>
                wrapAsync(async () => await this.raw.putWithOptions!(
                    payload, options.attachment, options.encoding,
                )),
            );
        }
        return this.gate.runGuarded('publisher.put', async () =>
            wrapAsync(async () => await this.raw.put(payload)),
        );
    }

    /**
     * Publish a Delete sample on this publisher's key. Subscribers
     * receive a `Sample` with `kind: 'delete'` (upstream semantics).
     *
     * Milestone 51 — optional per-call `attachment`.
     */
    async delete(options?: { attachment?: Uint8Array }): Promise<void> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Publisher already undeclared'));
        }
        if (options?.attachment !== undefined) {
            if (typeof this.raw.deleteWithOptions !== 'function') {
                throw new Error(
                    'publisher.delete(options) unavailable — wasm baseline predates M51.',
                );
            }
            return this.gate.runGuarded('publisher.delete', async () =>
                wrapAsync(async () => await this.raw.deleteWithOptions!(options.attachment)),
            );
        }
        return this.gate.runGuarded('publisher.delete', async () =>
            wrapAsync(async () => await this.raw.delete()),
        );
    }

    /**
     * Milestone 54 — snapshot whether any subscriber is currently
     * matched on this publisher's key expression. Useful for skipping
     * expensive payload preparation when nobody's listening.
     */
    async matchingStatus(): Promise<boolean> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Publisher already undeclared'));
        }
        if (typeof this.raw.matchingStatus !== 'function') {
            throw new Error('publisher.matchingStatus unavailable — wasm baseline predates M54.');
        }
        return this.gate.runGuarded('publisher.matchingStatus', async () =>
            wrapAsync(async () => await this.raw.matchingStatus!()),
        );
    }

    /**
     * Milestone 67 — declare a matching-listener on this publisher.
     * Returns an async-iterable that yields the current matching
     * status each time it changes (`true` = at least one subscriber
     * exists, `false` = no subscribers).
     */
    async declareMatchingListener(): Promise<MatchingListener> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Publisher already undeclared'));
        }
        if (typeof this.raw.declareMatchingListener !== 'function') {
            throw new Error(
                'publisher.declareMatchingListener unavailable — wasm baseline predates M67.',
            );
        }
        const raw = await this.gate.runGuarded('publisher.declareMatchingListener', async () =>
            wrapAsync(async () => await this.raw.declareMatchingListener!()),
        );
        return new MatchingListener(raw);
    }

    /**
     * Explicit undeclare. Idempotent — second call is a no-op.
     * Dropping the object without calling `undeclare()` also
     * undeclares (via upstream's `Publisher::Drop`), but explicit
     * undeclare is preferred so the caller sees the completion.
     */
    async undeclare(): Promise<void> {
        if (this.undeclared) return;
        this.undeclared = true;
        return wrapAsync(async () => await this.raw.undeclare());
    }
}
