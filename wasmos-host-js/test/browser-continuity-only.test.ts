/**
 * Surface + narrowness tests for the `./browser/continuity-only`
 * subpath entry.
 *
 * The subpath exists so browser embedders that only need the
 * continuity + KV wiring can skip the `ComponentLinker` + wasi-
 * plumbing surface that comes with the full `./browser` entry.
 * Two things this suite proves:
 *
 *  1. Every symbol the subpath is expected to expose is exported and
 *     usable — construct `FenceGuard`, `KvProtocol`,
 *     `SubstrateProtocol`, `ContinuityKvProtocol`, check the method
 *     surfaces match what a jco-shape imports bag expects.
 *  2. `ComponentLinker` (and any other host-js.ts / caps.ts / wasi-
 *     plumbing.ts export) is NOT reachable. Attempting to name the
 *     symbol as a type import is a compile-time error caught by
 *     `tsc --noEmit`; attempting to name it as a value import
 *     against `../src/browser-continuity-only.ts` yields `undefined`
 *     at runtime and is asserted below.
 *
 * The narrowness proof is intentionally paranoid — a regression
 * that re-adds `export * from './host-js.js'` to the subpath entry
 * would pull the wasi-polyfill chunks straight back in, and the
 * bundle-size guard in `scripts/measure-bundles.mjs` would fail.
 * This test catches the same regression at the test-suite layer.
 */
import { describe, expect, test } from 'vitest'
import * as continuityOnly from '../src/browser-continuity-only.js'
import {
  ContinuityKvProtocol,
  FenceError,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
  committed,
  internalError,
  makeContinuityBundleForBrowser,
  makeContinuityKvImports,
  makeContinuityOnlyImports,
  makeInMemoryKvForBrowser,
  makeKvImports,
  makeSubstrateImports,
  rejected,
  uncertain,
  unknownNamespaceError,
} from '../src/browser-continuity-only.js'
import type { ContinuityKvOp, Generation, WorkloadId } from '../src/browser-continuity-only.js'

function workloadId(): WorkloadId {
  return { high: 0n, low: 42n }
}

function generation(v: bigint): Generation {
  return { value: v }
}

describe('browser/continuity-only — public surface', () => {
  test('exports every class + factory the embedder needs', () => {
    expect(typeof FenceGuard).toBe('function')
    expect(typeof FenceError).toBe('function')
    expect(typeof KvProtocol).toBe('function')
    expect(typeof SubstrateProtocol).toBe('function')
    expect(typeof ContinuityKvProtocol).toBe('function')
    expect(typeof makeKvImports).toBe('function')
    expect(typeof makeSubstrateImports).toBe('function')
    expect(typeof makeContinuityKvImports).toBe('function')
    expect(typeof makeContinuityOnlyImports).toBe('function')
    expect(typeof makeContinuityBundleForBrowser).toBe('function')
    expect(typeof makeInMemoryKvForBrowser).toBe('function')
  })

  test('exports the tagged-union builder helpers', () => {
    expect(typeof committed).toBe('function')
    expect(typeof rejected).toBe('function')
    expect(uncertain).toEqual({ tag: 'uncertain' })
    expect(typeof unknownNamespaceError).toBe('function')
    expect(typeof internalError).toBe('function')
  })

  test('does NOT export ComponentLinker or any host-js.ts symbol', () => {
    // Runtime narrowness proof — a regression that re-adds
    // `export * from './host-js.js'` would put these on the module.
    // The type-import compile-time proof lives at the top of the file:
    // `../src/browser-continuity-only.ts` has no `ComponentLinker` /
    // `configureHostJs` / `makeHostJsImports` in its exported surface,
    // so `tsc --noEmit` fails if a caller tries to name them.
    const shouldBeAbsent = [
      'ComponentLinker',
      'Component',
      'ComponentInstance',
      'ComponentFunc',
      'Engine',
      'Store',
      'configureHostJs',
      'makeHostJsImports',
      'makeHttpImports',
      'makeWebsocketImports',
      'makeTimersImports',
      'makeHostKvImports',
      'setHttpFetchImpl',
      'setWebsocketConnectionCls',
      'StubKvNamespace',
      'makeWorkersStubImports',
    ] as const
    const surface = continuityOnly as unknown as Record<string, unknown>
    for (const name of shouldBeAbsent) {
      expect(surface[name], `${name} must not be exported`).toBeUndefined()
    }
  })
})

describe('FenceGuard round-trip via the subpath', () => {
  test('active state carries the constructed generation', () => {
    const g = new FenceGuard(workloadId(), generation(5n))
    expect(g.verifyActive().value).toBe(5n)
    expect(g.currentState().tag).toBe('active')
  })

  test('quiesce → commitFence advances to fenced; verifyActive throws', () => {
    const g = new FenceGuard(workloadId(), generation(7n))
    g.quiesce()
    g.commitFence()
    expect(() => g.verifyActive()).toThrow(FenceError)
    const state = g.currentState()
    expect(state.tag).toBe('fenced')
    if (state.tag !== 'fenced') throw new Error('unreachable')
    expect(state.atGeneration.value).toBe(7n)
  })
})

