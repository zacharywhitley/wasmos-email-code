// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// ReplyStream — async-iterable wrapper around the raw jco reply-stream
// resource returned by `session.get(...)`. Same shape as Subscription
// and Queryable:
//
// ```ts
// const replies = await sess.get('demo/query/*');
// for await (const reply of replies) {
//     if (reply.ok) {
//         console.log(`reply on ${reply.ok.keyExpr}: ${payloadAsString(reply.ok)}`);
//     } else if (reply.err) {
//         console.warn(`reply error: ${reply.err.message}`);
//     }
// }
// ```
//
// Each entry is a `Reply` — a `{ ok?: Sample, err?: ReplyErr }` envelope
// mirroring the WIT `reply-result` variant. Exactly one of `ok`/`err`
// is set on each entry (never both, never neither).
//
// Milestone 58 — `err` is a full `ReplyErr` record carrying payload +
// encoding + UTF-8-decoded `message`. Previous versions exposed only
// the message string.
//
// Milestone 75 — `ok` IS a `Sample` at the WIT boundary now (the
// duplicate `record reply` collapsed into `sample`). The wrapper's
// `Reply.ok?: Sample` field already had this shape; the M75 change
// aligns the underlying wasm ABI so raw callers of `next-reply` see a
// full sample with `kind` / `express` / `priority` / `congestion-
// control` populated as well.

import type { RawReplyResult, RawReplyStream } from './raw.js';
import type { Sample } from './sample.js';
import type { SessionGate } from './session.js';
import { wrapAsync, wrapSessionError } from './errors.js';

/**
 * @internal — no-op gate used when a ReplyStream is constructed
 * without a parent Session (test helpers, adapters). Real
 * `Session.get` always supplies a gate.
 */
const NOOP_GATE: SessionGate = {
    async runGuarded<T>(_label: string, fn: () => Promise<T>): Promise<T> {
        return fn();
    },
};

const DEFAULT_POLL_INTERVAL_MS = 5;

/**
 * One entry in a reply stream — either a successful `Sample` reply
 * from a queryable, or an error reply.
 *
 * Exactly one of `ok` / `err` is set on any given entry (matches the
 * WIT `reply-result` variant). Callers pattern-match:
 *
 * ```ts
 * for await (const reply of replies) {
 *     if (reply.ok) { ... }        // success case
 *     else if (reply.err) { ... }  // error case (string message)
 * }
 * ```
 */
/**
 * Milestone 58 — full reply-error record. UTF-8-decoded `message` is
 * always populated (with a `<N bytes, non-utf8 payload>` sentinel for
 * non-UTF-8 payloads); `payload` + `encoding` are the raw form as
 * sent by the queryable, useful for JSON / protobuf / etc.
 */
export interface ReplyErr {
    payload: Uint8Array;
    encoding: string;
    message: string;
}

export interface Reply {
    /**
     * The successful reply. Field shape mirrors `Sample` exactly —
     * upstream `Reply::result()` returns `Result<&Sample, ...>`. The
     * key expression is the queryable's own key (upstream convention).
     */
    ok?: Sample;
    /**
     * Milestone 58 — full reply-error record. Populated when the
     * queryable called `query.replyError(msg)`.
     */
    err?: ReplyErr;
}

/** Options for a reply stream's iteration loop. */
export interface ReplyStreamOptions {
    /**
     * Milliseconds to wait between empty polls. Default 5. Same
     * trade-off as `SubscriptionOptions.pollIntervalMs`.
     */
    pollIntervalMs?: number;
}

/**
 * The reply stream for a `session.get(...)` call. Async-iterable.
 * A single-reply queryable yields one entry then the stream stays
 * empty; the iterator loops until `close()` is called or the wrapped
 * session closes.
 *
 * @example
 * ```ts
 * const replies = await sess.get('demo/query/*', undefined, {
 *     consolidation: 'none',
 * });
 * for await (const reply of replies) {
 *     if (reply.ok) {
 *         console.log(reply.ok.keyExpr, payloadAsString(reply.ok));
 *     } else {
 *         console.warn('err:', reply.err);
 *     }
 * }
 * await replies.close();
 * ```
 */
export class ReplyStream implements AsyncIterable<Reply> {
    /** @internal — kept for downstream escape-hatches. */
    readonly raw: RawReplyStream;
    private closed = false;
    private readonly pollIntervalMs: number;
    /**
     * @internal — the parent Session's `runGuarded` hook. Every
     * `nextReply` and `close` call this stream makes into wasm
     * flows through the same per-Session mutex. See
     * docs/milestone-10-interim-concurrency-guard.md.
     */
    private readonly gate: SessionGate;

    /** @internal — do not construct directly; use `Session.get`. */
    constructor(raw: RawReplyStream, opts: ReplyStreamOptions = {}, gate: SessionGate = NOOP_GATE) {
        this.raw = raw;
        this.pollIntervalMs = opts.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
        this.gate = gate;
    }

    /**
     * Try to receive one reply, returning `undefined` if none is
     * buffered right now. Rarely useful directly — use the async
     * iterator instead.
     */
    async nextReply(): Promise<Reply | undefined> {
        if (this.closed) return undefined;
        const raw = await this.gate.runGuarded(
            'replyStream.nextReply',
            async () => wrapAsync(async () => await this.raw.nextReply()),
        );
        if (!raw) return undefined;
        return normalizeReplyResult(raw);
    }

    /**
     * Async-iterate over inbound replies. Yields until `close()` is
     * called or the underlying stream drains permanently. See
     * `Reply` for the entry shape.
     */
    async *[Symbol.asyncIterator](): AsyncIterator<Reply> {
        while (!this.closed) {
            let raw;
            try {
                raw = await this.gate.runGuarded(
                    'replyStream.nextReply',
                    async () => await this.raw.nextReply(),
                );
            } catch (e) {
                throw wrapSessionError(e);
            }
            if (raw) {
                yield normalizeReplyResult(raw);
            } else {
                if (this.closed) break;
                await new Promise((r) => setTimeout(r, this.pollIntervalMs));
            }
        }
    }

    /**
     * Close this reply stream. Idempotent — second call is a no-op.
     * The underlying wasm resource is dropped; the reply channel on
     * the guest side is torn down.
     */
    async close(): Promise<void> {
        if (this.closed) return;
        this.closed = true;
        await this.gate.runGuarded(
            'replyStream.close',
            async () => wrapAsync(async () => await this.raw.close()),
        );
    }

    /** True after `close()` (or session cascade) has torn this down. */
    get isClosed(): boolean {
        return this.closed;
    }
}

/**
 * Convert a raw jco reply-result (WIT variant `{ tag: 'ok' | 'err',
 * val: ... }`) into the ergonomic `Reply` envelope.
 */
function normalizeReplyResult(raw: RawReplyResult): Reply {
    if (raw.tag === 'ok') {
        return { ok: raw.val };
    }
    // tag === 'err'
    return { err: raw.val };
}
