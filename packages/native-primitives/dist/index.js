/**
 * `@wasmos/native-primitives` — Node JS implementations of the
 * wasmos:native-* WIT primitive interfaces.
 *
 * Phase 4.3 sibling of `@wasmos/browser-primitives`.  Rust
 * components in `wasmos/components/wasi-native-*` import these
 * interfaces and export wasi:*@0.2.12 — the composed artifact
 * only ever imports wasi:*, never these.
 *
 * See:
 *   - wit/native-primitives/README.md — surface enumeration
 *   - cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md — arc plan
 */
export { createEnvRegistration } from './env.js';
export { createConsoleRegistration } from './console.js';
export { createClockRegistration } from './clock.js';
export { createCryptoRegistration } from './crypto.js';
export { FileError, createFileRegistration, createFileNativeBackend, createFileMemoryBackend, } from './file.js';
export { FetchError, createFetchRegistration } from './fetch.js';
import { createEnvRegistration } from './env.js';
import { createConsoleRegistration } from './console.js';
import { createClockRegistration } from './clock.js';
import { createCryptoRegistration } from './crypto.js';
import { createFileRegistration, createFileMemoryBackend, } from './file.js';
import { createFetchRegistration } from './fetch.js';
/**
 * Build the full set of `wasmos:native-*` registrations for a Node host.
 * Mirror of `createBrowserPrimitivesRegistrations`.
 */
export function createNativePrimitivesRegistrations(opts = {}) {
    const regs = [
        createEnvRegistration(opts.env),
        createConsoleRegistration(opts.console),
        createClockRegistration(),
        createCryptoRegistration(),
        createFileRegistration({
            backend: opts.file?.backend ??
                createFileMemoryBackend({ preopens: [] }),
        }),
    ];
    if (opts.includeFetch !== false) {
        regs.push(createFetchRegistration());
    }
    return regs;
}
//# sourceMappingURL=index.js.map