// S13 #2 (Tier W, D4a + worker outbound routing): the per-actor Web Worker. A
// Tier-W actor runs in its own context/thread (killable by terminate()), and now
// it is a FULL participant: its `girder:actor/host` plugin bridges outbound
// `send`/`call` back to the main thread over postMessage. `call` suspends the
// worker's guest fiber (JSPI) until the main runtime posts the reply.
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'

interface LoadMsg {
  type: 'load'
  wasmUrl: string
  name: string
  async: boolean
}
interface HandleMsg {
  type: 'handle'
  id: number
  msg: unknown
}
interface HostReplyMsg {
  type: 'host-reply'
  id: number
  reply: Uint8Array
}
type InMsg = LoadMsg | HandleMsg | HostReplyMsg

let handle: ((msg: unknown) => Uint8Array | Promise<Uint8Array>) | undefined
const pendingCalls = new Map<number, (reply: Uint8Array) => void>()
let nextCallId = 1

self.onmessage = async (event: MessageEvent<InMsg>): Promise<void> => {
  const data = event.data
  if (data.type === 'load') {
    // The host plugin bridges outbound effects to the main runtime (§5/§6).
    const host = {
      selfRef: () => ({ name: data.name, incarnation: { hi: 0n, lo: 1n } }),
      log: (level: string, msg: string) => self.postMessage({ type: 'host-log', level, msg }),
      send: (to: string, messageType: string, payload: Uint8Array) =>
        self.postMessage({ type: 'host-send', to, messageType, payload }),
      // Outbound request/reply: post to main, suspend (JSPI) until host-reply.
      call: (to: string, messageType: string, payload: Uint8Array): Promise<Uint8Array> => {
        const id = nextCallId++
        return new Promise<Uint8Array>((resolve) => {
          pendingCalls.set(id, resolve)
          self.postMessage({ type: 'host-call', id, to, messageType, payload })
        })
      },
    }
    const jcoOptions = data.async
      ? {
          asyncMode: 'jspi' as const,
          asyncImports: ['girder:actor/host@0.1.0#call'],
          asyncExports: ['handle'],
        }
      : undefined
    const bindgen = createRuntimeBindgen({
      devMode: true,
      additionalImports: { 'girder:actor/host': host },
      jcoOptions,
    })
    const wasm = new Uint8Array(await (await fetch(data.wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<Record<string, unknown>>(wasm)
    // wit/actor.wit rescope: exports moved into `interface turn`; jco emits
    // them under a versioned/interface key. Unwrap defensively — accept flat,
    // versioned, or short interface access.
    const rawExports = instance.exports as unknown as Record<string, unknown>
    const nested = (rawExports['girder:actor/turn@0.1.0'] ??
      rawExports['girder:actor/turn'] ??
      rawExports.turn) as { init?: (a: Uint8Array) => void; handle?: (m: unknown) => Uint8Array | Promise<Uint8Array> } | undefined
    const exports = (nested && typeof nested.init === 'function' ? nested : rawExports) as {
      init: (a: Uint8Array) => void
      handle: (m: unknown) => Uint8Array | Promise<Uint8Array>
    }
    exports.init(new Uint8Array())
    handle = exports.handle
    self.postMessage({ type: 'ready' })
  } else if (data.type === 'host-reply') {
    // The main runtime answered an outbound call -> resume the suspended guest.
    const resolve = pendingCalls.get(data.id)
    if (resolve) {
      pendingCalls.delete(data.id)
      resolve(data.reply)
    }
  } else if (data.type === 'handle') {
    try {
      const out = handle!(data.msg)
      const reply = out instanceof Promise ? await out : out
      self.postMessage({ type: 'reply', id: data.id, reply })
    } catch (err) {
      self.postMessage({ type: 'error', id: data.id, error: String(err) })
    }
  }
}
