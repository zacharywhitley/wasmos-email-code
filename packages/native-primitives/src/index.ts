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

export type { WasmcmRegistration, WasmcmRouter } from './types.js'

export type { EnvOptions } from './env.js'
export { createEnvRegistration } from './env.js'

export type { ConsoleOptions } from './console.js'
export { createConsoleRegistration } from './console.js'

export { createClockRegistration } from './clock.js'

export { createCryptoRegistration } from './crypto.js'

export type {
  FileOptions,
  FileBackend,
  FileOpenedFile,
  FileInfo,
} from './file.js'
export {
  FileError,
  createFileRegistration,
  createFileNativeBackend,
  createFileMemoryBackend,
} from './file.js'

export { FetchError, createFetchRegistration } from './fetch.js'

import type { WasmcmRegistration } from './types.js'
import { createEnvRegistration, type EnvOptions } from './env.js'
import { createConsoleRegistration, type ConsoleOptions } from './console.js'
import { createClockRegistration } from './clock.js'
import { createCryptoRegistration } from './crypto.js'
import {
  createFileRegistration,
  createFileMemoryBackend,
  type FileBackend,
} from './file.js'
import { createFetchRegistration } from './fetch.js'

export interface NativePrimitivesOptions {
  env?: EnvOptions
  console?: ConsoleOptions
  /** File backend.  Default: in-memory with no preopens. */
  file?: { backend: FileBackend }
  /** Set to `false` to omit the fetch registration.  Default: true. */
  includeFetch?: boolean
}

/**
 * Build the full set of `wasmos:native-*` registrations for a Node host.
 * Mirror of `createBrowserPrimitivesRegistrations`.
 */
export function createNativePrimitivesRegistrations(
  opts: NativePrimitivesOptions = {},
): WasmcmRegistration[] {
  const regs: WasmcmRegistration[] = [
    createEnvRegistration(opts.env),
    createConsoleRegistration(opts.console),
    createClockRegistration(),
    createCryptoRegistration(),
    createFileRegistration({
      backend:
        opts.file?.backend ??
        createFileMemoryBackend({ preopens: [] }),
    }),
  ]
  if (opts.includeFetch !== false) {
    regs.push(createFetchRegistration())
  }
  return regs
}
