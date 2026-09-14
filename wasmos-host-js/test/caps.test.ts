/**
 * Cap-name gating — the browser backend accepts a strict subset of
 * wasmos's KNOWN_CAPS vocabulary. This test locks that subset down
 * so accidental widening surfaces immediately, and asserts the
 * rejection path throws a clear error (not a silent no-op or a
 * downstream instantiate failure).
 */
import { afterEach, describe, expect, test } from 'vitest'
import { ACCEPTED_CAPS, isAcceptedCap } from '../src/caps.js'
import { ComponentLinker, Engine, configureHostJs } from '../src/host-js.js'

// Every test that mutates the module-level config restores the empty
// default so ordering between test files stays hermetic.
afterEach(() => {
  configureHostJs({})
})

describe('cap-name gating', () => {
  test('ACCEPTED_CAPS matches the documented set', () => {
    expect([...ACCEPTED_CAPS].sort()).toEqual([
      'browser:console',
      'browser:fetch',
      'browser:storage',
      'wasi',
      'wasi-p2',
      'wasi-p2-pure',
      'workers:kv',
    ])
  })

  test('isAcceptedCap accepts the WASI aliases', () => {
    for (const name of ['wasi', 'wasi-p2', 'wasi-p2-pure']) {
      expect(isAcceptedCap(name)).toBe(true)
    }
  })

  test('isAcceptedCap accepts workers:kv', () => {
    expect(isAcceptedCap('workers:kv')).toBe(true)
  })

  test('isAcceptedCap accepts browser:* names', () => {
    for (const name of ['browser:console', 'browser:fetch', 'browser:storage']) {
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

describe('ComponentLinker.grantCap denied-prefix gate', () => {
  test('deniedCapPrefixes rejects matching names with the supplied reason', () => {
    configureHostJs({
      deniedCapPrefixes: [
        { prefix: 'workers:', reason: 'Workers bindings have no browser analogue' },
      ],
    })
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('workers:kv', 'MY_KV')).toThrow(
      /cap "workers:kv" denied by host: Workers bindings have no browser analogue/,
    )
  })

  test('deniedCapPrefixes leaves non-matching accepted caps alone', () => {
    configureHostJs({
      deniedCapPrefixes: [{ prefix: 'workers:', reason: 'no analogue' }],
    })
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('wasi-p2', undefined)).not.toThrow()
  })

  test('unknown-cap check runs before the denied-prefix check', () => {
    // The message shape stays 'unknown cap' — callers pattern-match on
    // that string for the "totally rejected" case regardless of why.
    configureHostJs({
      deniedCapPrefixes: [{ prefix: 'workers:', reason: 'no analogue' }],
    })
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('workers:bogus', undefined)).toThrow(
      /unknown cap "workers:bogus"/,
    )
  })
})

describe('ComponentLinker.grantCap', () => {
  test('accepted caps do not throw', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('wasi', undefined)).not.toThrow()
    expect(() => linker.grantCap('wasi-p2', undefined)).not.toThrow()
    expect(() => linker.grantCap('wasi-p2-pure', undefined)).not.toThrow()
    // workers:kv is accepted at the shared layer — wasmbrowsers layers
    // a deniedCapPrefixes gate on top, tested separately below.
    expect(() => linker.grantCap('workers:kv', 'MY_KV')).not.toThrow()
    // Symmetric case for the browser MVP slice — wasmworkers layers
    // a deniedCapPrefixes gate on top, also tested separately below.
    expect(() => linker.grantCap('browser:console', undefined)).not.toThrow()
    expect(() => linker.grantCap('browser:fetch', 'https://api.example.com')).not.toThrow()
    expect(() => linker.grantCap('browser:storage', undefined)).not.toThrow()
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
