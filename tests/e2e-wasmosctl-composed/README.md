# wasmosctl composed-provider end-to-end harness

Scaffolding for the smoke test that proves the
`wasmos-secure-log-admin` cdylib provider component composes cleanly
with a real `secure-log:log@0.1.0` runtime component and round-trips
control-plane operations end-to-end through
`wasmosctl::AuditClient`.

Mirrors the layout + operator recipe pattern from
[`tests/e2e-audit-wasm/`](../e2e-audit-wasm/) (the write-path smoke)
— if you have worked with that harness, this one has the same
`Cargo.toml` shape, the same fixture-optional test, and the same
"build twice, plug once, run once" operator flow.

## Status

**Scaffolded; one operator prerequisite (external `secure-log`
component) required before the `#[test]` starts asserting.**

| Prerequisite                                                                 | Status                            |
|------------------------------------------------------------------------------|-----------------------------------|
| Layout mirrors `tests/e2e-audit-wasm/`                                       | done                              |
| Provider cdylib `cargo build --target wasm32-wasip2` succeeds                | done (per-change)                 |
| `secure-log-component` world exports `secure-log:log/{log,encoder,checkpoint}@0.1.0` | verified upstream           |
| Prebuilt `~/git/secure-log/dist/secure-log-file.wasm` exists                 | operator prereq                   |
| `wac plug` composed fixture at `fixtures/composed.wasm`                      | operator, per change              |
| WASI-version alignment across the two components (0.2.0 vs 0.2.9)            | inherited caveat from sibling smoke |

## Layout

```
tests/e2e-wasmosctl-composed/
|-- Cargo.toml               # workspace root, members = [host]
|-- README.md                # this file
|-- host/
|   |-- Cargo.toml           # native driver, deps: wasmosctl
|   |-- src/lib.rs           # fixture_path() + skip_message()
|   `-- tests/smoke.rs       # the (fixture-optional) assertion
`-- fixtures/
    |-- .gitkeep             # placeholder — composed.wasm is not committed
    `-- composed.wasm        # produced locally by wac plug
```

## Build & run

### 0. Prerequisites

- `cargo` with the `wasm32-wasip2` target
  (`rustup target add wasm32-wasip2`).
- `wasm-tools` (`cargo install --locked wasm-tools`).
- `wac-cli` (`cargo install --locked wac-cli`).
- The `secure-log-file.wasm` component built in `~/git/secure-log/dist/`.
  Build via `cd ~/git/secure-log && bash scripts/build-components.sh` —
  the file-backed variant only imports WASI (no sqlite-wasm dep), so
  the smoke uses it. The SQLite variant additionally imports
  `sqlite:extension/*` and would need the sqlink SQLite engine composed
  in — out of scope for the initial smoke.

### 1. Build the admin-provider cdylib

The `wasm32-wasip2` target emits a WASI Preview 2 *component*
directly (no separate `wasm-tools component new` step needed).

```sh
cd /path/to/wasmos-runtime

cargo build \
    --manifest-path crates/wasmos-secure-log-admin/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

Inspect the produced world with `wasm-tools component wit
crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm`
— should import `secure-log:log/{log,encoder,checkpoint}@0.1.0` and
export `wasmos:secure-log/{types,control}@0.1.0` (plus standard
wasi-preview2 baggage).

### 2. Compose with the secure-log runtime

```sh
wac plug \
    --plug ~/git/secure-log/dist/secure-log-file.wasm \
    crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm \
    -o tests/e2e-wasmosctl-composed/fixtures/composed.wasm
```

The composed component:

- **Exports** `wasmos:secure-log/{types,control}@0.1.0` (byte-
  compatible with the CLI's `wasmosctl-audit-world` bindgen root).
- **Imports** `wasi:*` only (no `wasmos:host/*` — the shape baseline
  ships with no policy layer; see
  `crates/wasmos-secure-log-admin/src/lib.rs` for the ADR-0020
  §Rollout rationale).

### 3. Run the smoke

```sh
cargo test \
    --manifest-path tests/e2e-wasmosctl-composed/host/Cargo.toml \
    -- smoke_composed_provider_roundtrip
```

The smoke skips gracefully when `fixtures/composed.wasm` is absent,
so a clean checkout without the fixture produces zero failures. Once
the fixture is in place the test asserts hard.

## What the smoke actually asserts

1. **Composition loads.** `AuditClient::from_provider_path` accepts
   the composed `.wasm` and `wasmtime::component::Component::from_binary`
   succeeds.
2. **`open` round-trips.** The provider's `control.open(config)`
   forwards to `secure-log:log/log.open(config)` inside the composed
   graph. If wasi:filesystem preopens are missing the test SKIPS
   (documented — the CLI's `--provider` posture would need a
   companion `--preopen` flag, which is out of scope for this
   landing).
3. **Stream lifecycle round-trips.** `create-stream` + `list-streams`
   (both filtered and unfiltered) surface the created stream with
   the correct `{tenant, name}` decomposition — proves the provider's
   `join_stream_key` + `split_stream_key` bridge.
4. **The `LogError` → `ControlError` bridge fires.** `read-entry` on
   a bogus seqno surfaces as `AuditError::NotFound` (the
   `LogError::EntryNotFound(u64)` → `ControlError::NotFound(String)`
   arm from ADR-0020 §Vendored substrate).
5. **`stream-head` on a fresh stream is well-behaved.** Substrates
   variously return `Ok(None)` or `Err(stream-not-found)` for an
   empty stream; the test accepts either.

## Trust posture (per ADR-0020 §Load-bearing invariants #5)

The provider ships with NO policy layer today. The smoke exercises
the pass-through shape only — a caller with a grant for tenant A can
list / create / read streams under tenant B without hitting a
`not-authorized` arm. That is documented in
`crates/wasmos-secure-log-admin/src/lib.rs` and is the load-bearing
context this landing sits in.

The policy-layer follow-up (proposed ADR-0021 for a
`wasmos:host/capability-authority` sibling interface) will grow the
smoke with authorization assertions; the composed-graph shape is
byte-compatible across that landing.

## Known compatibility gap (inherited from `tests/e2e-audit-wasm/`)

The admin-provider vendors only `wasmos:secure-log@0.1.0` +
`secure-log:log@0.1.0` — the WASI baggage its wasi-preview2
component-type sections declare is whatever `wasm32-wasip2` emits by
default (currently `wasi:*@0.2.9`). If the operator's built
`secure-log-file.wasm` was built against a different WASI minor,
`wac plug` may reject the graph on version-mismatch grounds even
though the interface shapes are identical between minor versions.
Same caveat + follow-up plan as
[`tests/e2e-audit-wasm/README.md`](../e2e-audit-wasm/README.md).

## Native-only check that doesn't need the fixture

```sh
cargo check --manifest-path tests/e2e-wasmosctl-composed/Cargo.toml
```

This checks the host driver + its wasmosctl dep on native. Useful
as a smoke-check that the harness Cargo.toml + wit paths line up
without needing a composed fixture on disk.
