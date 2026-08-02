# Chronos wasm32-wasip2 end-to-end integration harness

**Status:** SCAFFOLDED — the wasm-guest, native host driver, and
composition/runner story are in place. The smoke test does **not**
currently run end-to-end; three prerequisites remain (§ Remaining
prerequisites). See `tests/e2e-wasm32/README.md` for the operator-
facing run recipe.

Companion doc to `chronos-wasm32-status.md`. That doc explains why
Chronos's wasm32 SQLite path is a WIT-imported substrate
(`sqlink:wasm@0.1.0/high-level`) rather than a native `libsqlite3-sys`
compile. This doc explains how to *exercise* that substrate from a
real wasm-guest against a real SQLite runtime component.

## What the harness is

A three-artifact composition:

```
                        ┌────────────────────────────────────────┐
                        │  smoke wasm-guest                      │
                        │  ─ imports sqlink:wasm/high-level      │
                        │  ─ exports smoke.run() -> result       │
                        │  ─ built from  tests/e2e-wasm32/guest/ │
                        └───────────────┬────────────────────────┘
                                        │  wac plug
                                        ▼
                        ┌────────────────────────────────────────┐
                        │  composed component                    │
                        │  ─ imports only wasi:*                 │
                        │  ─ exports smoke.run() -> result       │
                        └───────────────┬────────────────────────┘
                                        │  wasmtime host + wasi:p2
                                        ▼
                        ┌────────────────────────────────────────┐
                        │  native #[test] in tests/e2e-wasm32/   │
                        │  host/  drives smoke.run() and asserts │
                        │  Ok("smoke ok")                        │
                        └────────────────────────────────────────┘

  smoke wasm-guest  ◀─plug─  sqlite-lib.standalone_single.component.wasm
                             (built from ~/git/sqlink/sqlite-wasm/sqlite-lib
                              with `--features standalone,single-memory`)
```

- **Guest** — `tests/e2e-wasm32/guest/`. A `cdylib` that depends on
  `wasmos-chronos` + `wasmos-capability-authority`, constructs
  `WitSqliteStore::open_in_memory()`, drives one `create_job` +
  `get_job` round-trip, and returns success/failure through a WIT
  `smoke.run: func() -> result<string, string>` export declared via
  an inline `wit_bindgen::generate!` world. The import of
  `sqlink:wasm/high-level` piggy-backs on the `wit_bindgen::generate!`
  that already lives inside `wasmos-chronos/src/store_sqlite_wit.rs`
  — a guest-level bindgen for that interface would duplicate the
  component-type custom section and confuse `wasm-tools component new`.
  The guest crate is deliberately **outside** the top-level workspace
  (its `Cargo.toml` declares `[workspace]`) so `cargo build
  --workspace` from the repo root ignores it and the WASI-sysroot-
  requiring transitive deps of `wasmos-chronos` on native never
  compile from the workspace path.
- **SQLite runtime component** — `sqlite_lib.standalone_single.component.wasm`
  built from `~/git/sqlink/sqlite-wasm/sqlite-lib` with
  `--features standalone,single-memory`. That flavor publishes the
  `sqlite-library-standalone` world (exports `sqlink:wasm/high-level`,
  `sqlink:wasm/low-level`, `sqlink:wasm/library`, plus the
  `sqlite:extension/*` SPI surface) and imports only WASI. It is a
  WASI-only, single-linear-memory component so it does not drag in
  the `tvm-mm-link` multi-memory shell.
- **Host** — `tests/e2e-wasm32/host/`. Wasmtime 47 embedder that
  loads the composed `.wasm`, wires WASI via
  `wasmtime_wasi::WasiCtxBuilder`, calls `smoke.run()`, and asserts
  on the returned string. Uses `wasmtime::component::bindgen!` on
  the same inline world the guest declares.

## How it gets composed

**Tool:** `wac plug` (already used across `tests/e2e_sandwich_http.rs`,
`tests/e2e_zerofs.rs`, and the S3 rollout in `docs/adr/0009`). The
invocation shape:

