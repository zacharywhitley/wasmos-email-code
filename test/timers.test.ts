/**
 * wasmos:host/timers — synchronous sleep + monotonic clock (Layer 1).
 *
 * Layer-1 primitive per ADR-0004. adapter-wasm-cm's Layer-2 wasm
 * `TimersGuest` consumes these bindings; the ecosystem-wide capability
 * logic lives in wasm, this file only owns the sync JS→OS edge.
 *
 * These tests run under Node/vitest, where SharedArrayBuffer is
 * always available and Atomics.wait genuinely blocks the calling
 * thread. Browser-main-thread behavior (Atomics.wait throws) isn't
 * exercised here — it's covered by the fallback path in
 * adapter-wasm-cm that classifies the thrown message as
 * `error-category::unsupported`.
 */
import { describe, expect, test } from 'vitest'
import { makeHostJsImports, makeTimersImports } from '../src/host-js.js'

describe('wasmos:host/timers', () => {
  test('makeTimersImports exposes the WIT-shaped bindings', () => {
    const t = makeTimersImports()
    expect(typeof t.waitForNanos).toBe('function')
    expect(typeof t.waitUntilNanos).toBe('function')
    expect(typeof t.monotonicNowNanos).toBe('function')
  })

  test('monotonicNowNanos returns a non-negative bigint that advances', () => {
    const { monotonicNowNanos } = makeTimersImports() as {
      monotonicNowNanos: () => bigint
    }
    const a = monotonicNowNanos()
    const b = monotonicNowNanos()
    expect(typeof a).toBe('bigint')
    expect(a >= 0n).toBe(true)
    expect(b >= a).toBe(true)
  })

  test('waitForNanos blocks at least the requested duration', () => {
    const { waitForNanos, monotonicNowNanos } = makeTimersImports() as {
      waitForNanos: (ns: bigint) => void
      monotonicNowNanos: () => bigint
    }
    const start = monotonicNowNanos()
    // 20ms — comfortably above scheduler jitter (~1-5ms typical).
    waitForNanos(20_000_000n)
    const elapsed = monotonicNowNanos() - start
    // Atomics.wait timeout is millisecond-resolution; the guarantee
    // is >= requested, so a 20ms request must yield ~20ms real
    // sleep. Allow a small slack for clock granularity but reject
    // returns that clearly didn't block.
    expect(elapsed).toBeGreaterThanOrEqual(15_000_000n)
  })

  test('waitForNanos with zero returns immediately', () => {
    const { waitForNanos, monotonicNowNanos } = makeTimersImports() as {
      waitForNanos: (ns: bigint) => void
      monotonicNowNanos: () => bigint
    }
    const start = monotonicNowNanos()
    waitForNanos(0n)
    const elapsed = monotonicNowNanos() - start
    // Should complete well under a millisecond.
    expect(elapsed).toBeLessThan(5_000_000n)
  })

  test('waitUntilNanos returns immediately when deadline is past', () => {
    const { waitUntilNanos, monotonicNowNanos } = makeTimersImports() as {
      waitUntilNanos: (deadline: bigint) => void
      monotonicNowNanos: () => bigint
    }
    const start = monotonicNowNanos()
    waitUntilNanos(0n)
    const elapsed = monotonicNowNanos() - start
    expect(elapsed).toBeLessThan(5_000_000n)
  })

  test('waitUntilNanos blocks until the deadline', () => {
    const { waitUntilNanos, monotonicNowNanos } = makeTimersImports() as {
      waitUntilNanos: (deadline: bigint) => void
      monotonicNowNanos: () => bigint
    }
    const start = monotonicNowNanos()
    waitUntilNanos(start + 20_000_000n)
    const elapsed = monotonicNowNanos() - start
    expect(elapsed).toBeGreaterThanOrEqual(15_000_000n)
  })

  test('makeHostJsImports mounts timers under the WIT-derived key', () => {
    const bundle = makeHostJsImports()
    expect(bundle['wasmos:host/timers']).toBeDefined()
    const timers = bundle['wasmos:host/timers'] as {
      waitForNanos?: unknown
      waitUntilNanos?: unknown
      monotonicNowNanos?: unknown
    }
    expect(typeof timers.waitForNanos).toBe('function')
    expect(typeof timers.waitUntilNanos).toBe('function')
    expect(typeof timers.monotonicNowNanos).toBe('function')
  })
})
