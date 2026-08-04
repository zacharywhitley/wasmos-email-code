# Typed-Client Emitter Design (D-003)

**Status:** proposed, 2026-08-03
**Depends on:** [D-003](./decisions.md#d-003), [D-002](./decisions.md#d-002)
**Implements:** the "generator extends `wit-js-bindgen`" bullet in D-003
**Prototype:** shipped as `Role::TypedClient` in `wit-js-bindgen` + `browser-ui.client.mjs` / `.d.ts` in `packages/protocol/src/generated/`

This document specifies the extension to `wit-js-bindgen` that emits
the D-003 typed-client surface — `Counter.attach()` style — on top of
the wasm-cm value-frame codec that `@wasmos/sdk` already uses in
`packages/sdk/src/{codec,schema,connection}.ts`.

## Why a new emitter role, not a rewrite of the existing one

`wit-js-bindgen` already emits two roles:

- `Role::Consumer` — JS calls a wasm module that *exports* the WIT.
  Emits `instantiate(module)` + resource classes bound to the wasm
  module's exports via the canonical Component Model ABI. Lift/lower
  helpers, handle tables, memory management, all in-generated-file.
- `Role::Implementer` — JS satisfies a WIT that a wasm module
  *imports*. Same ABI, opposite direction.

Neither speaks to the wasmos deployment. In wasmos, JS **does not
directly instantiate a component** — the wasm-cm runtime-guest does,
inside a separate wasm module. The JS side reaches components by
handing typed value frames (per `packages/sdk/src/codec.ts`) to
`LiveInstance.callMethod` / `callTopLevel`, and pulling frames back
out. No lift/lower, no memory management, no realloc, no import bag.
Everything's a `ComponentValue` walk.

The two ABIs are mutually exclusive at the emission layer — the
canonical-ABI emitter's whole point is to move bytes across a shared
`WebAssembly.Memory`, and the wasm-cm codec's whole point is to avoid
that entirely by making the runtime-guest own the memory. Threading
both through one emitter would mean two disjoint code paths in every
helper. Cheaper to add a third `Role::TypedClient` that shares only
the type walker (`Ctx`) with the existing roles and produces its own
output file.

## Public surface (what the emitter produces)

One `.client.mjs` + one `.client.d.ts` per WIT world. The `.mjs`
imports its codec + primitives from `@wasmos/sdk`:

```javascript
import { encodeFrame, decodeFrame } from "@wasmos/sdk";
// LiveInstance is a type — passed in by the caller.
```

For each named type in the world's type closure — record, variant,
enum, option-alias, result-alias, list-alias — the emitter writes:

- `function encode_<slug>(x: <TsType>): ComponentValue`
- `function decode_<slug>(v: ComponentValue): <TsType>`

Anonymous inner types (`option<node-id>` inside a record field) are
composed inline in the enclosing encoder/decoder using primitive
helpers — the same shape `schema.ts` uses today.

For each **resource type** with a WIT constructor (`resource foo {
constructor(...); ... }`), the emitter writes:

```javascript
export class Foo {
  #live; #handle;
  constructor(live, handle) { this.#live = live; this.#handle = handle; }

  static async attach(live, /* constructor args */) {
    // encodeFrame([...ctor args]) → callTopLevel or callMethod →
    // decode into an own<Foo> handle → wrap.
  }

  // one method per WIT method:
  async someMethod(/* args */) {
    const frame = encodeFrame([borrow(this.#handle), /* encoded args */]);
    const raw = await this.#live.callMethod("foo", "some-method", frame);
    const [v] = decodeFrame(raw);
    return decode_<returnType>(v);
  }

  // for stream-returning methods:
  subscribeWhatever() {
    return this.#streamMethod("subscribe-whatever", decode_<elementType>);
  }

  [Symbol.dispose]() { /* fire-and-forget drop */ }
}
```

For each **resource without a WIT constructor** (like `view-session`
and terminal `session`, which are minted by a free function that
returns `own<T>`), no `.attach()` is emitted. The user obtains an
instance via the free function that produces one:

```javascript
export async function mount(live, request) {
  const frame = encodeFrame([encodeMountRequest(request)]);
  const raw = await live.callTopLevel("mount", frame);
  const [v] = decodeFrame(raw);
  // Decode result<own<view-session>, view-error>:
  // - ok → wrap the handle in `new ViewSession(live, handle)`
  // - err → return { tag: "err", val: decodeViewError(...) }
  ...
}
```

For each **top-level WIT function**, a free async function with the
same encode-args / decode-result treatment.

**Stream methods** (`func() -> stream<T>`) return `AsyncIterable<T>`.
Implementation mirrors `connection.ts:subscribePatches` — one initial
`callMethod` to obtain the stream handle, then `LiveInstance.streamRead`
+ `streamIsClosed` in a poll loop that yields decoded frames. The
polling shape (initial 4ms, doubling to 128ms ceiling, resetting on
data) is copied verbatim from the hand-written implementation.

**Async methods** (`async func(...) -> T`) look identical to sync
methods on the JS side — `callMethod` is always `await`ed anyway.
The `async` keyword in WIT only changes the wasm-side ABI (the
runtime-guest handles it invisibly), not the JS surface.

## Codec mapping — WIT to `ComponentValue`

The wasm-cm codec is fully documented in `packages/sdk/src/codec.ts`.
For each WIT type kind the emitter produces the following encoder /
decoder pair; anonymous inner types compose inline.

| WIT                    | encode                                                                                   | decode                                                                                    |
|------------------------|------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------|
| `bool`                 | `{ tag: "bool", val: x }`                                                                | `if (v.tag !== "bool") throw; return v.val`                                               |
| `u8..u32` / `s8..s32`  | `{ tag: "u32", val: x }` (per width)                                                     | width-checked                                                                             |
| `u64` / `s64`          | `{ tag: "u64", val: BigInt(x) }`                                                         | width-checked (BigInt out)                                                                |
| `f32` / `f64`          | `{ tag: "f32"/"f64", val: x }`                                                           | width-checked                                                                             |
| `string`               | `{ tag: "string", val: x }`                                                              | width-checked                                                                             |
| `list<T>`              | `{ tag: "list", items: xs.map(encode_T) }`                                               | list of decode_T                                                                          |
| `option<T>`            | `{ tag: "option", value: x == null ? null : encode_T(x) }`                               | `v.value == null ? undefined : decode_T(v.value)`                                         |
| `result<T, E>`         | `{ tag: "result", ok: r.tag === "ok", payload: ... }`                                    | `{ tag: v.ok ? "ok" : "err", val: v.payload && ... }`                                     |
| `record { a: T, ... }` | `{ tag: "record", fields: [{ name: "a", value: encode_T(x.a) }, ...] }`                  | look up each field by name, decode                                                        |
| `variant`              | index arm; `{ tag: "variant", caseIndex, caseName, payload: encode of arm's ty or null }` | `caseName ← case-table[caseIndex]`; switch on it; decode payload if the case has a `ty`   |
| `enum`                 | `{ tag: "enum", caseIndex, caseName }`                                                   | `caseName ← case-table[caseIndex]`                                                        |
| `own<T>`               | `{ tag: "own", handle: x }`                                                              | wrap `v.handle` in the resource's JS class                                                |
| `borrow<T>`            | `{ tag: "borrow", handle: x.#handle }`                                                   | unused on decode (borrow<T> only appears in arguments)                                    |
| `stream<T>`            | (unused on encode)                                                                       | `v.handle`; JS constructs an `AsyncIterable<T>` around it (see `subscribePatches`)        |
| `future<T>`            | (not in scope for browser-ui / terminal — TODO)                                          | (TODO)                                                                                    |
| `flags`                | (not in scope for browser-ui / terminal — TODO)                                          | (TODO)                                                                                    |
| `tuple<A, B, ...>`     | (not in scope — TODO)                                                                    | (TODO)                                                                                    |
| `char`                 | (not in scope — TODO)                                                                    | (TODO)                                                                                    |

Field names in records are lowered from WIT kebab-case to JS
camelCase on the outer TypeScript type (matching `browser-ui.d.mts`
today: `application-instance` → `applicationInstance`). The
`ComponentValue` wire uses the original WIT kebab-case names in
`record.fields[i].name` because that's what the runtime-guest writes.

Variant case names on the wire are WIT kebab-case (`"null-value"`,
`"patch-gap"`); on the TypeScript surface the discriminator tag is
verbatim WIT — `{ tag: "null-value" }`. That matches
`schema.ts`'s decoded shape today.

## What the emitter does *not* do

- No CM-canonical-ABI shim, no `WebAssembly.instantiate`, no memory
  management. All that is `@wasmos/sdk`'s job via `LiveInstance`.
- No JSPI awareness. The runtime-guest owns the JSPI boundary; from
  the emitter's perspective every `callMethod` is a JS Promise.
- No `[Symbol.dispose]` semantics beyond fire-and-forget drop —
  matches `connection.ts` today. Deterministic cleanup uses explicit
  `detach()` (if the WIT declares one).
- No convenience `wasmos` root object. That's a separate concern —
  the discovery layer, per D-003. Lives in `@wasmos/sdk`, wraps
  generated clients by import; not the emitter's job.

## Scope in this prototype

Cover exactly what `wit/browser-ui.wit` + `crates/wasmos-terminal-component/wit/deps/wasmos-terminal/terminal.wit`
need. That is:

- Records (all field types listed above except `char`, `flags`,
  `tuple`, `future`).
- Variants with payload-carrying and payload-less arms.
- Options over strings, u64, node-id aliases, records.
- Results over `own<T>` on ok, variant on err.
- Lists of records, lists of scalars, lists of variants.
- Resources without WIT constructors (both worlds).
- Stream methods (both worlds have one).
- Async methods (both worlds have one).
- Free functions returning `result<own<T>, E>` or `own<T>`.

Anything else — `char`, `flags`, `tuple`, `future`, resources with
`[static]` methods, resources with `[constructor]`, cross-interface
type references — becomes an emitter TODO (compile-time
`unimplemented!` in the Rust; emitter fails loud rather than emitting
subtly-wrong code).

## Non-goals for this prototype

- Swap `ViewConnection` for the generated `ViewSession` client. Left
  as a follow-up per the task scope; the hand-written one keeps
  authority. The generated file is proof-of-shape only.
- The "convenience root" (`wasmos.components.counter.attach()`).
  Layered above the typed clients; not emitter concern.
- Cross-package imports (`use wasi:io/streams.{output-stream}`).
  In-scope for the type walker (already handled by `Ctx`) but not
  for the encoders — no external package types cross the boundary
  in these two WITs.
- `@wasmos/generated` npm package layout. Prototype ships the
  generated file inside `packages/protocol/src/generated/`; final
  layout per D-003 breaks it out.

## Where the code lives

Rust:
- `wit-js-bindgen/src/emit/typed_client.rs` — the new emitter.
- `wit-js-bindgen/src/emit/mod.rs` — `Role::TypedClient` variant on
  the existing enum.
- `wit-js-bindgen/src/lib.rs` + `main.rs` — plumb the new role
  through to the CLI.

Emitted:
- `packages/protocol/src/generated/<world>.client.mjs`
- `packages/protocol/src/generated/<world>.client.d.ts` (renamed to
  `.d.mts` by the elena-wasm `gen-protocol` recipe to keep TS
  `bundler` resolution happy).

## Rollout plan

1. This design doc lands (proof of thought before code).
2. Prototype emitter lands as `Role::TypedClient` in wit-js-bindgen.
3. `just gen-protocol` extended to emit the client role alongside
   consumer + implementer. Existing files unchanged.
4. Follow-up (separate change): swap `ViewConnection` for the
   generated `ViewSession` inside `@wasmos/sdk`. Verify counter demo
   + terminal demo pass. If any subtle mismatch surfaces (variant
   discriminator wire vs. surface, stream polling shape), fix in the
   emitter, regenerate, verify.
5. Follow-up: the `wasmos.components.counter.attach()` root, in
   `@wasmos/sdk`.
