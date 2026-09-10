/**
 * Unit tests for `KvProtocol` — the in-memory `wasmos:host/kv`
 * reference implementation. Behaviour parity with the Rust
 * reference (`wasm-continuity/crates/wasm-continuity-kv-backend`),
 * so the same test vectors that lock down the Rust impl are
 * mirrored here to catch cross-impl drift.
 */
import { describe, expect, test } from 'vitest'
import {
  KvProtocol,
  makeKvImports,
  type KvOpOutcome,
} from '../src/kv-protocol.js'

function bytes(text: string): Uint8Array {
  return new TextEncoder().encode(text)
}

function textOf(u: Uint8Array | undefined): string | undefined {
  return u === undefined ? undefined : new TextDecoder().decode(u)
}

describe('KvProtocol', () => {
  describe('create-namespace', () => {
    test('creates a fresh namespace', () => {
      const kv = new KvProtocol()
      const result = kv.createNamespace('demo')
      expect(result.tag).toBe('ok')
    })

    test('is idempotent — redeclaring an existing namespace is a no-op', () => {
      const kv = new KvProtocol()
      expect(kv.createNamespace('demo').tag).toBe('ok')
      // Put a value in it.
      kv.put('demo', 'k', bytes('v'), 'seed').tag
      // Redeclare — must not clobber the store.
      expect(kv.createNamespace('demo').tag).toBe('ok')
      const after = kv.get('demo', 'k', 'op-check')
      expect(after.tag).toBe('ok')
      if (after.tag !== 'ok' || after.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(after.val.val.previous)).toBe('v')
    })
  })

  describe('put + get', () => {
    test('put returns previous=undefined on first insert, then round-trip via get', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      const putResult = kv.put('demo', 'k', bytes('hello'), 'op-put')
      expect(putResult.tag).toBe('ok')
      if (putResult.tag !== 'ok' || putResult.val.tag !== 'committed') throw new Error('unreachable')
      expect(putResult.val.val.previous).toBeUndefined()

      const getResult = kv.get('demo', 'k', 'op-get')
      expect(getResult.tag).toBe('ok')
      if (getResult.tag !== 'ok' || getResult.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(getResult.val.val.previous)).toBe('hello')
    })

    test('get miss returns committed{previous: undefined}, not an error', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      const result = kv.get('demo', 'missing', 'op-1')
      expect(result.tag).toBe('ok')
      if (result.tag !== 'ok' || result.val.tag !== 'committed') throw new Error('unreachable')
      expect(result.val.val.previous).toBeUndefined()
    })

    test('put on existing key returns the prior value', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('v1'), 'op-1')
      const second = kv.put('demo', 'k', bytes('v2'), 'op-2')
      if (second.tag !== 'ok' || second.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(second.val.val.previous)).toBe('v1')
    })
  })

  describe('delete', () => {
    test('returns the removed value under committed.previous', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('doomed'), 'op-put')
      const deleteResult = kv.delete('demo', 'k', 'op-del')
      if (deleteResult.tag !== 'ok' || deleteResult.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(deleteResult.val.val.previous)).toBe('doomed')
      // Subsequent get is a miss.
      const check = kv.get('demo', 'k', 'op-check')
      if (check.tag !== 'ok' || check.val.tag !== 'committed') throw new Error('unreachable')
      expect(check.val.val.previous).toBeUndefined()
    })
  })

  describe('idempotent replay', () => {
    test('replay of same op-id returns first outcome and does not mutate', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')

      const first = kv.put('demo', 'k', bytes('v1'), 'op-1')
      expect(first.tag).toBe('ok')
      if (first.tag !== 'ok' || first.val.tag !== 'committed') throw new Error('unreachable')
      expect(first.val.val.previous).toBeUndefined()

      // A different put mutates the current value.
      kv.put('demo', 'k', bytes('v2'), 'op-2')

      // Replay of op-1 must return the ORIGINAL outcome (previous=none)
      // even though the value has since changed.
      const replay = kv.put('demo', 'k', bytes('v-different'), 'op-1')
      if (replay.tag !== 'ok' || replay.val.tag !== 'committed') throw new Error('unreachable')
      expect(replay.val.val.previous).toBeUndefined()

      // And the current value is still 'v2' — the replay MUST NOT have
      // overwritten it with 'v-different'.
      const current = kv.get('demo', 'k', 'op-3')
      if (current.tag !== 'ok' || current.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(current.val.val.previous)).toBe('v2')

      expect(kv.journalIds()).toEqual(['op-1', 'op-2', 'op-3'])
    })
  })

  describe('lookup-op', () => {
    test('returns undefined for an unknown op-id', () => {
      const kv = new KvProtocol()
      expect(kv.lookupOp('missing')).toBeUndefined()
    })

    test('returns the committed outcome for a journalled op', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('v1'), 'op-1')
      const looked = kv.lookupOp('op-1')
      expect(looked).toBeDefined()
      if (looked?.tag !== 'committed') throw new Error('unreachable')
      expect(looked.val.previous).toBeUndefined()
    })

    test('after a mutation the previous journal entry is preserved', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('v1'), 'op-1')
      kv.put('demo', 'k', bytes('v2'), 'op-2')
      const first = kv.lookupOp('op-1')
      if (first?.tag !== 'committed') throw new Error('unreachable')
      expect(first.val.previous).toBeUndefined()
      const second = kv.lookupOp('op-2')
      if (second?.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(second.val.previous)).toBe('v1')
    })
  })

  describe('snapshot + restore', () => {
    test('preserves data and journal across a round trip', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k1', bytes('v1'), 'op-1')
      kv.put('demo', 'k1', bytes('v2'), 'op-2')
      kv.put('demo', 'k2', bytes('w1'), 'op-3')

      const snap = kv.snapshotNamespace('demo')
      expect(snap.tag).toBe('ok')
      if (snap.tag !== 'ok') throw new Error('unreachable')

      const restored = new KvProtocol()
      const restoreResult = restored.restoreNamespace('demo', snap.val)
      expect(restoreResult.tag).toBe('ok')

      // Journal preserved — including the intermediate value.
      const lookedTwo = restored.lookupOp('op-2')
      if (lookedTwo?.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(lookedTwo.val.previous)).toBe('v1')

      // Data preserved — a fresh get returns the last-written value.
      const read = restored.get('demo', 'k1', 'op-4')
      if (read.tag !== 'ok' || read.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(read.val.val.previous)).toBe('v2')

      // Insertion order preserved — new op appends to the tail.
      expect(restored.journalIds()).toEqual(['op-1', 'op-2', 'op-3', 'op-4'])
    })
  })

  describe('unknown-namespace error', () => {
    test('put against a never-declared namespace returns kv-error::unknown-namespace', () => {
      const kv = new KvProtocol()
      const result = kv.put('nope', 'k', bytes('v'), 'op-1')
      expect(result.tag).toBe('err')
      if (result.tag !== 'err') throw new Error('unreachable')
      expect(result.val.tag).toBe('unknown-namespace')
      if (result.val.tag !== 'unknown-namespace') throw new Error('unreachable')
      expect(result.val.val).toBe('nope')
    })

    test('snapshot-namespace against unknown namespace returns kv-error', () => {
      const kv = new KvProtocol()
      const result = kv.snapshotNamespace('nope')
      expect(result.tag).toBe('err')
      if (result.tag !== 'err') throw new Error('unreachable')
      expect(result.val.tag).toBe('unknown-namespace')
    })
  })

  describe('failure injection', () => {
    test('before-commit failure leaves the store untouched', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('seed'), 'seed')

      kv.injectFailure('before-commit')
      const failed = kv.put('demo', 'k', bytes('never'), 'op-fail')
      expect(failed.tag).toBe('err')

      // Not in the journal.
      expect(kv.lookupOp('op-fail')).toBeUndefined()
      // Current value is still 'seed'.
      const check = kv.get('demo', 'k', 'op-check')
      if (check.tag !== 'ok' || check.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(check.val.val.previous)).toBe('seed')
    })

    test('after-commit-before-ack returns uncertain but journal shows committed', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('seed'), 'seed')

      kv.injectFailure('after-commit-before-ack')
      const uncertain = kv.put('demo', 'k', bytes('applied'), 'op-uncertain')
      if (uncertain.tag !== 'ok') throw new Error('unreachable')
      expect(uncertain.val.tag).toBe('uncertain')

      // Journal shows the mutation actually took.
      const journalled = kv.lookupOp('op-uncertain')
      if (journalled?.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(journalled.val.previous)).toBe('seed')

      // Current value is 'applied' — the mutation DID happen.
      const check = kv.get('demo', 'k', 'op-check')
      if (check.tag !== 'ok' || check.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(check.val.val.previous)).toBe('applied')
    })

    test('replay does not consume an armed failure', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('v1'), 'op-1')
      kv.injectFailure('before-commit')
      // Replay of op-1 hits the journal — arm is NOT consumed.
      const replay = kv.put('demo', 'k', bytes('ignored'), 'op-1')
      expect(replay.tag).toBe('ok')
      // The very next fresh op consumes the arm.
      const fresh = kv.put('demo', 'k', bytes('v2'), 'op-2')
      expect(fresh.tag).toBe('err')
    })
  })

  describe('defensive value copies', () => {
    test('outbound Uint8Array is independent of the store', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      kv.put('demo', 'k', bytes('v'), 'op-put')
      const got = kv.get('demo', 'k', 'op-get')
      if (got.tag !== 'ok' || got.val.tag !== 'committed') throw new Error('unreachable')
      const prev = got.val.val.previous!
      prev[0] = 0xff
      // Re-read via a fresh op — the store must NOT reflect the mutation.
      const again = kv.get('demo', 'k', 'op-again')
      if (again.tag !== 'ok' || again.val.tag !== 'committed') throw new Error('unreachable')
      expect(again.val.val.previous![0]).toBe('v'.charCodeAt(0))
    })

    test('inbound Uint8Array is copied — caller mutation does not affect the store', () => {
      const kv = new KvProtocol()
      kv.createNamespace('demo')
      const buf = bytes('v1')
      kv.put('demo', 'k', buf, 'op-put')
      // Mutate the caller-side buffer.
      buf[0] = 0xff
      const got = kv.get('demo', 'k', 'op-get')
      if (got.tag !== 'ok' || got.val.tag !== 'committed') throw new Error('unreachable')
      expect(got.val.val.previous![0]).toBe('v'.charCodeAt(0))
    })
  })

  describe('makeKvImports bundle', () => {
    test('exposes the WIT-derived kebab-case function names', () => {
      const kv = new KvProtocol()
      const imports = makeKvImports(kv)
      for (const name of [
        'create-namespace',
        'get',
        'put',
        'delete',
        'lookup-op',
        'snapshot-namespace',
        'restore-namespace',
      ]) {
        expect(typeof imports[name]).toBe('function')
      }
    })

    test('bundle functions round-trip through the protocol', () => {
      const kv = new KvProtocol()
      const imports = makeKvImports(kv) as {
        'create-namespace': (n: string) => { tag: string }
        put: (
          n: string,
          k: string,
          v: Uint8Array,
          op: string,
        ) => { tag: string; val?: KvOpOutcome }
        get: (
          n: string,
          k: string,
          op: string,
        ) => { tag: string; val?: KvOpOutcome }
      }
      imports['create-namespace']('demo')
      imports.put('demo', 'k', bytes('v'), 'op-put')
      const got = imports.get('demo', 'k', 'op-get')
      expect(got.tag).toBe('ok')
      if (got.tag !== 'ok' || !got.val || got.val.tag !== 'committed') throw new Error('unreachable')
      expect(textOf(got.val.val.previous)).toBe('v')
    })
  })
})
