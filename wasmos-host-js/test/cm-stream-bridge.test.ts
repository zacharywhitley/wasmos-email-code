/**
 * Unit tests for the CM stream bridge — `StreamPump`, `StreamSink`,
 * and the AsyncIterable ↔ ReadableStream converters.
 */
import { describe, expect, test } from 'vitest'
import {
  StreamPump,
  StreamSink,
  asyncIterableToReadableStream,
  readableStreamToAsyncIterable,
} from '../src/cm-stream-bridge.js'

// Helpers.
function readable(chunks: number[][]): ReadableStream<Uint8Array> {
  return new ReadableStream<Uint8Array>({
    start(c) {
      for (const arr of chunks) c.enqueue(new Uint8Array(arr))
      c.close()
    },
  })
}

async function collect(stream: ReadableStream<Uint8Array>): Promise<number[]> {
  const out: number[] = []
  const reader = stream.getReader()
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    if (value) out.push(...value)
  }
  return out
}

// -----------------------------------------------------------------
// StreamPump
// -----------------------------------------------------------------

describe('StreamPump', () => {
  test('yields entire chunk when <= max', async () => {
    const pump = new StreamPump(readable([[1, 2, 3]]))
    const first = await pump.read(10)
    expect(first.done).toBe(false)
    expect(Array.from(first.value)).toEqual([1, 2, 3])
    const second = await pump.read(10)
    expect(second.done).toBe(true)
    expect(second.value.byteLength).toBe(0)
  })

  test('splits chunks that exceed max, preserving stash', async () => {
    const pump = new StreamPump(readable([[1, 2, 3, 4, 5]]))
    const first = await pump.read(2)
    expect(Array.from(first.value)).toEqual([1, 2])
    const second = await pump.read(2)
    expect(Array.from(second.value)).toEqual([3, 4])
    const third = await pump.read(2)
    expect(Array.from(third.value)).toEqual([5])
    const fourth = await pump.read(2)
    expect(fourth.done).toBe(true)
  })

  test('empty chunks pass through as zero-length values', async () => {
    const rs = new ReadableStream<Uint8Array>({
      start(c) {
        c.enqueue(new Uint8Array())
        c.enqueue(new Uint8Array([9]))
        c.close()
      },
    })
    const pump = new StreamPump(rs)
    const first = await pump.read(10)
    expect(first.done).toBe(false)
    expect(first.value.byteLength).toBe(0)
    const second = await pump.read(10)
    expect(Array.from(second.value)).toEqual([9])
  })

  test('read(0) throws RangeError', async () => {
    const pump = new StreamPump(readable([[1]]))
    await expect(pump.read(0)).rejects.toBeInstanceOf(RangeError)
  })

  test('cancel is idempotent + subsequent reads report done', async () => {
    const pump = new StreamPump(readable([[1, 2, 3]]))
    await pump.cancel()
    await pump.cancel() // no throw
    const res = await pump.read(10)
    expect(res.done).toBe(true)
  })
})

// -----------------------------------------------------------------
// StreamSink
// -----------------------------------------------------------------

describe('StreamSink', () => {
  test('write funnels chunks into destination WritableStream', async () => {
    const captured: Uint8Array[] = []
    const ws = new WritableStream<Uint8Array>({
      write(chunk) {
        captured.push(chunk)
      },
    })
    const sink = new StreamSink(ws)
    await sink.write(new Uint8Array([1, 2]))
    await sink.write(new Uint8Array([3, 4]))
    await sink.close()

    expect(captured).toHaveLength(2)
    expect(Array.from(captured[0]!)).toEqual([1, 2])
    expect(Array.from(captured[1]!)).toEqual([3, 4])
  })

  test('write after close rejects', async () => {
    const ws = new WritableStream<Uint8Array>()
    const sink = new StreamSink(ws)
    await sink.close()
    await expect(sink.write(new Uint8Array([1]))).rejects.toThrow(/already closed/)
  })

  test('abort propagates reason', async () => {
    let seenReason: unknown = undefined
    const ws = new WritableStream<Uint8Array>({
      abort(reason) {
        seenReason = reason
      },
    })
    const sink = new StreamSink(ws)
    await sink.abort('rate-limited')
    expect(seenReason).toBe('rate-limited')
  })
})

// -----------------------------------------------------------------
// AsyncIterable ↔ ReadableStream
// -----------------------------------------------------------------

describe('AsyncIterable ↔ ReadableStream', () => {
  async function* gen(chunks: number[][]) {
    for (const c of chunks) yield new Uint8Array(c)
  }

  test('asyncIterableToReadableStream yields the same bytes', async () => {
    const rs = asyncIterableToReadableStream(gen([[1, 2], [3]]))
    expect(await collect(rs)).toEqual([1, 2, 3])
  })

  test('readableStreamToAsyncIterable yields the same bytes', async () => {
    const rs = readable([[1, 2], [3]])
    const iter = readableStreamToAsyncIterable(rs)
    const out: number[] = []
    for await (const chunk of iter) {
      out.push(...chunk)
    }
    expect(out).toEqual([1, 2, 3])
  })

  test('readableStreamToAsyncIterable return() releases the underlying reader', async () => {
    const rs = readable([[1, 2, 3, 4]])
    const iter = readableStreamToAsyncIterable(rs)[Symbol.asyncIterator]()
    const first = await iter.next()
    expect(first.value?.byteLength).toBe(4)
    // Bail early.
    const back = await iter.return!()
    expect(back.done).toBe(true)
    // Subsequent next() reports done.
    const another = await iter.next()
    expect(another.done).toBe(true)
  })

  test('round-trip iterable → stream → iterable preserves bytes', async () => {
    const rs = asyncIterableToReadableStream(gen([[7, 8, 9]]))
    const back = readableStreamToAsyncIterable(rs)
    const out: number[] = []
    for await (const chunk of back) out.push(...chunk)
    expect(out).toEqual([7, 8, 9])
  })
})
