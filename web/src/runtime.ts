// S13 #2: the Tier-C runtime-plane in TS. A registry of named actors, a
// per-actor mailbox, a cooperative turn scheduler that interleaves turns at TURN
// BOUNDARIES (§5.4 reduction-boundary model — never mid-turn, D4), and minimal
// supervision (§8.3/§8.5): a trap restarts the actor as a fresh incarnation up
// to a limit, then it goes Down. `send` routes into the target's mailbox; the
// scheduler drains until quiescent. Single shared context, no Web Workers (Tier
// W). Suspending `call`/`recv` are NOT here — they need async component support.
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'
import { createGirderHost } from './host'
import { ControlActor } from './control'

export interface Message {
  source: { name: string; incarnation: { hi: bigint; lo: bigint } }
  destination: string
  correlation?: bigint
  messageType: string
  payload: Uint8Array
  metadata: Array<[string, string]>
  timestamp: bigint
  lane: 'request' | 'reply'
}

interface TurnActor {
  init: (args: Uint8Array) => void
  handle: (msg: Message) => Uint8Array
}

/** Persisted spawn params so a restart can re-instantiate (§8.5). */
interface SpawnSpec {
  wasmUrl: string
  initArgs: Uint8Array
}

interface Entry {
  name: string
  spec: SpawnSpec
  handle: (msg: Message) => Uint8Array
  mailbox: Message[]
  incarnation: bigint
  restarts: number
  down: boolean
}

/** §8.4 subset reachable in the browser: a wasm trap, or a graceful guest error. */
export type FailureClass = 'trap' | 'actor-error'

/** A turn outcome, for assertions / observability. */
export interface TurnTrace {
  actor: string
  messageType: string
  payload: string
  outcome: 'reply' | FailureClass
  reply?: string
  error?: string
}

/** A supervision event (§8.3/§8.5). */
export interface RuntimeEvent {
  actor: string
  event: 'restarted' | 'down'
  failure: FailureClass
  restarts: number
}

const dec = (b: Uint8Array): string => new TextDecoder().decode(b)

export class BrowserRuntime {
  private readonly actors = new Map<string, Entry>()
  private nextIncarnation = 1n
  private control?: ControlActor
  readonly trace: TurnTrace[] = []
  readonly events: RuntimeEvent[] = []

  /** `restartLimit` = the *native* fallback policy: trap restarts before an actor
   *  goes Down (§8.3), used only when no wasm control-actor is installed. */
  constructor(private readonly restartLimit = 3) {}

  /**
   * Install the S12 wasm control-actor as the supervision *policy* (the browser
   * analogue of `Runtime::set_control_actor`). When set, a trap consults its
   * `on-child-exit` for restart-vs-escalate; the host keeps the count (§8.3) and
   * carries out the decision. `is-up` reads live liveness; the mutating ctl verbs
   * are recorded (group fan-out / proactive tick are later increments).
   */
  async setControlActor(wasmUrl: string, initArgs = new Uint8Array()): Promise<void> {
    this.control = await ControlActor.load(wasmUrl, initArgs, {
      isUp: (name) => !this.isDown(name),
    })
  }

  /** Load a girder:actor component, give it a routed host, init it, register it. */
  async spawn(name: string, wasmUrl: string, initArgs = new Uint8Array()): Promise<void> {
    const spec: SpawnSpec = { wasmUrl, initArgs }
    const incarnation = this.nextIncarnation++
    const handle = await this.instantiate(name, spec, incarnation)
    this.actors.set(name, { name, spec, handle, mailbox: [], incarnation, restarts: 0, down: false })
  }

