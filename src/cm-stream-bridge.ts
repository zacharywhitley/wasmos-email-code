/**
 * Bridge between JS `ReadableStream<Uint8Array>` /
 * `WritableStream<Uint8Array>` and the component-model canonical-ABI
 * `stream<u8>` handle protocol.
 *
 * wit-js-bindgen emits per-module Scheduler classes with
 * `streamNew` / `streamRead` / `streamWrite` intrinsics (see the
 * `tests/expected/46-composed-async-record-pod-runtime/root.mjs`
 * fixture for the emitted shape). Those work on handle IDs pointing
 * at wasm linear memory. The host-side glue (per-WIT-interface hand-
 * written binding OR future wit-js-bindgen generator target for
 * host-facing worlds) needs a *converter* between JS-native
 * streaming primitives (ReadableStream, WritableStream,
 * AsyncIterable) and those scheduler-managed handles.
 *
 * This module provides those converters, generator-independent:
 *
 *   - `bufferedStreamReader(rs)`   — read a ReadableStream to a
 *     Uint8Array pump.
 *   - `bufferedStreamWriter(ws)`   — push chunks into a WritableStream.
 *   - `StreamPump`                 — the pull-based intermediary a
 *     Scheduler-style adapter drives (call `.read(bufferSize)` to
 *     pull the next chunk).
 *
 * ## What this ISN'T
 *
 * Not a re-implementation of wit-js-bindgen's Scheduler.streamNew /
 * streamRead / streamWrite. Those live in the generated module and
 * own wasm-memory rendezvous. This bridge sits BESIDE that
 * scheduler and gives host code a place to read from a JS
 * ReadableStream between rendezvous calls.
 *
 * @see /Users/zacharywhitley/git/wit-js-bindgen/tests/expected/46-composed-async-record-pod-runtime/root.mjs
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 */

// -----------------------------------------------------------------
// StreamPump — pull-based Uint8Array reader over a ReadableStream.
// -----------------------------------------------------------------

/**
 * A pull-based reader that yields Uint8Array chunks up to a caller-
 * supplied max size. Wrapped around a `ReadableStream<Uint8Array>`
 * so Scheduler-style handle-based adapters can request bytes at
 * their own cadence (rendezvous-by-rendezvous) rather than being
 * driven by push.
 *
 * Semantics:
 *
 *   - `read(max)` returns up to `max` bytes. When the underlying
 *     stream's next chunk is larger than `max`, the extra bytes are
 *     stashed and returned on the next `read()` call.
 *   - When the underlying stream closes, subsequent `read()` calls
 *     return `{ done: true, value: new Uint8Array(0) }`.
 *   - Errors on the underlying stream propagate as thrown rejections
 *     out of the in-flight `read()`.
 *
 * Deliberate divergence from standard `ReadableStreamDefaultReader`:
 * this one guarantees a byte-length cap on the returned chunk, which
 * canonical-ABI rendezvous need but plain ReadableStream reads don't
 * provide. Under the hood it's a lightweight buffer + fresh reads
 * loop.
 */
export class StreamPump {
  #reader: ReadableStreamDefaultReader<Uint8Array>
  /** Bytes stashed from a larger-than-`max` chunk. `undefined` when empty. */
  #residue: Uint8Array | undefined
  #closed = false

  constructor(source: ReadableStream<Uint8Array>) {
    this.#reader = source.getReader()
  }

