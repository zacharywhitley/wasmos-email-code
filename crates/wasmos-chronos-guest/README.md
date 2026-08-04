# `wasmos-chronos-guest`

ADR-0015 §Rollout S3 downstream wasm-component for Chronos.

Ships a `wasm32-wasip2` cdylib that satisfies the
`wasmos:chronos/chronos-admin@0.1.0` WIT world
(`wit/deps/wasmos-chronos/chronos-admin.wit` at the repo root):
exports `wasmos:sql-procedure/provider@1.0.0`, imports
`wasmcm:host/core-engine`, `wasmos:host/timers`,
`sqlink:wasm/high-level`, and `wasmos:audit/audit`.

The exported provider trait forwards every call to the same
`ChronosProcedureProvider` the in-process boot path registers on
`SqlService`. The SQL contract (`CALL wasmos.chronos.*(...)`) stays
byte-identical across the native → wasm swap because the provider
surface is the contract.

## Build

```sh
cargo build \
    --manifest-path crates/wasmos-chronos-guest/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

Produces
`target/wasm32-wasip2/release/wasmos_chronos_guest.wasm` (~1.8 MB).
Wrap into a component with `wasm-tools component new` before
composition:

```sh
wasm-tools component new \
    target/wasm32-wasip2/release/wasmos_chronos_guest.wasm \
    -o chronos-guest.component.wasm
```

## Composition

The world's four imports must be supplied by peer components in the
final composition graph:

| Import | Producer |
|---|---|
| `wasmcm:host/core-engine@0.1.0` | Runtime host (native adapter — `crates/adapter-wasm-cm/`) |
| `wasmos:host/timers@0.1.0` | Runtime host (`src/lib.rs` timers Host impl) |
| `sqlink:wasm/high-level@0.1.0` | `../sqlink/sqlite-wasm/lib/` component (WAL-less on wasm32 per `docs/design/chronos-wasm32-status.md`) |
| `wasmos:audit/audit@0.1.0` | `crates/wasmos-audit-provider/` cdylib composed via `wac plug` |

Example composition sketch (illustrative — actual invocation lives
in the downstream runtime bootstrap):

```sh
wac plug \
    --plug wasmos-audit-provider.component.wasm \
    chronos-guest.component.wasm \
    -o chronos-guest.plugged-audit.wasm
# Then plug sqlink, timers, core-engine similarly.
```

## Shape baseline

This landing is the S3 endpoint per ADR-0015 §Rollout — the crate +
WIT wiring are in place and the emitted cdylib is compose-able. The
following are deliberately deferred to follow-up landings:

- **Persistence.** The provider is constructed against
  `wasmos_chronos::store::InMemoryStore`. `WitSqliteStore` (the
  `sqlink:wasm/high-level`-backed persistent store, already built
  and target-gated in the parent `wasmos-chronos` crate) drops in
  behind a config knob in a follow-up. The `sqlink:wasm/high-level`
  import is declared on the world today so the composition contract
  is already in place; the guest just doesn't consume it yet.
- **Audit.** Wired to `NullAuditSink`. A follow-up composes the
  `wasmos-audit-provider` cdylib via `wac plug` so
  `wasmos:audit/audit.append` reaches the secure-log substrate for
  the four ADR-0015 §Consequences lifecycle points (create, update,
  delete, revocation-triggered blocking).
- **Capability enforcement.** `CapabilityChecker` unset — every
  dispatch passes the (missing) gate. Real enforcement wires through
  a `wasmos:capability-authority` host import in a follow-up.
- **Firing driver.** `install_all` in `wasmos-chronos` spawns a
  planner + dispatcher + retention compactor on tokio. The
  wasm-guest form does not run those — an ambient runtime driving
  the exported `provider` trait suffices for the shape baseline.
  When Chronos moves to true wasm-component distribution (browser /
  edge deployment per ADR-0015 §5), the async firing path lives
  outside this cdylib or migrates onto `wasmos:host/timers`-based
  polling; this landing does not commit to either.

## Method coverage

Both exported functions from `wasmos:sql-procedure/provider` are
fully wired:

| Function | Status |
|---|---|
| `procedures() -> list<procedure-definition>` | Fully wired — delegates to `ChronosProcedureProvider::procedures()`, returns all 10 `wasmos.chronos.*` procedure definitions (create-job, update-job, get-job, list-jobs, pause-job, resume-job, delete-job, trigger-now, list-occurrences, cancel-execution). |
| `invoke(procedure, arguments, context) -> result<procedure-result, procedure-error>` | Fully wired — converts WIT `value` variants to native `Value`, delegates to `ChronosProcedureProvider::invoke`, converts result/error back. All 10 procedures resolve; storage lives in `InMemoryStore` for the wasm instance's lifetime. |

## Isolation pattern

Own `[workspace]` root — excluded from the top-level
`wasmos-runtime` workspace's `members = ["crates/*"]` walk (see the
top-level `Cargo.toml` `[workspace.exclude]`). Same discipline as:

- `crates/wasmos-audit-provider/` — a wasm32-wasip2 cdylib.
- `crates/wasmos-chronos-admin-client/` — the sibling
  `wasmtime::component::bindgen!` host-side client for this crate's
  world (ADR-0015 §Rollout S3b).

Deliberately does NOT depend on `wasmos-runtime` — pulling it in
would trigger a workspace-wide rebuild (wasmtime, reqwest, duckdb,
...) every time this crate compiles.

## Related

- `docs/adr/0015-chronos-scheduler.md` §Rollout S3 — the ADR
  milestone this crate closes.
- `crates/wasmos-chronos/` — the native
  `ChronosProcedureProvider` this guest forwards to.
- `crates/wasmos-chronos-admin-client/` — the host-side client that
  loads a composed `.wasm` satisfying this crate's world.
- `crates/wasmos-audit-provider/` — the sibling cdylib the follow-up
  composition plugs into the `wasmos:audit/audit` import.
- `docs/design/chronos-wasm32-status.md` — the wasm32 posture the
  parent `wasmos-chronos` crate's target-gated deps document.
