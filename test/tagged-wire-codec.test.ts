/**
 * Round-trip tests for the tagged-wire value-frame codec — one
 * encode/decode per tag we care about, verifying the codec produces
 * the byte layout wasm-cm's Rust codec.rs consumes.
 */
import { describe, expect, test } from 'vitest'
import {
  decodeFrame,
  encodeFrame,
  emptyFrame,
  TAG_OWN,
  TAG_RESULT,
  type Value,
} from '../src/tagged-wire-codec.js'

function roundTrip(values: Value[]): Value[] {
  return decodeFrame(encodeFrame(values))
}

describe('tagged-wire-codec', () => {
  test('empty frame decodes to empty array', () => {
    const f = emptyFrame()
    expect(f.byteLength).toBe(8)
    expect(decodeFrame(f)).toEqual([])
  })

  test('u32 round-trips', () => {
    const out = roundTrip([{ kind: 'u32', val: 42 }])
    expect(out).toEqual([{ kind: 'u32', val: 42 }])
  })

  test('u16 round-trips (response-head status field)', () => {
    const out = roundTrip([{ kind: 'u16', val: 204 }])
    expect(out).toEqual([{ kind: 'u16', val: 204 }])
  })

  test('u64 round-trips', () => {
    const big = 9007199254740993n
    const out = roundTrip([{ kind: 'u64', val: big }])
    expect(out).toEqual([{ kind: 'u64', val: big }])
  })

  test('string round-trips (unicode)', () => {
    const s = 'hello world — 🐢'
    const out = roundTrip([{ kind: 'string', val: s }])
    expect(out).toEqual([{ kind: 'string', val: s }])
  })

  test('option::none round-trips', () => {
    const out = roundTrip([{ kind: 'option' }])
    expect(out).toEqual([{ kind: 'option' }])
  })

  test('option::some(u32) round-trips', () => {
    const out = roundTrip([{ kind: 'option', payload: { kind: 'u32', val: 7 } }])
    expect(out).toEqual([{ kind: 'option', payload: { kind: 'u32', val: 7 } }])
  })

  test('list<string> round-trips', () => {
    const out = roundTrip([
      { kind: 'list', items: [{ kind: 'string', val: 'a' }, { kind: 'string', val: 'b' }] },
    ])
    expect(out).toEqual([
      { kind: 'list', items: [{ kind: 'string', val: 'a' }, { kind: 'string', val: 'b' }] },
    ])
  })

  test('record with string + u32 fields round-trips', () => {
    const rec: Value = {
      kind: 'record',
      fields: {
        name: { kind: 'string', val: 'server' },
        count: { kind: 'u32', val: 3 },
      },
    }
    const out = roundTrip([rec])
    expect(out).toEqual([rec])
  })

  test('variant with payload round-trips', () => {
    const v: Value = {
      kind: 'variant',
      caseIndex: 9,
      caseName: 'other',
      payload: { kind: 'string', val: 'PROPFIND' },
    }
    const out = roundTrip([v])
    expect(out).toEqual([v])
  })

  test('variant without payload round-trips', () => {
    const v: Value = { kind: 'variant', caseIndex: 0, caseName: 'get' }
    const out = roundTrip([v])
    expect(out).toEqual([v])
  })

  test('result::ok(own) round-trips', () => {
    const r: Value = { kind: 'result', ok: true, payload: { kind: 'own', handle: 42 } }
    const out = roundTrip([r])
    expect(out).toEqual([r])
  })

  test('result::err(u32) round-trips', () => {
    const r: Value = { kind: 'result', ok: false, payload: { kind: 'u32', val: 500 } }
    const out = roundTrip([r])
    expect(out).toEqual([r])
  })

  test('own handle round-trips', () => {
    const out = roundTrip([{ kind: 'own', handle: 12345 }])
    expect(out).toEqual([{ kind: 'own', handle: 12345 }])
  })

  test('multiple values in one frame round-trip', () => {
    const values: Value[] = [
      { kind: 'string', val: 'hi' },
      { kind: 'u32', val: 42 },
      { kind: 'option', payload: { kind: 'bool', val: true } },
    ]
    const out = roundTrip(values)
    expect(out).toEqual(values)
  })

  test('encoded frame carries correct total_bytes header', () => {
    const f = encodeFrame([{ kind: 'u32', val: 7 }])
    // 8 header + 4 tag + 4 payload = 16
    const dv = new DataView(f.buffer, f.byteOffset, f.byteLength)
    expect(dv.getUint32(0, true)).toBe(16)
    expect(f.byteLength).toBe(16)
  })

  test('TAG constants match the Rust codec values', () => {
    // Sanity — mirrors wasm-cm/crates/wasmcm-value-codec/src/codec.rs.
    expect(TAG_OWN).toBe(21)
    expect(TAG_RESULT).toBe(18)
  })
})