  /**
   * Pull up to `max` bytes. Returns `{ done: false, value }` while
   * there is data left, `{ done: true, value: new Uint8Array(0) }`
   * once the underlying stream closes.
   */
  async read(max: number): Promise<{ done: boolean; value: Uint8Array }> {
    if (max <= 0) {
      throw new RangeError('StreamPump.read: max must be positive')
    }
    if (this.#residue) {
      return { done: false, value: this.#takeFromResidue(max) }
    }
    if (this.#closed) return { done: true, value: new Uint8Array(0) }

    const { done, value } = await this.#reader.read()
    if (done) {
      this.#closed = true
      return { done: true, value: new Uint8Array(0) }
    }
    // Empty chunks are legal per the WHATWG spec — pass through.
    if (!value || value.byteLength === 0) {
      return { done: false, value: new Uint8Array(0) }
    }
    if (value.byteLength <= max) {
      return { done: false, value }
    }
    // Chunk is larger than requested — split.
    this.#residue = value
    return { done: false, value: this.#takeFromResidue(max) }
  }

  /**
   * Cancel the underlying reader. Idempotent; subsequent `read()`
   * calls return `{ done: true }`.
   */
  async cancel(reason?: unknown): Promise<void> {
    if (this.#closed) return
    this.#closed = true
    this.#residue = undefined
    try {
      await this.#reader.cancel(reason)
    } finally {
      this.#reader.releaseLock()
    }
  }

  #takeFromResidue(max: number): Uint8Array {
    const residue = this.#residue!
    if (residue.byteLength <= max) {
      this.#residue = undefined
      return residue
    }
    const chunk = residue.subarray(0, max)
    this.#residue = residue.subarray(max)
    return chunk
  }
}

// -----------------------------------------------------------------
// StreamSink — inverse of StreamPump: push chunks into a
// WritableStream one Uint8Array at a time.
// -----------------------------------------------------------------

/**
 * A push-based writer that funnels Uint8Array chunks into a
 * WritableStream. Wraps a `WritableStreamDefaultWriter` with the
 * error-handling shape rendezvous-style host glue needs.
 *
 * Semantics:
 *
 *   - `write(chunk)` returns a Promise that resolves once the
 *     underlying stream accepts the chunk (backpressure honoured).
 *   - `close()` finalises the stream — subsequent writes reject.
 *   - `abort(reason)` aborts with the given reason and propagates
 *     to any consumer downstream.
 */
export class StreamSink {
  #writer: WritableStreamDefaultWriter<Uint8Array>
  #closed = false

  constructor(dest: WritableStream<Uint8Array>) {
    this.#writer = dest.getWriter()
  }

  async write(chunk: Uint8Array): Promise<void> {
    if (this.#closed) {
      throw new Error('StreamSink.write: sink already closed')
    }
    await this.#writer.write(chunk)
  }

  async close(): Promise<void> {
    if (this.#closed) return
    this.#closed = true
    try {
      await this.#writer.close()
    } finally {
      this.#writer.releaseLock()
    }
  }

  async abort(reason?: unknown): Promise<void> {
    if (this.#closed) return
    this.#closed = true
    try {
      await this.#writer.abort(reason)
    } finally {
      this.#writer.releaseLock()
    }
  }
}

// -----------------------------------------------------------------
// AsyncIterable ↔ ReadableStream helpers.
// -----------------------------------------------------------------

/**
 * Convert an `AsyncIterable<Uint8Array>` into a
 * `ReadableStream<Uint8Array>`. Useful for host-side impls that
 * receive an AsyncIterable (e.g. Node stream, wit-js-bindgen
 * consumer helper) and need to hand a WHATWG ReadableStream to
 * something like `fetchAsyncSend`.
 */
export function asyncIterableToReadableStream(
  iterable: AsyncIterable<Uint8Array>,
): ReadableStream<Uint8Array> {
  const iter = iterable[Symbol.asyncIterator]()
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      const { done, value } = await iter.next()
      if (done) {
        controller.close()
      } else {
        controller.enqueue(value)
      }
    },
    async cancel(reason) {
      if (typeof iter.return === 'function') {
        try {
          await iter.return(reason)
        } catch {
          // ignore — best effort
        }
      }
    },
  })
}

/**
 * Convert a `ReadableStream<Uint8Array>` into an
 * `AsyncIterable<Uint8Array>`. The returned iterable is
 * single-use — iterating twice throws.
 *
 * (WHATWG has `for await (const chunk of stream)` in newer runtimes
 * but not everywhere; this helper lets callers write for-await on a
 * stream regardless.)
 */
export function readableStreamToAsyncIterable(
  stream: ReadableStream<Uint8Array>,
): AsyncIterable<Uint8Array> {
  return {
    [Symbol.asyncIterator]() {
      const reader = stream.getReader()
      let finished = false
      return {
        async next() {
          if (finished) return { done: true, value: undefined }
          const { done, value } = await reader.read()
          if (done) {
            finished = true
            reader.releaseLock()
            return { done: true, value: undefined }
          }
          return { done: false, value: value as Uint8Array }
        },
        async return() {
          if (!finished) {
            finished = true
            try {
              await reader.cancel()
            } finally {
              reader.releaseLock()
            }
          }
          return { done: true, value: undefined }
        },
      }
    },
  }
}
