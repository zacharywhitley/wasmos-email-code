/**
 * Full state-machine coverage for the `FenceGuard` TS port. Same
 * truth table as the Rust reference in
 * `wasm-continuity/crates/wasm-continuity-fencing/src/lib.rs`, so
 * cross-impl drift surfaces immediately.
 */
import { describe, expect, test } from 'vitest'
import { FenceError, FenceGuard, type FenceState } from '../src/continuity-fence.js'
import type { Generation, WorkloadId } from '../src/continuity-types.js'

function guardAt(g: bigint): FenceGuard {
  const workloadId: WorkloadId = { high: 0n, low: 1n }
  const generation: Generation = { value: g }
  return new FenceGuard(workloadId, generation)
}

function assertActive(state: FenceState, expected: bigint): void {
  expect(state.tag).toBe('active')
  if (state.tag !== 'active') throw new Error('unreachable')
  expect(state.generation.value).toBe(expected)
}

function assertQuiescing(state: FenceState, expected: bigint): void {
  expect(state.tag).toBe('quiescing')
  if (state.tag !== 'quiescing') throw new Error('unreachable')
  expect(state.sinceGeneration.value).toBe(expected)
}

function assertFenced(state: FenceState, expected: bigint): void {
  expect(state.tag).toBe('fenced')
  if (state.tag !== 'fenced') throw new Error('unreachable')
  expect(state.atGeneration.value).toBe(expected)
}

describe('FenceGuard — truth table Ok cells', () => {
  test('active → quiescing at the same generation', () => {
    const guard = guardAt(3n)
    guard.quiesce()
    assertQuiescing(guard.currentState(), 3n)
  })

  test('quiescing → active (resume) at the same generation', () => {
    const guard = guardAt(3n)
    guard.quiesce()
    guard.resume()
    assertActive(guard.currentState(), 3n)
  })

  test('quiescing → fenced (commit) at the same generation', () => {
    const guard = guardAt(7n)
    guard.quiesce()
    guard.commitFence()
    assertFenced(guard.currentState(), 7n)
  })

  test('verify-active returns the current generation while active', () => {
    const guard = guardAt(11n)
    expect(guard.verifyActive().value).toBe(11n)
  })

  test('verify-active throws Quiescing error while quiescing', () => {
    const guard = guardAt(4n)
    guard.quiesce()
    let caught: FenceError | undefined
    try {
      guard.verifyActive()
    } catch (e) {
      caught = e as FenceError
    }
    expect(caught).toBeInstanceOf(FenceError)
    if (!caught) throw new Error('unreachable')
    expect(caught.info.kind).toBe('quiescing')
    if (caught.info.kind !== 'quiescing') throw new Error('unreachable')
    expect(caught.info.sinceGeneration.value).toBe(4n)
  })

  test('verify-active throws Fenced error while fenced', () => {
    const guard = guardAt(2n)
    guard.quiesce()
    guard.commitFence()
    let caught: FenceError | undefined
    try {
      guard.verifyActive()
    } catch (e) {
      caught = e as FenceError
    }
    expect(caught).toBeInstanceOf(FenceError)
    if (!caught) throw new Error('unreachable')
    expect(caught.info.kind).toBe('fenced')
    if (caught.info.kind !== 'fenced') throw new Error('unreachable')
    expect(caught.info.atGeneration.value).toBe(2n)
  })
})

describe('FenceGuard — truth table InvalidTransition cells', () => {
  test('active + resume is InvalidTransition', () => {
    const guard = guardAt(1n)
    expect(() => guard.resume()).toThrow(FenceError)
  })

  test('active + commit-fence is InvalidTransition', () => {
    const guard = guardAt(1n)
    expect(() => guard.commitFence()).toThrow(FenceError)
  })

  test('quiescing + quiesce is InvalidTransition', () => {
    const guard = guardAt(1n)
    guard.quiesce()
    expect(() => guard.quiesce()).toThrow(FenceError)
  })

  test('fenced + quiesce is InvalidTransition', () => {
    const guard = guardAt(9n)
    guard.quiesce()
    guard.commitFence()
    expect(() => guard.quiesce()).toThrow(FenceError)
  })

  test('fenced + resume is InvalidTransition', () => {
    const guard = guardAt(9n)
    guard.quiesce()
    guard.commitFence()
    expect(() => guard.resume()).toThrow(FenceError)
  })

  test('fenced + commit-fence is InvalidTransition', () => {
    const guard = guardAt(9n)
    guard.quiesce()
    guard.commitFence()
    expect(() => guard.commitFence()).toThrow(FenceError)
  })

  test('invalid transition error carries the source state and target name', () => {
    const guard = guardAt(1n)
    let caught: FenceError | undefined
    try {
      guard.resume()
    } catch (e) {
      caught = e as FenceError
    }
    expect(caught).toBeInstanceOf(FenceError)
    if (!caught) throw new Error('unreachable')
    expect(caught.info.kind).toBe('invalid-transition')
    if (caught.info.kind !== 'invalid-transition') throw new Error('unreachable')
    expect(caught.info.from.tag).toBe('active')
    expect(caught.info.to).toBe('resume')
  })
})

describe('FenceGuard — terminality / stable state', () => {
  test('fenced is terminal — no operation leaves it', () => {
    const guard = guardAt(5n)
    guard.quiesce()
    guard.commitFence()
    assertFenced(guard.currentState(), 5n)
    expect(() => guard.quiesce()).toThrow(FenceError)
    assertFenced(guard.currentState(), 5n)
    expect(() => guard.resume()).toThrow(FenceError)
    assertFenced(guard.currentState(), 5n)
    expect(() => guard.commitFence()).toThrow(FenceError)
    assertFenced(guard.currentState(), 5n)
  })

  test('workload-id is stable across every transition', () => {
    const id: WorkloadId = { high: 0x1122334455667788n, low: 0x99aabbccddeeff00n }
    const guard = new FenceGuard(id, { value: 1n })
    expect(guard.workloadId()).toEqual(id)
    guard.quiesce()
    expect(guard.workloadId()).toEqual(id)
    guard.commitFence()
    expect(guard.workloadId()).toEqual(id)
  })

  test('BigInt u64 generations survive round-trips at Number.MAX_SAFE_INTEGER + 1', () => {
    const big = BigInt(Number.MAX_SAFE_INTEGER) + 1n
    const guard = guardAt(big)
    expect(guard.verifyActive().value).toBe(big)
    guard.quiesce()
    assertQuiescing(guard.currentState(), big)
    guard.commitFence()
    assertFenced(guard.currentState(), big)
  })
})
