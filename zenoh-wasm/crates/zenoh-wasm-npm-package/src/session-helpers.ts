// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Pure stateless helpers factored out
// of the historical `session.ts`. Nothing here touches Session state
// — every function is idempotent and has no side effects beyond its
// return value (or, for `raceWithTimeout`, its scheduled timer).

import { ZenohSessionError } from './errors.js';
import { isRawConfig, type RawConfig, type SessionConfig } from './config.js';
import type { RawCongestionControl } from './raw.js';
import type { CongestionControl, OpenOptions, SessionState } from './session-types.js';

/**
 * @internal — normalize the `strictConcurrency` option value into the
 * Session's internal 3-state enum. See `OpenOptions.strictConcurrency`
 * for the design rationale.
 */
export function normalizeStrictConcurrency(
    v: boolean | 'consumer' | 'all' | undefined,
): 'off' | 'consumer' | 'all' {
    if (v === true || v === 'all') return 'all';
    if (v === 'consumer') return 'consumer';
    return 'off';
}

/**
 * @internal — resolve the effective pump-default for a given
 * `Session.open` invocation. See the M16-c comment inside
 * `Session.open` for the rationale table.
 *
 *   * explicit `pump === false` → OFF (opt-out wins).
 *   * explicit `pump === true`  → ON  (opt-in wins).
 *   * any mode + unset          → ON  (the common case, and now the
 *                                 default for router mode too — see
 *                                 M26 note below).
 *
 * ## M26 update — router mode defaults pump ON
 *
 * Pre-M26 the heuristic left `mode: 'router'` at OFF on the theory
 * that "router-in-wasm is unusual; if someone builds a router on
 * wasm they'll be doing their own scheduling." Patch 0038 (wasm
 * `WhatAmI::Router`) makes router mode a first-class wasm topology
 * for browser Chord multi-hop routing (docs/milestone-26-wasm-
 * router.md). Router HAT's linkstate flooder + per-region
 * `TreesComputationWorker` are spawned onto `ZRuntime::Net`, which
 * patch 0022's `wasm_default_handover` routes to `Application`;
 * without the pump those tasks enqueue and never poll, and the
 * router-mode session hangs at exactly the same point peer-mode
 * would without its pump. The distinction between peer-mode wasm
 * and router-mode wasm is now cosmetic on the pump axis — both need
 * Application driven by `session.pump`.
 */
export function decidePumpDefault(
    config: SessionConfig | RawConfig,
    options: OpenOptions,
): boolean {
    if (options.pump === true) return true;
    if (options.pump === false) return false;
    // Auto-detect from mode. M26: router mode now defaults ON, same
    // as client and peer. See doc comment above for the rationale.
    let mode: string | undefined;
    if (isRawConfig(config)) {
        try {
            const parsed = JSON.parse(config.configJson5) as { mode?: string };
            mode = parsed.mode;
        } catch {
            mode = undefined;
        }
    } else {
        mode = config.mode;
    }
    // Any known mode (client / peer / router) defaults ON. Unset →
    // ON (client-ish default). Only an explicit `pump: false` opts
    // out of the pump.
    void mode; // pump default no longer branches on mode after M26
    return true;
}

/**
 * @internal — Milestone 30-wit-observability — coerce the wrapper's
 * `CongestionControl` shape (a plain string OR `{blockFirst: number}`)
 * into the raw jco variant shape (`{tag: 'block'|'drop'|'block-first',
 * val?: number}`).
 *
 * The `blockFirst` value is passed through as-is. Upstream 1.9.0
 * does not consume it (the wait budget lives on the transport
 * manager) but the ABI carries it so a future upstream extension
 * lands without a wrapper bump. `blockFirst` accepts any finite
 * non-negative number; the raw side accepts `u32`, so values above
 * `Number.MAX_SAFE_INTEGER` or negative get clamped to `0` here so
 * they don't overflow the `u32` cast at the WIT boundary.
 */
export function congestionToRaw(cc: CongestionControl): RawCongestionControl {
    if (cc === 'block') return { tag: 'block' };
    if (cc === 'drop') return { tag: 'drop' };
    if (typeof cc === 'object' && cc !== null && 'blockFirst' in cc) {
        const v = cc.blockFirst;
        const clamped = Number.isFinite(v) && v >= 0
            ? Math.min(Math.trunc(v), 0xffff_ffff)
            : 0;
        return { tag: 'block-first', val: clamped };
    }
    // Unreachable under the exported type; kept as a defensive
    // fallback so a caller who bypasses TS still gets a sane raw
    // shape rather than an ABI panic.
    return { tag: 'drop' };
}

/**
 * @internal — sentinel used by `raceWithTimeout` to distinguish
 * "the timer fired" from "the promise resolved with undefined".
 */
export const TIMEOUT_SENTINEL: unique symbol = Symbol('close-ack-timeout');

/**
 * @internal — race a promise against a timer. Returns the promise's
 * resolved value if it wins, or `TIMEOUT_SENTINEL` if the timer wins.
 * Never rejects (a rejecting inner promise propagates via the
 * returned promise's rejection).
 *
 * NB: the loser is NOT cancelled — jco's raw poll methods can't be
 * cancelled anyway. On timeout, the abandoned nextReply() continues
 * running in the background until the reply stream is closed by the
 * caller (which happens in the `finally` block of closeWithAck).
 */
export function raceWithTimeout<T>(
    p: Promise<T>,
    timeoutMs: number,
): Promise<T | typeof TIMEOUT_SENTINEL> {
    return new Promise((resolve, reject) => {
        let settled = false;
        const timer = setTimeout(() => {
            if (settled) return;
            settled = true;
            resolve(TIMEOUT_SENTINEL);
        }, timeoutMs);
        p.then(
            (v) => {
                if (settled) return;
                settled = true;
                clearTimeout(timer);
                resolve(v);
            },
            (e) => {
                if (settled) return;
                settled = true;
                clearTimeout(timer);
                reject(e);
            },
        );
    });
}

/**
 * @internal — generate a 16-byte random token for the default
 * close-ack payload. Prefers `crypto.getRandomValues` (available in
 * Node ≥ 19 as `globalThis.crypto`, browsers, Deno); falls back to
 * `Math.random` for hosts without WebCrypto.
 */
export function randomAckToken(): Uint8Array {
    const buf = new Uint8Array(16);
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const cryptoObj = (globalThis as any).crypto;
    if (cryptoObj && typeof cryptoObj.getRandomValues === 'function') {
        cryptoObj.getRandomValues(buf);
    } else {
        for (let i = 0; i < buf.length; i++) {
            buf[i] = Math.floor(Math.random() * 256);
        }
    }
    return buf;
}

/**
 * @internal — the state-based `guardOpen` check factored out of
 * the historical `Session.guardOpen()` method. Throws the same
 * `ZenohSessionError` shape when the session is not `open`.
 */
export function guardOpenState(state: SessionState): void {
    if (state === 'closed' || state === 'failed') {
        throw new ZenohSessionError(
            'already-closed',
            `session ${state}`,
            null,
        );
    }
    if (state === 'disconnected' || state === 'reconnecting') {
        throw new ZenohSessionError(
            'other',
            `disconnected (state=${state}); waiting for reconnect`,
            null,
        );
    }
}
