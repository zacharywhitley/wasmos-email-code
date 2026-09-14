/**
 * Deno port of the vitest cap-name gating suite.
 *
 * Runs the pure-JS pieces (caps + ComponentLinker) under Deno's built-in
 * test runner. If Deno surfaces a Node-only global inside the shared
 * package, this catches it — the whole point of the cross-runtime pass.
 *
 * Test-name parity with test/caps.test.ts is intentional so a diff
 * between the two files highlights runtime-shim divergence, not test
 * drift.
 */
import {
  assertEquals,
  assertMatch,
  assertThrows,
} from 'https://deno.land/std@0.224.0/assert/mod.ts'
import { ACCEPTED_CAPS, isAcceptedCap } from '../../src/caps.ts'
import { ComponentLinker, Engine, configureHostJs } from '../../src/host-js.ts'

// Every test that mutates the module-level config restores the empty
// default so ordering between tests stays hermetic.
function resetConfig() {
  configureHostJs({})
}

Deno.test('ACCEPTED_CAPS matches the documented set', () => {
  try {
    assertEquals([...ACCEPTED_CAPS].sort(), [
      'browser:console',
      'browser:fetch',
      'browser:storage',
      'wasi',
      'wasi-p2',
      'wasi-p2-pure',
      'workers:kv',
    ])
  } finally {
    resetConfig()
  }
})

Deno.test('isAcceptedCap accepts the WASI aliases', () => {
  try {
    for (const name of ['wasi', 'wasi-p2', 'wasi-p2-pure']) {
      assertEquals(isAcceptedCap(name), true)
    }
  } finally {
    resetConfig()
  }
})

Deno.test('isAcceptedCap accepts workers:kv', () => {
  try {
    assertEquals(isAcceptedCap('workers:kv'), true)
  } finally {
    resetConfig()
  }
})

Deno.test('isAcceptedCap accepts browser:* names', () => {
  try {
    for (const name of ['browser:console', 'browser:fetch', 'browser:storage']) {
      assertEquals(isAcceptedCap(name), true)
    }
  } finally {
    resetConfig()
  }
})

Deno.test('isAcceptedCap rejects wasmtime-internal caps', () => {
  try {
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
      assertEquals(isAcceptedCap(name), false)
    }
  } finally {
    resetConfig()
  }
})

Deno.test('isAcceptedCap rejects unknown names', () => {
  try {
    for (const name of ['', 'bogus', 'wasi-p4', 'kv', 'r2', 'canvas', 'dom']) {
      assertEquals(isAcceptedCap(name), false)
    }
  } finally {
    resetConfig()
  }
})

Deno.test('deniedCapPrefixes rejects matching names with the supplied reason', () => {
  try {
    configureHostJs({
      deniedCapPrefixes: [
        { prefix: 'workers:', reason: 'Workers bindings have no browser analogue' },
      ],
    })
    const linker = new ComponentLinker(new Engine())
    const err = assertThrows(() => linker.grantCap('workers:kv', 'MY_KV'))
    assertMatch(
      (err as Error).message,
      /cap "workers:kv" denied by host: Workers bindings have no browser analogue/,
    )
  } finally {
    resetConfig()
  }
})

Deno.test('deniedCapPrefixes leaves non-matching accepted caps alone', () => {
  try {
    configureHostJs({
      deniedCapPrefixes: [{ prefix: 'workers:', reason: 'no analogue' }],
    })
    const linker = new ComponentLinker(new Engine())
    linker.grantCap('wasi-p2', undefined)
  } finally {
    resetConfig()
  }
})

Deno.test('unknown-cap check runs before the denied-prefix check', () => {
  try {
    configureHostJs({
      deniedCapPrefixes: [{ prefix: 'workers:', reason: 'no analogue' }],
    })
    const linker = new ComponentLinker(new Engine())
    const err = assertThrows(() => linker.grantCap('workers:bogus', undefined))
    assertMatch((err as Error).message, /unknown cap "workers:bogus"/)
  } finally {
    resetConfig()
  }
})

Deno.test('ComponentLinker.grantCap accepts every documented cap', () => {
  try {
    const linker = new ComponentLinker(new Engine())
    linker.grantCap('wasi', undefined)
    linker.grantCap('wasi-p2', undefined)
    linker.grantCap('wasi-p2-pure', undefined)
    linker.grantCap('workers:kv', 'MY_KV')
    linker.grantCap('browser:console', undefined)
    linker.grantCap('browser:fetch', 'https://api.example.com')
    linker.grantCap('browser:storage', undefined)
  } finally {
    resetConfig()
  }
})

Deno.test('ComponentLinker.grantCap rejects unknown caps', () => {
  try {
    const linker = new ComponentLinker(new Engine())
    const err = assertThrows(() => linker.grantCap('bogus', undefined))
    assertMatch((err as Error).message, /unknown cap "bogus"/)
  } finally {
    resetConfig()
  }
})

Deno.test('ComponentLinker.grantCap rejects wasmtime-internal caps with the same message shape', () => {
  try {
    const linker = new ComponentLinker(new Engine())
    const err1 = assertThrows(() => linker.grantCap('component', undefined))
    assertMatch((err1 as Error).message, /unknown cap "component"/)
    const err2 = assertThrows(() => linker.grantCap('gc', undefined))
    assertMatch((err2 as Error).message, /unknown cap "gc"/)
  } finally {
    resetConfig()
  }
})

Deno.test('ComponentLinker.grantCap accepts scope alongside a valid name', () => {
  try {
    const linker = new ComponentLinker(new Engine())
    linker.grantCap('wasi', '/mnt/data')
  } finally {
    resetConfig()
  }
})
