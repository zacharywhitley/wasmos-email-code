// S13 #2: the Tier-C runtime-plane in TS. A registry of named actors, per-actor
// mailboxes, a cooperatively-concurrent turn scheduler (§5.4, D4), minimal
// supervision (§8.3/§8.5), and both messaging modes via JSPI:
//   - turn-actors: `handle` per message; `call` (request/reply) suspends.
//   - loop-actors: `run` once for life, driving itself via suspending `recv`
//     and `reply` (§5.4).
// A turn suspended on `call` parks while other actors run (including a loop
// callee). One turn at a time per actor. Single shared context, no Web Workers
// (Tier W).
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'
import { createGirderHost } from './host'
import { ControlActor, type CtlAction } from './control'
import { WorkerActor } from './tier-w'
import type { Message } from './message'

export type { Message }

interface ActorExports {
  init: (args: Uint8Array) => void
  /** turn-actor: bytes (sync) or a promising Promise (JSPI). */
  handle?: (msg: Message) => Uint8Array | Promise<Uint8Array>
  /** loop-actor: runs for life, driving its own recv/reply loop. */
  run?: () => Promise<void> | void
}

type Kind = 'turn' | 'loop' | 'worker'

/** Persisted spawn params so a restart can re-instantiate (§8.5). */
interface SpawnSpec {
  wasmUrl: string
  initArgs: Uint8Array
  kind: Kind
  /** JSPI-transpiled (call/recv suspend; handle/run promising). */
  async: boolean
  /** Tier W: per-turn deadline before `terminate()` (§8.4 DeadlineExceeded). */
  deadlineMs: number
}

interface Entry {
  name: string
  kind: Kind
  spec: SpawnSpec
  /** turn/loop-actor: the in-context instance. */
  exports?: ActorExports
  /** Tier-W actor: its Web Worker handle (kind 'worker'). */
  worker?: WorkerActor
  mailbox: Message[]
  incarnation: bigint
  restarts: number
  down: boolean
  /** turn/worker-actor: a turn is in flight (possibly suspended on `call`). */
  running: boolean
  /** loop-actor: parked on `recv`, awaiting the next message. */
  recvWaiter?: (msg: Message) => void
  /** Tier A: wall-clock deadline for the current turn, enforced at `@yield`. */
  turnDeadline?: number
  /** Tier A: the current turn was killed at a `@yield` past its deadline. */
  tierAKilled?: boolean
}

/** Reserved `host.call` target: the Tier-A reduction-boundary hook (§5.4/§7.4).
 *  A yielding actor calls it between chunks; the runtime interleaves it (mid-turn
 *  fairness) and can kill it past its deadline (mid-turn, in a shared context). */
const YIELD_TARGET = '@yield'

/** §8.4 subset reachable in the browser: a wasm trap, a graceful guest error, or
 *  a control-plane-driven kill (a one-for-all sibling restart). */
