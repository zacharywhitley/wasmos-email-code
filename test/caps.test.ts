/**
 * Cap-name gating — the browser backend accepts a strict subset of
 * wasmos's KNOWN_CAPS vocabulary. This test locks that subset down
 * so accidental widening surfaces immediately, and asserts the
 * rejection path throws a clear error (not a silent no-op or a
 * downstream instantiate failure).
 */
import { describe, expect, test } from 'vitest'
import { ACCEPTED_CAPS, isAcceptedCap } from '../src/caps.js'
import { ComponentLinker, Engine } from '../src/host-js.js'

describe('cap-name gating', () => {
  test('ACCEPTED_CAPS matches the documented set', () => {
    expect([...ACCEPTED_CAPS].sort()).toEqual(['wasi', 'wasi-p2', 'wasi-p2-pure'])
  })

  test('isAcceptedCap accepts the WASI aliases', () => {
    for (const name of ['wasi', 'wasi-p2', 'wasi-p2-pure']) {
      expect(isAcceptedCap(name)).toBe(true)
    }
  })

  test('isAcceptedCap rejects wasmtime-internal caps', () => {
    // These are KNOWN_CAPS in wasmos but wasmtime-specific — they
    // re-expose wasmtime primitives into a guest, which has no
    // browser/Worker analogue.
    const wasmtimeOnly = [
      'component',
      'cache',
      'logging',
      'compiler',
      'profiling',
      'debug',
      'gc',
      'threads',
      'module-compile',
      'trap-unknown-imports',
    ]
    for (const name of wasmtimeOnly) {
      expect(isAcceptedCap(name)).toBe(false)
    }
  })

  test('isAcceptedCap rejects unknown names', () => {
    for (const name of ['', 'bogus', 'wasi-p4', 'kv', 'r2', 'canvas', 'dom']) {
      expect(isAcceptedCap(name)).toBe(false)
    }
  })
})

describe('ComponentLinker.grantCap', () => {
  test('accepted caps do not throw', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('wasi', undefined)).not.toThrow()
    expect(() => linker.grantCap('wasi-p2', undefined)).not.toThrow()
    expect(() => linker.grantCap('wasi-p2-pure', undefined)).not.toThrow()
  })

  test('unknown cap throws with a clear message', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('bogus', undefined)).toThrow(/unknown cap "bogus"/)
  })

  test('wasmtime-internal caps rejected with the same message shape', () => {
    // Fail fast at grant time — not at first-use during instantiation.
    // The "same message shape" invariant lets a caller pattern-match on
    // 'unknown cap' regardless of which specific cap was denied.
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('component', undefined)).toThrow(/unknown cap "component"/)
    expect(() => linker.grantCap('gc', undefined)).toThrow(/unknown cap "gc"/)
  })

  test('scope is accepted alongside a valid name', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('wasi', '/mnt/data')).not.toThrow()
  })
})
