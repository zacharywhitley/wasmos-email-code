/**
 * Phase 4.1 — xterm.js stdio backend.
 *
 * Returns `ConsoleOptions` suitable for `createConsoleRegistration`
 * (or `createBrowserPrimitivesRegistrations`), wiring stdout +
 * stderr straight to an xterm.js terminal and reading stdin from
 * the terminal's input queue.
 *
 * The xterm.js dependency is a peer — consumers pass a configured
 * `Terminal` instance so this package doesn't bundle it.  Compatible
 * with xterm.js 5.x; a `Terminal`-shaped duck type is accepted so
 * forks (xterm-headless, @xterm/xterm) all work.
 *
 * Usage:
 *   import { Terminal } from '@xterm/xterm'
 *   const term = new Terminal(); term.open(hostDiv)
 *   const stdio = createXtermStdioBackend(term)
 *   const regs = createBrowserPrimitivesRegistrations({ console: stdio })
 */
import type { ConsoleOptions } from './console.js'

interface XtermLike {
  write(data: string | Uint8Array): void
  onData(cb: (data: string) => void): { dispose(): void }
}

export function createXtermStdioBackend(term: XtermLike): ConsoleOptions {
  const stdinQueue: Uint8Array[] = []
  let queuedBytes = 0
  const ENCODER = new TextEncoder()

  term.onData((data) => {
    const bytes = ENCODER.encode(data)
    stdinQueue.push(bytes)
    queuedBytes += bytes.length
  })

  const dequeueUpTo = (max: number): Uint8Array => {
    if (max <= 0 || queuedBytes === 0) return new Uint8Array()
    const takeTotal = Math.min(max, queuedBytes)
    const out = new Uint8Array(takeTotal)
    let written = 0
    while (written < takeTotal && stdinQueue.length > 0) {
      const head = stdinQueue[0]
      if (head === undefined) break
      const remaining = takeTotal - written
      if (head.length <= remaining) {
        out.set(head, written)
        written += head.length
        stdinQueue.shift()
      } else {
        out.set(head.subarray(0, remaining), written)
        stdinQueue[0] = head.subarray(remaining)
        written = takeTotal
      }
    }
    queuedBytes -= written
    return out
  }

  return {
    writeStdoutRaw: (bytes) => term.write(bytes),
    // xterm has no stderr convention; interleave into the same pane.
    writeStderrRaw: (bytes) => term.write(bytes),
    readStdin: dequeueUpTo,
  }
}
