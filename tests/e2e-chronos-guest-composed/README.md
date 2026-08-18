# Chronos guest composed end-to-end integration harness

Scaffolding for the smoke test that proves the
`wasmos-chronos-admin-client::ProviderClient` shape actually
drives a composed `wasmos-chronos-guest` `.wasm` component end-to-end
— `procedures()` returns the 10 `wasmos.chronos.*` definitions ADR-0015
§Rollout S3 promises, and `invoke("list-jobs", ...)` round-trips
through the guest's in-memory store.

Full context:
- [`crates/wasmos-chronos-guest/README.md`](../../crates/wasmos-chronos-guest/README.md) — the guest cdylib.
- [`crates/wasmos-chronos-admin-client/README.md`](../../crates/wasmos-chronos-admin-client/README.md) — the host-side client, including the `ProviderClient` shape this harness exercises.
- [`docs/adr/ADR-0015-chronos-scheduler.md`](../../docs/adr/ADR-0015-chronos-scheduler.md) §Rollout S3 / S3b — the ADR milestone this harness closes.

Mirrors the layout + operator recipe pattern from
[`tests/e2e-audit-wasm/`](../e2e-audit-wasm/) and
[`tests/e2e-wasm32/`](../e2e-wasm32/) — if you have worked with either
of those harnesses, this one has the same `Cargo.toml` shape, the
same `host/` isolation, the same fixture-optional `#[test]`, and the
same "build twice, plug once, run once" operator flow.

## Status

**Scaffolded; the host driver + `ProviderClient` type are wired.**
The `#[test]` skips cleanly (with a diagnostic pointing at the
recipe) when the composed fixture is missing; when present it
asserts hard.

| Prerequisite                                                                     | Status                            |
|----------------------------------------------------------------------------------|-----------------------------------|
| Layout mirrors `tests/e2e-audit-wasm/`                                           | done                              |
| Host driver wires `ProviderClient::from_provider_path`                           | done                              |
| Native `cargo check` on the host                                                 | done                              |
| Chronos-guest cdylib `cargo build --target wasm32-wasip2` succeeds               | **operator, per change**          |
| Prebuilt sqlink SQLite runtime component at `~/git/sqlink/sqlite-wasm/target/…`  | **operator, one-time**            |
| `wac plug` composed fixture at `fixtures/composed.wasm`                          | **operator, per change** (below)  |

## Layout

```
tests/e2e-chronos-guest-composed/
├── Cargo.toml               # workspace root, members = [host]
├── README.md                # this file
├── host/
│   ├── Cargo.toml           # native wasmtime driver
│   ├── src/lib.rs           # fixture_path() + skip_message()
│   └── tests/smoke.rs       # the fixture-optional assertion
└── fixtures/
    ├── .gitkeep             # placeholder — composed.wasm is not committed
    └── composed.wasm        # produced locally by wac plug
```

Note: there's no `guest/` directory here — the wasm-guest under test
is `crates/wasmos-chronos-guest/`, an in-workspace crate that lives
under its own `[workspace]` root (see the top-level `Cargo.toml`
`[workspace.exclude]`).

## Build & run

### 0. Prerequisites

- `cargo` with the `wasm32-wasip2` target
  (`rustup target add wasm32-wasip2`).
- `wasm-tools` (`cargo install --locked wasm-tools`).
- `wac-cli` (`cargo install --locked wac-cli`).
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

Same substrate `tests/e2e-wasm32/` uses — if you have run that
harness locally, this step is already done.

### 2. Build the chronos-guest cdylib and componentize (per change)

```sh
cd /Users/zacharywhitley/git/wasmos-wt-chronos-e2e

cargo build \
    --manifest-path crates/wasmos-chronos-guest/Cargo.toml \
    --target wasm32-wasip2 \
    --release

wasm-tools component new \
    crates/wasmos-chronos-guest/target/wasm32-wasip2/release/wasmos_chronos_guest.wasm \
    -o crates/wasmos-chronos-guest/target/wasm32-wasip2/release/wasmos_chronos_guest.component.wasm
```

