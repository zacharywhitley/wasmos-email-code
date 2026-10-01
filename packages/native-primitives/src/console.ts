/**
 * `wasmos:browser-console` — stdout / stderr / stdin.
 *
 * Spec: wit/browser-primitives/console.wit.
 * Scope decision: byte-level writes, JS-side per-newline buffering
 * for display (design-decisions § 3).
 *
 * WIT:
 *   write-stdout: func(bytes: list<u8>)
 *   write-stderr: func(bytes: list<u8>)
 *   read-stdin:   func(max: u64) -> list<u8>
 */

import { decodeFrame, encodeFrame } from '@wasmos/codec'
import type { WasmcmRegistration, WasmcmRouter } from './types.js'

export interface ConsoleOptions {
  /** Called with each full line written to stdout; defaults to
   *  `console.log(line)`.  Mutually exclusive with `writeStdoutRaw`. */
  onStdoutLine?: (line: string) => void
  /** Called with each full line written to stderr; defaults to
   *  `console.error(line)`. */
  onStderrLine?: (line: string) => void
  /** Byte-level stdout sink.  Bypasses line buffering.  Use for
   *  xterm.js-style providers that need raw byte stream. */
  writeStdoutRaw?: (bytes: Uint8Array) => void
  /** Byte-level stderr sink; same semantics as writeStdoutRaw. */
  writeStderrRaw?: (bytes: Uint8Array) => void
  /** Optional stdin provider.  Default: always EOF.  Must be
   *  non-blocking — return an empty buffer to signal no data. */
  readStdin?: (max: number) => Uint8Array
}

const INTERFACE_NAME = 'wasmos:native/console@0.1.0'
const DECODER = new TextDecoder('utf-8', { fatal: false })

function makeLineBufferingSink(
  rawSink?: (bytes: Uint8Array) => void,
  lineSink?: (line: string) => void,
  defaultLineHandler: (line: string) => void = console.log.bind(console),
): (bytes: Uint8Array) => void {
  // Raw sink takes precedence; no buffering.
  if (rawSink) return rawSink
  const lineHandler = lineSink ?? defaultLineHandler
  let buffer = ''
  const MAX_BUFFER_BYTES = 8192
  return (bytes: Uint8Array): void => {
    const text = DECODER.decode(bytes, { stream: true })
    buffer += text
    let nl = buffer.indexOf('\n')
    while (nl !== -1) {
      lineHandler(buffer.slice(0, nl))
      buffer = buffer.slice(nl + 1)
      nl = buffer.indexOf('\n')
    }
    // Flush oversized buffer without newline to avoid unbounded growth.
    if (buffer.length > MAX_BUFFER_BYTES) {
      lineHandler(buffer)
      buffer = ''
    }
  }
}

function extractBytes(arg: unknown): Uint8Array {
  // ComponentValue list<u8> decodes to { tag: 'list', items: [{tag:'u8', val:n}, …] }
  // OR to a Uint8Array fast path depending on codec implementation.
  if (arg instanceof Uint8Array) return arg
  if (arg && typeof arg === 'object' && 'items' in arg) {
    const items = (arg as { items: Array<{ val: number }> }).items
    return new Uint8Array(items.map((it) => it.val & 0xff))
  }
  return new Uint8Array()
}

function extractU64(arg: unknown): bigint {
  if (typeof arg === 'bigint') return arg
  if (typeof arg === 'number') return BigInt(arg)
  if (arg && typeof arg === 'object' && 'val' in arg) {
    const v = (arg as { val: bigint | number }).val
    return typeof v === 'bigint' ? v : BigInt(v)
  }
  return 0n
}

export function createConsoleRegistration(opts: ConsoleOptions = {}): WasmcmRegistration {
  // Node defaults route to process.stdout/stderr as raw bytes.
  // Callers can override with line-level sinks or raw byte sinks.
  const defaultStdoutRaw = (bytes: Uint8Array): void => {
    process.stdout.write(bytes)
  }
  const defaultStderrRaw = (bytes: Uint8Array): void => {
    process.stderr.write(bytes)
  }
  const writeStdout = opts.writeStdoutRaw
    ? opts.writeStdoutRaw
    : opts.onStdoutLine
    ? makeLineBufferingSink(undefined, opts.onStdoutLine, undefined as unknown as (line: string) => void)
    : defaultStdoutRaw
  const writeStderr = opts.writeStderrRaw
    ? opts.writeStderrRaw
    : opts.onStderrLine
    ? makeLineBufferingSink(undefined, opts.onStderrLine, undefined as unknown as (line: string) => void)
    : defaultStderrRaw
  const readStdin = opts.readStdin ?? ((_: number) => new Uint8Array())

  const router: WasmcmRouter = (funcIdx: number, argsFrame: Uint8Array): Uint8Array => {
    const args = decodeFrame(argsFrame)
    switch (funcIdx) {
      case 0: {  // write-stdout(bytes: list<u8>)
        const bytes = extractBytes(args[0])
        writeStdout(bytes)
        return encodeFrame([])
      }
      case 1: {  // write-stderr(bytes: list<u8>)
        const bytes = extractBytes(args[0])
        writeStderr(bytes)
        return encodeFrame([])
      }
      case 2: {  // read-stdin(max: u64) -> list<u8>
        const max = Number(extractU64(args[0]))
        const got = readStdin(max)
        return encodeFrame([
          {
            tag: 'list',
            items: Array.from(got, (b) => ({ tag: 'u8' as const, val: b })),
          },
        ])
      }
      default:
        throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range (3 slots)`)
    }
  }

  return {
    interfaceName: INTERFACE_NAME,
    numFuncs: 3,
    makeRouter: () => router,
  }
}
