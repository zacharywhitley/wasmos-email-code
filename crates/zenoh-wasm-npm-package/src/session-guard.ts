// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Implementation of the per-Session
// mutex guard (`runGuarded`) factored out of `session.ts`. Session
// class methods delegate here to keep the class shell small.

import { type MutexPriority } from './async-mutex.js';
import { ZenohSessionError } from './errors.js';
import type { Session } from './session.js';
import { getState } from './session-internal.js';

/**
 * @internal — see `Session.runGuarded`. Serializes `fn` behind
 * the per-Session mutex with fair-priority semantics; fires the
 * concurrency collision hook + strict-mode fail-fast + debug
 * warning as described in the class docstring.
 */
export function runGuardedImpl<T>(
    sess: Session,
    label: string,
    fn: () => Promise<T>,
    priority: MutexPriority,
): Promise<T> {
    const st = getState(sess);
    // M21 — observability hook. Fires BEFORE any strict-mode
    // throw so metrics are captured even when the caller sees the
    // exception. Deliberately independent of `debugConcurrency`:
    // consumers want structured metrics without the console
    // warnings, and vice versa. Errors from the handler are
    // swallowed to prevent an observability bug from stopping
    // real work.
    if (st.collisionHandler !== null && st.wasmMutex.busy) {
        try {
            st.collisionHandler({
                waiterLabel: label,
                holderLabel: st.wasmMutex.currentLabel,
                waiterPriority: priority,
                holderPriority: st.wasmMutex.currentPriority,
                timestampMs: Date.now(),
            });
        } catch { /* swallow observability-hook errors */ }
    }
    // Fast fail-fast path: strict mode + mutex already busy.
    //
    // M18: `system` priority (pump) never throws itself — a strict-
    // mode consumer wants the pump to keep running, otherwise the
    // session would stall on the first strict-mode throw. Strict
    // mode is for surfacing accidental consumer-side concurrency,
    // not for gating the internal scheduler.
    //
    // M19 — three modes:
    //   * 'off'      → skip the check.
    //   * 'all'      → throw whenever a NORMAL caller finds the
    //     mutex held (matches pre-M19 `true` — includes pump-vs-
    //     consumer collisions).
    //   * 'consumer' → throw only if a NORMAL caller finds ANOTHER
    //     NORMAL caller holding the mutex. Consumer-vs-pump
    //     collisions pass through and queue normally.
    // Under both modes, the caller itself must not be `system`
    // priority — system callers never throw.
    if (
        st.strictConcurrencyMode !== 'off'
        && priority !== 'system'
        && st.wasmMutex.busy
    ) {
        // In 'consumer' mode, don't throw if the current holder
        // is a system-priority caller (i.e. the pump).
        const holderIsSystem = st.wasmMutex.currentPriority === 'system';
        const shouldThrow = st.strictConcurrencyMode === 'all'
            || (st.strictConcurrencyMode === 'consumer' && !holderIsSystem);
        if (shouldThrow) {
            throw new ZenohSessionError(
                'other',
                `strict-concurrency: ${label} rejected — mutex held by ${st.wasmMutex.currentLabel ?? '(unknown)'}`,
                null,
            );
        }
    }
    const onQueued = st.debugConcurrency
        ? (holderLabel: string | null) => {
            // Single line, prefixed for easy grep; use console.warn
            // (not error — the queue-then-run behavior is correct,
            // just informative).
            // eslint-disable-next-line no-console
            console.warn(
                `[zenoh-wasm] concurrent call queued: ${label} waiting for ${holderLabel ?? '(unknown)'} to complete`,
            );
        }
        : undefined;
    return st.wasmMutex.runExclusiveWithPriority(fn, priority, onQueued, label);
}
