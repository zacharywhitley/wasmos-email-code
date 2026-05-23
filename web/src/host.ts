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
  /** Every fire-and-forget `send` (no router yet — recorded, §6.5). */
  sends: CapturedSend[]
}

/**
 * Build a single-incarnation host for one actor named `name`. The host assigns
 * the identity (§5.2/§5.3); `incarnation` is fixed for the skeleton (the
 * runtime mints real opaque ids — a later increment).
 */
export function createGirderHost(name: string, incarnation = { hi: 0n, lo: 1n }): GirderHost {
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
    },
    // Fire-and-forget on the request lane (§6.5). No router in the skeleton, so
    // record it; `result<_, send-error>` success lowers to returning void.
    send(to: string, messageType: string, payload: Uint8Array): void {
      sends.push({ to, messageType, payload })
    },
  }

  return { imports: { 'girder:actor/host': host }, logs, sends }
}
