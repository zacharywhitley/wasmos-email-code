// S13 #2 (Tier W, D4a + worker outbound routing): the per-actor Web Worker. A
// Tier-W actor runs in its own context/thread (killable by terminate()), and is
// a FULL participant: its `girder:actor/host` provider bridges outbound
// `send`/`call` back to the main thread over postMessage. `call` suspends the
// worker's guest fiber (JSPI, armed at boot) until the main runtime posts the
// reply.
//
// Each worker boots its own @tegmentum/wasmos-browser runtime-guest — driver
// state cannot cross a postMessage boundary (it wraps a live
// WebAssembly.Instance and the loader is single-threaded per realm), so
// per-worker boot is intentional. The compiled runtime-guest
// `WebAssembly.Module` IS structured-cloneable, so main hands it in on load
// and the worker only pays the instantiate cost, not the ~1 s compile
// (fetch+compile fallback preserved for standalone use). See
// `web/src/boot.ts` for the shared main-thread boot.
import { bootRuntimeGuest, readRuntimeGuestBytes } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — the emitted .mjs has an async `handle`/`init`; the companion
// .d.ts still types them as sync. Adapter below narrows the runtime shape.
import { bindRuntimeGuest as bindTurnActor } from './gen/turn-actor.runtime-guest.mjs'
import { createGirderHost, unwrapOk, asBytes, asVoid } from './host'
import type { Message } from './message'

interface LoadMsg {
  type: 'load'
  wasmUrl: string
  name: string
  /** Ordered list of `girder:actor/host@0.1.0` funcs the component imports
   *  (structural subtyping — each fixture pulls in only what it calls). Empty
   *  for a types-only fixture; the host provider is then skipped entirely. */
  funcs: readonly string[]
  /** Main-thread-cached compiled runtime-guest module; if absent the worker
   *  fetches + compiles it itself (~1 s). */
  runtimeGuestModule?: WebAssembly.Module
}
interface HandleMsg {
  type: 'handle'
  id: number
  msg: Message
}
interface HostReplyMsg {
  type: 'host-reply'
  id: number
  reply: Uint8Array
}
type InMsg = LoadMsg | HandleMsg | HostReplyMsg

let handle: ((msg: Message) => Promise<Uint8Array>) | undefined
const pendingCalls = new Map<number, (reply: Uint8Array) => void>()
let nextCallId = 1

self.onmessage = async (event: MessageEvent<InMsg>): Promise<void> => {
  const data = event.data
  if (data.type === 'load') {
    const host = createGirderHost(data.name, {
      onSend: (to, messageType, payload) =>
        self.postMessage({ type: 'host-send', to, messageType, payload }),
      onLog: (level, msg) => self.postMessage({ type: 'host-log', level, msg }),
      // Outbound request/reply: post to main, suspend the guest fiber (JSPI)
      // until main posts a `host-reply` for this id.
      onCall: (to, messageType, payload): Promise<Uint8Array> => {
        const id = nextCallId++
        return new Promise<Uint8Array>((resolve) => {
          pendingCalls.set(id, resolve)
          self.postMessage({ type: 'host-call', id, to, messageType, payload })
        })
      },
    })
    const runtimeGuestBytesOrModule =
      data.runtimeGuestModule ?? (await readRuntimeGuestBytes(runtimeGuestUrl))
    const boot = await bootRuntimeGuest(runtimeGuestBytesOrModule, { jspi: 'auto' })
    const { providerHandle, typesHandle } = host.install(boot.driver, data.funcs)
    const componentBytes = new Uint8Array(await (await fetch(data.wasmUrl)).arrayBuffer())
    const componentHandle = boot.driver.parseComponent(componentBytes)
    const imports: Array<{ interfaceName: string; providerHandle: number }> = [
      { interfaceName: 'girder:actor/types@0.1.0', providerHandle: typesHandle },
    ]
    if (providerHandle !== null) {
      imports.push({ interfaceName: 'girder:actor/host@0.1.0', providerHandle })
    }
    const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, imports)
    const iface = (bindTurnActor(boot.driver, instanceHandle) as {
      'girder:actor/turn@0.1.0': {
        init: (args: Uint8Array) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
        handle: (msg: Message) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
      }
    })['girder:actor/turn@0.1.0']
    unwrapOk(await iface.init(new Uint8Array()), asVoid)
    handle = async (msg) => unwrapOk(await iface.handle(msg), asBytes)
    self.postMessage({ type: 'ready' })
  } else if (data.type === 'host-reply') {
    // Main answered an outbound `call` — resume the suspended guest.
    const resolve = pendingCalls.get(data.id)
    if (resolve) {
      pendingCalls.delete(data.id)
      resolve(data.reply)
    }
  } else if (data.type === 'handle') {
    try {
      const reply = await handle!(data.msg)
      // Transfer the reply's ArrayBuffer rather than structured-
      // cloning it. Structured clone of a 2.8 MB Uint8Array is
      // ~40-60ms in Chrome for large payloads; transfer is ~1ms.
      // Consumer (main-side WorkerActor.onMessage) treats `reply`
      // as read-once anyway (delivers to pendingTurns callback).
      // `reply.buffer` becomes detached in the worker but the
      // worker no longer needs it after posting.
      const transferList = reply && reply.buffer instanceof ArrayBuffer
        ? [reply.buffer]
        : []
      self.postMessage({ type: 'reply', id: data.id, reply }, transferList)
    } catch (err) {
      self.postMessage({ type: 'error', id: data.id, error: String(err) })
    }
  }
}
