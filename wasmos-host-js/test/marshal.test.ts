/**
 * component-val arena marshaling round-trip tests.
 *
 * unwrap is the one that needs to be strictly correct — jco's
 * transpiled nested-guest wrappers depend on its output shape.
 * wrap is best-effort inference (see marshal.ts header) so tests
 * lock down the cases we DO commit to.
 */
import { describe, expect, test } from 'vitest'
import { unwrapArgs, wrapResults } from '../src/marshal.js'
import type { ComponentVal } from '../src/host-js.js'

describe('unwrapArgs — primitives', () => {
  test('s32 / s64 / f64 / string / bool round-trip through their .val', () => {
    const args: ComponentVal[] = [
      { tag: 'cv-s32', val: 42 },
      { tag: 'cv-s64', val: 1_000_000_000n },
      { tag: 'cv-f64', val: 3.14 },
      { tag: 'cv-string', val: 'hello' },
      { tag: 'cv-bool', val: true },
    ]
    expect(unwrapArgs(args, 5)).toEqual([42, 1_000_000_000n, 3.14, 'hello', true])
  })

  test('cv-list-u8 preserves the Uint8Array', () => {
    const bytes = new Uint8Array([1, 2, 3])
    const args: ComponentVal[] = [{ tag: 'cv-list-u8', val: bytes }]
    expect(unwrapArgs(args, 1)).toEqual([bytes])
  })

  test('cv-kv-strings unflattens into [k, v] pairs', () => {
    const args: ComponentVal[] = [
      { tag: 'cv-kv-strings', val: ['k1', 'v1', 'k2', 'v2'] },
    ]
    expect(unwrapArgs(args, 1)).toEqual([
      [
        ['k1', 'v1'],
        ['k2', 'v2'],
      ],
    ])
  })
})

