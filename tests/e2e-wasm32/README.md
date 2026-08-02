# Chronos wasm32 end-to-end integration harness

Scaffolding for the smoke test that proves
`wasmos-chronos::store_sqlite_wit::WitSqliteStore` +
`wasmos-capability-authority::store::wit::SqliteGrantStore` actually
work against a live `sqlink:wasm@0.1.0/high-level` runtime
component. Full design in
[`docs/design/chronos-wasm32-e2e-harness.md`](../../docs/design/chronos-wasm32-e2e-harness.md).

## Status

**Scaffolded; guest + host both compile.** One operator step remains
before the `#[ignore]`-gated `#[test]` starts asserting:

| Prerequisite                                                       | Status                                         |
|--------------------------------------------------------------------|------------------------------------------------|
| tokio `rt-multi-thread` gated to native                            | **done** (this branch)                         |
| Wasm32 guest `cargo check ... --target wasm32-wasip2` builds       | **done** — verified                            |
| Native host `cargo check --tests`                                  | **done** — verified                            |
| Sqlink `sqlite_lib.standalone_single.component.wasm` built locally | **operator, one-time per checkout** (see below) |
| `wac plug` composed fixture at `fixtures/composed.wasm`            | **operator, per change** (see below)           |

`chrono` `clock` + `uuid` `v7` on `wasm32-wasip2` turned out to work
without any feature-flag tweak — the earlier note in this README's
prior revision was speculative and did not materialize as a real
failure once the tokio gate landed.

## Layout

```
tests/e2e-wasm32/
├── Cargo.toml               # workspace root, members = [host]
├── README.md                # this file
├── host/
│   ├── Cargo.toml           # native wasmtime driver
│   ├── src/lib.rs           # fixture_path() + skip_message()
│   └── tests/smoke.rs       # the #[ignore]-gated assertion
├── guest/
│   ├── Cargo.toml           # OWN workspace root — see file header
│   ├── src/lib.rs           # smoke.run() implementation
│   └── wit/world.wit        # smoke-world (only export; the sqlink
│                            # high-level import rides in on chronos'
│                            # own wit_bindgen invocation)
└── fixtures/
    ├── .gitkeep             # placeholder — composed.wasm is not
    └── composed.wasm        # produced locally by wac plug
```

## Build & run

### 0. Prerequisites

- `cargo` with the `wasm32-wasip2` target installed
  (`rustup target add wasm32-wasip2`).
- `wasm-tools`
  (`cargo install --locked wasm-tools`).
- `wac-cli`
  (`cargo install --locked wac-cli`).
- `wasi-sdk` — needed only for the one-time sqlink component build.
  Install from https://github.com/WebAssembly/wasi-sdk/releases,
  extract, and either put it at `$HOME/wasi-sdk` or export
  `WASI_SDK_PATH=/path/to/wasi-sdk-XX.X`.

### 1. Build the sqlink SQLite runtime component (one-time per checkout)

Produces the SQLite runtime component that publishes
`sqlink:wasm/high-level@0.1.0` as a WASI-only single-memory
component (no multi-memory `tvm-mm-link` step):

```sh
cd ~/git/sqlink/sqlite-wasm
WASI_SDK_PATH=$HOME/wasi-sdk bash scripts/setup-cargo-config.sh
./scripts/build-sqlite-lib-component-standalone-single-memory.sh
# → target/wasm32-wasip2/release/sqlite_lib.standalone_single.component.wasm
```

The script's per-crate `.cargo/config.toml` files pin `WASI_SDK_PATH`
into the wasm32-wasip2 clang env. Re-run `setup-cargo-config.sh`
after moving your wasi-sdk install.

### 2. Build the guest cdylib and componentize (per change)

```sh
cd /Users/zacharywhitley/git/wasmos-wt-e2e-harness

cargo build \
    --manifest-path tests/e2e-wasm32/guest/Cargo.toml \
    --target wasm32-wasip2 \
    --release

wasm-tools component new \
    tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.wasm \
    -o tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.component.wasm
```

The guest cdylib build succeeds today — `rt-multi-thread` is now
gated behind `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`
on the `wasmos-chronos` Cargo.toml. The `wasm-tools component new`
step wraps the cdylib into a WASI Preview 2 component ready for
composition.

### 3. Compose with the sqlink runtime component

```sh
wac plug \
    --plug ~/git/sqlink/sqlite-wasm/target/wasm32-wasip2/release/\
sqlite_lib.standalone_single.component.wasm \
    tests/e2e-wasm32/guest/target/wasm32-wasip2/release/\
wasmos_chronos_e2e_wasm32_guest.component.wasm \
    -o tests/e2e-wasm32/fixtures/composed.wasm
```

The guest's `sqlink:wasm/high-level@0.1.0` import is satisfied by
the sqlink component's export of the same interface. The result
`composed.wasm` imports only `wasi:*` and exports the guest's
`smoke.run() -> result<string, string>` function.

### 4. Run the smoke

```sh
cargo test \
    --manifest-path tests/e2e-wasm32/host/Cargo.toml \
    -- --ignored smoke_wit_sqlite_store_roundtrip
```

The `#[ignore]` is there because the composed fixture is not
guaranteed to exist on a clean checkout. Without it, plain
`cargo test` runs the harness with zero tests (which is intentional
— we don't want CI to fail on missing prerequisites; we want the
`--ignored` invocation to be a positive opt-in that says "the
fixture is here, please assert on it").

## What the smoke actually asserts

Inside the composed component (guest ⊕ sqlink runtime):

1. `WitSqliteStore::open_in_memory()` — constructs the WIT
   `connection` resource against `":memory:"` and runs
   `SCHEMA_V1` one statement at a time.
2. `store.create_job(<canned JobSpec>, <fixed principal>, <fixed Datetime>)` —
   inserts a job row.
3. `store.get_job(<returned JobId>)` — selects it back and
   decodes the row.
4. Identity + revision + `(namespace, name)` match.
5. `WitSqliteGrantStore::open_in_memory()` + `put(<canned Grant>)`
   \+ `load(grant_id)` — proves the same sqlink runtime
   instance multiplexes two independent stores' connection
   resources.
6. Return `Ok("smoke ok")`.

The native host asserts on the exact `"smoke ok"` string. On any
failure the wasm-guest returns `Err(...)` with the failing step
name as a prefix (`open`, `create_job`, `get_job`, `mismatch`,
`grant_open`, `grant_put`, `grant_load`, `grant_mismatch`).

## Native-only checks that don't need the fixture

```sh
cargo check --manifest-path tests/e2e-wasm32/Cargo.toml
```

This checks the host driver + its wasmtime plumbing on native. It
does NOT descend into `guest/` (which lives in its own workspace)
and does NOT attempt the wasm32 compile. Useful as a smoke-check
that the host bindgen + Cargo.toml + wit path all still line up.
