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
     * Publish a Put sample on this publisher's key. Awaits upstream
     * `Publisher::put(payload).await`. Rejects with a `SessionError`
     * on transport failure (session closed, key-expr rejected, etc.).
     */
    async put(payload: Uint8Array): Promise<void> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Publisher already undeclared'));
        }
        return this.gate.runGuarded('publisher.put', async () =>
            wrapAsync(async () => await this.raw.put(payload)),
        );
    }

    /**
     * Publish a Delete sample on this publisher's key. Subscribers
     * receive a `Sample` with `kind: 'delete'` (upstream semantics).
     */
    async delete(): Promise<void> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Publisher already undeclared'));
        }
        return this.gate.runGuarded('publisher.delete', async () =>
            wrapAsync(async () => await this.raw.delete()),
        );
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
