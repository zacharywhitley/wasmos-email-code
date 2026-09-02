// S13 #2 (Tier W, D4a): a worker-isolated actor. Each Tier-W actor gets its own
// Web Worker; `terminate()` is the kill primitive — the browser's only
// preemption-grade mechanism, used as the `DeadlineExceeded` (§8.4) runaway-kill
// the cooperative Tier-C scheduler cannot perform. The actor is a full
// participant: its outbound `send`/`call` are bridged back to the main runtime
// (worker -> main over postMessage). This is the D4 *escape*, not the default.
import type { Message } from './message'
import { getRuntimeGuestModule } from './boot'

export interface TurnResult {
  /** The reply bytes, if the turn completed within the deadline. */
  reply?: Uint8Array
  /** True if the turn exceeded its deadline and the worker was terminated. */
  killed: boolean
}

export interface WorkerActorOptions {
  /** Ordered list of `girder:actor/host@0.1.0` funcs the fixture actually
   *  imports (see FIXTURE_HOST_FUNCS in runtime.ts). Empty for a types-only
   *  fixture — the host provider is skipped inside the worker. */
  funcs?: readonly string[]
  /** Route the worker's outbound fire-and-forget `send` into the main runtime. */
  onHostSend?: (to: string, messageType: string, payload: Uint8Array) => void
  /** Route the worker's outbound `call`; the reply is posted back to suspend/resume. */
  onHostCall?: (to: string, messageType: string, payload: Uint8Array) => Promise<Uint8Array>
}

interface WorkerMessage {
  type: string
  id?: number
  reply?: Uint8Array
  to?: string
  messageType?: string
  payload?: Uint8Array
}

export class WorkerActor {
  private readonly worker: Worker
  private readonly ready: Promise<void>
  private nextId = 1
  private terminated = false
  private readonly pendingTurns = new Map<number, (r: TurnResult) => void>()

  constructor(
    readonly name: string,
    wasmUrl: string,
    private readonly opts: WorkerActorOptions = {}
  ) {
    this.worker = new Worker(new URL('./worker.ts', import.meta.url), { type: 'module' })
    let resolveReady!: () => void
    this.ready = new Promise<void>((resolve) => (resolveReady = resolve))
    this.worker.addEventListener('message', (e: MessageEvent<WorkerMessage>) =>
      this.onMessage(e.data, resolveReady)
    )
    // Hand the worker the main-thread-cached compiled runtime-guest
    // Module — WebAssembly.Module is structured-cloneable, so this
    // saves the ~1 s per-worker compile of the ~1.7 MB interpreter
    // (worker only pays the ~ms instantiate cost).
    void getRuntimeGuestModule().then((runtimeGuestModule) => {
      if (this.terminated) return
      this.worker.postMessage({
        type: 'load',
        wasmUrl,
        name,
        funcs: opts.funcs ?? [],
        runtimeGuestModule,
      })
    })
  }

  private onMessage(data: WorkerMessage, resolveReady: () => void): void {
    switch (data.type) {
      case 'ready':
        resolveReady()
        break
      case 'reply':
      case 'error': {
        const resolve = this.pendingTurns.get(data.id!)
        if (resolve) {
          this.pendingTurns.delete(data.id!)
          resolve({ reply: data.reply, killed: false })
        }
        break
      }
      case 'host-send':
        this.opts.onHostSend?.(data.to!, data.messageType!, data.payload!)
        break
      case 'host-call': {
        const answer = this.opts.onHostCall
          ? this.opts.onHostCall(data.to!, data.messageType!, data.payload!)
          : Promise.resolve(new Uint8Array())
        void answer
          .catch(() => new Uint8Array())
          .then((reply) => {
            if (!this.terminated) this.worker.postMessage({ type: 'host-reply', id: data.id, reply })
          })
        break
      }
      // 'host-log' is ignored here.
    }
  }

  /**
   * Run one turn with a deadline. If the worker doesn't reply in `deadlineMs`,
   * `terminate()` it (DeadlineExceeded, §8.4) and report `killed`.
   */
  async handle(msg: Message, deadlineMs: number): Promise<TurnResult> {
    await this.ready
    const id = this.nextId++
    return new Promise<TurnResult>((resolve) => {
      const timer = setTimeout(() => {
        this.pendingTurns.delete(id)
        this.terminate()
        resolve({ killed: true })
      }, deadlineMs)
      this.pendingTurns.set(id, (r) => {
        clearTimeout(timer)
        resolve(r)
      })
      this.worker.postMessage({ type: 'handle', id, msg })
    })
  }

  isTerminated(): boolean {
    return this.terminated
  }

  terminate(): void {
    if (!this.terminated) {
      this.terminated = true
      this.worker.terminate()
    }
  }
}
