// S13 #2: the S12 control plane, in the browser. The control-actor is itself a
// wasm component (girder:control world) — it exports `on-child-exit -> decision`
// + `tick` and imports `girder:host/ctl`. Loaded over the same polyfill substrate
// (D6) with `girder:host/ctl` as a TS plugin, it is the supervision *policy* the
// BrowserRuntime consults, and it *drives* the host: the mutating ctl verbs
// (restart/deliver/instantiate/set-timer) are recorded as structured actions
// during a synchronous on-child-exit/tick call, then the runtime carries them out
// AFTER the call returns (acting synchronously inside would re-enter the
// scheduler). The browser analogue of S12's `Runtime::set_control_actor` +
// `girder:host`.
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'

/** girder:control/types — jco lowers WIT enums to string unions. */
export type FailureClass = 'trap' | 'resource-exhausted' | 'deadline-exceeded' | 'supervisor-killed'
export type Decision = 'restart' | 'escalate'
export interface ChildExit {
  name: string
  failure: FailureClass
  restarts: number
}

/** A mechanism the control-actor drove via `girder:host/ctl`, to be carried out
 *  by the runtime after the (synchronous) control call returns. */
export type CtlAction =
  | { kind: 'restart'; name: string }
  | { kind: 'deliver'; to: string; messageType: string; payload: Uint8Array }
  | { kind: 'instantiate'; template: string; name: string }
  | { kind: 'set-timer'; intervalMs: number }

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
    private readonly actions: CtlAction[]
  ) {}

  /** Load the control-actor component with a `girder:host/ctl` plugin and init it. */
  static async load(wasmUrl: string, initArgs: Uint8Array, hooks: CtlHooks = {}): Promise<ControlActor> {
    const actions: CtlAction[] = []
    // girder:host/ctl: the pass-through the control-actor drives. `is-up` is a
    // safe read; the mutating verbs are recorded as actions for the runtime to
    // carry out after the control call (doing it synchronously here would
    // re-enter the scheduler from inside on-child-exit/tick).
    const ctl = {
      restart(name: string): void {
        actions.push({ kind: 'restart', name })
      },
      isUp(name: string): boolean {
        return hooks.isUp?.(name) ?? true
      },
      setTimer(intervalMs: number): void {
        actions.push({ kind: 'set-timer', intervalMs })
      },
      deliver(to: string, messageType: string, payload: Uint8Array): void {
        actions.push({ kind: 'deliver', to, messageType, payload })
      },
      instantiate(template: string, name: string): void {
        actions.push({ kind: 'instantiate', template, name })
      },
    }
    const bindgen = createRuntimeBindgen({
      devMode: true,
      additionalImports: { 'girder:host/ctl': ctl },
    })
    const wasm = new Uint8Array(await (await fetch(wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<ControlExports>(wasm)
    instance.exports.init(initArgs)
    return new ControlActor(instance.exports, actions)
  }

  /** The supervision decision for a failed child (§8.4 → restart | escalate).
   *  Any ctl verbs the policy drove during the call are queued for `takeActions`. */
  onChildExit(exit: ChildExit): Decision {
    return this.exports.onChildExit(exit)
  }

  /** The proactive sweep (host timer): the policy may drive ctl verbs here too. */
  tick(): void {
    this.exports.tick()
  }

  /** Drain the ctl actions the policy drove since the last call (the runtime
   *  carries them out — group fan-out restarts, deliveries, etc.). */
  takeActions(): CtlAction[] {
    return this.actions.splice(0)
  }
}
