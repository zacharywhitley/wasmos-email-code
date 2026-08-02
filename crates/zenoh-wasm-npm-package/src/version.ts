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
 * Admin space key-expression constants. These are the segment
 * literals upstream uses to compose admin queries — e.g.
 * `${AdminKe.AT}/${zid}/session/*` queries a router's session table.
 * Mirrors upstream `zenoh::api::admin::KE_*` static keyexprs.
 */
export const AdminKe = Object.freeze({
    AT: '@',
    ADV_PREFIX: '@adv',
    PUB: 'pub',
    SUB: 'sub',
    EMPTY: '_',
    STAR: '*',
    STARSTAR: '**',
} as const);