The chronos-guest cdylib is the ADR-0015 §Rollout S3 downstream
wasm-component (commit e09bf88 landed the shape baseline). See
`crates/wasmos-chronos-guest/README.md` for the deferred pieces
(persistent WitSqliteStore, real audit-provider composition,
capability enforcement, firing driver).

### 3. Compose with the sqlink runtime component

```sh
wac plug \
    --plug ~/git/sqlink/sqlite-wasm/target/wasm32-wasip2/release/\
sqlite_lib.standalone_single.component.wasm \
    crates/wasmos-chronos-guest/target/wasm32-wasip2/release/\
wasmos_chronos_guest.component.wasm \
    -o tests/e2e-chronos-guest-composed/fixtures/composed.wasm
```

`wac plug` order: plugs are applied left-to-right; `wac` resolves
transitive imports (the guest's `sqlink:wasm/high-level@0.1.0`
import is satisfied by the sqlink component's export of the same
interface). The composed component:

- **Exports** `wasmos:sql-procedure/provider@1.0.0` (the ADR-0015
  §Rollout S3 contract surface).
- **Imports** `wasi:*` — satisfied at wasmtime linker time via
  `wasmtime_wasi::p2::add_to_linker_async` inside
  `ProviderClient::from_provider_bytes`.

The world's other three primitive imports
(`wasmcm:host/core-engine@0.1.0`, `wasmos:host/timers@0.1.0`,
`sqlink:wasm/high-level@0.1.0`) are handled as follows:

- `sqlink:wasm/high-level` — plugged by the wac step above.
- `wasmcm:host/core-engine` + `wasmos:host/timers` — the shape-
  baseline chronos-guest never calls either from Rust code, so LLVM
  dead-code-eliminates the import declarations on the cdylib build.
  Verify with `wasm-tools component wit
  fixtures/composed.wasm` after composition.

### 4. Run the smoke

```sh
cargo test \
    --manifest-path tests/e2e-chronos-guest-composed/host/Cargo.toml \
    -- smoke_composed_chronos_roundtrip
```

No `--ignored` needed: the test is fixture-optional and returns
cleanly (with a diagnostic pointing at this recipe) when the
composed `.wasm` is absent. When the fixture exists, the assertions
are hard.

## What the smoke actually asserts

Baseline (always, if the fixture exists):

1. The composed component loads and instantiates cleanly through
   `ProviderClient::from_provider_path`.
2. `procedures()` returns exactly 10 `wasmos.chronos.*` definitions
   — matches the native
   `wasmos_chronos::procedures::ChronosProcedureProvider::procedures()`
   source of truth.
3. The 10 procedure names are exactly the ADR-0015 §Rollout S3
   surface: create-job, update-job, get-job, list-jobs, pause-job,
   resume-job, delete-job, trigger-now, list-occurrences,
   cancel-execution.
4. `invoke("list-jobs", vec![], ctx)` returns
   `ProcedureResult::Rows(vec![])` — proves the whole guest → native
   `InMemoryStore` → back path survived intact (empty list on a
   fresh in-memory store).

Deferred (once ADR-0015 §Rollout S3 follow-ups land):

- Round-trip a `create-job` then a `list-jobs` and assert on the
  single row — needs a canned `JobSpec` JSON. Not on the
  shape-baseline critical path; the current assertion proves the
  dispatch pipe is intact.
- Cross-check `invoke("get-job", &[uuid])` against a
  known-non-existent uuid and assert on `AdminError::NotFound`.

## Native-only checks that don't need the fixture

```sh
cargo check --manifest-path tests/e2e-chronos-guest-composed/Cargo.toml
```

This checks the host driver + `ProviderClient` wiring + the
wasmtime plumbing on native. It does NOT descend into
`crates/wasmos-chronos-guest/` (which lives in its own workspace and
targets wasm32-wasip2) and does NOT attempt the wasm32 compile.
Useful as a smoke-check that the host bindgen + Cargo.toml + wit
path all still line up.
