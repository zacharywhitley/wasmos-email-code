// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 65 — upstream Zenoh version + admin space key-expr
// constants. `zenohGitVersion`/`zenohFeatures` come from the wasm
// baseline; admin `AdminKe` constants are literal strings (upstream
// static keyexpr values) exposed for consumer convenience.

import { loadRaw } from './raw.js';

/**
 * The git commit + tag of the zenoh library baked into the wasm
 * baseline (e.g. `"1.9.0"` or `"1.9.0-dirty"`).
 */
export async function zenohGitVersion(): Promise<string> {
    const raw = await loadRaw();
    if (typeof raw.zenohGitVersion !== 'function') {
        throw new Error('zenohGitVersion unavailable — wasm baseline predates M65.');
    }
    return raw.zenohGitVersion();
}

/**
 * Space-separated list of cargo features enabled in the upstream
 * zenoh build baked into the wasm baseline.
 */
export async function zenohFeatures(): Promise<string> {
    const raw = await loadRaw();
    if (typeof raw.zenohFeatures !== 'function') {
        throw new Error('zenohFeatures unavailable — wasm baseline predates M65.');
    }
    return raw.zenohFeatures();
}

/**
 * Admin space key-expression segment constants used to compose
 * admin queries — e.g.
 * `${AdminKe.AT}/${zid}/session/*` queries a router's session table.
 *
 * ⚠️ **UNSTABLE.** Upstream Zenoh 1.9.0 gates these constants behind
 * the `internal` cargo feature (`#[cfg(feature = "internal")]`),
 * meaning they are NOT part of Zenoh's public stable API. They may
 * be renamed, removed, or have their string values changed in any
 * upstream minor version bump. Provided here as a convenience for
 * admin-space tooling; treat as "internal upstream API surfaced
 * for reference" rather than a stability guarantee.
 *
 * `STAR` / `STARSTAR` are the standard KE wildcards and are stable.
 */
export const AdminKe = Object.freeze({
    /** ⚠️ upstream internal — may break in Zenoh minor releases. */
    AT: '@',
    /** ⚠️ upstream internal — may break in Zenoh minor releases. */
    ADV_PREFIX: '@adv',
    /** ⚠️ upstream internal — may break in Zenoh minor releases. */
    PUB: 'pub',
    /** ⚠️ upstream internal — may break in Zenoh minor releases. */
    SUB: 'sub',
    /** ⚠️ upstream internal — may break in Zenoh minor releases. */
    EMPTY: '_',
    /** Stable — standard KE single-segment wildcard. */
    STAR: '*',
    /** Stable — standard KE multi-segment wildcard. */
    STARSTAR: '**',
} as const);
