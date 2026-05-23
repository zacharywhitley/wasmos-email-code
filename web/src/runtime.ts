// S13 #2: the Tier-C runtime-plane in TS. A registry of named actors, a
// per-actor mailbox, a cooperative turn scheduler (§5.4 reduction-boundary
// model, D4), minimal supervision (§8.3/§8.5), and request/reply via JSPI.
//
// The scheduler is COOPERATIVELY CONCURRENT: each turn is a Promise, and a turn
// that suspends on `call` (host-async, §10.3) parks while OTHER actors' turns
// run — including the callee, whose reply resumes the caller. One turn at a time
// per actor (actors are single-threaded). Single shared context, no Web Workers
// (Tier W). `recv` (loop-actors) is still deferred.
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
  // Sync actors return bytes; JSPI (async) actors return a promising Promise.
  handle: (msg: Message) => Uint8Array | Promise<Uint8Array>
}

/** Persisted spawn params so a restart can re-instantiate (§8.5). */
interface SpawnSpec {
  wasmUrl: string
  initArgs: Uint8Array
  /** JSPI-transpiled (imports `call`/`recv` suspend; `handle` is promising). */
  async: boolean
}

interface Entry {
  name: string
  spec: SpawnSpec
  handle: (msg: Message) => Uint8Array | Promise<Uint8Array>
  mailbox: Message[]
  incarnation: bigint
  restarts: number
  down: boolean
  /** A turn is in flight (possibly suspended on `call`); no concurrent turn. */
  running: boolean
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

export interface SpawnOptions {
  initArgs?: Uint8Array
  /** Transpile with JSPI so `call`/`recv` suspend (needed for request/reply). */
  async?: boolean
}

const dec = (b: Uint8Array): string => new TextDecoder().decode(b)

/** Describe a thrown failure: a graceful `actor-error` arrives as jco's
 *  `ComponentError` carrying the variant in `.payload` ({tag,val}); a trap is a
 *  `WebAssembly.RuntimeError` with a message. */
function describeError(err: unknown): string {
  const payload = (err as { payload?: unknown }).payload
  if (payload !== undefined) {
    return typeof payload === 'string' ? payload : JSON.stringify(payload)
  }
  return err instanceof Error ? err.message : String(err)
}

export class BrowserRuntime {
  private readonly actors = new Map<string, Entry>()
  private nextIncarnation = 1n
  private nextCorrelation = 1n
  /** Correlation id -> resolver for an in-flight `call` awaiting its reply. */
  private readonly pendingReplies = new Map<bigint, (reply: Uint8Array) => void>()
  private control?: ControlActor
  readonly trace: TurnTrace[] = []
  readonly events: RuntimeEvent[] = []

  /** `restartLimit` = the *native* fallback policy: trap restarts before an actor
   *  goes Down (§8.3), used only when no wasm control-actor is installed. */
  constructor(private readonly restartLimit = 3) {}

  /** Install the S12 wasm control-actor as the supervision policy (the browser
   *  analogue of `Runtime::set_control_actor`). */
  async setControlActor(wasmUrl: string, initArgs = new Uint8Array()): Promise<void> {
    this.control = await ControlActor.load(wasmUrl, initArgs, {
      isUp: (name) => !this.isDown(name),
    })
  }

  /** Load a girder:actor component, give it a routed host, init it, register it. */
  async spawn(name: string, wasmUrl: string, opts: SpawnOptions = {}): Promise<void> {
    const spec: SpawnSpec = {
      wasmUrl,
      initArgs: opts.initArgs ?? new Uint8Array(),
      async: opts.async ?? false,
    }
    const incarnation = this.nextIncarnation++
    const handle = await this.instantiate(name, spec, incarnation)
    this.actors.set(name, {
      name,
      spec,
      handle,
      mailbox: [],
      incarnation,
      restarts: 0,
      down: false,
      running: false,
    })
  }

