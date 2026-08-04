# fs-mux

A wasm-component that **exports `wasi:filesystem`** and **imports it from N
named upstream providers** (fixed N=2 in this landing: `backend-a`,
`backend-b`). It aggregates preopens across the two backends (each mounted
under its own prefix) and routes every `descriptor` operation to the
backend that owns that descriptor.

This is **Option B** from the multi-backend design discussion — a
runtime-portable, entirely-in-wasm alternative to Option A's native-host
routing (`v86-fs-host`-style).

## When to use this vs. Option A

|                                | Option A (native host route)               | **Option B (this crate)**              |
| ------------------------------ | ------------------------------------------ | -------------------------------------- |
| Where routing lives            | wasmtime host code (Rust `wasmtime_wasi`)  | wasm component (runtime-agnostic)      |
| Portable to non-wasmtime hosts | No — coupled to the host binding layer     | Yes — pure component-model composition |
| Compose vs. deploy split       | Rebuild the host to change the route table | Recompose (`wac compose`) to swap      |
| Overhead                       | Zero — direct native calls                 | One extra component hop per call       |
| Best for                       | Fixed, static routing on your own host     | Sandboxed / multi-runtime deployments  |

Pick Option A when you own the host and want zero overhead. Pick Option B
when the mux ships as a component (any wasip2 runtime), when the mount map
is a deployment concern (composition-time), or when you want the mux to
be inspectable / verifiable as a pure component.

## Shape

```
   +-----------------------+          +-----------------------+
   |   provider A          |          |   provider B          |
   |   exports             |          |   exports             |
   |   wasi:filesystem     |          |   wasi:filesystem     |
   +-----------+-----------+          +-----------+-----------+
               |                                  |
       backend-a-adapter                  backend-b-adapter
       (re-exports as                     (re-exports as
        mux:fs/backend-a)                  mux:fs/backend-b)
               |                                  |
               +----------+       +---------------+
                          v       v
                       +--+-------+--+
                       |    fs-mux   |
                       |             |
                       |  imports:   |
                       |   backend-a |
                       |   backend-b |
                       |             |
                       |  exports:   |
                       |   wasi:fs   |
                       +------+------+
                              |
                              v
                      wasip2 consumer
                      (imports wasi:filesystem)
```

## Method coverage

Fully forwards through to the tagged backend:

- `open-at`, `stat`, `stat-at`, `read`, `write`
- `read-via-stream`, `write-via-stream`, `append-via-stream`
- `get-type`, `get-flags`
- `sync`, `sync-data`, `set-size`
- `create-directory-at`, `unlink-file-at`, `remove-directory-at`
- `read-directory` (wraps the returned `directory-entry-stream` with the
  same tag)
- `metadata-hash`, `metadata-hash-at`
- `is-same-object` (tag-compared then forwarded; cross-tag short-circuits
  `false`)
- `set-times`, `set-times-at`
- `rename-at` (**same-tag only**; cross-tag returns
  `error-code::cross-device`, matching POSIX EXDEV)
- `advise` (accepted, no-op — TODO(mirror-full) once plumbed through
  `backend-types`)
- Top-level `filesystem-error-code` (tries both backends; first Some wins)
- `preopens.get-directories` (aggregates + prefixes)

Stubbed with `Err(unsupported)` + `TODO(mirror-full)`:

- `link-at`, `symlink-at`, `readlink-at`

## Descriptor lifecycle

The exported `MuxDescriptor` owns its inner backend descriptor. When the
consumer drops the mux descriptor, wit-bindgen fires Rust `Drop` on
`MuxDescriptor`, which drops the inner `backend_x::Descriptor`, which fires
`[resource-drop]descriptor` on the backend component. The chain is
deterministic and there is no double-close because each inner descriptor is
uniquely owned by exactly one `MuxDescriptor`.

Directory-entry streams follow the same pattern (`MuxDirStream` owns the
inner `backend_x::DirectoryEntryStream`).

Cross-backend `is-same-object` short-circuits `false` without any backend
call. Cross-backend `rename-at` returns `error-code::cross-device` — the
mux cannot rename across provider namespaces.

## The parametric-N limitation

