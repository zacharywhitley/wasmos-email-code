// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Query — one inbound query delivered to a queryable. Wraps the raw
// jco `Query` resource with an ergonomic surface:
//
//   * Property accessors instead of function calls (jco emits
//     `query.keyExpr()` / `query.parameters()` / `query.payload()` /
//     `query.encoding()` as zero-arg async methods; we resolve them at
//     construction so consumers read them as plain fields).
//   * `reply(payload, encoding?)` accepts `Uint8Array | string` (strings
//     are UTF-8 encoded via TextEncoder).
//   * `finish()` is idempotent (like `close()` on Subscription): safe
//     to call more than once, no-op after the first call, and also runs
//     on Drop via `[Symbol.dispose]` (if the caller uses `using`).
//   * Errors are wrapped as `ZenohSessionError` — same taxonomy as the
//     rest of the wrapper.
//
// See the WIT `query` resource in wit/session.wit and the M7-get
// landing doc (docs/milestone-7-get-queryable.md §5 — Upstream Zenoh
// API mapping) for the raw shape.

import type { RawQuery } from './raw.js';
import type { SessionGate } from './session.js';
import { wrapAsync, ZenohSessionError } from './errors.js';

/**
 * @internal — no-op gate used when a Query is constructed without a
 * parent Session (test helpers, adapters). Real `Query.fromRaw`
 * callers (i.e. `Queryable`) always supply a gate threaded down
 * from `Session.declareQueryable`.
 */
const NOOP_GATE: SessionGate = {
    async runGuarded<T>(_label: string, fn: () => Promise<T>): Promise<T> {
        return fn();
    },
};

/**
 * One inbound query delivered to a queryable. Property fields
 * (`keyExpr`, `parameters`, `payload`, `encoding`) are snapshotted at
 * construction time from the raw jco resource; `reply` / `replyError`
 * dispatch back into the raw resource.
 *
 * @example
 * ```ts
 * const q = await queryable[Symbol.asyncIterator]().next();
 * if (!q.done) {
 *     const query = q.value;
 *     console.log(`query on ${query.keyExpr} params=${query.parameters}`);
 *     await query.reply('pong', 'text/plain');
 *     query.finish();
 * }
 * ```
 */
export class Query {
    /** @internal — kept for advanced escape hatches. */
    readonly raw: RawQuery;
    /**
     * The concrete key expression this query addresses. May differ from
     * the queryable's own key expression (which can be a glob).
     */
    readonly keyExpr: string;
    /**
     * Selector parameters (the `?…` suffix of a Zenoh selector, empty
     * when none). Parse as URL-form.
     */
    readonly parameters: string;
    /**
     * Query payload, or `undefined` for payloadless GETs (the common
     * case for KV-shaped queries).
     */
    readonly payload?: Uint8Array;
    /**
     * Encoding of the payload the querier advertised, or `undefined`
     * when the querier didn't set one OR the query has no payload.
     */
    readonly encoding?: string;

    private finished = false;
    /**
     * @internal — the parent Session's `runGuarded` hook so
     * `reply`/`replyError` calls into wasm serialize through the
     * same per-Session mutex as `nextSample`/`nextQuery`/`nextReply`.
     * See docs/milestone-10-interim-concurrency-guard.md.
     */
    private readonly gate: SessionGate;

    /** @internal — construct via `Query.fromRaw`. */
    private constructor(
        raw: RawQuery,
        keyExpr: string,
        parameters: string,
        payload: Uint8Array | undefined,
        encoding: string | undefined,
        gate: SessionGate,
    ) {
        this.raw = raw;
        this.keyExpr = keyExpr;
        this.parameters = parameters;
        this.payload = payload;
        this.encoding = encoding;
        this.gate = gate;
    }

    /**
     * @internal — resolve the raw resource's accessor methods and
     * return a fully-populated `Query`. Called by `Queryable`'s async
     * iterator so consumers read fields synchronously.
     *
     * The four accessor methods (`keyExpr` / `parameters` / `payload`
     * / `encoding`) are sync on the WIT side (see raw.ts JSDoc), so
     * they don't need mutex guarding — `Promise.all` here is only
     * defensive in case a future WIT extension promotes any of them
     * to async.
     */
    static async fromRaw(raw: RawQuery, gate: SessionGate = NOOP_GATE): Promise<Query> {
        const [keyExpr, parameters, payload, encoding] = await Promise.all([
            raw.keyExpr(),
            raw.parameters(),
            raw.payload(),
            raw.encoding(),
        ]);
        return new Query(raw, keyExpr, parameters, payload, encoding, gate);
    }

