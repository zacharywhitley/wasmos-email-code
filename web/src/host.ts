// S13 #2 (Slice 2): the `girder:actor/host` plugin — girder's typed host
// surface (wit/actor.wit `interface host`) implemented in TS and registered on
// the wasmos-browser runtime-guest driver.
//
// Migration note: this used to be a plain-object bundle for the jco polyfill's
// `additionalImports`. The new contract installs a provider + router on the
// wit-js-bindgen runtime-guest driver — call `createGirderHost(name, opts)` to
// get a bundle carrying the observability sinks (`logs`, `sends`) and an
// `install(driver, funcs)` step that registers the provider + companion
// types-only provider and returns their opaque handles.
//
// Why manual routing: cargo-component emits the girder:actor/host import as
// exactly the SUBSET of funcs each fixture actually calls (structural import
// subtyping) — greet-actor imports [send, self-ref, log], forward-actor just
// [send], caller-actor just [call], etc. — while the wit-js-bindgen codegen's
// `registerHostProviders` assumes the full 10-func WIT and dispatches by
// funcIdx. So we register a provider sized to the fixture's actual funcs and
// wire a router that maps funcIdx → funcName → impl. The router is fully
// async so `call` / `recv` return a Promise the JSPI Suspending wrapper can
// suspend the guest fiber on.
import type { Message } from './message'
import type { AnyRuntimeGuestDriver } from '@tegmentum/wasmos-browser'
import {
  encodeFrame,
  decodeFrame,
  // eslint-disable-next-line @typescript-eslint/ban-ts-comment
  // @ts-ignore — the emitted .mjs has no companion type declarations for the
  // internal encoders; we use it as an untyped surface here.
} from './gen/turn-actor.runtime-guest.mjs'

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

export interface InstalledHost {
  /** Opaque provider handle for `girder:actor/host@0.1.0` — feed to
   *  `driver.instantiateWithImports` if the component imports it. */
  providerHandle: number | null
  /** Opaque provider handle for `girder:actor/types@0.1.0` (types-only,
   *  0-func). Always present — every actor fixture imports the types. */
  typesHandle: number
}

