// S13 #2 (increment 3): the Tier-C runtime-plane in TS. A registry of named
// actors, a per-actor mailbox, and a cooperative turn scheduler that interleaves
// turns at TURN BOUNDARIES (§5.4 reduction-boundary model — never mid-turn,
// D4). `send` now routes into the target's mailbox; the scheduler drains until
// quiescent. Single shared context, no Web Workers (that is Tier W). Suspending
// `call`/`recv` are NOT here — they need async component support (a later
// increment); only fire-and-forget `send` routes.
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'
import { createGirderHost } from './host'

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

interface Entry {
  name: string
  handle: (msg: Message) => Uint8Array
  mailbox: Message[]
}

/** One executed turn, for assertions / observability. */
export interface TurnTrace {
  actor: string
  messageType: string
  payload: string
  reply: string
}

const dec = (b: Uint8Array): string => new TextDecoder().decode(b)

export class BrowserRuntime {
  private readonly actors = new Map<string, Entry>()
  private nextIncarnation = 1n
  readonly trace: TurnTrace[] = []

  /** Load a girder:actor component, give it a routed host, init it, register it. */
  async spawn(name: string, wasmUrl: string, initArgs = new Uint8Array()): Promise<void> {
    const host = createGirderHost(name, {
      incarnation: { hi: 0n, lo: this.nextIncarnation++ },
      // Fire-and-forget send routes straight into the target's mailbox (§6.5).
      onSend: (to, type, payload) => this.deliver(to, this.envelope(name, to, type, payload)),
    })
    const bindgen = createRuntimeBindgen({ devMode: true, additionalImports: host.imports })
    const wasm = new Uint8Array(await (await fetch(wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<TurnActor>(wasm)
    instance.exports.init(initArgs)
    this.actors.set(name, { name, handle: instance.exports.handle, mailbox: [] })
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
   * Tier-C scheduler (D4): a pass visits each actor and runs at most ONE turn
   * (one message), yielding to the event loop between turns — fairness at the
   * reduction boundary (§5.4), never mid-turn. Repeats while any turn ran;
   * returns once quiescent (all mailboxes empty). `maxTurns` guards a cycle.
   */
  async drain(maxTurns = 10_000): Promise<void> {
    let turns = 0
    let progressed = true
    while (progressed) {
      progressed = false
      for (const entry of this.actors.values()) {
        const msg = entry.mailbox.shift()
        if (msg === undefined) continue
        progressed = true
        const reply = entry.handle(msg)
        this.trace.push({
          actor: entry.name,
          messageType: msg.messageType,
          payload: dec(msg.payload),
          reply: dec(reply),
        })
        if (++turns > maxTurns) throw new Error(`drain exceeded ${maxTurns} turns (cycle?)`)
        // Yield at the turn boundary so no actor monopolizes the loop (Tier C).
        await Promise.resolve()
      }
    }
  }
}
