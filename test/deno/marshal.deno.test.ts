/**
 * Deno port of the vitest marshal suite (arena unwrap + best-effort wrap).
 *
 * marshal.ts has no runtime deps beyond a type import — a green Deno
 * pass confirms nothing sneaks in a Node-only global (e.g. `Buffer`)
 * through its import chain.
 */
import { assertEquals } from 'https://deno.land/std@0.224.0/assert/mod.ts'
import { unwrapArgs, wrapResults } from '../../src/marshal.ts'
import type { ComponentVal } from '../../src/host-js.ts'

Deno.test('unwrap: s32 / s64 / f64 / string / bool round-trip through their .val', () => {
  const args: ComponentVal[] = [
    { tag: 'cv-s32', val: 42 },
    { tag: 'cv-s64', val: 1_000_000_000n },
    { tag: 'cv-f64', val: 3.14 },
    { tag: 'cv-string', val: 'hello' },
    { tag: 'cv-bool', val: true },
  ]
  assertEquals(unwrapArgs(args, 5), [42, 1_000_000_000n, 3.14, 'hello', true])
})

Deno.test('unwrap: cv-list-u8 preserves the Uint8Array', () => {
  const bytes = new Uint8Array([1, 2, 3])
  const args: ComponentVal[] = [{ tag: 'cv-list-u8', val: bytes }]
  assertEquals(unwrapArgs(args, 1), [bytes])
})

Deno.test('unwrap: cv-kv-strings unflattens into [k, v] pairs', () => {
  const args: ComponentVal[] = [
    { tag: 'cv-kv-strings', val: ['k1', 'v1', 'k2', 'v2'] },
  ]
  assertEquals(unwrapArgs(args, 1), [
    [
      ['k1', 'v1'],
      ['k2', 'v2'],
    ],
  ])
})

Deno.test('unwrap: record { name: "foo", value: 42 } via arena', () => {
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
  assertEquals(unwrapArgs(arena, 1), [{ name: 'foo', value: 42 }])
})

Deno.test('unwrap: list<s32> via arena (heterogeneous cv-list, not typed fast path)', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-list', val: [1, 2, 3] },
    { tag: 'cv-s32', val: 10 },
    { tag: 'cv-s32', val: 20 },
    { tag: 'cv-s32', val: 30 },
  ]
  assertEquals(unwrapArgs(arena, 1), [[10, 20, 30]])
})

Deno.test('unwrap: option<s32> some', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-option', val: 1 },
    { tag: 'cv-s32', val: 7 },
  ]
  assertEquals(unwrapArgs(arena, 1), [7])
})

Deno.test('unwrap: option<s32> none', () => {
  const arena: ComponentVal[] = [{ tag: 'cv-option', val: undefined }]
  assertEquals(unwrapArgs(arena, 1), [undefined])
})

Deno.test('unwrap: variant with payload', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-variant', val: { case: 'success', payload: 1 } },
    { tag: 'cv-s32', val: 99 },
  ]
  assertEquals(unwrapArgs(arena, 1), [{ tag: 'success', val: 99 }])
})

Deno.test('unwrap: variant without payload', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-variant', val: { case: 'nothing', payload: undefined } },
  ]
  assertEquals(unwrapArgs(arena, 1), [{ tag: 'nothing' }])
})

Deno.test('unwrap: result<s32, string> ok', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-result-ok', val: 1 },
    { tag: 'cv-s32', val: 42 },
  ]
  assertEquals(unwrapArgs(arena, 1), [{ tag: 'ok', val: 42 }])
})

Deno.test('unwrap: result<_, string> err', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-result-err', val: 1 },
    { tag: 'cv-string', val: 'boom' },
  ]
  assertEquals(unwrapArgs(arena, 1), [{ tag: 'err', val: 'boom' }])
})

Deno.test('unwrap: enum + flags pass-through', () => {
  const args: ComponentVal[] = [
    { tag: 'cv-enum', val: 'red' },
    { tag: 'cv-flags', val: ['read', 'write'] },
  ]
  assertEquals(unwrapArgs(args, 2), ['red', ['read', 'write']])
})

