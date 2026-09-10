/**
 * Integration tests for the continuity host protocols. Covers:
 *
 *   - substrate.verify-active proxies through the fence guard,
 *   - substrate.emit-audit-event records into the in-memory log
 *     and forwards to the optional callback,
 *   - continuity-kv.apply / lookup-op delegate to the injected
 *     KvProtocol and correctly re-tag its outcomes.
 */
import { describe, expect, test, vi } from 'vitest'
import { FenceGuard } from '../src/continuity-fence.js'
import {
  ContinuityKvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeSubstrateImports,
} from '../src/continuity-protocol.js'
import { KvProtocol } from '../src/kv-protocol.js'
import type {
  ContinuityEvent,
  ContinuityKvOp,
  Generation,
  WorkloadId,
} from '../src/continuity-types.js'

function workloadId(): WorkloadId {
  return { high: 0n, low: 42n }
}

function generation(v: bigint): Generation {
  return { value: v }
}

function newBundle(): {
  fence: FenceGuard
  kv: KvProtocol
  substrate: SubstrateProtocol
  ckv: ContinuityKvProtocol
} {
  const fence = new FenceGuard(workloadId(), generation(5n))
  const kv = new KvProtocol()
  const substrate = new SubstrateProtocol({ fence })
  const ckv = new ContinuityKvProtocol({ kv })
  return { fence, kv, substrate, ckv }
}

describe('SubstrateProtocol.verifyActive', () => {
  test('proxies the fence guard while active — returns generation', () => {
    const { substrate } = newBundle()
    const result = substrate.verifyActive()
    expect(result.tag).toBe('ok')
    if (result.tag !== 'ok') throw new Error('unreachable')
    expect(result.val.value).toBe(5n)
  })

  test('maps quiescing state to continuity-error::rejected', () => {
    const { substrate, fence } = newBundle()
    fence.quiesce()
    const result = substrate.verifyActive()
    expect(result.tag).toBe('err')
    if (result.tag !== 'err') throw new Error('unreachable')
    expect(result.val.tag).toBe('rejected')
    if (result.val.tag !== 'rejected') throw new Error('unreachable')
    expect(result.val.val).toMatch(/quiescing at generation 5/)
  })

  test('maps fenced state to continuity-error::generation-regression', () => {
    const { substrate, fence } = newBundle()
    fence.quiesce()
    fence.commitFence()
    const result = substrate.verifyActive()
    expect(result.tag).toBe('err')
    if (result.tag !== 'err') throw new Error('unreachable')
    expect(result.val.tag).toBe('generation-regression')
    if (result.val.tag !== 'generation-regression') throw new Error('unreachable')
    expect(result.val.val.envelope.value).toBe(5n)
    expect(result.val.val.destination.value).toBe(5n)
  })
})

describe('SubstrateProtocol.emitAuditEvent', () => {
  test('records events into the audit log in order', () => {
    const { substrate } = newBundle()
    const events: ContinuityEvent[] = [
      {
        tag: 'freeze-requested',
        val: {
          workloadId: workloadId(),
          sourceGeneration: generation(1n),
          reason: 'test',
        },
      },
      {
        tag: 'safe-point-reached',
        val: { workloadId: workloadId(), sourceGeneration: generation(1n) },
      },
    ]
    substrate.emitAuditEvent(events[0]!)
    substrate.emitAuditEvent(events[1]!)
    expect(substrate.auditLog.length).toBe(2)
    expect(substrate.auditLog[0]!.tag).toBe('freeze-requested')
    expect(substrate.auditLog[1]!.tag).toBe('safe-point-reached')
  })

  test('forwards to onAuditEvent callback', () => {
    const fence = new FenceGuard(workloadId(), generation(5n))
    const spy = vi.fn()
    const substrate = new SubstrateProtocol({ fence, onAuditEvent: spy })
    const event: ContinuityEvent = {
      tag: 'source-fenced',
      val: { workloadId: workloadId(), fencedAt: generation(5n) },
    }
    substrate.emitAuditEvent(event)
    expect(spy).toHaveBeenCalledTimes(1)
    expect(spy).toHaveBeenCalledWith(event)
    expect(substrate.auditLog.length).toBe(1)
  })

  test('swallows errors thrown by the callback', () => {
    const fence = new FenceGuard(workloadId(), generation(5n))
    const substrate = new SubstrateProtocol({
      fence,
      onAuditEvent: () => {
        throw new Error('audit sink is on fire')
      },
    })
    // Must not throw — the WIT emit-audit-event returns void.
    expect(() =>
      substrate.emitAuditEvent({
        tag: 'safe-point-reached',
        val: { workloadId: workloadId(), sourceGeneration: generation(1n) },
      }),
    ).not.toThrow()
    // The event still lands in the in-memory log.
    expect(substrate.auditLog.length).toBe(1)
  })
})