describe('KvProtocol / ContinuityKvProtocol / SubstrateProtocol wiring', () => {
  test('SubstrateProtocol.verifyActive proxies the fence', () => {
    const fence = new FenceGuard(workloadId(), generation(11n))
    const substrate = new SubstrateProtocol({ fence })
    const result = substrate.verifyActive()
    expect(result.tag).toBe('ok')
    if (result.tag !== 'ok') throw new Error('unreachable')
    expect(result.val.value).toBe(11n)
  })

  test('ContinuityKvProtocol.apply delegates put through the primitive', () => {
    const kv = new KvProtocol()
    const ckv = new ContinuityKvProtocol({ kv })
    kv.createNamespace('demo')
    const op: ContinuityKvOp = {
      id: 'op-1',
      idempotencyKey: undefined,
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
  })
})

describe('imports-bundle assembly through the narrow subpath', () => {
  test('makeKvImports / makeSubstrateImports / makeContinuityKvImports produce kebab-case bags', () => {
    const kv = new KvProtocol()
    const fence = new FenceGuard(workloadId(), generation(3n))
    const substrate = new SubstrateProtocol({ fence })
    const ckv = new ContinuityKvProtocol({ kv })

    const kvBag = makeKvImports(kv)
    expect(typeof kvBag['create-namespace']).toBe('function')
    expect(typeof kvBag.get).toBe('function')
    expect(typeof kvBag.put).toBe('function')
    expect(typeof kvBag.delete).toBe('function')
    expect(typeof kvBag['lookup-op']).toBe('function')
    expect(typeof kvBag['snapshot-namespace']).toBe('function')
    expect(typeof kvBag['restore-namespace']).toBe('function')

    const substrateBag = makeSubstrateImports(substrate)
    expect(typeof substrateBag['verify-active']).toBe('function')
    expect(typeof substrateBag['emit-audit-event']).toBe('function')

    const ckvBag = makeContinuityKvImports(ckv)
    expect(typeof ckvBag['create-namespace']).toBe('function')
    expect(typeof ckvBag.apply).toBe('function')
    expect(typeof ckvBag['lookup-op']).toBe('function')
  })
})

describe('makeContinuityOnlyImports — one-shot narrow imports bag', () => {
  test('returns bundles under the canonical WIT interface keys', () => {
    const bundle = makeContinuityOnlyImports({
      workloadId: workloadId(),
      generation: generation(9n),
    })
    expect(bundle.imports['wasmos:host/kv']).toBeDefined()
    expect(bundle.imports['wasmos:continuity/substrate']).toBeDefined()
    expect(bundle.imports['wasmos:continuity/kv']).toBeDefined()
    // No stray host:js / http / websocket / timers keys — that's
    // exactly the code the narrow subpath is supposed to omit.
    expect(bundle.imports['host:js/component']).toBeUndefined()
    expect(bundle.imports['wasmos:host/http']).toBeUndefined()
    expect(bundle.imports['wasmos:host/websocket']).toBeUndefined()
    expect(bundle.imports['wasmos:host/timers']).toBeUndefined()
    expect(bundle.imports['host:js/workers']).toBeUndefined()
  })

  test('shares the KvProtocol between wasmos:host/kv and wasmos:continuity/kv', () => {
    const bundle = makeContinuityOnlyImports({
      workloadId: workloadId(),
      generation: generation(1n),
    })
    // A put through the primitive bag must be visible through a
    // get via the profile bag — proves they hit the same store.
    bundle.kv.createNamespace('demo')
    const primitivePut = (
      bundle.imports['wasmos:host/kv']!.put as (
        namespace: string,
        key: string,
        value: Uint8Array,
        operationId: string,
      ) => { tag: string }
    )('demo', 'k', new TextEncoder().encode('v'), 'op-put')
    expect(primitivePut.tag).toBe('ok')

    const profileGet = bundle.kvProtocol.apply({
      id: 'op-get',
      idempotencyKey: undefined,
      kind: { tag: 'get', val: { namespace: 'demo', key: 'k' } },
    })
    if (profileGet.tag !== 'ok' || profileGet.val.tag !== 'committed') {
      throw new Error('unreachable')
    }
    expect(new TextDecoder().decode(profileGet.val.val.previous)).toBe('v')
  })

  test('substrate handle drives verifyActive against the returned fence', () => {
    const bundle = makeContinuityOnlyImports({
      workloadId: workloadId(),
      generation: generation(4n),
    })
    const beforeQuiesce = bundle.substrate.verifyActive()
    expect(beforeQuiesce.tag).toBe('ok')
    bundle.fence.quiesce()
    const duringQuiesce = bundle.substrate.verifyActive()
    expect(duringQuiesce.tag).toBe('err')
    if (duringQuiesce.tag !== 'err') throw new Error('unreachable')
    expect(duringQuiesce.val.tag).toBe('rejected')
  })

  test('defaults zero-valued workloadId + generation when omitted', () => {
    const bundle = makeContinuityOnlyImports()
    expect(bundle.fence.workloadId()).toEqual({ high: 0n, low: 0n })
    const gen = bundle.substrate.verifyActive()
    expect(gen.tag).toBe('ok')
    if (gen.tag !== 'ok') throw new Error('unreachable')
    expect(gen.val.value).toBe(0n)
  })
})
