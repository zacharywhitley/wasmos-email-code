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

**Verified end-to-end on 2026-08-03.** The `#[test]` runs by
default and asserts on the sealed-record contents when
`fixtures/composed.wasm` is present, and prints a diagnostic
`skipping ...` line + returns cleanly on fresh checkouts (no
`~/git/secure-log/dist/secure-log-file.wasm` available). All
prerequisites below are resolved.

| Prerequisite                                                                                     | Status                            |
|--------------------------------------------------------------------------------------------------|-----------------------------------|
| Layout mirrors `tests/e2e-wasm32/`                                                               | done                              |
| Guest world imports `wasmos:audit/audit@0.1.0` + `secure-log:log/log@0.1.0`                      | done                              |
| Host driver wires ADR-0018 `wasmos:host/{invocation-context,audit-scope}` via `wasmos-runtime`   | done                              |
| `secure-log-component` world exports `secure-log:log/{log,encoder}@0.1.0`                        | verified (see design doc)         |
| Prebuilt `~/git/secure-log/dist/secure-log-file.wasm` exists                                     | verified (2026-08-03)             |
| Guest cdylib `cargo build --target wasm32-wasip2` succeeds                                       | **operator, per change**          |
| `wac compose` composed fixture at `fixtures/composed.wasm`                                       | **operator, per change** (below)  |
| WASI-version alignment across the three components                                               | resolved — audit-provider on 0.2.9 |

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

### 1. Build the audit-provider

The wasm32-wasip2 target emits a component directly — no separate
`wasm-tools component new` step is needed.

```sh
cargo build \
    --manifest-path crates/wasmos-audit-provider/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

### 2. Build the guest (per change)

```sh
cargo build \
    --manifest-path tests/e2e-audit-wasm/guest/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

### 3. Compose with the audit-provider and secure-log runtime

```sh
wac compose \
    -d secure-log:file=$HOME/git/secure-log/dist/secure-log-file.wasm \
    -d wasmos:provider=crates/wasmos-audit-provider/target/wasm32-wasip2/release/wasmos_audit_provider.wasm \
    -d wasmos:guest=tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/wasmos_audit_e2e_wasm_guest.wasm \
    -o tests/e2e-audit-wasm/fixtures/composed.wasm \
    tests/e2e-audit-wasm/fixtures/compose.wac
```

`wac compose` (rather than `wac plug`) is required because the
guest and the audit-provider BOTH import `secure-log:log/log` — a
single `wac plug` would instantiate `secure-log-file` twice, and
the guest's `log.open()` call would land on a different store than
the one the audit-provider forwards `log.append()` into. The
recipe file `fixtures/compose.wac` names one shared `secure-log`
instance and wires it into both consumers.

The composed component:

- **Exports** `wasmos:audit-e2e-wasm-guest/smoke.run() -> result<string, string>`
- **Imports** `wasi:*` + `wasmos:host/invocation-context@0.1.0` +
  `wasmos:host/audit-scope@0.1.0` (all satisfied at wasmtime
  linker time — WASI via `wasmtime_wasi::p2::add_to_linker_async`,
  the two `wasmos:host` interfaces via
  `wasmos_runtime::host_invocation::add_to_linker`)

### 4. Run the smoke

```sh
cargo test \
    --manifest-path tests/e2e-audit-wasm/host/Cargo.toml \
    smoke_wasm_audit_roundtrip
```

No `--ignored` flag needed. The test runs by default and asserts
on the sealed record contents when `fixtures/composed.wasm` is
present. On a fresh checkout without the fixture, it prints
`skipping smoke_wasm_audit_roundtrip: <recipe>` and returns
cleanly so CI passes without requiring the operator prerequisites
from steps 0-3 above.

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
   envelope → forward to `secure-log:log/log.append`. The CBOR
   bytes carry the `wasmos-audit-cbor-v1` schema (see
   `crates/wasmos-audit-provider/src/encoding.rs`
   `PAYLOAD_ENCODING_TAG`); secure-log-file stores each record
   with its backend-default `payload_encoding = "cbor"` tag
   because `secure-log:log/log.append@0.1.0` does not currently
   accept a per-record payload-encoding parameter. See "Follow-up
   for the payload-encoding tag" below.

3. Guest returns `Ok("audit ok: 3 events sealed")`.

The native host then:

4. Asserts `smoke.run()` returned `Ok(_)` starting with `"audit ok:"`.
5. Asserts the JSONL file at `<tempdir>/audit.log` exists.
6. Asserts the JSONL contains ≥3 records carrying our ADR-0018
   producer (`"producer":"wasmos.audit-e2e-wasm.guest"`, stamped
   by the runtime, not the guest — proves the invocation-scope
   handoff worked) AND exactly the three expected `event_type`s
   (proves all three outcome arms round-tripped).

## Follow-up for the payload-encoding tag

The `wasmos-audit-provider` crate's canonical CBOR encoder tags
its output with `wasmos-audit-cbor-v1`
(`crates/wasmos-audit-provider/src/encoding.rs`
`PAYLOAD_ENCODING_TAG`), but the `secure-log:log/log.append`
v0.1.0 API (see
`crates/wasmos-audit-provider/wit/deps/secure-log/log.wit`
line 167) does not accept `payload-encoding` as an argument — it
only takes `stream-id`, `event-type`, `severity`, `producer`, and
`payload`. secure-log-file therefore records each entry with its
backend-default `payload_encoding = "cbor"` tag, not the
wasmos-audit v1 tag. The smoke's stretch assertion keys off the
runtime-stamped `producer` field and the guest-supplied
`event_type` values, both of which uniquely identify our records.

Wiring the wasmos-audit tag through requires either:

- Extending `secure-log:log/log.append` with an optional
  `payload-encoding` argument and rebuilding secure-log-file
  against the updated WIT — a small change scoped to the
  secure-log crate; or
- Composing an intermediate WIT-adapter that shims the
  audit-provider's outbound `log.append` call into
  `encoder.encode-entry` with a hand-populated entry-fields
  record (which does carry `payload-encoding`).

Both are out of scope for this smoke; tracked in the design doc.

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
