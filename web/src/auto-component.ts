// S13 #2 (Tier A — automatic instrumentation of a girder:actor COMPONENT, D4).
// The residual was "instrument the component pipeline, not just core modules."
// The seam: jco's instantiation-mode glue is
//   `instantiate(getCoreModule, imports, instantiateCore = WebAssembly.instantiate)`
// so `instantiateCore` is an INJECTION POINT — we can supply the core module's
// imports ourselves, including a `log_execution` that wasm-opt added but the
// component never declared. Pipeline (build time): jco transpile the component →
// `wasm-opt --log-execution` its emitted core module (a yield call at every loop
// header). At runtime: a custom `instantiateCore` provides `log_execution` as a
// synchronous deadline-check that THROWS past the deadline — breaking a CPU-bound
// loop in a real component, no Web Worker, no source cooperation.
//
// Sync (not JSPI): the kill needs no suspension, so it works through the ABI
// plumbing (init/realloc/post-return) too, which a promising export would not
// cover. The trade-off is a deadline-window freeze (the loop runs synchronously
// until the check throws) — Tier W avoids the freeze at worker cost; mid-turn
// FAIRNESS for components (needs JSPI + selective instrumentation so the ABI
// functions stay non-suspending) is the narrowed remainder.

// jco-transpiled glue for the `spin` component (committed build artifact; browser
// build, --no-nodejs-compat). Bundled as a normal module (vite forbids importing
// .js from /public). Regenerate with web/scripts/build-fixture.sh.
// @ts-expect-error generated JS, no types
import { instantiate as instantiateSpin } from './auto/spin.js'

type SpinInstantiate = (
  getCoreModule: (name: string) => Promise<WebAssembly.Module>,
  imports: Record<string, unknown>,
  instantiateCore: (module: WebAssembly.Module, imp?: WebAssembly.Imports) => Promise<WebAssembly.Instance>
) => Promise<{ handle: (msg: unknown) => unknown }>

export interface AutoComponentResult {
  /** True if the component's CPU-bound loop was killed at the deadline. */
  killed: boolean
  /** Auto-inserted instrumentation checks that fired (proves no cooperation). */
  checks: number
}

/**
 * Load the build-time-instrumented `spin` component and drive its CPU-bound loop;
 * the injected `log_execution` kills it past `deadlineMs`. Proves automatic
 * instrumentation of a real girder:actor *component* in the browser.
 */
export async function runAutoComponent(deadlineMs: number): Promise<AutoComponentResult> {
  const instantiate = instantiateSpin as SpinInstantiate

  let checks = 0
  let killed = false
  let deadline = Infinity
  // The yield point wasm-opt injected at every loop header (+ function entry):
  // synchronous, so it works in any context; throws past the wall-clock deadline.
  const logExecution = (): void => {
    checks++
    if (performance.now() > deadline) {
      killed = true
      throw new Error('girder: tier-a deadline exceeded')
    }
  }
  const getCoreModule = (name: string): Promise<WebAssembly.Module> =>
    WebAssembly.compileStreaming(fetch(`/auto/${name}`))
  // The injection seam: provide the instrumented core module's env.log_execution.
  const instantiateCore = (module: WebAssembly.Module, imp?: WebAssembly.Imports): Promise<WebAssembly.Instance> =>
    WebAssembly.instantiate(module, { ...(imp ?? {}), env: { log_execution: logExecution } })

  const instance = await instantiate(getCoreModule, {}, instantiateCore)
  // init/realloc/post-return ran during instantiate (deadline still Infinity, so
  // their instrumentation just counts); arm the deadline now, for `handle`.
  deadline = performance.now() + deadlineMs

  const msg = {
    source: { name: 'host', incarnation: { hi: 0n, lo: 0n } },
    destination: 'spinner',
    correlation: undefined,
    messageType: 'go',
    payload: new TextEncoder().encode('spin'),
    metadata: [] as Array<[string, string]>,
    timestamp: 0n,
    lane: 'request' as const,
  }
  try {
    await instance.handle(msg)
  } catch {
    // Killed at an instrumented check past the deadline.
  }
  return { killed, checks }
}
