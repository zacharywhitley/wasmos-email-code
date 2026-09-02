// S13 #2 (Tier A — automatic instrumentation of a girder:actor COMPONENT, D4).
// Boots a fresh @tegmentum/wasmos-browser runtime-guest per scenario so its
// scenario-specific `instrumentCore` + `instantiateCore` hooks are private:
//   - `instrumentCore` swaps the runtime-guest's freshly-emitted workload core
//     for the build-time-instrumented one (`wasm-opt --log-execution`; the swap
//     is robust because the interpreter references the core by export NAME,
//     which instrumentation preserves);
//   - `instantiateCore` provides the `log_execution` import the instrumented
//     core needs but the component never declared.
// The build step (web/scripts/build-fixture.sh) produces the instrumented cores.
import { bootFreshRuntimeGuest } from './boot'
import { createGirderHost, unwrapOk, asBytes, asVoid } from './host'
import type { Message } from './message'
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — the emitted .mjs has an async `handle`/`init`; the companion
// .d.ts still types them as sync. Adapter below narrows the runtime shape.
import { bindRuntimeGuest as bindTurnActor } from './gen/turn-actor.runtime-guest.mjs'

// JSPI globals (not yet in the TS lib types).
const WA = WebAssembly as typeof WebAssembly & {
  Suspending: new (fn: (...args: never[]) => Promise<unknown>) => WebAssembly.ImportValue
}

const SPIN_MSG: Message = {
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

interface TurnIface {
  init: (args: Uint8Array) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
  handle: (msg: Message) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
}

/** Build one spin-actor incarnation on a scenario-specific runtime-guest boot
 *  (own `instrumentCore` / `instantiateCore` hooks) — the spin-actor fixture
 *  is types-only so no `girder:actor/host` provider is bound. */
async function bootSpinActor(
  instrumentedCore: Uint8Array,
  logExecution: WebAssembly.ImportValue,
): Promise<TurnIface> {
  const boot = await bootFreshRuntimeGuest({
    instrumentCore: () => instrumentedCore,
    instantiateCore: (module, imports) =>
      WebAssembly.instantiate(module, { ...imports, env: { log_execution: logExecution } }),
  })
  const host = createGirderHost('spinner', {})
  const { typesHandle } = host.install(boot.driver, [])
  const componentBytes = await fetchBytes('/auto/spin-actor.wasm')
  const componentHandle = boot.driver.parseComponent(componentBytes)
  const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
    { interfaceName: 'girder:actor/types@0.1.0', providerHandle: typesHandle },
  ])
  return (bindTurnActor(boot.driver, instanceHandle) as {
    'girder:actor/turn@0.1.0': TurnIface
  })['girder:actor/turn@0.1.0']
}

export interface AutoComponentResult {
  /** True if the component's CPU-bound loop was killed at the deadline. */
  killed: boolean
  /** Auto-inserted instrumentation checks that fired (proves no cooperation). */
  checks: number
}

/**
 * Automatic instrumentation KILL for a real component. The `log_execution`
 * injected by `instantiateCore` is a synchronous deadline-check that throws
 * past the deadline — breaking a CPU-bound loop (no worker / JSPI).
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
  const iface = await bootSpinActor(instrumentedCore, logExecution as unknown as WebAssembly.ImportValue)
  unwrapOk(await iface.init(new Uint8Array()), asVoid)
  deadline = performance.now() + deadlineMs
  try {
    unwrapOk(await iface.handle(SPIN_MSG), asBytes)
  } catch {
    // Killed at an instrumented check past the deadline (or a graceful err).
  }
  return { killed, checks }
}

export interface AutoComponentFairResult {
  /** True if the turn was killed at a suspending yield past the deadline. */
  killed: boolean
  /** Suspending yields that fired inside `handle` (mid-turn yielding happened). */
  yields: number
}

/**
 * Component mid-turn FAIRNESS + kill via JSPI. The fair core was selectively
 * instrumented (only `handle` suspends); `log_execution` is a JSPI Suspending
 * yield — yields to the event loop each iteration (fairness) and rejects past
 * the deadline (kill) — for a real component, shared context, no worker.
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
  const iface = await bootSpinActor(instrumentedCore, logExecution)
  unwrapOk(await iface.init(new Uint8Array()), asVoid)
  deadline = performance.now() + deadlineMs
  try {
    unwrapOk(await iface.handle(SPIN_MSG), asBytes)
  } catch {
    // Killed at a suspending yield past the deadline (or a graceful err).
  }
  return { killed, yields }
}
