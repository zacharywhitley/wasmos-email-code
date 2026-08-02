// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 55 — KeyExpr helpers. Pure — no session required.
// Static functions matching upstream keyexpr::intersects/includes/
// autocanonize and validity check.

import { loadRaw } from './raw.js';

/**
 * Validate `key` as a Zenoh key expression per the KEL grammar.
 * Returns true when valid, false when the string violates KE syntax.
 */
export async function keyexprIsValid(key: string): Promise<boolean> {
    const raw = await loadRaw();
    if (typeof raw.keyexprIsValid !== 'function') {
        throw new Error('keyexpr helpers unavailable — wasm baseline predates M55.');
    }
    return raw.keyexprIsValid(key);
}

/**
 * Canonicalize `key` (upstream's `autocanonize`). Throws on invalid.
 */
export async function keyexprCanonize(key: string): Promise<string> {
    const raw = await loadRaw();
    if (typeof raw.keyexprCanonize !== 'function') {
        throw new Error('keyexpr helpers unavailable — wasm baseline predates M55.');
    }
    return raw.keyexprCanonize(key);
}

/**
 * Does key expression `a` intersect `b`? Wildcard-aware. Invalid
 * key-exprs return false (fail-safe).
 */
export async function keyexprIntersects(a: string, b: string): Promise<boolean> {
    const raw = await loadRaw();
    if (typeof raw.keyexprIntersects !== 'function') {
        throw new Error('keyexpr helpers unavailable — wasm baseline predates M55.');
    }
    return raw.keyexprIntersects(a, b);
}

/**
 * Does key expression `a` include `b`? Wildcard-aware. `demo/*`
 * includes `demo/x`; `demo/x` does not include `demo/*`.
 */
export async function keyexprIncludes(a: string, b: string): Promise<boolean> {
    const raw = await loadRaw();
    if (typeof raw.keyexprIncludes !== 'function') {
        throw new Error('keyexpr helpers unavailable — wasm baseline predates M55.');
    }
    return raw.keyexprIncludes(a, b);
}
