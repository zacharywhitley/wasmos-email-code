// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Close methods on `Session`: close +
// closeAsync + closeWithAck. Extracted from the historical
// `session.ts` so the class shell stays under 1000 lines.

import { wrapAsync, ZenohSessionError } from './errors.js';
import type { Session } from './session.js';
import type { SubscriptionInternal } from './session-types.js';
import { getState } from './session-internal.js';
import {
    raceWithTimeout,
    randomAckToken,
    TIMEOUT_SENTINEL,
} from './session-helpers.js';
import { stopPumpImpl } from './session-reconnect.js';

/** @internal — see `Session.close`. */
export async function closeImpl(sess: Session): Promise<void> {
    const st = getState(sess);
    if (st.state === 'closed') return;
    st.state = 'closed';
    // M14 — stop the pump loop first so the interval doesn't
    // fire a `raw.pump(...)` against a torn-down session.
    stopPumpImpl(sess);
    st.subscriptions.forEach((s) => (s as unknown as SubscriptionInternal).markClosed?.());
    st.subscriptions.clear();
    // Route through the mutex so a pending nextSample/nextQuery
    // on the same session doesn't stomp on the close call.
    await sess.runGuarded(
        'session.close',
        async () => wrapAsync(async () => await sess.raw.close()),
    );
}

/** @internal — see `Session.closeAsync`. */
export async function closeAsyncImpl(sess: Session, timeoutMs = 0): Promise<void> {
    const st = getState(sess);
    if (st.state === 'closed') return;
    st.state = 'closed';
    // M14 — stop the pump loop first (see close() note above).
    stopPumpImpl(sess);
    st.subscriptions.forEach((s) => (s as unknown as SubscriptionInternal).markClosed?.());
    st.subscriptions.clear();
    if (typeof sess.raw.closeAsync === 'function') {
        const rawFn = sess.raw.closeAsync.bind(sess.raw);
        await sess.runGuarded(
            `session.closeAsync(${timeoutMs})`,
            async () => wrapAsync(async () => await rawFn(timeoutMs)),
        );
    } else {
        await sess.runGuarded(
            'session.close (closeAsync-fallback)',
            async () => wrapAsync(async () => await sess.raw.close()),
        );
    }
}

/** @internal — see `Session.closeWithAck`. */
export async function closeWithAckImpl(
    sess: Session,
    options: {
        peerKey: string;
        timeoutMs?: number;
        payload?: Uint8Array | string;
        closeTimeoutMs?: number;
    },
): Promise<{ ackObserved: boolean }> {
    const timeoutMs = options.timeoutMs && options.timeoutMs > 0
        ? options.timeoutMs
        : 5000;
    const closeTimeoutMs = options.closeTimeoutMs ?? timeoutMs;
    const payload = options.payload ?? randomAckToken();

    // Issue the query. consolidation: 'none' — we want the raw
    // reply from any single matching queryable, no consolidation
    // step (see docs/milestone-7-get-queryable.md §6).
    const replies = await sess.get(options.peerKey, payload, {
        consolidation: 'none',
    });

    // Race nextReply() against the timer. First `ok` reply wins.
    // `err` replies reset the loop — the peer's queryable
    // rejected this specific query but is still alive.
    try {
        const deadline = Date.now() + timeoutMs;
        for (;;) {
            const remaining = deadline - Date.now();
            if (remaining <= 0) {
                throw new ZenohSessionError(
                    'close-ack-timeout',
                    `no reply on ${options.peerKey} within ${timeoutMs}ms`,
                    null,
                );
            }
            const reply = await raceWithTimeout(
                replies.nextReply(),
                remaining,
            );
            if (reply === TIMEOUT_SENTINEL) {
                throw new ZenohSessionError(
                    'close-ack-timeout',
                    `no reply on ${options.peerKey} within ${timeoutMs}ms`,
                    null,
                );
            }
            if (!reply) {
                // Empty poll — reply stream not yet closed but no
                // reply buffered. Yield to the event loop briefly
                // so we don't spin.
                await new Promise((r) => setTimeout(r, 5));
                continue;
            }
            if (reply.ok) {
                // Peer confirmed reachable — close and return.
                break;
            }
            // `err` reply: peer's queryable rejected. Keep
            // waiting for a subsequent `ok` (some deployments
            // may reply-error briefly during a graceful drain
            // then follow with a final ok).
        }
    } finally {
        // Always drain the reply stream — the underlying resource
        // must be dropped even on timeout to avoid leaking.
        try { await replies.close(); } catch { /* ignore */ }
    }

    await sess.closeAsync(closeTimeoutMs);
    return { ackObserved: true };
}
