# wasmos-audit wasm32 end-to-end integration harness

Scaffolding for the smoke test that proves the `wasmos-audit-provider`
component + a real `secure-log:log@0.1.0` runtime component + the
ADR-0018 `wasmos:host/{invocation-context,audit-scope}` host imports
actually seal ADR-0016 envelopes end-to-end. Full design in
[`docs/design/audit-e2e-wasm-harness.md`](../../docs/design/audit-e2e-wasm-harness.md).

Mirrors the layout + operator recipe pattern from
[`tests/e2e-wasm32/`](../e2e-wasm32/) (the chronos wasm32 smoke) —
if you have worked with that harness, this one has the same
`Cargo.toml` shape, the same `guest/` isolation, the same
`#[ignore]`-gated `#[test]`, and the same "build twice, plug once,
run once" operator flow.

## Status

**Scaffolded; one operator prerequisite + one known compat gap
remain before the `#[ignore]`-gated `#[test]` starts asserting.**

| Prerequisite                                                                                     | Status                            |
|--------------------------------------------------------------------------------------------------|-----------------------------------|
| Layout mirrors `tests/e2e-wasm32/`                                                               | done                              |
| Guest world imports `wasmos:audit/audit@0.1.0` + `secure-log:log/log@0.1.0`                      | done                              |
| Host driver wires ADR-0018 `wasmos:host/{invocation-context,audit-scope}` via `wasmos-runtime`   | done                              |
| `secure-log-component` world exports `secure-log:log/{log,encoder}@0.1.0`                        | verified (see design doc)         |
| Prebuilt `~/git/secure-log/dist/secure-log-file.wasm` exists                                     | verified (2026-08-03)             |
| Guest cdylib `cargo build --target wasm32-wasip2` succeeds                                       | **operator, per change**          |
| `wac plug` composed fixture at `fixtures/composed.wasm`                                          | **operator, per change** (below)  |
| WASI-version alignment across the three components (0.2.0 vs 0.2.9)                              | **known gap** (see design doc)    |

## Layout

```
tests/e2e-audit-wasm/
├── Cargo.toml               # workspace root, members = [host]
├── README.md                # this file
├── host/
│   ├── Cargo.toml           # native wasmtime driver
│   ├── src/lib.rs           # fixture_path() + skip_message() + LOG_PATH_ENV
│   └── tests/smoke.rs       # the #[ignore]-gated assertion
├── guest/
│   ├── Cargo.toml           # OWN workspace root — see file header
│   ├── src/lib.rs           # smoke.run() implementation
│   └── wit/
│       ├── world.wit        # smoke-world (imports audit + secure-log,
│       │                    # exports smoke.run)
│       └── deps/
│           ├── wasmos-audit/audit.wit  # vendored from crates/wasmos-audit-provider/wit/deps/
│           └── secure-log/log.wit      # vendored from crates/wasmos-audit-provider/wit/deps/
└── fixtures/
    ├── .gitkeep             # placeholder — composed.wasm is not committed
    └── composed.wasm        # produced locally by wac plug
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

### 1. Build the audit-provider cdylib and componentize

```sh
cd /Users/zacharywhitley/git/wasmos-wt-audit-e2e-wasm

cargo build \
    --manifest-path crates/wasmos-audit-provider/Cargo.toml \
    --target wasm32-wasip2 \
    --release

wasm-tools component new \
    crates/wasmos-audit-provider/target/wasm32-wasip2/release/wasmos_audit_provider.wasm \
    -o crates/wasmos-audit-provider/target/wasm32-wasip2/release/wasmos_audit_provider.component.wasm
```

### 2. Build the guest cdylib and componentize (per change)

```sh
cargo build \
    --manifest-path tests/e2e-audit-wasm/guest/Cargo.toml \
    --target wasm32-wasip2 \
    --release

wasm-tools component new \
    tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/wasmos_audit_e2e_wasm_guest.wasm \
    -o tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/wasmos_audit_e2e_wasm_guest.component.wasm
