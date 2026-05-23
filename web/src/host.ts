// S13 #2 (increment 2): the `girder:actor/host` plugin — girder's typed host
// surface (wit/actor.wit `interface host`) implemented in TS and registered on
// the polyfill substrate (D6). The polyfill mediates `wasi:*`; girder's own
// interfaces are custom plugins on the same mechanism — passed to RuntimeBindgen
// as `additionalImports`, merged straight into jco's import map under the
// `girder:actor/host` specifier.
//
// Walking-skeleton scope: the three NON-suspending, UNMANAGED imports
// (§9.1) — `self-ref`, `log`, fire-and-forget `send`. `call`/`recv` suspend the
// fiber (host-async, §10.3) and need the Tier-C mailbox + scheduler; the §9
// Managed capability imports come later. The host owns identity (§5.2): the
// guest receives its name from `self-ref`, it never mints one.
import type { Message } from './message'

export interface ActorRef {
  name: string
  incarnation: { hi: bigint; lo: bigint }
}

export interface CapturedLog {
  level: string
  msg: string
}

export interface CapturedSend {
  to: string
  messageType: string
  payload: Uint8Array
}

export interface GirderHost {
  /** The `girder:actor/host` entry for RuntimeBindgen `additionalImports`. */
  imports: { 'girder:actor/host': Record<string, unknown> }
  /** Everything `log` received, in order (the observability sink, §11). */
  logs: CapturedLog[]
  /** Every fire-and-forget `send`, recorded in order (§6.5). */
  sends: CapturedSend[]
}

export interface GirderHostOptions {
  /** Host-assigned identity (§5.2); defaults to a fixed skeleton value. */
  incarnation?: { hi: bigint; lo: bigint }
  /** Route a `send` (e.g. into the runtime's mailboxes). Without it, `send` is
   *  only recorded — the standalone host-plugin gate relies on that. */
  onSend?: (to: string, messageType: string, payload: Uint8Array) => void
  /** Forward a `log` (e.g. to the console / a sink) in addition to recording. */
  onLog?: (level: string, msg: string) => void
  /** Route a `call` (request/reply). Returns a Promise of the reply bytes — the
   *  guest fiber suspends on it (via JSPI) until it resolves (§10.3). Without
   *  it, `call` rejects (no router). */
  onCall?: (to: string, messageType: string, payload: Uint8Array) => Promise<Uint8Array>
  /** Loop-actor blocking receive (§5.4): resolves with the next message; the
   *  guest fiber suspends on it (JSPI) until one arrives. */
  onRecv?: () => Promise<Message>
  /** Loop-actor reply: answer a received request's correlation. */
  onReply?: (correlation: bigint, payload: Uint8Array) => void
}

/**
 * Build a host for one actor named `name`. The host assigns the identity
 * (§5.2/§5.3); the guest receives its name via `self-ref` and never mints one.
 * `onSend`/`onLog` let a runtime route the effects; absent them the calls are
 * simply recorded (the increment-2 host-plugin gate uses that).
 */
export function createGirderHost(name: string, opts: GirderHostOptions = {}): GirderHost {
  const incarnation = opts.incarnation ?? { hi: 0n, lo: 1n }
  const logs: CapturedLog[] = []
  const sends: CapturedSend[] = []

  const host = {
    // This actor's own identity, opaque to the guest (§5.2).
    selfRef(): ActorRef {
      return { name, incarnation }
    },
    // Minimal observability sink — there is no wasi:* surface (§11).
    log(level: string, msg: string): void {
      logs.push({ level, msg })
      opts.onLog?.(level, msg)
    },
    // Fire-and-forget on the request lane (§6.5). Record it, then route it if a
    // runtime is wired in. `result<_, send-error>` success lowers to void.
    send(to: string, messageType: string, payload: Uint8Array): void {
      sends.push({ to, messageType, payload })
      opts.onSend?.(to, messageType, payload)
    },
    // Request/reply (§10.3): host-implemented async — the guest fiber SUSPENDS
    // here (via JSPI) until the reply returns. Async so a JSPI-transpiled actor
    // parks on the pending Promise; the runtime resolves it when the callee's
    // turn produces the correlated reply.
    async call(to: string, messageType: string, payload: Uint8Array): Promise<Uint8Array> {
      if (!opts.onCall) {
        throw new Error('call: no router configured (host not attached to a runtime)')
      }
      return opts.onCall(to, messageType, payload)
    },
    // Loop-actor receive (§5.4/§10.3): suspends until the next message. Async so
    // a JSPI loop-actor's `run` parks here between messages.
    async recv(): Promise<Message> {
      if (!opts.onRecv) {
        throw new Error('recv: no router configured (host not attached to a runtime)')
      }
      return opts.onRecv()
    },
    // Loop-actor reply to a received request's correlation (§6.5).
    reply(correlation: bigint, payload: Uint8Array): void {
      opts.onReply?.(correlation, payload)
    },
  }

  return { imports: { 'girder:actor/host': host }, logs, sends }
}