describe('unwrapArgs — containers via arena', () => {
  test('record { name: "foo", value: 42 }', () => {
    // arena: [root, "foo", 42]
    const arena: ComponentVal[] = [
      {
        tag: 'cv-record',
        val: [
          { name: 'name', value: 1 },
          { name: 'value', value: 2 },
        ],
      },
      { tag: 'cv-string', val: 'foo' },
      { tag: 'cv-s32', val: 42 },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([{ name: 'foo', value: 42 }])
  })

  test('list<s32> via arena — heterogeneous cv-list, not the typed fast path', () => {
    const arena: ComponentVal[] = [
      { tag: 'cv-list', val: [1, 2, 3] },
      { tag: 'cv-s32', val: 10 },
      { tag: 'cv-s32', val: 20 },
      { tag: 'cv-s32', val: 30 },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([[10, 20, 30]])
  })

  test('option<s32> — some', () => {
    const arena: ComponentVal[] = [
      { tag: 'cv-option', val: 1 },
      { tag: 'cv-s32', val: 7 },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([7])
  })

  test('option<s32> — none', () => {
    const arena: ComponentVal[] = [{ tag: 'cv-option', val: undefined }]
    expect(unwrapArgs(arena, 1)).toEqual([undefined])
  })

  test('variant with payload', () => {
    const arena: ComponentVal[] = [
      { tag: 'cv-variant', val: { case: 'success', payload: 1 } },
      { tag: 'cv-s32', val: 99 },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([{ tag: 'success', val: 99 }])
  })

  test('variant without payload', () => {
    const arena: ComponentVal[] = [
      { tag: 'cv-variant', val: { case: 'nothing', payload: undefined } },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([{ tag: 'nothing' }])
  })

  test('result<s32, string> — ok', () => {
    const arena: ComponentVal[] = [
      { tag: 'cv-result-ok', val: 1 },
      { tag: 'cv-s32', val: 42 },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([{ tag: 'ok', val: 42 }])
  })

  test('result<_, string> — err', () => {
    const arena: ComponentVal[] = [
      { tag: 'cv-result-err', val: 1 },
      { tag: 'cv-string', val: 'boom' },
    ]
    expect(unwrapArgs(arena, 1)).toEqual([{ tag: 'err', val: 'boom' }])
  })

  test('enum + flags', () => {
    const args: ComponentVal[] = [
      { tag: 'cv-enum', val: 'red' },
      { tag: 'cv-flags', val: ['read', 'write'] },
    ]
    expect(unwrapArgs(args, 2)).toEqual(['red', ['read', 'write']])
  })

  test('nested record<list<record>>', () => {
    // { xs: [{a: 1}, {a: 2}] }
    const arena: ComponentVal[] = [
      { tag: 'cv-record', val: [{ name: 'xs', value: 1 }] }, // 0
      { tag: 'cv-list', val: [2, 3] }, //                              1
      { tag: 'cv-record', val: [{ name: 'a', value: 4 }] }, //         2
      { tag: 'cv-record', val: [{ name: 'a', value: 5 }] }, //         3
      { tag: 'cv-s32', val: 1 }, //                                    4
      { tag: 'cv-s32', val: 2 }, //                                    5
    ]
    expect(unwrapArgs(arena, 1)).toEqual([{ xs: [{ a: 1 }, { a: 2 }] }])
  })
})

describe('wrapResults — primitives', () => {
  test('small int → cv-s32', () => {
    expect(wrapResults([42])).toEqual([{ tag: 'cv-s32', val: 42 }])
  })
  test('bigint → cv-s64', () => {
    expect(wrapResults([1n])).toEqual([{ tag: 'cv-s64', val: 1n }])
  })
  test('float → cv-f64', () => {
    expect(wrapResults([3.14])).toEqual([{ tag: 'cv-f64', val: 3.14 }])
  })
  test('string → cv-string', () => {
    expect(wrapResults(['hi'])).toEqual([{ tag: 'cv-string', val: 'hi' }])
  })
  test('boolean → cv-bool', () => {
    expect(wrapResults([true])).toEqual([{ tag: 'cv-bool', val: true }])
  })
  test('Uint8Array → cv-list-u8', () => {
    const bytes = new Uint8Array([1, 2, 3])
    expect(wrapResults([bytes])).toEqual([{ tag: 'cv-list-u8', val: bytes }])
  })
  test('undefined → cv-option none', () => {
    expect(wrapResults([undefined])).toEqual([{ tag: 'cv-option', val: undefined }])
  })
})

describe('wrapResults — containers', () => {
  test('record from a plain object', () => {
    const out = wrapResults([{ name: 'foo', value: 42 }])
    // Root at index 0; fields at 1 and 2.
    expect(out).toEqual([
      {
        tag: 'cv-record',
        val: [
          { name: 'name', value: 1 },
          { name: 'value', value: 2 },
        ],
      },
      { tag: 'cv-string', val: 'foo' },
      { tag: 'cv-s32', val: 42 },
    ])
  })

  test('string[] → cv-list-string fast path', () => {
    expect(wrapResults([['a', 'b']])).toEqual([{ tag: 'cv-list-string', val: ['a', 'b'] }])
  })

  test('mixed array → cv-list with arena refs', () => {
    const out = wrapResults([[1, 'two']])
    expect(out).toEqual([
      { tag: 'cv-list', val: [1, 2] },
      { tag: 'cv-s32', val: 1 },
      { tag: 'cv-string', val: 'two' },
    ])
  })

  test('{ tag: "ok", val: 42 } → cv-result-ok', () => {
    const out = wrapResults([{ tag: 'ok', val: 42 }])
    expect(out).toEqual([
      { tag: 'cv-result-ok', val: 1 },
      { tag: 'cv-s32', val: 42 },
    ])
  })

  test('{ tag: "err", val: "boom" } → cv-result-err', () => {
    const out = wrapResults([{ tag: 'err', val: 'boom' }])
    expect(out).toEqual([
      { tag: 'cv-result-err', val: 1 },
      { tag: 'cv-string', val: 'boom' },
    ])
  })

  test('{ tag: "custom", val: 5 } → cv-variant', () => {
    const out = wrapResults([{ tag: 'custom', val: 5 }])
    expect(out).toEqual([
      { tag: 'cv-variant', val: { case: 'custom', payload: 1 } },
      { tag: 'cv-s32', val: 5 },
    ])
  })
})

describe('round-trip', () => {
  test('primitives round-trip cleanly', () => {
    for (const v of [42, 3.14, 'hi', true, 1n]) {
      const wrapped = wrapResults([v])
      const [unwrapped] = unwrapArgs(wrapped, 1)
      expect(unwrapped).toEqual(v)
    }
  })

  test('record round-trip', () => {
    const original = { a: 1, b: 'two', c: [1, 2, 3] }
    const wrapped = wrapResults([original])
    const [unwrapped] = unwrapArgs(wrapped, 1)
    expect(unwrapped).toEqual(original)
  })

  test('nested record round-trip', () => {
    const original = { xs: [{ a: 1 }, { a: 2 }] }
    const wrapped = wrapResults([original])
    const [unwrapped] = unwrapArgs(wrapped, 1)
    expect(unwrapped).toEqual(original)
  })
})
