/**
 * `wasmos:browser-clock` — wall + monotonic time.
 *
 * Spec: wit/browser-primitives/clock.wit.
 *
 * WIT:
 *   wall-now-ns:            func() -> u64
 *   monotonic-now-ns:       func() -> u64
 *   monotonic-resolution-ns: func() -> u64
 */
import type { WasmcmRegistration } from './types.js';
export declare function createClockRegistration(): WasmcmRegistration;
//# sourceMappingURL=clock.d.ts.map