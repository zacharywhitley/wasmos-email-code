/**
 * `wasmos:browser-env` — static environment + CLI args.
 *
 * Spec: wit/browser-primitives/env.wit.
 * Scope decision: static-at-construction, no mutation (design-decisions § 5).
 *
 * WIT:
 *   get-env:  func() -> list<tuple<string,string>>
 *   get-args: func() -> list<string>
 */
import type { WasmcmRegistration } from './types.js';
export interface EnvOptions {
    env?: Record<string, string>;
    args?: string[];
}
export declare function createEnvRegistration(opts?: EnvOptions): WasmcmRegistration;
//# sourceMappingURL=env.d.ts.map