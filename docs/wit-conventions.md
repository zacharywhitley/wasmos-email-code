# WIT conventions across tegmentum WIT families

Style rules the three tegmentum WIT families (`wasmcm:host`,
`wasip2:host`, `wasmos:runtime`) plus `browser:*` share by
construction via `tegmentum:common@0.1.0`.

The full alignment rationale lives in
[wasmos/docs/wit-alignment.md](https://github.com/tegmentum/wasmos/blob/main/docs/wit-alignment.md).
This document is the operator-level summary.

## Prefer rename over `%` escape

WIT reserves a large set of identifiers at field and variant-arm
positions: `func`, `type`, `flags`, `interface`, `world`, `package`,
`resource`, `record`, `variant`, `enum`, `list`, `tuple`, `option`,
`result`, `string`, `bool`, `char`, `s8`–`s64`, `u8`–`u64`, `f32`,
`f64`, `use`, `import`, `export`, `include`, `module`.

Two ways to work around the conflict:

- **`%` escape** — keeps the original identifier, but generates noisy
  bindings in every target language (`%i32` reads as literal `%i32`
  in Rust/JS/Go bindings).
- **Rename** — pick a synonym. `func` → `function`, `flags` →
  `open-flags` or `mode`, `type` → `signature` or `kind`, `stat` →
  `file-stat`.

**Rule: prefer rename.** The exceptions:

- Wasm-spec identifiers where the spec's name is load-bearing:
  `%i32`, `%i64`, `%f32`, `%f64`, `%v128` in
  `wasmcm:host/core-engine`. The wasm spec uses `i32` etc. verbatim
  and any rename obscures the reference.
- `%module: string` for a field carrying a WebAssembly module *name*
  (not the module resource). No natural rename reads as well.

Model citizens:

- `wasip2:host/primitives.fs-open(dir, path, open-flags)` — renamed
  the flags param, dodging both `flags` (reserved) and any escape.
- `wasmos:runtime/types.value` — `v-i32`, `v-i64`, etc. — `v-` prefix
  cleanly disambiguates and reads naturally in generated bindings.
- `browser:filesystem.file-stat` — record renamed from `stat` to
  disambiguate against the `stat` method on the same interface.

## Use the shared error taxonomy

The `tegmentum:common@0.1.0` package supplies:

```wit
enum error-category {
    not-found,
    already-exists,
    permission-denied,
    invalid-argument,
    resource-exhausted,
    io,
    unsupported,
    internal,
}

record error {
    category: error-category,
    message: string,
}
```

Each existing WIT family chooses one of two adoption patterns:

- **Direct use** — for interfaces whose error surface is a plain
  category + message (`wasmos:runtime.error`): drop any local error
  type and re-export via `use tegmentum:common/errors@0.1.0.{error}`.
- **Category embedding** — for interfaces whose error surface is a
  domain-specific variant (`wasmcm:host/core-engine.error`,
  `wasip2:host/primitives.host-error`): keep the variant, but every
  arm maps 1:1 to an `error-category`. Add the mapping as a docstring
  on the variant so consumers can translate.

New WITs default to direct use unless there's a domain-specific
reason to enumerate more precise categories.

## Kebab-case verbs

WIT interface functions use kebab-case (`memory-read-u32`,
`stream-stdin-read`, `fs-preopen-name`). Snake_case is a C ABI
artifact — never appears in WIT source.

Grouping by subsystem via prefix is idiomatic: `fs-*` for
filesystem, `stream-*` for byte streams, `clock-*` for clocks.

## Byte-stream conventions

Byte-stream operations differ across families because the underlying
resources differ (bounded memory vs unbounded stream). No wire-shape
unification.

Every byte-stream verb SHOULD state its EOF and backpressure
semantics explicitly in a docstring:

- Read functions return `list<u8>`. Empty list = EOF. If the underlying
  read blocks and cannot deliver a byte, return an error rather than a
  short read followed by an unexplained EOF next call.
- Write functions return `u32` for the number of bytes accepted. The
  caller retries the tail. `0` is a valid return without error if the
  sink is momentarily unable to accept more.
- Address semantics: bounded resources (memory) take explicit
  `offset`; unbounded streams (stdin, sockets) do not — position is
  implicit.

## Handles: prefer `resource` for CM boundaries

Handles crossing a Component-Model-shaped boundary MUST be WIT
`resource`. Handles crossing a bare-core wasm boundary (extern "C"
imports that predate CM resource support in the target engine) may
be raw `u32`.

Today the only bare-core exception is `wasip2:host/primitives`
(consumed by the runtime-guest via extern "C" imports; Endive JVM
adapter still bare-core). When Endive gains CM resource support,
migrate `wasip2:host/primitives` to `resource` handles.

## Package versioning

Pre-1.0 (all tegmentum WIT packages today): head-tracked, version
pinned to `@0.1.0`, every consumer's `use` statement carries the
`@0.1.0` version. When a package cuts 1.0, consumers move to
semver-caret pins (`@1.x`).

Never introduce a WIT package without an explicit `@0.n.0` version —
un-versioned `package foo:bar;` declarations lose ordering context.

## Reserved-keyword blocklist to enforce mechanically

The following identifiers should never appear at field or variant-arm
positions unrenamed:

`func`, `type`, `flags`, `interface`, `world`, `package`, `resource`,
`record`, `variant`, `enum`, `list`, `tuple`, `option`, `result`,
`string`, `bool`, `char`, `s8`, `s16`, `s32`, `s64`, `u8`, `u16`,
`u32`, `u64`, `f32`, `f64`, `use`, `import`, `export`, `include`,
`module`, `borrow`.

Escape via `%` only for the two carve-outs in the "Prefer rename over
`%` escape" section above.