export type FailureClass = 'trap' | 'actor-error' | 'supervisor-killed'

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
  /** Transpile turn-actor with JSPI so `call` suspends (request/reply). */
  async?: boolean
  /** Spawn a loop-actor (`run` + suspending `recv`); implies JSPI. */
  loop?: boolean
  /** Tier W (D4a): run in its own Web Worker, killable by `terminate()`. */
  worker?: boolean
  /** Tier W: per-turn deadline (ms) before the worker is terminated. */
  deadlineMs?: number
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
  /** Named spawn templates the control-actor can instantiate from (§2g). */
  private readonly templates = new Map<string, SpawnSpec>()
  private nextIncarnation = 1n
  private nextCorrelation = 1n
  /** Correlation id -> resolver for an in-flight `call` awaiting its reply. */
  private readonly pendingReplies = new Map<bigint, (reply: Uint8Array) => void>()
  private control?: ControlActor
  private timer?: ReturnType<typeof setInterval>
  /** Wakes a parked `drain` when a message is enqueued asynchronously (e.g. a
   *  Tier-W actor's outbound host-call arriving over postMessage). */
  private wakeResolve?: () => void
  readonly trace: TurnTrace[] = []
  readonly events: RuntimeEvent[] = []
  /** Tier A: the actor name at each `@yield`, in order (fairness observability). */
  readonly yields: string[] = []

  /** `restartLimit` = the *native* fallback policy: trap restarts before an actor
   *  goes Down (§8.3), used only when no wasm control-actor is installed. */
  constructor(private readonly restartLimit = 3) {}

  /** Install the S12 wasm control-actor as the supervision policy. */
  async setControlActor(wasmUrl: string, initArgs = new Uint8Array()): Promise<void> {
    this.stopTimer() // clear any prior cadence (hot-swap)
    this.control = await ControlActor.load(wasmUrl, initArgs, {
      isUp: (name) => !this.isDown(name),
    })
    // A set-timer the policy drove at init starts the proactive tick (§2f): the
    // runtime drives the control-actor's `tick` on that cadence (rolling
    // restarts / health sweeps, independent of any failure).
    for (const action of this.control.takeActions()) {
      if (action.kind === 'set-timer') this.startTimer(action.intervalMs)
    }
  }

  /** Drive the control-actor's proactive `tick` and carry out what it drove. */
  private async driveTick(): Promise<void> {
    if (!this.control) return
    try {
      this.control.tick()
      await this.applyCtlActions(this.control.takeActions())
    } catch {
      // A proactive sweep error must not crash the timer loop.
    }
  }

  private startTimer(intervalMs: number): void {
    this.timer = setInterval(() => void this.driveTick(), intervalMs)
  }

  /** Stop the proactive tick (hot-swap, or test cleanup). */
  stopTimer(): void {
    if (this.timer !== undefined) {
      clearInterval(this.timer)
      this.timer = undefined
    }
  }

  /** Carry out the mechanism the control-actor drove via `girder:host/ctl` (one-
   *  for-all restarts, deliveries). `instantiate` (templates) and `set-timer`
   *  (the proactive tick) are deferred. */
  private async applyCtlActions(actions: CtlAction[]): Promise<void> {
    for (const action of actions) {
      if (action.kind === 'restart') {
        await this.restartNamed(action.name)
      } else if (action.kind === 'deliver') {
        this.deliver(action.to, this.envelope('control', action.to, action.messageType, action.payload))
      } else if (action.kind === 'instantiate') {
        const spec = this.templates.get(action.template)
        if (spec && !this.actors.has(action.name)) await this.spawnFromSpec(action.name, spec)
      }
    }
  }

  /** A control-plane-driven restart of a (healthy) actor — the one-for-all
   *  mechanism. Distinct from a failure: classified `supervisor-killed` (§8.4). */
  private async restartNamed(name: string): Promise<void> {
    const entry = this.actors.get(name)
    if (!entry || entry.down) return
    await this.restart(entry)
    this.events.push({ actor: name, event: 'restarted', failure: 'supervisor-killed', restarts: entry.restarts })
  }

  private toSpec(wasmUrl: string, opts: SpawnOptions): SpawnSpec {
    const kind: Kind = opts.worker ? 'worker' : opts.loop ? 'loop' : 'turn'
    return {
      wasmUrl,
      initArgs: opts.initArgs ?? new Uint8Array(),
      kind,
      async: kind === 'loop' ? true : (opts.async ?? false),
      deadlineMs: opts.deadlineMs ?? 5000,
    }
  }

  /** Register a named spawn template the control-actor can `ctl.instantiate` (§2g). */
  registerTemplate(template: string, wasmUrl: string, opts: SpawnOptions = {}): void {
    this.templates.set(template, this.toSpec(wasmUrl, opts))
  }

  /** Load a girder:actor component, give it a routed host, init it, register it. */
  async spawn(name: string, wasmUrl: string, opts: SpawnOptions = {}): Promise<void> {
    await this.spawnFromSpec(name, this.toSpec(wasmUrl, opts))
  }

  private async spawnFromSpec(name: string, spec: SpawnSpec): Promise<void> {
    const incarnation = this.nextIncarnation++
    const entry: Entry = {
      name,
      kind: spec.kind,
      spec,
      mailbox: [],
      incarnation,
      restarts: 0,
      down: false,
      running: false,
    }
    if (spec.kind === 'worker') {
      // Tier W (D4a): an isolated Web Worker, reached via the registry/scheduler.
      entry.worker = this.makeWorker(name, spec)
    } else {
      entry.exports = await this.instantiate(name, spec, incarnation)
    }
    this.actors.set(name, entry)
    if (spec.kind === 'loop') this.startLoop(entry)
  }

  /** A Tier-W worker whose outbound send/call bridge back into this runtime. */
  private makeWorker(name: string, spec: SpawnSpec): WorkerActor {
    return new WorkerActor(name, spec.wasmUrl, {
      async: spec.async,
      onHostSend: (to, type, payload) => this.deliver(to, this.envelope(name, to, type, payload)),
      onHostCall: (to, type, payload) => this.call(name, to, type, payload),
    })
  }

  /** Build one incarnation: routed host -> RuntimeBindgen -> init -> exports. */
  private async instantiate(name: string, spec: SpawnSpec, incarnation: bigint): Promise<ActorExports> {
    const host = createGirderHost(name, {
      incarnation: { hi: 0n, lo: incarnation },
      onSend: (to, type, payload) => this.deliver(to, this.envelope(name, to, type, payload)),
      onCall: (to, type, payload) => this.call(name, to, type, payload),
      onRecv: () => this.recv(name),
      onReply: (correlation, payload) => this.replyTo(correlation, payload),
    })
    // JSPI for suspending actors (D7): loop-actors suspend on recv (export run);
    // async turn-actors suspend on call (export handle). Sync turn-actors don't.
    const jcoOptions =
      spec.kind === 'loop'
        ? { asyncMode: 'jspi' as const, asyncImports: ['girder:actor/host@0.1.0#recv'], asyncExports: ['run'] }
        : spec.async
          ? { asyncMode: 'jspi' as const, asyncImports: ['girder:actor/host@0.1.0#call'], asyncExports: ['handle'] }
          : undefined
    const bindgen = createRuntimeBindgen({ devMode: true, additionalImports: host.imports, jcoOptions })
    const wasm = new Uint8Array(await (await fetch(spec.wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<ActorExports>(wasm)
    instance.exports.init(spec.initArgs)
    return instance.exports
  }

  /** Start (or restart) a loop-actor's `run`. It parks on `recv` for life; a
   *  trap rejects the run Promise -> supervised like a turn trap. */
  private startLoop(entry: Entry): void {
    const run = entry.exports.run
    if (!run) return
    Promise.resolve(run()).catch((err) => void this.onLoopFailure(entry, err))
  }

  /** A loop-actor's `run` rejected. A trap is supervised (restart -> re-run, up
   *  to the limit, then Down); a graceful error from `run` is terminal. */
  private async onLoopFailure(entry: Entry, err: unknown): Promise<void> {
    if (entry.down) return
    const failure: FailureClass = err instanceof WebAssembly.RuntimeError ? 'trap' : 'actor-error'
    this.trace.push({ actor: entry.name, messageType: '<run>', payload: '', outcome: failure, error: describeError(err) })
    if (failure === 'trap') await this.superviseTrap(entry)
    else entry.down = true
  }

  /** The §8.3/§8.5 trap decision, shared by turn-actors and loop-actors: the wasm
   *  control-actor decides if installed (host owns the count), else the native
   *  restart-limit. Restart cycles the incarnation (and re-runs a loop); escalate
   *  goes Down. Then carry out any mechanism the policy drove (one-for-all). */
  private async superviseTrap(entry: Entry): Promise<void> {
    const decision = this.control
      ? this.control.onChildExit({ name: entry.name, failure: 'trap', restarts: entry.restarts })
      : entry.restarts < this.restartLimit
        ? 'restart'
        : 'escalate'
    if (decision === 'restart') {
      await this.restart(entry)
      this.events.push({ actor: entry.name, event: 'restarted', failure: 'trap', restarts: entry.restarts })
      if (entry.kind === 'loop') this.startLoop(entry)
    } else {
      entry.down = true
      this.events.push({ actor: entry.name, event: 'down', failure: 'trap', restarts: entry.restarts })
    }
    if (this.control) await this.applyCtlActions(this.control.takeActions())
  }

  /** Cycle the incarnation (§8.5): a fresh instance = fresh linear memory (a
   *  fresh Web Worker for Tier W). */
  private async restart(entry: Entry): Promise<void> {
    entry.restarts++
    entry.incarnation = this.nextIncarnation++
    if (entry.kind === 'worker') {
      entry.worker?.terminate()
      entry.worker = this.makeWorker(entry.name, entry.spec)
    } else {
      entry.exports = await this.instantiate(entry.name, entry.spec, entry.incarnation)
      entry.recvWaiter = undefined
    }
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

  /** Enqueue into the target: wake a loop-actor parked on `recv`, else mailbox. */
  private enqueue(entry: Entry, msg: Message): void {
    if (entry.kind === 'loop' && entry.recvWaiter) {
      const waiter = entry.recvWaiter
      entry.recvWaiter = undefined
      waiter(msg)
    } else {
      entry.mailbox.push(msg)
      // Wake a parked drain so it re-pumps (covers async deliveries — a Tier-W
      // actor's outbound host-call arriving after pump already ran).
      this.wakeResolve?.()
    }
  }

  /** Whether any scheduler-driven (turn/worker) actor has a pending message. */
  private anyReadyMailbox(): boolean {
    for (const entry of this.actors.values()) {
      if ((entry.kind === 'turn' || entry.kind === 'worker') && !entry.down && entry.mailbox.length > 0) {
        return true
      }
    }
    return false
  }

  /** Deliver to a named actor (non-blocking, §6.5). Unknown/down target dropped. */
  deliver(to: string, msg: Message): void {
    const entry = this.actors.get(to)
    if (entry && !entry.down) this.enqueue(entry, msg)
  }

  /** External entry: the host injects a message from outside the actor system. */
  inject(to: string, type: string, payload: Uint8Array): void {
    this.deliver(to, this.envelope('host', to, type, payload))
  }

  /**
   * Request/reply (§10.3): enqueue a correlated request and return a Promise
   * that resolves when the callee answers (a turn-actor's correlated return, or
   * a loop-actor's `reply`). The caller's guest fiber suspends on it via JSPI.
   */
  private call(from: string, to: string, messageType: string, payload: Uint8Array): Promise<Uint8Array> {
    // Tier A (§7.4): a yield to the reserved hook — the runtime, not a peer,
    // answers it (fairness + a mid-turn deadline kill in the shared context).
    if (to === YIELD_TARGET) return this.tierAYield(from)
    const target = this.actors.get(to)
    if (!target || target.down) {
      return Promise.reject(new Error(`call: no such actor '${to}'`))
    }
    const correlation = this.nextCorrelation++
    return new Promise<Uint8Array>((resolve) => {
      this.pendingReplies.set(correlation, resolve)
      this.enqueue(target, {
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

  /**
   * Tier A (§7.4): the `@yield` reduction-boundary hook. Records the yield (for
   * fairness observability), kills the turn if it has run past its deadline (by
   * rejecting — a mid-turn kill in the SHARED context, no Web Worker needed), and
   * otherwise yields to the event loop so other actors interleave (mid-turn
   * fairness — the thing the cooperative scheduler lacked for a single long turn).
   */
  private async tierAYield(name: string): Promise<Uint8Array> {
    this.yields.push(name)
    const entry = this.actors.get(name)
    if (entry?.turnDeadline !== undefined && performance.now() > entry.turnDeadline) {
      entry.tierAKilled = true
      throw new Error('girder: tier-a turn deadline exceeded')
    }
    await new Promise((resolve) => setTimeout(resolve, 0)) // yield to the event loop
    return new Uint8Array()
  }

  /** Loop-actor `recv` (§5.4): the next message, or park until one arrives. */
  private recv(name: string): Promise<Message> {
    return new Promise<Message>((resolve) => {
      const entry = this.actors.get(name)
      if (!entry) return
      const msg = entry.mailbox.shift()
      if (msg) resolve(msg)
      else entry.recvWaiter = resolve
    })
  }

  /** Resolve a suspended `call` with its reply (a turn return or loop `reply`). */
  private replyTo(correlation: bigint, payload: Uint8Array): void {
    const resolve = this.pendingReplies.get(correlation)
    if (resolve) {
      this.pendingReplies.delete(correlation)
      resolve(payload)
    }
  }

  /** Whether an actor by this name is registered (e.g. came into being via
   *  `ctl.instantiate`). */
  has(name: string): boolean {
    return this.actors.has(name)
  }

  isDown(name: string): boolean {
    return this.actors.get(name)?.down ?? true
  }

  restartsOf(name: string): number {
    return this.actors.get(name)?.restarts ?? 0
  }

  /** Run one turn-actor turn: handle (sync or suspending), record the outcome,
   *  resolve a correlated reply, or supervise a trap (§8.3/§8.5). */
  private async runTurn(entry: Entry, msg: Message): Promise<void> {
    if (entry.kind === 'worker') return this.runWorkerTurn(entry, msg)
    const handle = entry.exports?.handle
    if (!handle) return
    // Tier A: arm this turn's deadline, enforced at the next `@yield`.
    entry.turnDeadline = performance.now() + entry.spec.deadlineMs
    let reply: Uint8Array
    try {
      const out = handle(msg)
      reply = out instanceof Promise ? await out : out
    } catch (err) {
      // Tier A: a turn killed at a `@yield` past its deadline (mid-turn, shared
      // context) — DeadlineExceeded (§8.4), terminal.
      if (entry.tierAKilled) {
        entry.tierAKilled = false
        this.trace.push({
          actor: entry.name,
          messageType: msg.messageType,
          payload: dec(msg.payload),
          outcome: 'trap',
          error: `tier-a deadline exceeded (${entry.spec.deadlineMs}ms)`,
        })
        entry.down = true
        this.events.push({ actor: entry.name, event: 'down', failure: 'supervisor-killed', restarts: entry.restarts })
        return
      }
      const failure: FailureClass = err instanceof WebAssembly.RuntimeError ? 'trap' : 'actor-error'
      this.trace.push({
        actor: entry.name,
        messageType: msg.messageType,
        payload: dec(msg.payload),
        outcome: failure,
        error: describeError(err),
      })
      if (failure === 'trap') await this.superviseTrap(entry)
      return
    }
    this.trace.push({
      actor: entry.name,
      messageType: msg.messageType,
      payload: dec(msg.payload),
      outcome: 'reply',
      reply: dec(reply),
    })
    // The host owns correlation (§5.3): a correlated request's return resolves
    // the caller's suspended `call`.
    if (msg.correlation !== undefined) this.replyTo(msg.correlation, reply)
  }

  /** Run one turn on a Tier-W (worker-isolated) actor: postMessage the turn with
   *  a deadline; a reply resolves a correlation, a deadline-kill (terminate) is
   *  a §8.4 DeadlineExceeded that the runtime supervises like a trap. */
  private async runWorkerTurn(entry: Entry, msg: Message): Promise<void> {
    const result = await entry.worker!.handle(msg, entry.spec.deadlineMs)
    if (result.killed) {
      this.trace.push({
        actor: entry.name,
        messageType: msg.messageType,
        payload: dec(msg.payload),
        outcome: 'trap',
        error: `deadline exceeded (${entry.spec.deadlineMs}ms) — worker terminated`,
      })
      await this.superviseTrap(entry)
      return
    }
    const reply = result.reply ?? new Uint8Array()
    this.trace.push({
      actor: entry.name,
      messageType: msg.messageType,
      payload: dec(msg.payload),
      outcome: 'reply',
      reply: dec(reply),
    })
    if (msg.correlation !== undefined) this.replyTo(msg.correlation, reply)
  }

  /**
   * Tier-C scheduler (D4), cooperatively concurrent. `pump` dispatches every
   * ready TURN-actor (one turn each — running/down/empty skipped) until none are
   * ready; then it awaits the next turn to settle and pumps again. Loop-actors
   * drive themselves (via `recv`) and are not dispatched here; their processing
   * advances through the same microtask interleaving while a turn awaits. A turn
   * suspended on `call` parks without blocking others. Returns once quiescent.
   */
  async drain(maxTurns = 10_000): Promise<void> {
    let turns = 0
    const inFlight = new Set<Promise<void>>()
    const pump = (): void => {
      let dispatched = true
      while (dispatched) {
        dispatched = false
        for (const entry of this.actors.values()) {
          // Loop-actors drive themselves via recv; turn- and worker-actors are
          // dispatched here (one turn at a time each).
          if (entry.kind === 'loop' || entry.down || entry.running || entry.mailbox.length === 0) {
            continue
          }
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
    while (inFlight.size > 0 || this.anyReadyMailbox()) {
      const wake = new Promise<void>((resolve) => {
        this.wakeResolve = resolve
      })
      await (inFlight.size > 0 ? Promise.race([...inFlight, wake]) : wake)
      this.wakeResolve = undefined
      pump()
    }
  }
}
