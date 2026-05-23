// S13 #2 (Tier A — AUTOMATIC instrumentation, D4): the BEAM-faithful upgrade.
// A non-cooperating actor (a vanilla tight loop, no @yield calls, no recv) is
// made fair + killable in a SHARED context by INSTRUMENTING it, not by the actor
// cooperating. The build step runs `wasm-opt --log-execution`, which inserts a
// call to `env.log_execution` at every function entry AND loop header (the
// back-edge). The runtime supplies `log_execution` as a JSPI Suspending import:
// each auto-inserted call yields to the event loop (mid-turn fairness) and can
// reject past a deadline (mid-turn kill) — software epochs, exactly what BEAM's
// reduction counting does.
//
// This is the core-module path (a raw instrumented module). Applying the same
// pass inside the girder:actor COMPONENT pipeline is the documented residual:
// jco's canonical-ABI lowering + import tree-shaking make injecting the extra
// `log_execution` import into a component post-hoc infeasible without compiler
// support, so component actors use the hand-instrumented `@yield` hook today.

// JSPI globals (not yet in the TS lib types).
const WA = WebAssembly as typeof WebAssembly & {
  Suspending: new (fn: (...args: never[]) => Promise<unknown>) => WebAssembly.ImportValue
  promising: (fn: (...args: never[]) => unknown) => (...args: never[]) => Promise<unknown>
}

export interface AutoRunResult {
  /** True if the turn was killed at an auto-inserted yield past the deadline. */
  killed: boolean
  /** How many auto-inserted yields fired (proves instrumentation, no cooperation). */
  yields: number
}

/**
 * Run a `wasm-opt --log-execution`-instrumented core module with a JSPI yield
 * handler. The module's loops were rewritten to call `log_execution` at each
 * header; here that becomes a suspending yield with a deadline kill — so an
 * uncooperative tight loop is interleavable and killable in the shared context.
 */
export async function runAutoInstrumented(wasmUrl: string, deadlineMs: number): Promise<AutoRunResult> {
  const bytes = new Uint8Array(await (await fetch(wasmUrl)).arrayBuffer())
  let yields = 0
  let killed = false
  const deadline = performance.now() + deadlineMs

  const logExecution = new WA.Suspending(async (): Promise<void> => {
    yields++
    if (performance.now() > deadline) {
      killed = true
      throw new Error('girder: tier-a auto deadline exceeded')
    }
    await new Promise((resolve) => setTimeout(resolve, 0)) // yield to the event loop
  })

  const { instance } = await WebAssembly.instantiate(bytes, {
    env: { log_execution: logExecution },
  })
  const run = WA.promising(instance.exports.run as (...args: never[]) => unknown)
  try {
    await run()
  } catch {
    // Killed at a yield past the deadline (or completed with the throw).
  }
  return { killed, yields }
}
