// S13 #2: the S12 control plane, in the browser. The control-actor is itself a
// wasm component (girder:control world) — it exports `on-child-exit -> decision`
// and imports `girder:host/ctl`. Loaded over the same polyfill substrate (D6)
// with `girder:host/ctl` as a TS plugin, it becomes the supervision *policy* the
// BrowserRuntime consults on a trap: the host owns mechanism + the restart count
// (§8.3); the wasm decides restart-vs-escalate (class-aware). This is the
// browser analogue of S12's `Runtime::set_control_actor` (gate
// c12_wasm_supervisor_restart_decision).
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'

/** girder:control/types — jco lowers WIT enums to string unions. */
export type FailureClass = 'trap' | 'resource-exhausted' | 'deadline-exceeded' | 'supervisor-killed'
export type Decision = 'restart' | 'escalate'
export interface ChildExit {
  name: string
  failure: FailureClass
  restarts: number
}

interface ControlExports {
  init: (args: Uint8Array) => void
  onChildExit: (exit: ChildExit) => Decision
  tick: () => void
}

/** Read-only hooks the `girder:host/ctl` plugin may consult (no mutation — the
 *  control-actor calls these synchronously inside on-child-exit, so they must
 *  not re-enter the scheduler). */
export interface CtlHooks {
  isUp?: (name: string) => boolean
}

export class ControlActor {
  private constructor(
    private readonly exports: ControlExports,
    /** Calls the control-actor made into `girder:host/ctl`, for observability. */
    readonly ctlCalls: string[]
  ) {}

  /** Load the control-actor component with a `girder:host/ctl` plugin and init it. */
  static async load(wasmUrl: string, initArgs: Uint8Array, hooks: CtlHooks = {}): Promise<ControlActor> {
    const calls: string[] = []
    // girder:host/ctl: the pass-through the control-actor drives. `is-up` is a
    // safe read; the mutating verbs (restart/deliver/instantiate/set-timer) are
    // recorded here — wiring them back into the runtime (group fan-out, proactive
    // tick) is a later increment, and doing it synchronously would re-enter the
    // scheduler from inside on-child-exit.
    const ctl = {
      restart(name: string): void {
        calls.push(`restart:${name}`)
      },
      isUp(name: string): boolean {
        calls.push(`is-up:${name}`)
        return hooks.isUp?.(name) ?? true
      },
      setTimer(intervalMs: number): void {
        calls.push(`set-timer:${intervalMs}`)
      },
      deliver(to: string, messageType: string, _payload: Uint8Array): void {
        calls.push(`deliver:${to}:${messageType}`)
      },
      instantiate(template: string, name: string): void {
        calls.push(`instantiate:${template}:${name}`)
      },
    }
    const bindgen = createRuntimeBindgen({
      devMode: true,
      additionalImports: { 'girder:host/ctl': ctl },
    })
    const wasm = new Uint8Array(await (await fetch(wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<ControlExports>(wasm)
    instance.exports.init(initArgs)
    return new ControlActor(instance.exports, calls)
  }

  /** The supervision decision for a failed child (§8.4 → restart | escalate). */
  onChildExit(exit: ChildExit): Decision {
    return this.exports.onChildExit(exit)
  }

  tick(): void {
    this.exports.tick()
  }
}