  /** Build one incarnation: routed host -> RuntimeBindgen -> init -> handle. */
  private async instantiate(
    name: string,
    spec: SpawnSpec,
    incarnation: bigint
  ): Promise<(msg: Message) => Uint8Array | Promise<Uint8Array>> {
    const host = createGirderHost(name, {
      incarnation: { hi: 0n, lo: incarnation },
      onSend: (to, type, payload) => this.deliver(to, this.envelope(name, to, type, payload)),
      onCall: (to, type, payload) => this.call(name, to, type, payload),
    })
    // JSPI for actors that suspend on call/recv (D7): mark the suspending import
    // and the promising export. Sync actors transpile sync (handle returns bytes).
    const jcoOptions = spec.async
      ? {
          asyncMode: 'jspi' as const,
          asyncImports: ['girder:actor/host@0.1.0#call'],
          asyncExports: ['handle'],
        }
      : undefined
    const bindgen = createRuntimeBindgen({
      devMode: true,
      additionalImports: host.imports,
      jcoOptions,
    })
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

  /**
   * Request/reply (§10.3): enqueue a correlated request to `to` and return a
   * Promise that resolves when the callee's turn produces the reply. The caller's
   * guest fiber suspends on this Promise via JSPI; the scheduler keeps running
   * other actors meanwhile.
   */
  private call(from: string, to: string, messageType: string, payload: Uint8Array): Promise<Uint8Array> {
    const target = this.actors.get(to)
    if (!target || target.down) {
      return Promise.reject(new Error(`call: no such actor '${to}'`))
    }
    const correlation = this.nextCorrelation++
    return new Promise<Uint8Array>((resolve) => {
      this.pendingReplies.set(correlation, resolve)
      target.mailbox.push({
        source: { name: from, incarnation: { hi: 0n, lo: 0n } },
        destination: to,
        correlation,
        messageType,
        payload,
        metadata: [],
        timestamp: 0n,
        lane: 'request',
      })
    })
  }

  isDown(name: string): boolean {
    return this.actors.get(name)?.down ?? true
  }

  restartsOf(name: string): number {
    return this.actors.get(name)?.restarts ?? 0
  }

  /** Run one turn for `entry` on `msg`: handle (sync or suspending), record the
   *  outcome, resolve a correlated reply, or supervise a trap. */
  private async runTurn(entry: Entry, msg: Message): Promise<void> {
    let reply: Uint8Array
    try {
      const out = entry.handle(msg)
      reply = out instanceof Promise ? await out : out
    } catch (err) {
      // A wasm trap (§8.4 Trap) surfaces as WebAssembly.RuntimeError; any other
      // throw is a graceful guest actor-error (not fatal).
      const failure: FailureClass = err instanceof WebAssembly.RuntimeError ? 'trap' : 'actor-error'
      this.trace.push({
        actor: entry.name,
        messageType: msg.messageType,
        payload: dec(msg.payload),
        outcome: failure,
        error: describeError(err),
      })
      if (failure === 'trap') {
        // The wasm control-actor decides if installed (host owns the count,
        // §8.3); otherwise the native restart-limit fallback.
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
      return
    }
    this.trace.push({
      actor: entry.name,
      messageType: msg.messageType,
      payload: dec(msg.payload),
      outcome: 'reply',
      reply: dec(reply),
    })
    // The host owns correlation (§5.3): a correlated request's return is routed
    // back as the reply, resolving the caller's suspended `call`.
    if (msg.correlation !== undefined) {
      const resolve = this.pendingReplies.get(msg.correlation)
      if (resolve) {
        this.pendingReplies.delete(msg.correlation)
        resolve(reply)
      }
    }
  }

  /**
   * Tier-C scheduler (D4), cooperatively concurrent. `pump` dispatches every
   * ready actor (one turn each — a running/suspended actor is skipped) until
   * none are ready; then it awaits the next turn to settle and pumps again. A
   * turn suspended on `call` parks without blocking the others, so the callee
   * runs and its reply resumes the caller. Returns once quiescent (no mailbox
   * messages and no in-flight turns). `maxTurns` guards a cycle.
   */
  async drain(maxTurns = 10_000): Promise<void> {
    let turns = 0
    const inFlight = new Set<Promise<void>>()
    const pump = (): void => {
      let dispatched = true
      while (dispatched) {
        dispatched = false
        for (const entry of this.actors.values()) {
          if (entry.down || entry.running || entry.mailbox.length === 0) continue
          const msg = entry.mailbox.shift() as Message
          entry.running = true
          dispatched = true
          if (++turns > maxTurns) throw new Error(`drain exceeded ${maxTurns} turns (cycle?)`)
          const p = this.runTurn(entry, msg).finally(() => {
            entry.running = false
            inFlight.delete(p)
          })
          inFlight.add(p)
        }
      }
    }
    pump()
    while (inFlight.size > 0) {
      await Promise.race(inFlight)
      pump()
    }
  }
}
