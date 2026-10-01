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
import { encodeFrame } from '@wasmos/codec';
const INTERFACE_NAME = 'wasmos:browser/env@0.1.0';
export function createEnvRegistration(opts = {}) {
    const envPairs = Object.entries(opts.env ?? {});
    const args = opts.args ?? [];
    const router = (funcIdx) => {
        switch (funcIdx) {
            case 0: // get-env
                return encodeFrame([
                    {
                        tag: 'list',
                        items: envPairs.map(([k, v]) => ({
                            tag: 'tuple',
                            items: [
                                { tag: 'string', val: k },
                                { tag: 'string', val: v },
                            ],
                        })),
                    },
                ]);
            case 1: // get-args
                return encodeFrame([
                    {
                        tag: 'list',
                        items: args.map((a) => ({ tag: 'string', val: a })),
                    },
                ]);
            default:
                throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range (2 slots)`);
        }
    };
    return {
        interfaceName: INTERFACE_NAME,
        numFuncs: 2,
        makeRouter: () => router,
    };
}
//# sourceMappingURL=env.js.map