/**
 * `wasmos:native-env` — static environment + CLI args.
 *
 * Spec: wit/native-primitives/env.wit.
 * Node implementor hands back `process.env` + `process.argv` by
 * default; callers may pass scoped views at construction.
 */
import { encodeFrame } from '@wasmos/codec';
const INTERFACE_NAME = 'wasmos:native/env@0.1.0';
export function createEnvRegistration(opts = {}) {
    const envSource = opts.env ??
        Object.fromEntries(Object.entries(process.env).filter(([, v]) => typeof v === 'string'));
    const envPairs = Object.entries(envSource);
    const args = opts.args ?? process.argv.slice(2);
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