Deno.test('unwrap: nested record<list<record>>', () => {
  const arena: ComponentVal[] = [
    { tag: 'cv-record', val: [{ name: 'xs', value: 1 }] },
    { tag: 'cv-list', val: [2, 3] },
    { tag: 'cv-record', val: [{ name: 'a', value: 4 }] },
    { tag: 'cv-record', val: [{ name: 'a', value: 5 }] },
    { tag: 'cv-s32', val: 1 },
    { tag: 'cv-s32', val: 2 },
  ]
  assertEquals(unwrapArgs(arena, 1), [{ xs: [{ a: 1 }, { a: 2 }] }])
})

Deno.test('wrap: small int -> cv-s32', () => {
  assertEquals(wrapResults([42]), [{ tag: 'cv-s32', val: 42 }])
})

Deno.test('wrap: bigint -> cv-s64', () => {
  assertEquals(wrapResults([1n]), [{ tag: 'cv-s64', val: 1n }])
})

Deno.test('wrap: float -> cv-f64', () => {
  assertEquals(wrapResults([3.14]), [{ tag: 'cv-f64', val: 3.14 }])
})

Deno.test('wrap: string -> cv-string', () => {
  assertEquals(wrapResults(['hi']), [{ tag: 'cv-string', val: 'hi' }])
})

Deno.test('wrap: boolean -> cv-bool', () => {
  assertEquals(wrapResults([true]), [{ tag: 'cv-bool', val: true }])
})

Deno.test('wrap: Uint8Array -> cv-list-u8', () => {
  const bytes = new Uint8Array([1, 2, 3])
  assertEquals(wrapResults([bytes]), [{ tag: 'cv-list-u8', val: bytes }])
})

Deno.test('wrap: undefined -> cv-option none', () => {
  assertEquals(wrapResults([undefined]), [{ tag: 'cv-option', val: undefined }])
})

Deno.test('wrap: record from a plain object', () => {
  assertEquals(wrapResults([{ name: 'foo', value: 42 }]), [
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

Deno.test('wrap: string[] -> cv-list-string fast path', () => {
  assertEquals(wrapResults([['a', 'b']]), [{ tag: 'cv-list-string', val: ['a', 'b'] }])
})

Deno.test('wrap: mixed array -> cv-list with arena refs', () => {
  assertEquals(wrapResults([[1, 'two']]), [
    { tag: 'cv-list', val: [1, 2] },
    { tag: 'cv-s32', val: 1 },
    { tag: 'cv-string', val: 'two' },
  ])
})

Deno.test('wrap: { tag: "ok", val: 42 } -> cv-result-ok', () => {
  assertEquals(wrapResults([{ tag: 'ok', val: 42 }]), [
    { tag: 'cv-result-ok', val: 1 },
    { tag: 'cv-s32', val: 42 },
  ])
})

Deno.test('wrap: { tag: "err", val: "boom" } -> cv-result-err', () => {
  assertEquals(wrapResults([{ tag: 'err', val: 'boom' }]), [
    { tag: 'cv-result-err', val: 1 },
    { tag: 'cv-string', val: 'boom' },
  ])
})

Deno.test('wrap: { tag: "custom", val: 5 } -> cv-variant', () => {
  assertEquals(wrapResults([{ tag: 'custom', val: 5 }]), [
    { tag: 'cv-variant', val: { case: 'custom', payload: 1 } },
    { tag: 'cv-s32', val: 5 },
  ])
})

Deno.test('round-trip: primitives round-trip cleanly', () => {
  for (const v of [42, 3.14, 'hi', true, 1n] as const) {
    const wrapped = wrapResults([v])
    const [unwrapped] = unwrapArgs(wrapped, 1)
    assertEquals(unwrapped, v)
  }
})

Deno.test('round-trip: record', () => {
  const original = { a: 1, b: 'two', c: [1, 2, 3] }
  const wrapped = wrapResults([original])
  const [unwrapped] = unwrapArgs(wrapped, 1)
  assertEquals(unwrapped, original)
})

Deno.test('round-trip: nested record', () => {
  const original = { xs: [{ a: 1 }, { a: 2 }] }
  const wrapped = wrapResults([original])
  const [unwrapped] = unwrapArgs(wrapped, 1)
  assertEquals(unwrapped, original)
})
