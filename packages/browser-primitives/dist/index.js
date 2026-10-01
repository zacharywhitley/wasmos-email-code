/**
 * `@wasmos/browser-primitives` — JS implementations of the
 * wasmos:browser-* WIT primitive interfaces.
 *
 * The sole JS seam for the browser-WASI arc.  Rust components in
 * `@wasmos/wasi-browser-*` (Phase 2) import these interfaces and
 * export wasi:* — the composed artifact only ever imports wasi:*,
 * never these.
 *
 * See:
 *   - wit/browser-primitives/README.md — surface enumeration
 *   - wit/browser-primitives/design-decisions.md — resolved opens
 *   - cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md — arc plan
 */
export { createEnvRegistration } from './env.js';
export { createConsoleRegistration } from './console.js';
export { createClockRegistration } from './clock.js';
export { createCryptoRegistration } from './crypto.js';
export { OpfsError, createOpfsRegistration, createOpfsBrowserBackend, createOpfsMemoryBackend, } from './opfs.js';
export { FetchError, createFetchRegistration } from './fetch.js';
export { createXtermStdioBackend } from './xterm-stdio.js';
export { createOpfsIdbBackend } from './opfs-idb.js';
import { createEnvRegistration } from './env.js';
import { createConsoleRegistration } from './console.js';
import { createClockRegistration } from './clock.js';
import { createCryptoRegistration } from './crypto.js';
import { createOpfsRegistration, createOpfsMemoryBackend, } from './opfs.js';
import { createFetchRegistration } from './fetch.js';
/**
 * Build the full set of `wasmos:browser-*` registrations for a
 * host.  Returns an array shaped as cognition's
 * `WasmosBrowserInvoker.buildImportRouters()` expects.
 */
export function createBrowserPrimitivesRegistrations(opts = {}) {
    const regs = [
        createEnvRegistration(opts.env),
        createConsoleRegistration(opts.console),
        createClockRegistration(),
        createCryptoRegistration(),
        createOpfsRegistration({
            backend: opts.opfs?.backend ??
                createOpfsMemoryBackend({ preopens: [] }),
        }),
    ];
    if (opts.includeFetch !== false) {
        regs.push(createFetchRegistration());
    }
    return regs;
}
//# sourceMappingURL=index.js.map