describe('ContinuityKvProtocol.apply', () => {
  test('delegates put and returns committed outcome from the primitive', () => {
    const { ckv, kv } = newBundle()
    kv.createNamespace('demo')
    const op: ContinuityKvOp = {
      id: 'op-put-1',
      idempotencyKey: 'k-1',
      kind: {
        tag: 'put',
        val: {
          namespace: 'demo',
          key: 'k',
          value: new TextEncoder().encode('v'),
        },
      },
    }
    const result = ckv.apply(op)
    expect(result.tag).toBe('ok')
    if (result.tag !== 'ok') throw new Error('unreachable')
    expect(result.val.tag).toBe('committed')
    if (result.val.tag !== 'committed') throw new Error('unreachable')
    expect(result.val.val.previous).toBeUndefined()
  })

  test('delegates get and surfaces the current value under previous', () => {
    const { ckv, kv } = newBundle()
    kv.createNamespace('demo')
    kv.put('demo', 'k', new TextEncoder().encode('present'), 'op-seed')
    const op: ContinuityKvOp = {
      id: 'op-get-1',
      idempotencyKey: undefined,
      kind: { tag: 'get', val: { namespace: 'demo', key: 'k' } },
    }
    const result = ckv.apply(op)
    if (result.tag !== 'ok' || result.val.tag !== 'committed') throw new Error('unreachable')
    expect(new TextDecoder().decode(result.val.val.previous)).toBe('present')
  })

  test('unknown-namespace primitive error maps to profile error same variant', () => {
    const { ckv } = newBundle()
    const op: ContinuityKvOp = {
      id: 'op-put-1',
      idempotencyKey: undefined,
      kind: {
        tag: 'put',
        val: {
          namespace: 'never',
          key: 'k',
          value: new Uint8Array(),
        },
      },
    }
    const result = ckv.apply(op)
    expect(result.tag).toBe('err')
    if (result.tag !== 'err') throw new Error('unreachable')
    expect(result.val.tag).toBe('unknown-namespace')
    if (result.val.tag !== 'unknown-namespace') throw new Error('unreachable')
    expect(result.val.val).toBe('never')
  })

  test('idempotent replay through the profile returns the recorded outcome', () => {
    const { ckv, kv } = newBundle()
    kv.createNamespace('demo')
    const op: ContinuityKvOp = {
      id: 'op-put-1',
      idempotencyKey: undefined,
      kind: {
        tag: 'put',
        val: {
          namespace: 'demo',
          key: 'k',
          value: new TextEncoder().encode('v1'),
        },
      },
    }
    const first = ckv.apply(op)
    expect(first.tag).toBe('ok')
    // Second apply with same id and different value — must not overwrite.
    const replay = ckv.apply({
      ...op,
      kind: {
        tag: 'put',
        val: {
          namespace: 'demo',
          key: 'k',
          value: new TextEncoder().encode('different'),
        },
      },
    })
    if (replay.tag !== 'ok' || replay.val.tag !== 'committed') throw new Error('unreachable')
    expect(replay.val.val.previous).toBeUndefined()
    // Underlying store still holds 'v1'.
    const check = kv.get('demo', 'k', 'op-check')
    if (check.tag !== 'ok' || check.val.tag !== 'committed') throw new Error('unreachable')
    expect(new TextDecoder().decode(check.val.val.previous)).toBe('v1')
  })

  test('lookup-op returns previously-applied outcome', () => {
    const { ckv, kv } = newBundle()
    kv.createNamespace('demo')
    ckv.apply({
      id: 'op-1',
      idempotencyKey: undefined,
      kind: {
        tag: 'put',
        val: { namespace: 'demo', key: 'k', value: new TextEncoder().encode('v') },
      },
    })
    const looked = ckv.lookupOp('op-1')
    expect(looked?.tag).toBe('committed')
    expect(ckv.lookupOp('missing')).toBeUndefined()
  })

  test('primitive after-commit-before-ack surfaces as profile uncertain', () => {
    const { ckv, kv } = newBundle()
    kv.createNamespace('demo')
    kv.injectFailure('after-commit-before-ack')
    const result = ckv.apply({
      id: 'op-shaky',
      idempotencyKey: undefined,
      kind: {
        tag: 'put',
        val: { namespace: 'demo', key: 'k', value: new TextEncoder().encode('applied') },
      },
    })
    if (result.tag !== 'ok') throw new Error('unreachable')
    expect(result.val.tag).toBe('uncertain')
  })
})

describe('makeSubstrateImports / makeContinuityKvImports bundle', () => {
  test('substrate bundle exposes kebab-case function names', () => {
    const { substrate } = newBundle()
    const imports = makeSubstrateImports(substrate)
    expect(typeof imports['emit-audit-event']).toBe('function')
    expect(typeof imports['verify-active']).toBe('function')
  })

  test('kv bundle exposes kebab-case function names', () => {
    const { ckv } = newBundle()
    const imports = makeContinuityKvImports(ckv)
    expect(typeof imports['create-namespace']).toBe('function')
    expect(typeof imports.apply).toBe('function')
    expect(typeof imports['lookup-op']).toBe('function')
  })

  test('substrate bundle verify-active proxies through', () => {
    const { substrate } = newBundle()
    const imports = makeSubstrateImports(substrate) as {
      'verify-active': () => { tag: string; val?: Generation }
    }
    const out = imports['verify-active']()
    expect(out.tag).toBe('ok')
    expect(out.val?.value).toBe(5n)
  })
})