WIT does not permit importing the same interface at more than one name
(each import instance is identified by its fully-qualified interface name),
and there is no parametric-N-imports syntax today. This crate works around
that by declaring **two local interfaces** (`backend-a` and `backend-b`)
that mirror the shape of the `wasi:filesystem` operations the mux
forwards. Both share the same `backend-types` interface for
records/enums/flags to avoid drift, but each carries its OWN `descriptor`
and `directory-entry-stream` resource — that's what gives us two distinct
routing slots.

Grow to N=3 (adds e.g. an OPFS slot) by copy-paste of `backend-b` into a
new `backend-c` interface + a matching arm in the mux impl. Follow-up work
also parameterizes the mount prefix per slot (today `/a` and `/b` are
hardcoded).

Two `TODO` markers track this:

- `TODO(parametric-N)` in `wit/world.wit` — the fixed-N shape
- `TODO(mirror-full)` in `src/lib.rs` and `wit/world.wit` — the ~15
  wasi:filesystem methods not yet exposed in `backend-types`

When `wasm-tools` grows parametric imports, both go away in one refactor.

## Stream identity constraint

`descriptor.read-via-stream` returns a `wasi:io/streams.input-stream`. The
mux does NOT own its streams; it imports `wasi:io/streams` from the host,
and so must the backends. Streams handed back from a backend are host-owned
and flow through the mux's export unchanged (same identity across the
graph).

This means: **the existing `guest/` in this repo cannot sit directly under
the mux** because it OWNS (exports) its own `wasi:io/streams`. The
`backend-a-adapter` / `backend-b-adapter` shim solves this: a small
cdylib that imports `wasi:filesystem` (from the provider that owns
streams) and re-exports it under the mux's `backend-a` / `backend-b`
interface, translating stream ownership at the boundary. Both adapters
are landed in `crates/backend-{a,b}-adapter/`; the live end-to-end test
that composes them with the mux over a wasmtime-provided wasi:filesystem
lives in `tests/routing.rs::end_to_end_smoke_two_backends` (see
`tests/fixtures/README.md` for how to build the composed fixture).

## Composition recipe

See `compose.wac`. High-level:

```
wac compose crates/fs-mux/compose.wac \
  -d mux:fs=<fs_mux.wasm> \
  -d mux:backend-a-adapter=<backend_a_adapter.wasm> \
  -d mux:backend-b-adapter=<backend_b_adapter.wasm> \
  -d your:consumer=<consumer.wasm> \
  -o composed/mux_over_two.wasm
```

Result: a component whose only remaining imports are host-satisfiable
WASI (io, clocks, cli, ...), plus whatever the two providers themselves
import (typically `object-store` for ZeroFS, or nothing for a stub).

## Build

```
cargo component build -p fs-mux --target wasm32-wasip2
```

## Test

Unit tests (native):

```
cargo test -p fs-mux --lib
```

Integration:

```
cargo test -p fs-mux --test routing
```

The `end_to_end_smoke_two_backends` case uses a skip-if-missing gate on
`tests/fixtures/composed.wasm`; if the fixture isn't built the test
skips with a clear one-line explanation, otherwise it composes the mux
with both backend adapters over a wasmtime-provided wasi:filesystem
and asserts routing. Build the fixture with the recipe in
`tests/fixtures/README.md`.

## Follow-up work

1. ~~**Backend adapter shim**~~ -- landed as `crates/backend-a-adapter`
   and `crates/backend-b-adapter` (deliberate copy-paste twins with
   `TODO(dedupe-adapters)` until wit-bindgen grows parametric imports).
2. ~~**Live E2E test**~~ -- landed as
   `tests/routing.rs::end_to_end_smoke_two_backends`; skips cleanly
   without the composed fixture, asserts hard when present.
3. **Mirror-full**: expose the remaining `wasi:filesystem/types` methods
   in `backend-types` (`link-at`, `symlink-at`, `readlink-at`,
   `advise` full round-trip) and route them.
4. **Parametric-N**: grow to N=3 by adding a `backend-c` interface + arm.
5. **Configurable mount prefixes**: read from a `mux-config` import
   instead of hardcoded `/a`, `/b`.
6. **Stream-driven smoke assertion**: the smoke test currently exercises
   routing + open-at + cross-backend rename; read-via-stream +
   `input-stream.blocking-read` round-trip needs a small wasmtime
   bindgen! (or wasi:io stream host-method dispatch) that isn't wired
   into the raw-Val test today. See TODO in `e2e::open_under`.
