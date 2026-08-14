// S13 #2 (Tier A — automatic instrumentation of a girder:actor COMPONENT, D4).
// Now goes through the SAME `RuntimeBindgen` path as every other girder actor,
// using the polyfill's `instrumentCore` + `instantiateCore` hooks (no more
// committed jco glue):
//   - `instrumentCore` swaps RuntimeBindgen's freshly-transpiled core for the
//     build-time-instrumented one (`wasm-opt --log-execution`; the swap is robust
//     because the glue references the core by export NAME, which instrumentation
//     preserves);
//   - `instantiateCore` provides the `log_execution` import the instrumented core
//     needs but the component never declared.
// The build step (web/scripts/build-fixture.sh) produces the instrumented cores;
// RuntimeBindgen generates the glue at runtime (jco-in-browser, as for all actors).
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'

// JSPI globals (not yet in the TS lib types).
const WA = WebAssembly as typeof WebAssembly & {
  Suspending: new (fn: (...args: never[]) => Promise<unknown>) => WebAssembly.ImportValue
}

interface ActorExports {
  init: (args: Uint8Array) => void
  handle: (msg: unknown) => unknown
}

// wit/actor.wit rescope: exports are nested under the `girder:actor/turn`
// interface now. jco emits camelCase-adjacent access — try both the
// bracket-versioned path and the underscore-adjacent path before falling back
// to top-level (raw core-wasm shape, kept for compatibility).
function unwrapTurnExports(raw: Record<string, unknown>): ActorExports {
  const nested = (raw['girder:actor/turn@0.1.0'] ?? raw['girder:actor/turn'] ?? raw.turn) as
    | ActorExports
    | undefined
  if (nested && typeof nested.init === 'function') return nested
  return raw as unknown as ActorExports
}

const SPIN_MSG = {
  source: { name: 'host', incarnation: { hi: 0n, lo: 0n } },
  destination: 'spinner',
  correlation: undefined,
  messageType: 'go',
  payload: new TextEncoder().encode('spin'),
  metadata: [] as Array<[string, string]>,
  timestamp: 0n,
  lane: 'request' as const,
}

async function fetchBytes(url: string): Promise<Uint8Array> {
  return new Uint8Array(await (await fetch(url)).arrayBuffer())
}

export interface AutoComponentResult {
  /** True if the component's CPU-bound loop was killed at the deadline. */
  killed: boolean
  /** Auto-inserted instrumentation checks that fired (proves no cooperation). */
  checks: number
}

/**
 * Automatic instrumentation KILL for a real component, via RuntimeBindgen. The
 * `log_execution` injected by `instantiateCore` is a synchronous deadline-check
 * that throws past the deadline — breaking a CPU-bound loop (no worker / JSPI).
 */
export async function runAutoComponent(deadlineMs: number): Promise<AutoComponentResult> {
  const instrumentedCore = await fetchBytes('/auto/spin.core.wasm')
  let checks = 0
  let killed = false
  let deadline = Infinity
  const logExecution = (): void => {
    checks++
    if (performance.now() > deadline) {
      killed = true
      throw new Error('girder: tier-a deadline exceeded')
    }
  }
  const bindgen = createRuntimeBindgen({
    devMode: true,
    instrumentCore: () => instrumentedCore, // swap in the build-time-instrumented core
    instantiateCore: (module, imports) =>
      WebAssembly.instantiate(module, { ...imports, env: { log_execution: logExecution } }),
  })
  const result = await bindgen.instantiate<ActorExports>(await fetchBytes('/auto/spin-actor.wasm'))
  const exports = unwrapTurnExports(result.exports as unknown as Record<string, unknown>)
  exports.init(new Uint8Array())
  deadline = performance.now() + deadlineMs
  try {
    await exports.handle(SPIN_MSG)
  } catch {
    // Killed at an instrumented check past the deadline.
  }
  result.destroy()
  return { killed, checks }
}

export interface AutoComponentFairResult {
  /** True if the turn was killed at a suspending yield past the deadline. */
  killed: boolean
  /** Suspending yields that fired inside `handle` (mid-turn yielding happened). */
  yields: number
}

/**
 * Component mid-turn FAIRNESS + kill via JSPI, via RuntimeBindgen. The fair core
 * was selectively instrumented (only `handle` suspends); transpiled with
 * `asyncMode: 'jspi'` (promising handle), `log_execution` is a JSPI Suspending
 * yield — yields to the event loop each iteration (fairness) and rejects past the
 * deadline (kill) — for a real component, shared context, no worker.
 */
export async function runAutoComponentFair(deadlineMs: number): Promise<AutoComponentFairResult> {
  const instrumentedCore = await fetchBytes('/auto/spin-fair.core.wasm')
  let yields = 0
  let killed = false
  let deadline = Infinity
  const logExecution = new WA.Suspending(async (): Promise<void> => {
    yields++
    if (performance.now() > deadline) {
      killed = true
      throw new Error('girder: tier-a deadline exceeded')
    }
    await new Promise((resolve) => setTimeout(resolve, 0)) // yield to the event loop
  })
  const bindgen = createRuntimeBindgen({
    devMode: true,
    jcoOptions: { asyncMode: 'jspi', asyncExports: ['handle'] }, // promising handle
    instrumentCore: () => instrumentedCore,
    instantiateCore: (module, imports) =>
      WebAssembly.instantiate(module, { ...imports, env: { log_execution: logExecution } }),
  })
  const result = await bindgen.instantiate<ActorExports>(await fetchBytes('/auto/spin-actor.wasm'))
  const exports = unwrapTurnExports(result.exports as unknown as Record<string, unknown>)
  exports.init(new Uint8Array())
  deadline = performance.now() + deadlineMs
  try {
    await exports.handle(SPIN_MSG)
  } catch {
    // Killed at a suspending yield past the deadline.
  }
  result.destroy()
  return { killed, yields }
}
