/**
 * wasmcm wire specs for the wasi:cli family (stdin, stdout, stderr,
 * exit, environment, terminal-*).
 *
 * Function slots and signatures follow WASI 0.2.x; the ABI is
 * stable across the 0.2.3 → 0.2.12 range so one spec serves every
 * version.  Call `createWasmcmRegistrations` with the list of
 * version-tagged interface names you want to serve.
 *
 * Composed artifacts may declare fewer slots than the full WIT
 * exports if cargo-component LTO stripped unused functions.  The
 * `numFuncs` the host registers MUST match the composed .wasm; if
 * your consumer imports a subset, build a spec with only those
 * slots.  Today every known cognition artifact imports the full
 * single-slot variants below.
 */

import type { WasmcmInterfaceSpec } from '../adapter.js'

/* wasi:cli/stdin — get-stdin: func() -> own<input-stream>  (1 slot) */
export const STDIN_SPEC: WasmcmInterfaceSpec = {
  names: ['get-stdin'],
  codecs: [
    {
      decode: () => [],
      encode: (handle) => [{ tag: 'own', handle: Number(handle) >>> 0 }],
    },
  ],
}

/* wasi:cli/stdout — get-stdout: func() -> own<output-stream>  (1 slot) */
export const STDOUT_SPEC: WasmcmInterfaceSpec = {
  names: ['get-stdout'],
  codecs: [
    {
      decode: () => [],
      encode: (handle) => [{ tag: 'own', handle: Number(handle) >>> 0 }],
    },
  ],
}

/* wasi:cli/stderr — get-stderr: func() -> own<output-stream>  (1 slot) */
export const STDERR_SPEC: WasmcmInterfaceSpec = {
  names: ['get-stderr'],
  codecs: [
    {
      decode: () => [],
      encode: (handle) => [{ tag: 'own', handle: Number(handle) >>> 0 }],
    },
  ],
}

/**
 * wasi:cli/exit — exit: func(status: result)  (1 slot at 0.2.3)
 *
 * The WIT shape:
 *   exit: func(status: result);
 *
 * Status is a result<unit, unit> variant.  Our canonical plugin API
 * takes `{tag: 'ok'} | {tag: 'err'; val: unknown}`.  The wasmcm
 * wire arrives as `{tag: 'result', ok: boolean, payload: null}`.
 *
 * The plugin's `defaultExitImplementation` throws
 * `ComponentExitError` on invocation; the throw propagates out of
 * the host-call back into wasmcm-runtime-guest, which the browser
 * invoker treats as a trap.  That's the right behavior for a
 * component that calls exit — it signals a terminal condition.
 */
export const EXIT_SPEC: WasmcmInterfaceSpec = {
  names: ['exit'],
  codecs: [
    {
      decode: (args) => {
        const first = args[0]
        if (first?.tag !== 'result') {
          throw new Error(
            `wasi:cli/exit: expected result arg, got ${JSON.stringify(first).slice(0, 100)}`,
          )
        }
        return [first.ok ? { tag: 'ok' as const } : { tag: 'err' as const, val: first.payload }]
      },
      encode: () => [],
    },
  ],
}

/**
 * wasi:cli/environment at 0.2.3+:
 *   get-environment: func() -> list<tuple<string, string>>
 *   get-arguments:   func() -> list<string>
 *   initial-cwd:     func() -> option<string>  (dropped by LTO in many artifacts)
 *
 * Composed artifacts commonly declare 2 slots (environment,
 * arguments) with initial-cwd LTO-stripped.  Build the 3-slot
 * variant explicitly if your artifact declares it.
 */
export const ENVIRONMENT_SPEC_2_SLOT: WasmcmInterfaceSpec = {
  names: ['get-environment', 'get-arguments'],
  codecs: [
    {
      decode: () => [],
      encode: (env) => {
        const pairs = (env as [string, string][]) ?? []
        return [
          {
            tag: 'list',
            items: pairs.map(([k, v]) => ({
              tag: 'tuple',
              items: [
                { tag: 'string', val: String(k) },
                { tag: 'string', val: String(v) },
              ],
            })),
          },
        ]
      },
    },
    {
      decode: () => [],
      encode: (args) => {
        const argList = (args as string[]) ?? []
        return [
          {
            tag: 'list',
            items: argList.map((a) => ({ tag: 'string', val: String(a) })),
          },
        ]
      },
    },
  ],
}

/**
 * wasi:cli/terminal-input + terminal-output — resource-marker
 * interfaces with no functions.  Composed artifacts register them
 * so a terminal-stdin/stdout/stderr `option<terminal-*>` return
 * type has somewhere to point, but the host never dispatches to
 * them.  Register an empty spec so instantiate succeeds.
 */
export const TERMINAL_MARKER_SPEC: WasmcmInterfaceSpec = {
  names: [],
  codecs: [],
}

/**
 * wasi:cli/terminal-stdin / terminal-stdout / terminal-stderr —
 * each has one slot `get-terminal-{stdin,stdout,stderr}: func() ->
 * option<terminal-*>`.  Browser has no real terminal, so the
 * canonical plugin returns `null` (option-none).
 */
export const TERMINAL_STDIO_SPEC: WasmcmInterfaceSpec = {
  names: ['get-terminal'],
  codecs: [
    {
      decode: () => [],
      encode: (opt) => {
        // option<terminal>: null → none, otherwise `{tag: 'option', value}`
        if (opt === null || opt === undefined) {
          return [{ tag: 'option', value: null }]
        }
        return [
          {
            tag: 'option',
            value: { tag: 'own', handle: Number(opt) >>> 0 },
          },
        ]
      },
    },
  ],
}