export interface GirderHost {
  /** Register the host + types providers on this driver.
   *  `funcs` is the ORDERED list of `girder:actor/host@0.1.0` func names the
   *  target component actually imports (see FIXTURE_HOST_FUNCS in runtime.ts);
   *  pass `[]` for a types-only fixture — the host provider is skipped. */
  install(driver: AnyRuntimeGuestDriver, funcs: readonly string[]): InstalledHost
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

// -----------------------------------------------------------------
// Byte-frame codec helpers.
//
// The wit-js-bindgen runtime-guest codec lowers WIT values to tagged JS
// objects (`{tag: 'string', val: 'x'}`, `{tag: 'list', items: [...]}`, ...);
// see web/src/gen/turn-actor.runtime-guest.mjs for the definitive shape. We
// reimplement only the encoders/decoders the girder:actor/host router needs
// (the codegen's `_encode_*`/`_asX` helpers aren't exported).
// -----------------------------------------------------------------

interface Val { tag: string; [k: string]: unknown }

// Kebab-case case labels come straight from the WIT; wire enums/variants
// include a canonical `caseIndex` alongside the string name — either side is
// valid but keeping them in lockstep matches what the codec's `_decode_*`
// emits for zero-cost interop with anything the codegen produces.

const asString = (v: Val): string => (v.val as string) ?? ''
const asU64 = (v: Val): bigint => v.val as bigint
const asList = (v: Val): Val[] => v.items as Val[]
const asU8 = (v: Val): number => v.val as number
const asBytes = (v: Val): Uint8Array => Uint8Array.from(asList(v).map(asU8))

const LOG_LEVEL_CASES = ['trace', 'debug', 'info', 'warn', 'error'] as const
function decLogLevel(v: Val): string {
  return LOG_LEVEL_CASES[v.caseIndex as number] ?? (v.case as string)
}

const encString = (val: string): Val => ({ tag: 'string', val })
const encU64 = (val: bigint): Val => ({ tag: 'u64', val })
const encBytes = (bytes: Uint8Array): Val => ({ tag: 'list', items: bytes as unknown as Val[] })
// Codec fast path (TAG_LIST_U8_VIEW) takes `items` as a Uint8Array directly.

function encRecord(fields: Array<[string, Val]>): Val {
  return { tag: 'record', fields: fields.map(([name, value]) => ({ name, value })) } as unknown as Val
}
function encEnum(cases: readonly string[], val: string): Val {
  const caseIndex = cases.indexOf(val)
  if (caseIndex < 0) throw new RangeError(`enum: unknown case '${val}'`)
  return { tag: 'enum', caseIndex, case: val }
}
function encVariantNullary(cases: readonly string[], name: string): Val {
  const caseIndex = cases.indexOf(name)
  if (caseIndex < 0) throw new RangeError(`variant: unknown case '${name}'`)
  return { tag: 'variant', caseIndex, case: name, payload: null }
}
function encActorRef(r: ActorRef): Val {
  return encRecord([
    ['name', encString(r.name)],
    ['incarnation', encRecord([
      ['hi', encU64(r.incarnation.hi)],
      ['lo', encU64(r.incarnation.lo)],
    ])],
  ])
}
const LANE_CASES = ['request', 'reply'] as const
function encMessage(m: Message): Val {
  return encRecord([
    ['source', encActorRef({ name: m.source.name, incarnation: m.source.incarnation })],
    ['destination', encString(m.destination)],
    ['correlation', m.correlation == null
      ? { tag: 'option', value: null } as unknown as Val
      : { tag: 'option', value: encU64(m.correlation) } as unknown as Val],
    ['message-type', encString(m.messageType)],
    ['payload', encBytes(m.payload)],
    ['metadata', { tag: 'list', items: m.metadata.map(([k, v]) => (
      { tag: 'tuple', items: [encString(k), encString(v)] } as unknown as Val
    )) } as unknown as Val],
    ['timestamp', encU64(m.timestamp)],
    ['lane', encEnum(LANE_CASES, m.lane)],
  ])
}
function encResultOk(payload: Val | null): Val {
  return { tag: 'result', ok: true, payload }
}
function encResultErr(payload: Val | null): Val {
  return { tag: 'result', ok: false, payload }
}
const SEND_ERR_CASES = ['mailbox-full', 'no-such-actor', 'stale-reference'] as const
const CALL_ERR_CASES = ['mailbox-full', 'no-such-actor', 'stale-reference', 'callee-failed', 'timeout', 'cancelled', 'unauthorized', 'revoked'] as const

// -----------------------------------------------------------------

/**
 * Build a host for one actor named `name`. The host assigns the identity
 * (§5.2/§5.3); the guest receives its name via `self-ref` and never mints one.
 * `onSend`/`onLog` let a runtime route the effects; absent them the calls are
 * simply recorded (the Slice-2 host-plugin gate uses that).
 */
export function createGirderHost(name: string, opts: GirderHostOptions = {}): GirderHost {
  const incarnation = opts.incarnation ?? { hi: 0n, lo: 1n }
  const logs: CapturedLog[] = []
  const sends: CapturedSend[] = []

  // Per-func handler: takes decoded args, returns the response frame (or a
  // Promise thereof; a Promise triggers JSPI suspension for the guest).
  type Handler = (args: Val[]) => Uint8Array | Promise<Uint8Array>
  const handlers: Record<string, Handler> = {
    // -- girder:actor/host §9.1 (unmanaged) ---------------------------
    send: (args) => {
      const to = asString(args[0])
      const messageType = asString(args[1])
      const payload = asBytes(args[2])
      sends.push({ to, messageType, payload })
      opts.onSend?.(to, messageType, payload)
      // result<_, send-error> — ok(unit)
      return encodeFrame([encResultOk(null)])
    },
    'self-ref': () => encodeFrame([encActorRef({ name, incarnation })]),
    log: (args) => {
      const level = decLogLevel(args[0])
      const msg = asString(args[1])
      logs.push({ level, msg })
      opts.onLog?.(level, msg)
      // `log: func(...);` — no result.
      return encodeFrame([])
    },
    // Request/reply (§10.3): the returned Promise suspends the guest fiber via
    // the JSPI Suspending wrapper on `wasmcm_host_call_v2`.
    call: async (args) => {
      const to = asString(args[0])
      const messageType = asString(args[1])
      const payload = asBytes(args[2])
      if (!opts.onCall) {
        return encodeFrame([encResultErr(
          { tag: 'variant', caseIndex: 3, case: 'callee-failed', payload: encString('no router configured') }
        )])
      }
      try {
        const reply = await opts.onCall(to, messageType, payload)
        return encodeFrame([encResultOk(encBytes(reply))])
      } catch {
        return encodeFrame([encResultErr(encVariantNullary(CALL_ERR_CASES, 'cancelled'))])
      }
    },
    // Loop-actor blocking receive (§5.4/§10.3).
    recv: async () => {
      if (!opts.onRecv) throw new Error('recv: no router configured (host not attached to a runtime)')
      const msg = await opts.onRecv()
      return encodeFrame([encMessage(msg)])
    },
    reply: (args) => {
      const correlation = asU64(args[0])
      const payload = asBytes(args[1])
      opts.onReply?.(correlation, payload)
      return encodeFrame([encResultOk(null)])
    },
    // -- Managed capability model (§9.2/§9.3) — throw so a mis-wired actor
    // -- surfaces the gap; the router turns the throw into a host-call err
    // -- that traps the guest, so supervision engages.
    'my-caps': () => { throw new Error('my-caps: managed capabilities not implemented') },
    'call-cap': () => { throw new Error('call-cap: managed capabilities not implemented') },
    delegate: () => { throw new Error('delegate: managed capabilities not implemented') },
    revoke: () => { throw new Error('revoke: managed capabilities not implemented') },
  }

  return {
    install(driver: AnyRuntimeGuestDriver, funcs: readonly string[]): InstalledHost {
      const typesHandle = driver.registerHostProvider('girder:actor/types@0.1.0', 0)
      driver.registerRouter(typesHandle, () => {
        throw new Error('girder:actor/types@0.1.0 has no funcs to dispatch')
      })
      if (funcs.length === 0) {
        return { providerHandle: null, typesHandle }
      }
      const providerHandle = driver.registerHostProvider('girder:actor/host@0.1.0', funcs.length)
      // Sync router while the driver is in sync mode (see boot.ts).
      // Slice 4 will flip the driver to JSPI (jspi: 'auto') and swap
      // this to `async (...) => await handler(...)` so `call` / `recv`
      // can suspend. Making the router async here today would break
      // the sync writeResultListU8OrString path — the runtime-guest's
      // own error message is explicit about this.
      driver.registerRouter(providerHandle, (funcIdx: number, argsFrame: Uint8Array) => {
        const funcName = funcs[funcIdx]
        const handler = handlers[funcName]
        if (!handler) {
          throw new Error(
            `girder:actor/host@0.1.0: unknown funcIdx=${funcIdx} (funcs=[${funcs.join(', ')}])`
          )
        }
        const args = decodeFrame(argsFrame) as Val[]
        const out = handler(args)
        // Sync-mode fast path: return the encoded frame directly; if the
        // handler was Promise-returning (call/recv), it'll trap here
        // with the runtime-guest's actionable diagnostic pointing at
        // JSPI mode — that surfaces as an `error` on the scenario
        // result rather than hanging the harness.
        return out as Uint8Array
      })
      return { providerHandle, typesHandle }
    },
    logs,
    sends,
  }
}
