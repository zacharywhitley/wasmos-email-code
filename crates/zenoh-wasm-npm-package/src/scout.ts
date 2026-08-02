// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 64 — scout() for peer discovery.
//
// Upstream `zenoh::scouting` is #[cfg(not(target_family = "wasm"))]
// gated — UDP multicast is unavailable in wasm hosts (browsers can't
// do it; wasip2 UDP is limited). The wasm baseline returns an error
// on scout invocation. The wrapper is kept for API completeness.

import type { RawHello, RawWhatAmI } from './raw.js';
import { loadRaw } from './raw.js';

export type Hello = RawHello;
export type WhatAmI = RawWhatAmI;

/**
 * Scout for Zenoh peers via multicast discovery. Returns Hello messages
 * gathered within `timeoutMs`.
 *
 * NOTE — the wasm baseline returns an error because upstream gates
 * `zenoh::scouting` on `#[cfg(not(target_family = "wasm"))]`. Browsers
 * lack UDP multicast; wasip2 UDP support is limited. Use explicit
 * `connect.endpoints` in the session config as the wasm-native
 * alternative.
 */
export async function scout(
    what?: WhatAmI,
    configJson5?: string,
    timeoutMs: bigint = 2000n,
): Promise<Hello[]> {
    const raw = await loadRaw();
    if (typeof raw.scout !== 'function') {
        throw new Error('scout unavailable — wasm baseline predates M64.');
    }
    return raw.scout(what, configJson5, timeoutMs);
}
