/**
 * `wasmos:native-env` — static environment + CLI args.
 *
 * Spec: wit/native-primitives/env.wit.
 * Node implementor hands back `process.env` + `process.argv` by
 * default; callers may pass scoped views at construction.
 */
import type { WasmcmRegistration } from './types.js';
export interface EnvOptions {
    /** Env map.  Defaults to `process.env` (string values only). */
    env?: Record<string, string>;
    /** CLI args.  Defaults to `process.argv.slice(2)`. */
    args?: string[];
}
export declare function createEnvRegistration(opts?: EnvOptions): WasmcmRegistration;
//# sourceMappingURL=env.d.ts.map