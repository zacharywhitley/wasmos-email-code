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

export type { WasmcmRegistration, WasmcmRouter } from './types.js'

export type { EnvOptions } from './env.js'
export { createEnvRegistration } from './env.js'

export type { ConsoleOptions } from './console.js'
export { createConsoleRegistration } from './console.js'

export { createClockRegistration } from './clock.js'

export { createCryptoRegistration } from './crypto.js'

export type {
  OpfsOptions,
  OpfsBackend,
  OpfsOpenedFile,
  OpfsFileInfo,
} from './opfs.js'
export {
  OpfsError,
  createOpfsRegistration,
  createOpfsBrowserBackend,
  createOpfsMemoryBackend,
} from './opfs.js'

export { FetchError, createFetchRegistration } from './fetch.js'

export { createXtermStdioBackend } from './xterm-stdio.js'

export type { OpfsIdbOptions } from './opfs-idb.js'
export { createOpfsIdbBackend } from './opfs-idb.js'

import type { WasmcmRegistration } from './types.js'
import { createEnvRegistration, type EnvOptions } from './env.js'
import { createConsoleRegistration, type ConsoleOptions } from './console.js'
import { createClockRegistration } from './clock.js'
import { createCryptoRegistration } from './crypto.js'
import {
  createOpfsRegistration,
  createOpfsMemoryBackend,
  type OpfsBackend,
} from './opfs.js'
import { createFetchRegistration } from './fetch.js'

export interface BrowserPrimitivesOptions {
  env?: EnvOptions
  console?: ConsoleOptions
  /** OPFS backend.  If omitted, defaults to an in-memory backend
   *  with no preopens — composed artifacts that import
   *  wasi:filesystem will see an empty preopen list and open calls
   *  will fail with `not-found`.  Provide `createOpfsBrowserBackend`
   *  for real OPFS, `createOpfsMemoryBackend` for in-process. */
  opfs?: { backend: OpfsBackend }
  /** Set to `false` to omit the fetch registration (saves a
   *  routable slot when the composed artifact doesn't import
   *  wasi:http).  Default: true. */
  includeFetch?: boolean
}

/**
 * Build the full set of `wasmos:browser-*` registrations for a
 * host.  Returns an array shaped as cognition's
 * `WasmosBrowserInvoker.buildImportRouters()` expects.
 */
export function createBrowserPrimitivesRegistrations(
  opts: BrowserPrimitivesOptions = {},
): WasmcmRegistration[] {
  const regs: WasmcmRegistration[] = [
    createEnvRegistration(opts.env),
    createConsoleRegistration(opts.console),
    createClockRegistration(),
    createCryptoRegistration(),
    createOpfsRegistration({
      backend:
        opts.opfs?.backend ??
        createOpfsMemoryBackend({ preopens: [] }),
    }),
  ]
  if (opts.includeFetch !== false) {
    regs.push(createFetchRegistration())
  }
  return regs
}