```sh
wac plug \
    --plug $SQLINK_ROOT/sqlite-wasm/target/wasm32-wasip2/release/\
sqlite_lib.standalone_single.component.wasm \
    tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.component.wasm \
    -o tests/e2e-wasm32/fixtures/composed.wasm
```

The guest's `sqlink:wasm/high-level@0.1.0` import is satisfied by the
sqlink component's export of the same interface. The resulting
`composed.wasm` imports only `wasi:*` and exports the guest's
`smoke.run`.

**Alternatives considered.**

- `wasm-tools compose`: same intent, but `wac plug` matches the
  existing wasmos test corpus verbatim and gives clearer error
  messages when export/import names disagree.
- Direct wasmtime linking of both components without composition:
  possible via `Linker::instance(...)`-registered forwarding, but
  brittle (wasmtime's Component Model composition helpers are still
  evolving) and diverges from the pattern every other wasmos e2e
  test uses. Not worth the divergence.

## How it gets executed

The composed component is a normal WASI-preview2 component. The
host is a native Rust `#[test]` in `tests/e2e-wasm32/host/tests/
smoke.rs`:

- `wasmtime::Engine::default()`
- `wasmtime::component::Component::from_file(&engine, &fixture)`
- `wasmtime::component::Linker::new(&engine)` + `wasmtime_wasi::add_to_linker_async`
- `Store::new(&engine, HostState { wasi: WasiCtxBuilder::new().inherit_stdio().build(), resource_table: ResourceTable::new() })`
- Instantiate → `bindgen!`-generated typed handle → `smoke.call_run(&mut store).await`
- `assert_eq!(result, Ok("smoke ok"))`

Not going through a `cargo test --target wasm32-wasip2 runner=wasmtime`
setup — the smoke functionality lives on the *guest* side, so the
runner-style invocation would defeat the point (we can't drive the
composed component from the guest itself; we need the native host
harness to call in).

## What is checked in as a stub

- **Nothing binary.** No pre-built `sqlite_lib.standalone_single.
  component.wasm` under `tests/e2e-wasm32/fixtures/` — the operator
  must build it once (recipe in `README.md`). This is a checked-in
  design choice: SQLite components carry a bundled C compile and a
  wasi-sdk dependency; committing a large opaque binary would ship
  a licence-encumbered blob into the wasmos tree.
- **The smoke `#[test]` is `#[ignore]`-gated** when the composed
  fixture is missing. Message points at the README recipe. Once the
  operator produces the fixture, `cargo test --manifest-path
  tests/e2e-wasm32/host/Cargo.toml --ignored` runs the assertion.

## Remaining prerequisites — what has to land before this runs end-to-end

1. **tokio `LocalSet` bridge — `s7/tokio-localset-bridge`.**
   `wasmos-chronos`'s `Cargo.toml` enables `tokio`'s
   `rt-multi-thread` feature because the ADR-0013 sync-invoke bridge
   calls `tokio::task::block_in_place`. That feature does not compile
   on `wasm32-wasip2`. Until the parallel branch (worktree at
   `../wasmos-wt-tokio-localset`) replaces `block_in_place` with a
   single-thread `LocalSet` shape, `cargo build -p
   wasmos-chronos-e2e-wasm32-guest --target wasm32-wasip2` fails at
   dependency resolution.

2. **`chrono` `clock` feature and `uuid` `v7` on wasm32.** Both
   need a wall-clock / entropy source. `wasm32-wasip2` has
   `wasi:clocks` and `wasi:random` but the `wasmos-chronos` and
   `wasmos-capability-authority` Cargo.toml feature sets pull the
   host-default variants; feature-flag tweaks in the same branch that
   lifts the tokio blocker. Flagged as follow-up items in
   `chronos-wasm32-status.md`.

3. **SQLite runtime component build.** Operator must run the sqlink
   `scripts/build-sqlite-lib-component-standalone-single-memory.sh`
   once; the output goes to
   `$SQLINK_ROOT/sqlite-wasm/target/wasm32-wasip2/release/`. The
   README documents the wasi-sdk env-var recipe.

