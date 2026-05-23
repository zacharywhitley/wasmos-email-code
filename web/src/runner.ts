// S13 #2 walking skeleton (D5): load one girder:actor turn-actor component in
// the browser via the polyfill's RuntimeBindgen and drive ONE message turn
// end-to-end — send -> handle -> reply observed. No scheduler, no mailbox, no
// supervision, no host-import plugin yet (echo never calls girder:actor/host;
// the wasm32-unknown-unknown build imports only the type-only girder:actor/types,
// the §11-faithful actor shape). This proves the chosen substrate (D6) runs
// girder's own components and completes a turn — the M0 walking-skeleton
// analogue, re-homed to the browser (Tier C, D4).
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'

// Mirrors wit/actor.wit girder:actor/types `message` as jco lowers it.
interface IncarnationId {
  hi: bigint
  lo: bigint
}
interface ActorRef {
  name: string
  incarnation: IncarnationId
}
interface Message {
  source: ActorRef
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

const PROBE = 'hello girder in the browser'

async function run(): Promise<Record<string, unknown>> {
  const wasm = new Uint8Array(await (await fetch('/echo-actor.wasm')).arrayBuffer())

  // RuntimeBindgen = jco's browser transpiler + the polyfill's import
  // resolution (D6). devMode allows all interfaces; echo needs none.
  const bindgen = createRuntimeBindgen({ devMode: true })
  const instance = await bindgen.instantiate<TurnActor>(wasm)

  // INITIALIZING (§5.5): a fresh incarnation gets init before any handle.
  instance.exports.init(new Uint8Array())

  // One turn. The host owns identity/correlation/timestamp (§5.2/§5.3/§11.1);
  // here we play the host and stamp a request the way the native loop would.
  const payload = new TextEncoder().encode(PROBE)
  const msg: Message = {
    source: { name: 'tester', incarnation: { hi: 0n, lo: 1n } },
    destination: 'echo',
    correlation: 42n,
    messageType: 'ping',
    payload,
    metadata: [],
    timestamp: 0n,
    lane: 'request',
  }
  const reply = instance.exports.handle(msg)
  const text = new TextDecoder().decode(reply)

  return {
    ok: text === PROBE,
    text,
    usedJco: instance.usedJco,
  }
}

run()
  .then((result) => {
    ;(window as unknown as { girderResult: unknown }).girderResult = result
    const ok = result.ok === true
    document.getElementById('status')!.textContent = ok ? `PASS — echoed: ${result.text}` : 'FAIL'
    document.getElementById('detail')!.textContent = JSON.stringify(result, null, 2)
  })
  .catch((err) => {
    const error = err instanceof Error ? (err.stack ?? err.message) : String(err)
    ;(window as unknown as { girderResult: unknown }).girderResult = { ok: false, error }
    document.getElementById('status')!.textContent = 'ERROR'
    document.getElementById('detail')!.textContent = error
  })