```

### 3. Compose with the audit-provider and secure-log runtime

```sh
wac plug \
    --plug crates/wasmos-audit-provider/target/wasm32-wasip2/release/wasmos_audit_provider.component.wasm \
    --plug ~/git/secure-log/dist/secure-log-file.wasm \
    tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/wasmos_audit_e2e_wasm_guest.component.wasm \
    -o tests/e2e-audit-wasm/fixtures/composed.wasm
```

`wac plug` order: plugs are applied left-to-right; `wac` resolves
transitive imports (audit-provider's `secure-log:log/*` imports get
satisfied by the second plug). The composed component:

- **Exports** `wasmos:audit-e2e-wasm-guest/smoke.run() -> result<string, string>`
- **Imports** `wasi:*` + `wasmos:host/invocation-context@0.1.0` +
  `wasmos:host/audit-scope@0.1.0` (both satisfied at wasmtime linker
  time via `wasmos_runtime::host_invocation::add_to_linker`)

### 4. Run the smoke

```sh
cargo test \
    --manifest-path tests/e2e-audit-wasm/host/Cargo.toml \
    -- --ignored smoke_wasm_audit_roundtrip
```

The `#[ignore]` is there because the composed fixture is not
guaranteed to exist on a clean checkout. Without `--ignored`, plain
`cargo test` runs the harness with zero tests (intentional — CI
doesn't fail on missing prerequisites; the `--ignored` invocation is
a positive opt-in that says "the fixture is here, please assert on
it").

## What the smoke actually asserts

Inside the composed component (guest ⊕ wasmos-audit-provider ⊕
secure-log-file):

1. `secure-log:log/log.open("/scratch/audit.log")` — initializes
   the file-backed store the audit-provider will forward appends to.
   Path is picked by the host via the `WASMOS_AUDIT_LOG_PATH` env
   var pointed at a per-test tempdir preopen (see
   `host/tests/smoke.rs`).
2. Three `wasmos:audit/audit.append(event)` calls covering all three
   `outcome` arms:
   - `chronos.job.create` with `outcome = success`
   - `capability-authority.grant.create` with `outcome = failure`
   - `kv.key.delete` with `outcome = denied`

   Each call flows guest → audit-provider → CBOR-encode ADR-0016
   envelope → forward to `secure-log:log/log.append` with
   `payload_encoding = "wasmos-audit-cbor-v1"`.

3. Guest returns `Ok("audit ok: 3 events sealed")`.

The native host then:

4. Asserts `smoke.run()` returned `Ok(_)` starting with `"audit ok:"`.
5. Asserts the JSONL file at `<tempdir>/audit.log` exists.
6. Asserts the file contains at least 3 occurrences of the
   `wasmos-audit-cbor-v1` payload-encoding tag (one per sealed
   record).

## Known compatibility gap

The `wasmos-audit-provider` crate vendors `wasi:random@0.2.0`
(`crates/wasmos-audit-provider/wit/deps/wasi-random/random.wit`
line 1: `package wasi:random@0.2.0;`) while
`secure-log-file.wasm` was built against `wasi:*@0.2.9`
(verified via `wasm-tools component wit`). `wac plug` may reject
the graph on version-mismatch grounds even though the interface
shapes are identical between minor versions.

Two follow-ups:

- **Preferred**: re-vendor `wasi:random` in the audit-provider under
  version `0.2.9`, matching the rest of the secure-log stack. A
  one-line package header edit + a smoke re-run.
- **Fallback**: land a WIT-adapter pass that lifts audit-provider's
  wasi:random imports to 0.2.9 without touching the crate itself.

## Native-only checks that don't need the fixture

```sh
cargo check --manifest-path tests/e2e-audit-wasm/Cargo.toml
```

This checks the host driver + its wasmtime plumbing + the
`wasmos-runtime` dep on native. It does NOT descend into `guest/`
(which lives in its own workspace) and does NOT attempt the wasm32
compile. Useful as a smoke-check that the host bindgen + Cargo.toml
+ wit path all still line up.

Guest-side:

```sh
cargo check --manifest-path tests/e2e-audit-wasm/guest/Cargo.toml \
    --target wasm32-wasip2
```