  /** Build one incarnation: routed host -> RuntimeBindgen -> init -> handle. */
  private async instantiate(
    name: string,
    spec: SpawnSpec,
    incarnation: bigint
  ): Promise<(msg: Message) => Uint8Array> {
    const host = createGirderHost(name, {
      incarnation: { hi: 0n, lo: incarnation },
      // Fire-and-forget send routes straight into the target's mailbox (§6.5).
      onSend: (to, type, payload) => this.deliver(to, this.envelope(name, to, type, payload)),
    })
    const bindgen = createRuntimeBindgen({ devMode: true, additionalImports: host.imports })
    const wasm = new Uint8Array(await (await fetch(spec.wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<TurnActor>(wasm)
    instance.exports.init(spec.initArgs)
    return instance.exports.handle
  }

  /** Cycle the incarnation (§8.5): a fresh instance = fresh linear memory. */
  private async restart(entry: Entry): Promise<void> {
    entry.restarts++
    entry.incarnation = this.nextIncarnation++
    entry.handle = await this.instantiate(entry.name, entry.spec, entry.incarnation)
  }

  /** Host-stamped envelope (§5.2/§5.3/§11.1): the runtime owns it, not the guest. */
  private envelope(from: string, to: string, type: string, payload: Uint8Array): Message {
    return {
      source: { name: from, incarnation: { hi: 0n, lo: 0n } },
      destination: to,
      messageType: type,
      payload,
      metadata: [],
      timestamp: 0n,
      lane: 'request',
    }
  }

  /** Enqueue into the target's mailbox (non-blocking, §6.5). Unknown target dropped. */
  deliver(to: string, msg: Message): void {
    this.actors.get(to)?.mailbox.push(msg)
  }

  /** External entry: the host injects a message from outside the actor system. */
  inject(to: string, type: string, payload: Uint8Array): void {
    this.deliver(to, this.envelope('host', to, type, payload))
  }

  isDown(name: string): boolean {
    return this.actors.get(name)?.down ?? true
  }

  restartsOf(name: string): number {
    return this.actors.get(name)?.restarts ?? 0
  }

  /**
   * Tier-C scheduler (D4): a pass runs at most ONE turn per live actor, yielding
   * to the event loop between turns — fairness at the reduction boundary (§5.4),
   * never mid-turn. A turn that traps restarts the actor (fresh incarnation) up
   * to `restartLimit`, then it goes Down (§8.3/§8.5). Down actors are skipped.
   * Repeats while any turn ran; returns once quiescent. `maxTurns` guards a cycle.
   */
  async drain(maxTurns = 10_000): Promise<void> {
    let turns = 0
    let progressed = true
    while (progressed) {
      progressed = false
      for (const entry of this.actors.values()) {
        if (entry.down || entry.mailbox.length === 0) continue
        const msg = entry.mailbox.shift() as Message
        progressed = true
        try {
          const reply = entry.handle(msg)
          this.trace.push({
            actor: entry.name,
            messageType: msg.messageType,
            payload: dec(msg.payload),
            outcome: 'reply',
            reply: dec(reply),
          })
        } catch (err) {
          // A wasm trap (§8.4 Trap) surfaces as WebAssembly.RuntimeError; any
          // other throw is treated as a graceful guest actor-error (not fatal).
          const failure: FailureClass =
            err instanceof WebAssembly.RuntimeError ? 'trap' : 'actor-error'
          this.trace.push({
            actor: entry.name,
            messageType: msg.messageType,
            payload: dec(msg.payload),
            outcome: failure,
            error: err instanceof Error ? err.message : String(err),
          })
          if (failure === 'trap') {
            // The wasm control-actor decides if installed (host owns the count,
            // §8.3); otherwise the native restart-limit fallback. Either way the
            // host carries out restart-vs-escalate.
            const decision = this.control
              ? this.control.onChildExit({ name: entry.name, failure: 'trap', restarts: entry.restarts })
              : entry.restarts < this.restartLimit
                ? 'restart'
                : 'escalate'
            if (decision === 'restart') {
              await this.restart(entry)
              this.events.push({ actor: entry.name, event: 'restarted', failure, restarts: entry.restarts })
            } else {
              entry.down = true
              this.events.push({ actor: entry.name, event: 'down', failure, restarts: entry.restarts })
            }
          }
          // A graceful actor-error is a handled reply, not a failure — no restart.
        }
        if (++turns > maxTurns) throw new Error(`drain exceeded ${maxTurns} turns (cycle?)`)
        // Yield at the turn boundary so no actor monopolizes the loop (Tier C).
        await Promise.resolve()
      }
    }
  }
}
