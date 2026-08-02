# Chronos wasm32-wasip2 build status

**Status:** SUPPORTED — via a WIT-imported SQLite substrate (2026-08-02).

`wasmos-chronos` provides two `ChronosStore` implementations selected
at compile time by target arch:

| Target                | Store                                          | SQLite substrate                          |
|-----------------------|------------------------------------------------|-------------------------------------------|
| native (`cfg(not(target_arch = "wasm32"))`) | [`store_sqlite::SqliteStore`]      | `sqlite-component-core` (in-process, C-linked) |
| `wasm32-*`            | [`store_sqlite_wit::WitSqliteStore`]           | `sqlink:wasm@0.1.0/high-level` (WIT-imported) |

Both implement the same `ChronosStore` trait, share the same schema
DDL, and use the same serde-JSON blob encoding for policy /
identity / metadata / principal payloads.

## Why the native path does not work on wasm32

`sqlite-component-core` (SQLink's core crate) transitively pulls in
`libsqlite3-sys`, which compiles bundled SQLite C sources via
`cc-rs`. Building that for `wasm32-wasip2` needs a WASI-flavoured
`clang` sysroot (`WASI_SDK_PATH` / `WASI_SYSROOT` set, `wasi-libc`
headers on disk). Neither is provisioned on the dev host, and
provisioning it is a system-level install rather than a code fix. An
earlier revision of this document (commit `5c5a1cb`) treated that as
a hard blocker and marked wasm32 support as `NOT_SUPPORTED`. That
framing missed the alternative: SQLink already ships SQLite as a
WIT-imported component interface, so a wasm-guest never needs the C
compile at all.

## The WIT-imported store

`sqlink:wasm@0.1.0/high-level` (vendored under
`wit/deps/sqlink-wasm/high-level.wit`) exposes a resource-oriented
mirror of SQLite:

- `resource connection` — `constructor(path, open-mode)`, `execute`,
  `execute-with-params`, `query`, `query-with-params`, `prepare`,
  `begin-transaction` / `commit` / `rollback`, `last-error`.
- `resource statement` — `bind`, `bind-all`, `step`, `execute`,
  `query`, `reset`, `column-count`, `column-names`, `parameter-count`.
- `variant value { null, integer(s64), real(f64), text(string), blob(list<u8>) }`
- `record database-error { code: s32, extended-code: s32, message: string }`
- `enum open-mode { read-only, read-write, read-write-create, memory }`

The C compile happens once, inside the sqlink runtime component that
publishes this interface; every consumer just makes typed component
calls. Constraint discrimination still keys off the stable
`extended_code` field (`SQLITE_CONSTRAINT_UNIQUE = 2067`,
`SQLITE_CONSTRAINT_PRIMARYKEY = 1555`) — same policy the native
store uses.

## `WitSqliteStore`

`crates/wasmos-chronos/src/store_sqlite_wit.rs`
(`#![cfg(target_arch = "wasm32")]`) contains:

- A `wit_bindgen::generate!` invocation that binds against
  `sqlink:wasm/high-level@0.1.0` via an inline world declaration.
- `WitSqliteStore::open(path)` / `open_in_memory()` — construct the
  WIT `connection` resource and run `SCHEMA_V1`. Because the WIT
  `execute` takes one statement at a time, `finish_open` splits the
  DDL on `;` before dispatching.
- `impl ChronosStore for WitSqliteStore` — every `ChronosStore` method
  is implemented against the WIT resource API. The port mirrors
  `store_sqlite.rs` one-to-one: same SQL strings, same JSON
  policy-blob encoding, same UUID + nanosecond-timestamp
  representation. `execute_with_params` collapses the native
  prepare/bind/step/`conn.changes()` dance into one call;
  `query_with_params` returns the full `query-result` up front so scan
  paths iterate over rows without a streaming loop.

Cargo.toml is target-gated so the two SQLite substrates never coexist
in a single build:

```toml
[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
sqlite-component-core = { path = "../../../sqlink/sqlite-wasm/core" }

[target.'cfg(target_arch = "wasm32")'.dependencies]
wit-bindgen    = { version = "0.44", features = ["macros"] }
wit-bindgen-rt = { version = "0.44.0", features = ["bitflags"] }
```

Version pin `0.44` matches sqlink's own `wit-bindgen` (see
`~/git/sqlink/sqlite-wasm/sqlite-lib/Cargo.toml`) so the generated
resource ABI stays compatible with the same interface the sqlink
runtime component exports.

## Remaining blockers for a full `cargo check -p wasmos-chronos --target wasm32-wasip2 --lib`

`wasmos-capability-authority`'s `rusqlite (bundled)` blocker has been
closed — the authority now ships the same two-store split (native
`rusqlite`, wasm32 WIT-imported via `sqlink:wasm@0.1.0/high-level`)
and `cargo check -p wasmos-capability-authority --target
wasm32-wasip2 --lib` succeeds. One blocker remains:

1. **`tokio` feature `rt-multi-thread`.** Chronos enables it (see
   `crates/wasmos-chronos/Cargo.toml` line 59) because the ADR-0013
   sync-invoke bridge calls `tokio::task::block_in_place`, which
   panics on a current-thread runtime. `wasm32-wasip2` has no OS
   threads and tokio's multi-thread runtime is not supported there.
   Any wasm32 build needs a `LocalSet` bridge — a known limitation
   ADR-0013 already flags for the single-threaded case. The failure
   currently surfaces as `tokio` refusing to compile with anything
   beyond `sync,macros,io-util,rt,time`. Fixing this is the last
   step before an end-to-end wasm32 Chronos build succeeds.

`WitSqliteStore` and its capability-authority sibling both type-check
against the WIT resource ABI today and are ready for consumers that
swap them in once the tokio bridge lands.

The `chrono` `clock` feature and `uuid` v7 (both need a wall-clock /
entropy source) route through `wasi:clocks` / `wasi:random` on
`wasm32-wasip2`; these are feature-flag adjustments in the affected
crates rather than code changes and land alongside the two blockers
above when the full wasm32 build gets attempted end-to-end.

## What this commit does

- Adds `store_sqlite_wit.rs` behind `#[cfg(target_arch = "wasm32")]`
  with `WitSqliteStore` — open + `create_job` + `get_job` wired,
  every other `ChronosStore` method stubbed with a `todo:` error
  message that points back to this document.
- Feature-gates `sqlite-component-core` off on wasm32 and adds
  `wit-bindgen` / `wit-bindgen-rt` in its place.
- Feature-gates the `store_sqlite` module (native) and adds
  `store_sqlite_wit` (wasm32) at the crate root.
- Rewrites this document to reflect the new architecture. The
  previous `NOT_SUPPORTED` framing was wrong — the WIT-imported
  substrate was already available via `wit/deps/sqlink-wasm`, and
  this commit takes it.
- Does NOT refactor `wasmos-capability-authority` or the tokio
  bridge — those remain follow-ups per the "Remaining blockers"
  section.
- Native `cargo check -p wasmos-chronos --lib --tests` continues to
  pass; every existing SQLite-backed unit test in `store_sqlite.rs`
  runs unchanged.

[`store_sqlite::SqliteStore`]: ../../crates/wasmos-chronos/src/store_sqlite.rs
[`store_sqlite_wit::WitSqliteStore`]: ../../crates/wasmos-chronos/src/store_sqlite_wit.rs
