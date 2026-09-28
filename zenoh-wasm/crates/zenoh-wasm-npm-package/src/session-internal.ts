// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. WeakMap-based internal state store
// for `Session`. The per-concern impl modules (`session-put`,
// `session-reconnect`, ...) call `getState(sess)` to read mutable
// state without needing access to the private fields of the
// `Session` class. Session's public .d.ts stays clean — the state
// is not visible to consumers.

import { AsyncMutex } from './async-mutex.js';
import type {
    ConcurrencyCollisionHandler,
    DisconnectHandler,
    OpenSnapshot,
    ReconnectHandler,
    ReplayHandler,
    SessionState,
} from './session-types.js';
import type { Subscription } from './subscription.js';

/**
 * @internal — full internal-state carrier for a `Session`. Owned by
 * `Session` via the module-scoped `internalStates` WeakMap. All
 * fields are mutable so per-concern impl modules can update them
 * without needing to reach back through the class.
 */
export interface SessionInternalState {
    state: SessionState;
    snapshot: OpenSnapshot;
    /** subscriptions live here so the reconnect state machine can re-declare each on reopen. */
    readonly subscriptions: Set<Subscription>;
    disconnectHandlers: DisconnectHandler[];
    reconnectHandlers: ReconnectHandler[];
    replayHandlers: ReplayHandler[];
    /**
     * M18 replay cursor. Persists across reconnects; updated by
     * `onReplay` callback return values. Initial value comes from
     * `ReplayQueryableConfig.initialCursor` (default '0').
     */
    replayCursor: string;
    reconnectInFlight: Promise<void> | null;
    /**
     * Per-Session async mutex serializing every wasm crossing (see
     * docs/milestone-10-interim-concurrency-guard.md). All raw.*
     * calls flow through `runGuarded`, which acquires this.
     */
    readonly wasmMutex: AsyncMutex;
    /** mirror of `options.debugConcurrency` after `open`. */
    debugConcurrency: boolean;
    /**
     * M21 — mirror of `options.onConcurrencyCollision` after
     * `open`. Fired from `runGuarded` on every contested acquire;
     * may also be set at runtime via
     * `setConcurrencyCollisionHandler`. `null` when no handler is
     * installed (the hot path skips the whole notification block).
     */
    collisionHandler: ConcurrencyCollisionHandler | null;
    /**
     * Mirror of `options.strictConcurrency` after `open`. Mutable at
     * runtime via `setStrictConcurrency`.
     */
    strictConcurrencyMode: 'off' | 'consumer' | 'all';
    /**
     * M19 — override for the adaptive-backoff cap on subscription
     * iterators (in ms).
     */
    adaptiveBackoffMaxMs?: number;
    /**
     * M14 pump handle. `setInterval` returned handle for the
     * persistent Application-scheduler pump. Cleared on close so we
     * don't leak the interval past session teardown.
     */
    pumpInterval: ReturnType<typeof setInterval> | null;
    /**
     * M18 pump-in-flight guard. True while a pump acquire is either
     * queued or actively running.
     */
    pumpInFlight: boolean;
    /** M17-bc — one-shot warn flag for putStats fallback. */
    warnedNoPutStats: boolean;
    /** M21 — one-shot warn flag for resetPutStats fallback. */
    warnedNoResetPutStats: boolean;
    /** M23 — one-shot warn flag for resetPutStatsAtEpoch fallback. */
    warnedNoResetPutStatsAtEpoch: boolean;
    /** M29 — one-shot warn flag for updateConfig fallback. */
    warnedNoUpdateConfig: boolean;
    /** M30 — one-shot warn flag for putWithOptions fallback. */
    warnedNoPutWithOptions: boolean;
}

/**
 * @internal — Session type reference used only for the WeakMap key.
 * Kept as `object` at the WeakMap level to break the type-import
 * cycle with `session.ts`.
 */
const internalStates: WeakMap<object, SessionInternalState> = new WeakMap();

/** @internal — install the internal-state record for a fresh Session. */
export function installState(sess: object, state: SessionInternalState): void {
    internalStates.set(sess, state);
}

/**
 * @internal — read the internal state for a Session. Throws if the
 * session was constructed outside the wrapper (should be impossible
 * — `Session.open` is the only construction path).
 */
export function getState(sess: object): SessionInternalState {
    const st = internalStates.get(sess);
    if (!st) {
        throw new Error('zenoh-wasm: Session internal state missing (constructed outside Session.open?)');
    }
    return st;
}