    /**
     * Send one successful reply to the querier. Multiple calls
     * allowed; each becomes a separate `Reply` on the querier's
     * reply stream. Strings are UTF-8 encoded via TextEncoder.
     *
     * The reply is sent on the query's own key expression (upstream
     * convention — the querier sees `reply.keyExpr === query.keyExpr`).
     *
     * @throws ZenohSessionError if the query has already been finished
     * or the underlying send fails.
     */
    async reply(
        payload: Uint8Array | string,
        encoding = '',
        options?: {
            /** Milestone 52 — user-attachment on the reply. */
            attachment?: Uint8Array;
            /** Milestone 52 — express (bypass batcher). */
            express?: boolean;
            /** M68 — timestamp override; obtain from `sess.newTimestamp()`. */
            timestamp?: import('./raw.js').RawTimestamp;
        },
    ): Promise<void> {
        if (this.finished) {
            throw new ZenohSessionError('already-closed', 'query already finished', null);
        }
        const bytes = typeof payload === 'string'
            ? new TextEncoder().encode(payload)
            : payload;
        // Route through with-options variant when any extended option
        // is set; otherwise plain M7 reply path.
        if (options && (options.attachment !== undefined
            || options.express !== undefined
            || options.timestamp !== undefined)) {
            if (typeof this.raw.replyWithOptions !== 'function') {
                throw new Error(
                    'query.reply(options) unavailable — wasm baseline predates M52.',
                );
            }
            await this.gate.runGuarded(
                `query.reply(${this.keyExpr}) [with-options]`,
                async () => wrapAsync(async () => await this.raw.replyWithOptions!(
                    this.keyExpr, bytes, encoding || undefined,
                    options.attachment, options.express, options.timestamp,
                )),
            );
            return;
        }
        await this.gate.runGuarded(
            `query.reply(${this.keyExpr})`,
            async () => wrapAsync(async () => await this.raw.reply(this.keyExpr, bytes, encoding)),
        );
    }

    /**
     * Milestone 52 — send a Delete reply. Semantically distinct from
     * `reply` with an empty payload — signals absence of a value.
     */
    async replyDel(options?: { attachment?: Uint8Array }): Promise<void> {
        if (this.finished) {
            throw new ZenohSessionError('already-closed', 'query already finished', null);
        }
        if (typeof this.raw.replyDel !== 'function') {
            throw new Error('query.replyDel unavailable — wasm baseline predates M52.');
        }
        await this.gate.runGuarded(
            `query.replyDel(${this.keyExpr})`,
            async () => wrapAsync(async () => await this.raw.replyDel!(this.keyExpr, options?.attachment)),
        );
    }

    /**
     * Send one error reply to the querier. The `message` is
     * UTF-8-encoded as the reply-error payload; the querier sees this
     * on the reply stream as `{ err: message }`.
     *
     * @throws ZenohSessionError if the query has already been finished
     * or the underlying send fails.
     */
    async replyError(message: string, options?: { encoding?: string }): Promise<void> {
        if (this.finished) {
            throw new ZenohSessionError('already-closed', 'query already finished', null);
        }
        if (options?.encoding !== undefined) {
            if (typeof this.raw.replyErrorWithEncoding !== 'function') {
                throw new Error('query.replyError(options) unavailable — wasm baseline predates M52.');
            }
            await this.gate.runGuarded(
                `query.replyError(${this.keyExpr})`,
                async () => wrapAsync(async () => await this.raw.replyErrorWithEncoding!(message, options.encoding)),
            );
            return;
        }
        await this.gate.runGuarded(
            `query.replyError(${this.keyExpr})`,
            async () => wrapAsync(async () => await this.raw.replyError(message)),
        );
    }

    /**
     * Explicit finalization — signals "no more replies coming".
     * Idempotent; safe to call multiple times. Also runs on Drop via
     * `[Symbol.dispose]` if the caller opts into the explicit resource
     * management proposal (`using` keyword).
     *
     * Upstream's Query has no observable finalize step today — this is
     * a no-op on the wire, kept for callers that want an explicit
     * "done replying" signal and to leave room for a future upstream
     * semantics change without an ABI break.
     */
    finish(): void {
        if (this.finished) return;
        this.finished = true;
        // Fire-and-forget: raw.finish() is a synchronous drop under
        // jco, no need to await.
        try {
            this.raw.finish();
        } catch {
            // Swallow — finish is idempotent and best-effort.
        }
    }

    /** True after `finish()` has been called. */
    get isFinished(): boolean {
        return this.finished;
    }
}
