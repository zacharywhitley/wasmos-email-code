// S13 #2 (Slice 5): the S12 control plane, in the browser. The control-actor
// is itself a wasm component (girder:control world) — it exports
// `on-child-exit -> decision` + `tick` and imports `girder:host/ctl`. Loaded
// via the shared @tegmentum/wasmos-browser runtime-guest driver, it is the
// supervision *policy* the BrowserRuntime consults, and it *drives* the host:
// the mutating ctl verbs (restart/deliver/instantiate/set-timer) are recorded
// as structured actions during on-child-exit/tick, then the runtime carries
// them out AFTER the export returns (acting synchronously inside would
// re-enter the scheduler).
//
// Migration note: this used to boot through jco's `createRuntimeBindgen`. The
// new path uses the wit-js-bindgen `bindRuntimeGuest` facade + a manual
// `girder:host/ctl@0.1.0` router. Manual because the compiled control-actor
// component imports only the SUBSET of ctl funcs it actually calls
// (structural import subtyping — `stop` is dropped since the policy never
// stops actors), and the runtime-guest matches provider funcs to component
// imports by INDEX. Under the runtime-guest all exports are Promise-
// returning, so `onChildExit`/`tick` become async — callers already live
// inside async supervision paths.
import { getRuntimeGuest } from './boot'
import {
  encodeFrame,
  decodeFrame,
  // eslint-disable-next-line @typescript-eslint/ban-ts-comment
  // @ts-ignore — the emitted .mjs has no companion type declarations for
  // the internal encoders; used as an untyped surface here.
} from './gen/turn-actor.runtime-guest.mjs'
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — no companion .d.ts is written for the control world.
import { bindRuntimeGuest as bindControl } from './gen/control.runtime-guest.mjs'

/** girder:control/types — the wit-js-bindgen emitter lowers WIT enums to
 *  string unions, just like jco did. */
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

interface ControlFacade {
  'girder:control/control-lifecycle@0.1.0': {
    init: (args: Uint8Array) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
    onChildExit: (exit: ChildExit) => Promise<Decision>
    tick: () => Promise<void>
  }
}

/** Read-only hooks the `girder:host/ctl` plugin may consult (no mutation — the
 *  control-actor calls these synchronously inside on-child-exit, so they must
 *  not re-enter the scheduler). */
export interface CtlHooks {
  isUp?: (name: string) => boolean
}

// -- byte-frame codec helpers (see host.ts for the fuller notes) ------------
interface Val { tag: string; [k: string]: unknown }
const asString = (v: Val): string => (v.val as string) ?? ''
const asU32 = (v: Val): number => v.val as number
const asList = (v: Val): Val[] => v.items as Val[]
const asU8 = (v: Val): number => v.val as number
const asBytes = (v: Val): Uint8Array => Uint8Array.from(asList(v).map(asU8))
const encBool = (val: boolean): Val => ({ tag: 'bool', val })

/** The control-actor's declared imports on girder:host/ctl@0.1.0 in wire
 *  order (matches `wasm-tools component wit web/public/control-actor.wasm`);
 *  the compiled component drops `stop` because the policy never calls it. */
const CONTROL_CTL_FUNCS = ['restart', 'is-up', 'set-timer', 'deliver', 'instantiate'] as const

export class ControlActor {
  private constructor(
    private readonly iface: ControlFacade['girder:control/control-lifecycle@0.1.0'],
    private readonly actions: CtlAction[]
  ) {}

  /** Load the control-actor component with a `girder:host/ctl` plugin and init it. */
  static async load(wasmUrl: string, initArgs: Uint8Array, hooks: CtlHooks = {}): Promise<ControlActor> {
    const actions: CtlAction[] = []
    // The pass-through the control-actor drives. `is-up` is a safe read; the
    // mutating verbs are recorded as actions for the runtime to carry out
    // after the control call (doing it synchronously here would re-enter the
    // scheduler from inside on-child-exit/tick).
    type Handler = (args: Val[]) => Uint8Array | Promise<Uint8Array>
    const handlers: Record<string, Handler> = {
      restart: (args) => {
        actions.push({ kind: 'restart', name: asString(args[0]) })
        return encodeFrame([])
      },
      stop: (_args) => {
        // Not exercised by the walking-skeleton fixture; the component
        // doesn't even import it, so this branch is dead. Kept for
        // completeness — a future policy calling it would need a
        // `{ kind: 'stop', name }` action wired into the runtime.
        return encodeFrame([])
      },
      'is-up': (args) => {
        const name = asString(args[0])
        return encodeFrame([encBool(hooks.isUp?.(name) ?? true)])
      },
      'set-timer': (args) => {
        actions.push({ kind: 'set-timer', intervalMs: asU32(args[0]) })
        return encodeFrame([])
      },
      deliver: (args) => {
        actions.push({
          kind: 'deliver',
          to: asString(args[0]),
          messageType: asString(args[1]),
          payload: asBytes(args[2]),
        })
        return encodeFrame([])
      },
      instantiate: (args) => {
        actions.push({
          kind: 'instantiate',
          template: asString(args[0]),
          name: asString(args[1]),
        })
        return encodeFrame([])
      },
    }

    const boot = await getRuntimeGuest()
    const typesHandle = boot.driver.registerHostProvider('girder:control/types@0.1.0', 0)
    boot.driver.registerRouter(typesHandle, () => {
      throw new Error('girder:control/types@0.1.0 has no funcs to dispatch')
    })
    const ctlHandle = boot.driver.registerHostProvider(
      'girder:host/ctl@0.1.0',
      CONTROL_CTL_FUNCS.length
    )
    boot.driver.registerRouter(ctlHandle, (funcIdx: number, argsFrame: Uint8Array) => {
      const funcName = CONTROL_CTL_FUNCS[funcIdx]
      const handler = handlers[funcName]
      if (!handler) {
        throw new Error(
          `girder:host/ctl@0.1.0: unknown funcIdx=${funcIdx} (funcs=[${CONTROL_CTL_FUNCS.join(', ')}])`
        )
      }
      const args = decodeFrame(argsFrame) as Val[]
      return handler(args)
    })

    const componentBytes = new Uint8Array(await (await fetch(wasmUrl)).arrayBuffer())
    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
      { interfaceName: 'girder:control/types@0.1.0', providerHandle: typesHandle },
      { interfaceName: 'girder:host/ctl@0.1.0', providerHandle: ctlHandle },
    ])
    const api = bindControl(boot.driver, instanceHandle) as ControlFacade
    const iface = api['girder:control/control-lifecycle@0.1.0']
    // Init may drive `set-timer` etc. (§2f) — the runtime pulls those out of
    // takeActions() right after this returns.
    const initResult = await iface.init(initArgs)
    if (initResult && initResult.tag !== 'ok') {
      throw new Error(`control-actor init failed: ${JSON.stringify(initResult.val)}`)
    }
    return new ControlActor(iface, actions)
  }

  /** The supervision decision for a failed child (§8.4 → restart | escalate).
   *  Any ctl verbs the policy drove during the call are queued for `takeActions`. */
  async onChildExit(exit: ChildExit): Promise<Decision> {
    return this.iface.onChildExit(exit)
  }

  /** The proactive sweep (host timer): the policy may drive ctl verbs here too. */
  async tick(): Promise<void> {
    await this.iface.tick()
  }

  /** Drain the ctl actions the policy drove since the last call (the runtime
   *  carries them out — group fan-out restarts, deliveries, etc.). */
  takeActions(): CtlAction[] {
    return this.actions.splice(0)
  }
}
