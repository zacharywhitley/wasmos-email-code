// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Queryable — async-iterable wrapper around the raw jco queryable
// resource. Same shape as Subscription:
//
//   * The raw surface is poll-based: `nextQuery()` returns
//     `Promise<RawQuery | undefined>`.
//   * The async iterator hides the poll loop; consumers write:
//
// ```ts
// const queryable = await sess.declareQueryable('demo/query/*');
// for await (const query of queryable) {
//     await query.reply('pong', 'text/plain');
//     query.finish();
// }
// await queryable.close();
// ```
//
// Poll interval defaults to 5 ms (see DEFAULT_POLL_INTERVAL_MS below),
// overridable via `Session.declareQueryable(keyExpr, { pollIntervalMs })`.

import type { RawQueryable } from './raw.js';
import { Query } from './query.js';
import { wrapAsync, wrapSessionError } from './errors.js';

const DEFAULT_POLL_INTERVAL_MS = 5;

/** Options for a queryable's iteration loop. */
export interface QueryableOptions {
    /**
     * Milliseconds to wait between empty polls. Default 5. Same
     * trade-off as `SubscriptionOptions.pollIntervalMs`: lower is more
     * responsive but more CPU; higher is less CPU but more latency.
     */
    pollIntervalMs?: number;
}

/**
 * A live Zenoh queryable. Async-iterable — call
 * `for await (const q of queryable)` to consume inbound queries.
 * `close()` is idempotent; dropping the object without calling
 * `close()` also undeclares (via the wrapped session's teardown
 * cascade + upstream Queryable::Drop), but explicit close is
 * preferred.
 *
 * @example
 * ```ts
 * const queryable = await sess.declareQueryable('demo/query/*');
 * for await (const query of queryable) {
 *     console.log(`query on ${query.keyExpr}`);
 *     await query.reply(`answer for ${query.keyExpr}`, 'text/plain');
 *     query.finish();
 *     break; // one query is enough for hello-world
 * }
 * await queryable.close();
 * ```
 */
export class Queryable implements AsyncIterable<Query> {
    /** @internal — kept for downstream escape-hatches. */
    readonly raw: RawQueryable;
    private closed = false;
    private readonly pollIntervalMs: number;

    /** @internal — do not construct directly; use `Session.declareQueryable`. */
    constructor(raw: RawQueryable, opts: QueryableOptions = {}) {
        this.raw = raw;
        this.pollIntervalMs = opts.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
    }

    /**
     * Try to receive one query, returning `undefined` if none is
     * buffered right now. Rarely useful directly — use the async
     * iterator instead. Exposed for consumers that need fine-grained
     * polling.
     */
    async nextQuery(): Promise<Query | undefined> {
        if (this.closed) return undefined;
        const raw = await wrapAsync(async () => await this.raw.nextQuery());
        if (!raw) return undefined;
        return await Query.fromRaw(raw);
    }

    /**
     * Async-iterate over inbound queries. Yields until `close()` is
     * called (or until the wrapped session closes). Each iteration
     * awaits at most one JSPI-suspending `nextQuery` call plus a small
     * yield when the queue was empty.
     *
     * Each yielded `Query` is independent — the caller may reply on
     * queries out of order and hold references across iterations
     * (upstream's Query is Clone + Send + Sync).
     */
    async *[Symbol.asyncIterator](): AsyncIterator<Query> {
        while (!this.closed) {
            let raw;
            try {
                raw = await this.raw.nextQuery();
            } catch (e) {
                throw wrapSessionError(e);
            }
            if (raw) {
                yield await Query.fromRaw(raw);
            } else {
                if (this.closed) break;
                await new Promise((r) => setTimeout(r, this.pollIntervalMs));
            }
        }
    }

    /**
     * Close (undeclare) this queryable. Idempotent — second call is a
     * no-op. The underlying wasm resource is dropped; upstream Zenoh's
     * Queryable::Drop handles the undeclare.
     */
    async close(): Promise<void> {
        if (this.closed) return;
        this.closed = true;
        await wrapAsync(async () => await this.raw.close());
    }

    /** True after `close()` (or session cascade) has torn this down. */
    get isClosed(): boolean {
        return this.closed;
    }
}
