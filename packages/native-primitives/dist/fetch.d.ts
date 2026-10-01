/**
 * `wasmos:browser-fetch` — HTTP via browser `fetch`.
 *
 * Spec: wit/browser-primitives/fetch.wit.
 * Scope decision: chunked read via response-handle resource
 * (design-decisions § 2).
 *
 * Phase 2.6 scope; shipped here now so the primitives surface is
 * complete.  No cognition workload exercises wasi:http today, so
 * this stays untested beyond unit roundtrips until the wasi-browser-
 * http Rust component lands.
 */
import type { WasmcmRegistration } from './types.js';
export declare class FetchError extends Error {
    readonly kind: 'network-error' | 'invalid-arg' | 'bad-handle';
    readonly detail: string;
    constructor(kind: FetchError['kind'], detail: string);
}
export declare function createFetchRegistration(): WasmcmRegistration;
//# sourceMappingURL=fetch.d.ts.map