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
import { encodeFrame } from '@wasmos/codec';
const INTERFACE_NAME = 'wasmos:browser/clock@0.1.0';
const ONE_MS_NS = 1000000n;
export function createClockRegistration() {
    const router = (funcIdx) => {
        switch (funcIdx) {
            case 0: { // wall-now-ns
                const ms = Date.now();
                return encodeFrame([{ tag: 'u64', val: BigInt(ms) * ONE_MS_NS }]);
            }
            case 1: { // monotonic-now-ns
                const ns = BigInt(Math.floor(performance.now() * 1_000_000));
                return encodeFrame([{ tag: 'u64', val: ns }]);
            }
            case 2: { // monotonic-resolution-ns
                return encodeFrame([{ tag: 'u64', val: ONE_MS_NS }]);
            }
            default:
                throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range (3 slots)`);
        }
    };
    return {
        interfaceName: INTERFACE_NAME,
        numFuncs: 3,
        makeRouter: () => router,
    };
}
//# sourceMappingURL=clock.js.map