# Chronos wasm32-wasip2 build status

**Status:** NOT_SUPPORTED (2026-08-02)

`wasmos-chronos` does **not** currently compile for the `wasm32-wasip2`
target. This document captures the exact blockers observed, why the
usual "small-fix" playbook (missing `#[cfg]` gate, feature flag, `Send`
bound) does not resolve them, and the recommended path forward when a
wasm32 build of Chronos is genuinely wanted.

## Reproduction

```
rustup target add wasm32-wasip2   # already installed on the dev host
cargo check -p wasmos-chronos --target wasm32-wasip2 --lib
```

Native `cargo check -p wasmos-chronos --lib` continues to pass — this
document is scoped strictly to the wasm32 target.

## Primary blocker: `libsqlite3-sys` requires a WASI C toolchain

The build fails during dependency compilation with:

```
warning: libsqlite3-sys@0.38.1: sqlite3/sqlite3.c:15667:10:
    fatal error: 'stdio.h' file not found
error: failed to run custom build command for `libsqlite3-sys v0.38.1`
```

`libsqlite3-sys` compiles SQLite from bundled C sources via `cc-rs`.
For `wasm32-wasip2` that requires a WASI-flavoured `clang` sysroot
(`WASI_SDK_PATH` / `WASI_SYSROOT` set, `wasi-libc` headers on disk).
Neither is provisioned on the dev host, and provisioning it is a
system-level install rather than a code fix.

`libsqlite3-sys` is pulled in via **two** independent paths in the
current dependency graph:

1. `wasmos-chronos → sqlite-component-core → libsqlite3-sys`
   (SQLink's core crate — expected, per ADR-0015 §Persistence).
2. `wasmos-chronos → wasmos-capability-authority → rusqlite (bundled)
   → libsqlite3-sys`
   (the authority persists grants in its own SQLite database with the
   `bundled` feature — see the comment on the `rusqlite` line in
   `crates/wasmos-capability-authority/Cargo.toml`).

Feature-gating the first path from inside `wasmos-chronos` (behind
`#[cfg(not(target_family = "wasm"))]`) is a large refactor —
`store_sqlite.rs` alone is 2.3k lines, and `store.rs`, `install.rs`,
`dispatcher.rs`, `projections.rs`, and `driver.rs` all touch the
sqlite-backed store type. Even after that refactor, the second path
via `wasmos-capability-authority` remains, and the authority crate is
outside the change scope for this audit.

## Secondary blockers (not reached, would surface after fixing SQLite)

These have not been observed because the build halts on
`libsqlite3-sys` first, but they are load-bearing follow-ups:

- **`tokio` feature `rt-multi-thread`.** Chronos enables it (see the
  comment at `crates/wasmos-chronos/Cargo.toml` line 59) because the
  ADR-0013 sync-invoke bridge calls `tokio::task::block_in_place`, and
  that function panics on a current-thread runtime. `wasm32-wasip2`
  has no OS threads, and tokio's multi-thread runtime is not
  supported there. Any wasm32 build would need to fall back to a
  `LocalSet` bridge — a known limitation ADR-0013 already flags for
  the single-threaded case.
- **`chrono` `clock` feature and `uuid` v7.** Both need a wall-clock /
  entropy source; on `wasm32-wasip2` these route through
  `wasi:clocks`/`wasi:random`. Usually a feature-flag adjustment
  rather than a code change, but only reachable once the sqlite
  blocker is cleared.

## Recommended path forward

If Chronos genuinely needs to run inside a wasm-component (e.g. the
S3 downstream world in ADR-0015 §Consequences), the change is
non-trivial and should be tracked as its own slice, not an
opportunistic fix. Rough outline:

1. **Feature-gate the SQLite store.** Move `store_sqlite.rs` behind a
   default-on `sqlite-store` feature that is `default-features` on
   native and off on `wasm32`. Consumers who want an alternate store
   on wasm32 (e.g. `wasmos:host/kv`, or a component-local memvfs)
   implement `crate::store::ChronosStore` instead. This preserves the
   existing native shape.
2. **Feature-gate the authority integration.** The row-level
   authorization on the projection surface is documented as
   post-S7 optional (see the comment on `wasmos-capability-authority`
   in `Cargo.toml`); a `capability-authority` cargo feature would let
   wasm32 builds skip the `rusqlite`-carrying dep.
3. **Coordinate with `wasmos-capability-authority`.** Even with the
   Chronos feature gate, the authority's `rusqlite (bundled)` dep is
   the harder half — the authority itself needs its own
   `sqlite-store` feature (or a swap to `sqlite-component-core`, which
   the crate comment already flags as a considered alternative) to be
   wasm32-clean. That change lives outside `wasmos-chronos`.
4. **Provision WASI SDK in CI.** Whichever SQLite substrate the
   wasm32 build ends up on, the C-to-wasm compilation still needs
   `WASI_SDK_PATH` set. The audit note that
   `sqlite-component-core` "compiles for `wasm32-wasip2`" is only
   true given a wasi-sysroot; the crate is not
   toolchain-independent.
5. **Swap tokio for a LocalSet bridge on wasm32.** ADR-0013 already
   plans for this on single-threaded native; wasm32 falls out of the
   same code path.

## What this commit does

- Adds this status document.
- Does **not** attempt any of the refactors above — the constraint on
  this audit was small fixes only.
- Leaves the crate's Cargo.toml and source unchanged; native
  `cargo check -p wasmos-chronos --lib` continues to pass.
