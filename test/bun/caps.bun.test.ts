/**
 * Bun port of the vitest cap-name gating suite.
 *
 * bun:test's expect() is Jest-compatible enough to keep the assertions
 * effectively identical to the vitest suite.
 */
import { afterEach, describe, expect, test } from 'bun:test'
import { ACCEPTED_CAPS, isAcceptedCap } from '../../src/caps.ts'
import { ComponentLinker, Engine, configureHostJs } from '../../src/host-js.ts'

afterEach(() => {
  configureHostJs({})
})

describe('cap-name gating (bun)', () => {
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

describe('ComponentLinker.grantCap denied-prefix gate (bun)', () => {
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
    configureHostJs({
      deniedCapPrefixes: [{ prefix: 'workers:', reason: 'no analogue' }],
    })
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('workers:bogus', undefined)).toThrow(
      /unknown cap "workers:bogus"/,
    )
  })
})

describe('ComponentLinker.grantCap (bun)', () => {
  test('accepted caps do not throw', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('wasi', undefined)).not.toThrow()
    expect(() => linker.grantCap('wasi-p2', undefined)).not.toThrow()
    expect(() => linker.grantCap('wasi-p2-pure', undefined)).not.toThrow()
    expect(() => linker.grantCap('workers:kv', 'MY_KV')).not.toThrow()
    expect(() => linker.grantCap('browser:console', undefined)).not.toThrow()
    expect(() => linker.grantCap('browser:fetch', 'https://api.example.com')).not.toThrow()
    expect(() => linker.grantCap('browser:storage', undefined)).not.toThrow()
  })

  test('unknown cap throws with a clear message', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('bogus', undefined)).toThrow(/unknown cap "bogus"/)
  })

  test('wasmtime-internal caps rejected with the same message shape', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('component', undefined)).toThrow(/unknown cap "component"/)
    expect(() => linker.grantCap('gc', undefined)).toThrow(/unknown cap "gc"/)
  })

  test('scope is accepted alongside a valid name', () => {
    const linker = new ComponentLinker(new Engine())
    expect(() => linker.grantCap('wasi', '/mnt/data')).not.toThrow()
  })
})