4. **`wac plug` availability.** `cargo install wac-cli`. Already a
   prerequisite of the sibling e2e tests (`e2e_sandwich_http`,
   `e2e_zerofs`), so no new tooling surface.

Once all four are satisfied, the sequence

```sh
# One-time (produces the sqlink component)
cd ~/git/sqlink/sqlite-wasm && \
  ./scripts/build-sqlite-lib-component-standalone-single-memory.sh

# Per-change (rebuild the guest + re-compose)
cd $WASMOS_ROOT && \
  cargo build --manifest-path tests/e2e-wasm32/guest/Cargo.toml \
    --target wasm32-wasip2 --release && \
  wasm-tools component new \
    tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.wasm \
    -o tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.component.wasm && \
  wac plug \
    --plug ~/git/sqlink/sqlite-wasm/target/wasm32-wasip2/release/\
sqlite_lib.standalone_single.component.wasm \
    tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.component.wasm \
    -o tests/e2e-wasm32/fixtures/composed.wasm

# Run the smoke
cargo test --manifest-path tests/e2e-wasm32/host/Cargo.toml \
  -- --ignored smoke_wit_sqlite_store_roundtrip
```

produces a live end-to-end round-trip through:

  guest Rust → `WitSqliteStore::open_in_memory` →
  `sqlink:wasm/high-level.connection.new(":memory:", memory)` →
  sqlink runtime component → sqlite3 in-memory VFS →
  `INSERT INTO chronos_jobs` → `SELECT ... FROM chronos_jobs` →
  guest Rust → smoke.run() = Ok("smoke ok") → native host assertion.

## Why not just `cargo test --target wasm32-wasip2`

A `cargo test --target wasm32-wasip2` on the guest crate produces a
`.wasm` test runner that wasmtime can execute as a `wasi:cli/run`
command component. Two reasons that shape doesn't fit here:

1. The guest under test **imports** `sqlink:wasm/high-level`. Any
   `cargo test --target wasm32-wasip2 -- runner=wasmtime`-style setup
   would need wasmtime to compose the test binary against sqlink at
   invocation time — cargo test runners don't do component
   composition, so the setup collapses back into the manual `wac plug`
   step already in the recipe above.
2. The smoke assertion (`assert_eq!(result, Ok("smoke ok"))`) is
   authored on the *host* side. That's the natural side because it's
   where the wasmtime error surface lives — the guest getting a WIT
   error back from sqlink is a distinct outcome from wasmtime failing
   to instantiate the composition. A native `#[test]` distinguishes
   both; a guest `#[test]` conflates them.

## What this commit does

- Adds this document.
- Adds `tests/e2e-wasm32/` with `host/`, `guest/`, `fixtures/`, and
  `README.md`. `host/` is a normal Rust workspace (its Cargo.toml
  declares `[workspace]` so it doesn't get pulled into the top-level
  workspace's `members = ["crates/*", "examples/*"]` glob-plus-
  exclude list).
- Does NOT modify `crates/wasmos-chronos/src/` or
  `crates/wasmos-capability-authority/src/` — those are exercised
  as-is.
- Does NOT add `wasmos-runtime` as a dev-dep of anything (10-minute
  compile ban).
- Does NOT commit any pre-built `.wasm` fixture. `fixtures/`
  contains a `.gitkeep` and the README recipe; operators produce
  `composed.wasm` locally.
- Native `cargo check --manifest-path tests/e2e-wasm32/host/Cargo.toml`
  succeeds against a clean checkout. The wasm32 side awaits the
  three prerequisites above.

[`WitSqliteStore`]: ../../crates/wasmos-chronos/src/store_sqlite_wit.rs
[`store_sqlite_wit`]: ../../crates/wasmos-chronos/src/store_sqlite_wit.rs
[`ChronosStore`]: ../../crates/wasmos-chronos/src/store.rs
