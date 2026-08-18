# `wasmos-chronos-guest`

ADR-0015 §Rollout S3 downstream wasm-component for Chronos.

Ships a `wasm32-wasip2` cdylib that satisfies the
`wasmos:chronos/chronos-admin@0.1.0` WIT world
(`wit/deps/wasmos-chronos/chronos-admin.wit` at the repo root):
exports `wasmos:sql-procedure/provider@1.0.0`, imports
`wasmcm:host/core-engine`, `wasmos:host/timers`,
`sqlink:wasm/high-level`, and `wasmos:audit/audit`. The wrapper
world additionally imports `wasi:cli/environment@0.2.0` — used only
to read the store-path env var described under
[Configuration](#configuration). Every wasi-preview2 host ships
`wasi:cli/environment` so this is not a real composition burden.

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

The world's imports must be supplied by peer components in the
final composition graph:

| Import | Producer |
|---|---|
| `wasmcm:host/core-engine@0.1.0` | Runtime host (native adapter — `crates/adapter-wasm-cm/`) |
| `wasmos:host/timers@0.1.0` | Runtime host (`src/lib.rs` timers Host impl) |
| `sqlink:wasm/high-level@0.1.0` | `../sqlink/sqlite-wasm/lib/` component (WAL-less on wasm32 per `docs/design/chronos-wasm32-status.md`). Actively consumed by `WitSqliteStore` — an unopenable database traps the first invocation. |
| `wasmos:audit/audit@0.1.0` | `crates/wasmos-audit-provider/` cdylib composed via `wac plug`. Actively consumed by `WitAuditSink` on every ADR-0015 §Consequences lifecycle emission. |
| `wasi:cli/environment@0.2.0` | Runtime host (standard WASI Preview 2 interface). Read once at first-invoke for `WASMOS_CHRONOS_STORE_PATH`; an empty environment collapses to the `:memory:` default. |

Example composition sketch (illustrative — actual invocation lives
in the downstream runtime bootstrap):

```sh
wac plug \
    --plug wasmos-audit-provider.component.wasm \
    chronos-guest.component.wasm \
    -o chronos-guest.plugged-audit.wasm
# Then plug sqlink, timers, core-engine similarly.
```

## Configuration

The guest reads one env var at first-invoke to pick its SQLite
database:

| Variable | Default | Meaning |
|---|---|---|
| `WASMOS_CHRONOS_STORE_PATH` | `:memory:` | Path handed to `sqlink:wasm/high-level.new` when opening the store. `:memory:` produces a fresh in-memory database bound to this component instance's lifetime — same behavior surface as the pre-swap `InMemoryStore` for tests + unconfigured composes. Any other value is interpreted per the sqlink runtime's filesystem semantics; production compositions typically point this at a `wasi:filesystem`-preopened path so state survives instance restarts. |

Value-import semantics per WASI Preview 2 §env — the guest calls
`wasi:cli/environment.get-environment()` once at first-invoke and
never again. The host must have the env var set on the component
instance *before* the first exported provider call.

## Wiring status

Two of the three shape-baseline deferrals (see git log for the
`e09bf88` landing) are closed here:

- **Persistence.** `WitSqliteStore` replaces `InMemoryStore` — see
  the [Configuration](#configuration) section above for the env-var
  contract. The `sqlink:wasm/high-level` import wired at the
  shape-baseline landing is now consumed end-to-end; a composition
  that supplies a real sqlink backend (with a filesystem preopen)
  gets a persistent store across instantiations.
- **Audit.** `WitAuditSink` replaces `NullAuditSink`. Every audit
  event `ChronosProcedureProvider` records — the four ADR-0015
  §Consequences lifecycle points (create-job, update-job, delete-job,
  revocation-triggered blocking) — forwards through the imported
  `wasmos:audit/audit.append`. A `wac plug` graph that supplies the
  `wasmos-audit-provider` cdylib routes those records into the
  secure-log substrate; a graph that leaves the audit import
  unsatisfied fails at compose time (never at first-invoke).

Deliberately still deferred:

- **Capability enforcement.** `CapabilityChecker` unset — every
  dispatch passes the (missing) gate. The WIT interface this
  landing depends on (ADR-0021's
  `wasmos:host/capability-authority.check(...)`) was unwound in
  `38175cd` alongside the wasmos-secure-log-admin removal, so there
  is no upstream WIT to vendor for it today. When ADR-0021 re-lands
  (or an equivalent guest-facing check surface ships), a
  `WitCapabilityChecker` slots into `install_all`'s `checker`
  option and calls through to it. Until then the guest matches the
  shape-baseline posture at the enforcement seam.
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

## End-to-end harness

[`tests/e2e-chronos-guest-composed/`](../../tests/e2e-chronos-guest-composed/)
drives this cdylib end-to-end through
`wasmos-chronos-admin-client::ProviderClient` against a `wac
plug`-composed `.wasm` (chronos-guest ⊕ sqlink SQLite runtime
component). The `smoke_composed_chronos_roundtrip` test asserts:

1. The composed component loads and instantiates cleanly.
2. `procedures()` returns exactly the 10 `wasmos.chronos.*`
   definitions listed under §"Method coverage" above.
3. `invoke("list-jobs", vec![], ctx)` round-trips through the
   guest's `InMemoryStore` and returns `Rows(vec![])` on a fresh
   instance.

Fixture-optional — the test skips cleanly (with a recipe pointer)
when the composed `.wasm` is missing. See that harness's README for
the full build + composition recipe.

## Related

- `docs/adr/ADR-0015-chronos-scheduler.md` §Rollout S3 — the ADR
  milestone this crate closes.
- `crates/wasmos-chronos/` — the native
  `ChronosProcedureProvider` this guest forwards to.
- `crates/wasmos-chronos-admin-client/` — the host-side client that
  loads a composed `.wasm` satisfying this crate's world. Ships two
  client shapes: `ChronosAdminClient` (full-linker path, embedder
  wires primitive imports) and `ProviderClient` (pre-composed path,
  the wasi-only linker path the E2E harness uses).
- `tests/e2e-chronos-guest-composed/` — the fixture-optional
  end-to-end harness driving this cdylib through `ProviderClient`.
- `crates/wasmos-audit-provider/` — the sibling cdylib the follow-up
  composition plugs into the `wasmos:audit/audit` import.
- `docs/design/chronos-wasm32-status.md` — the wasm32 posture the
  parent `wasmos-chronos` crate's target-gated deps document.
