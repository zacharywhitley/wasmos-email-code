// S13 #2 (increment 10 / Tier W, D4a): a worker-isolated actor. Each Tier-W actor
// gets its own Web Worker; `worker.terminate()` is the kill primitive — the
// browser's only preemption-grade mechanism, used as the `DeadlineExceeded`
// (§8.4) / runaway-kill that the cooperative Tier-C scheduler cannot perform.
// This is the D4 *escape*, not the default (BEAM is density, not a process per
// actor) — for loop-actors and the untrusted/unbounded.
import type { Message } from './message'

export interface TurnResult {
  /** The reply bytes, if the turn completed within the deadline. */
  reply?: Uint8Array
  /** True if the turn exceeded its deadline and the worker was terminated. */
  killed: boolean
}

export class WorkerActor {
  private readonly worker: Worker
  private readonly ready: Promise<void>
  private nextId = 1
  private terminated = false

  constructor(
    readonly name: string,
    wasmUrl: string
  ) {
    this.worker = new Worker(new URL('./worker.ts', import.meta.url), { type: 'module' })
    this.ready = new Promise<void>((resolve) => {
      const onReady = (e: MessageEvent): void => {
        if ((e.data as { type?: string }).type === 'ready') {
          this.worker.removeEventListener('message', onReady)
          resolve()
        }
      }
      this.worker.addEventListener('message', onReady)
      this.worker.postMessage({ type: 'load', wasmUrl })
    })
  }

  /**
   * Run one turn with a deadline. If the worker doesn't reply in `deadlineMs`,
   * `terminate()` it (DeadlineExceeded, §8.4) and report `killed` — the runaway
   * kill Tier C can't do. A completed turn returns its reply.
   */
  async handle(msg: Message, deadlineMs: number): Promise<TurnResult> {
    await this.ready
    const id = this.nextId++
    return new Promise<TurnResult>((resolve) => {
      const timer = setTimeout(() => {
        this.terminate()
        resolve({ killed: true })
      }, deadlineMs)
      const onMsg = (e: MessageEvent): void => {
        const data = e.data as { type?: string; id?: number; reply?: Uint8Array }
        if (data.id !== id) return
        clearTimeout(timer)
        this.worker.removeEventListener('message', onMsg)
        resolve({ reply: data.reply, killed: false })
      }
      this.worker.addEventListener('message', onMsg)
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
