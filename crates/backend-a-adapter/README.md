# backend-a-adapter

Wasm component that wraps a `wasi:filesystem` provider and re-exports it
as `mux:fs/backend-a` -- the "backend-a" slot of the [fs-mux](../fs-mux).
It is item (1) in the fs-mux README's "Follow-up work" list.

## Why it exists

The fs-mux imports two `wasi:filesystem`-shaped backends under distinct
interfaces (`backend-a` / `backend-b`) so their `descriptor` resources
have distinct Rust identities on the mux side -- that's how routing
works. `wasm-tools` doesn't have parametric-N imports today, so any
provider that already exports plain `wasi:filesystem/{types,preopens}`
(ZeroFS's guest, wasi-vfs, wasmtime-wasi-preview-2 test harnesses, ...)
needs a shim to slot into the mux.

This adapter is that shim: a stateless cdylib whose export methods each
do one wrap/unwrap around the imported wasi:filesystem call. Streams
(`input-stream`, `output-stream`, `error`) alias the same
`wasi:io/streams` resources on both sides, so they flow through
unchanged -- same host identity across the mux graph, which is the
"stream identity constraint" the fs-mux README calls out.

## Shape

```
   +-------------------------+
   |    wasi:filesystem      |    (imported from another component or host)
   |    provider             |
   +-----------+-------------+
               |
               v
   +-----------+-------------+
   |  backend-a-adapter      |
   |  imports:               |
   |    wasi:filesystem      |
   |    wasi:io/streams      |
   |    wasi:clocks/wall     |
   |  exports:               |
   |    mux:fs/backend-a     |
   +-----------+-------------+
               |
               v
             fs-mux
```

## Method coverage

Forwards all 24 methods in `mux:fs/backend-a`:

- `open-at`, `stat`, `stat-at`, `read`, `write`
- `read-via-stream`, `write-via-stream`, `append-via-stream`
- `get-type`, `get-flags`
- `sync`, `sync-data`, `set-size`
- `create-directory-at`, `unlink-file-at`, `remove-directory-at`
- `read-directory` (wrapped `directory-entry-stream`)
- `metadata-hash`, `metadata-hash-at`
- `is-same-object`
- `set-times`, `set-times-at`
- `rename-at`
- Top-level `filesystem-error-code`, `preopens.get-directories`

Zero stubs. The mux's own `link-at` / `symlink-at` / `readlink-at`
`Err(unsupported)` returns are on the mux side (because `backend-types`
doesn't expose those yet -- see `TODO(mirror-full)`).

## Error-code translation

`wasi:filesystem/types.error-code` is a superset of the mux's
`backend-types.error-code`. Codes in the subset map faithfully; codes
outside the subset (e.g. `cross-device`, `deadlock`) collapse to
`bt::io`, matching the mux's "conservative fallback" convention when it
runs the same conversion in reverse.

## Copy-paste twin

`crates/backend-b-adapter/` is a literal copy of this crate with
`backend-a` renamed to `backend-b` (world identifier, export interface
name, package name). Every source file except the WIT world identifier
is byte-identical. The duplication is deliberate:

- `TODO(dedupe-adapters)` -- when `wit-bindgen` grows parametric
  imports/exports, both crates fold into a single generic adapter.
- Sharing today via `build.rs` codegen or a proc macro hurts more than
  it helps for two files. When you edit `src/lib.rs` or `src/conv.rs`
  here, apply the same patch to `crates/backend-b-adapter/` and check
  that both crates' `cargo test --lib` and `cargo component build
  --target wasm32-wasip2` still pass.

## Build

```
cargo component build -p backend-a-adapter --target wasm32-wasip2
```

Output: `target/wasm32-wasip1/debug/backend_a_adapter.wasm` (or
`.../release/` with `--release`).

## Test

Native unit tests on the conversion helpers:

```
cargo test -p backend-a-adapter --lib
```

The composition + live wasmtime E2E test lives in
[`crates/fs-mux/tests/routing.rs::end_to_end_smoke_two_backends`](../fs-mux/tests/routing.rs);
see [`crates/fs-mux/tests/fixtures/README.md`](../fs-mux/tests/fixtures/README.md)
for how to build the composed fixture.
