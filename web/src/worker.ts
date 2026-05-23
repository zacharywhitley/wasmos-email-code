// S13 #2 (increment 10 / Tier W): the per-actor Web Worker (D4a). A Tier-W actor
// runs in its OWN worker — its own JS context and thread — so a CPU-bound runaway
// can't wedge the shared scheduler and the host can kill it with
// `worker.terminate()` (the browser's only preemption-grade primitive). The
// worker loads the girder:actor component over the same polyfill substrate (D6)
// and answers one `handle` per request. (Sync turn-actors for now: the Tier-W
// gate uses echo/spin, which import only girder:actor/types.)
import { createRuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'

interface LoadMsg {
  type: 'load'
  wasmUrl: string
}
interface HandleMsg {
  type: 'handle'
  id: number
  msg: unknown
}
type InMsg = LoadMsg | HandleMsg

let handle: ((msg: unknown) => Uint8Array | Promise<Uint8Array>) | undefined

self.onmessage = async (event: MessageEvent<InMsg>): Promise<void> => {
  const data = event.data
  if (data.type === 'load') {
    const bindgen = createRuntimeBindgen({ devMode: true })
    const wasm = new Uint8Array(await (await fetch(data.wasmUrl)).arrayBuffer())
    const instance = await bindgen.instantiate<{
      init: (a: Uint8Array) => void
      handle: (m: unknown) => Uint8Array | Promise<Uint8Array>
    }>(wasm)
    instance.exports.init(new Uint8Array())
    handle = instance.exports.handle
    self.postMessage({ type: 'ready' })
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
