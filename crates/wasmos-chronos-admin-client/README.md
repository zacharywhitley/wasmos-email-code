# wasmos-chronos-admin-client

Rust host-side client for the `wasmos:chronos/chronos-admin` WIT
world — ADR-0015 §Rollout S3b.

Wraps `wasmtime::component::bindgen!` against a vendored copy of
`wit/deps/wasmos-chronos/chronos-admin.wit` so external Rust
callers — CLI tooling, control-plane services, integration test
harnesses — can drive a compiled chronos-admin `.wasm` component's
exported `wasmos:sql-procedure/provider@1.0.0` interface with typed
arguments and results, without going through the `CALL
wasmos.chronos.*(...)` SQL dispatch path.

## When to use this crate vs the SQL CALL path

Two ways for a Rust caller to reach Chronos exist:

1. **`CALL wasmos.chronos.*(...)`** via the wasmos SQL service.
   Central capability enforcement runs in the SQL service; audit +
   correlation-id plumbing is standard; the SQL surface stays stable
   across the native → wasm swap. Use this for anything a real
   application does.
2. **This crate.** Talk to the wasm-component chronos-admin directly,
   bypassing the SQL service. Use this for:
   - CLI tooling that ships the chronos-admin `.wasm` and does not
     want to boot a full wasmos-runtime just to schedule a job.
   - Control-plane services that already own a `wasmtime::Engine`
     and want to call chronos-admin as one component among many.
   - Integration test harnesses that pin the chronos-admin
     component under test to a specific `.wasm` build.

The two paths share the same `wasmos:sql-procedure/provider@1.0.0`
export ABI. Every check the SQL service ordinarily performs before
calling `provider.invoke` (central capability check, audit
correlation) becomes the direct caller's responsibility on this
path — the client does not re-implement them.

## Bindgen shape: wasmtime host-side, not `wit-bindgen` guest

`wit-bindgen::generate!` produces GUEST bindings — Rust code that
a wasm-component compiled to `wasm32-wasip2` uses to satisfy its
imports and export its exports.
[`crates/wasmos-audit-provider/`](../wasmos-audit-provider/) is
the canonical guest-side example in this workspace: it targets
`wasm32-wasip2`, links `wit-bindgen 0.44`, and emits a `cdylib`.

This crate is the OPPOSITE end of the same contract. It:

- compiles to a native target (`rlib`),
- links `wasmtime`,
- loads a `.wasm` component from disk / memory and CALLS INTO its
  exports from Rust.

The bindgen expansion is `wasmtime::component::bindgen!` — same
macro `src/admission.rs` (`AdmissionController`) and
`src/configuration.rs` (`resolve_configuration_from_component_bytes`)
use, wired against a different world.

## Two client shapes: full-linker vs pre-composed

Two client types live in this crate, keyed to the two ways an
embedder loads a chronos-guest `.wasm`:

| Client                                                | Imports the linker resolves         | Loaded `.wasm` shape                                                              |
| ----------------------------------------------------- | ----------------------------------- | ---------------------------------------------------------------------------------- |
| `ChronosAdminClient` (root [`lib.rs`](src/lib.rs))    | Everything the world declares       | Raw chronos-guest cdylib (imports unsatisfied — the embedder wires them)          |
| `ProviderClient` ([`provider.rs`](src/provider.rs))   | `wasi:*` only                       | Composed graph (`wac plug` output — `sqlink:wasm/high-level`, etc. already resolved) |

The full-linker path is the general-purpose escape hatch: an
embedder that already owns a `wasmtime::Engine` (a control-plane
service; the wasmos-runtime itself; a test harness) and can supply
real host impls for the three primitive imports uses
`ChronosAdminClient`. The pre-composed path is the CLI / smoke-test
canonical flow: the operator has already run `wac plug` against
sibling primitive-substrate components, so the client just needs
wasi on the linker. See
[`tests/e2e-chronos-guest-composed/`](../../tests/e2e-chronos-guest-composed/)
for the fixture-optional end-to-end harness driving `ProviderClient`
against a composed chronos-guest.

## Prerequisite: a real chronos-guest `.wasm` component

The chronos-admin world exports
`wasmos:sql-procedure/provider@1.0.0` and imports
`wasmcm:host/core-engine@0.1.0`, `wasmos:host/timers@0.1.0`, and
`sqlink:wasm/high-level@0.1.0`. The
[`wasmos-chronos-guest`](../wasmos-chronos-guest/) cdylib (commit
`e09bf88` landed the shape baseline) is the wasm-component that
satisfies this world; compose it with the sqlink SQLite runtime
component via `wac plug` to produce the `.wasm` a client loads.

Every external Rust consumer (CLI tooling, control-plane services,
integration test harnesses) targets one of the two public surfaces
above.

Unit tests cover the compile-check pathway + the provider-missing
diagnostic surface; the end-to-end round-trip lives in
[`tests/e2e-chronos-guest-composed/`](../../tests/e2e-chronos-guest-composed/)
and is fixture-optional (skips cleanly when the composed `.wasm` is
not on disk).

## World imports the caller must satisfy

The `chronos-admin` world imports three interfaces the caller wires
into the `wasmtime::component::Linker` before
`ChronosAdminClient::instantiate` runs:

| Import                              | Where to source the impl                                  |
| ----------------------------------- | ---------------------------------------------------------- |
| `wasmcm:host/core-engine@0.1.0`     | `crates/adapter-wasm-cm/` or `crates/host-wamr/`           |
| `wasmos:host/timers@0.1.0`          | Trivial to implement over `std::time::Instant` + tokio     |
| `sqlink:wasm/high-level@0.1.0`      | `~/git/sqlink` — host-side SQLite implementation           |

This crate SHIPS NO DEFAULT IMPLS for those imports on purpose —
wiring them is embedder-specific (which SQLite path, which
core-engine, which clock source) and pulling `sqlink` +
`adapter-wasm-cm` into this crate would balloon the compile graph.
The generated `Host` traits + `add_to_linker` helpers are re-exported
from `crate::bindings` for callers that need to reach the raw
bindgen output.

## Build

```sh
cargo check --manifest-path crates/wasmos-chronos-admin-client/Cargo.toml
cargo test  --manifest-path crates/wasmos-chronos-admin-client/Cargo.toml
```

The crate has its own `[workspace]` root (see `Cargo.toml`), so it
is EXCLUDED from the top-level `cargo build --workspace` walk — the
top-level `Cargo.toml`'s `exclude` array carries the entry with the
same rationale as `crates/wasmos-audit-provider/`.

## Example — full-linker path (`ChronosAdminClient`)

```rust
use wasmos_chronos_admin_client::{AdminError, ChronosAdminClient, ClientBuilder};
use wasmtime::{Config, Engine, Store};
use wasmtime::component::{Component, Linker};

async fn run(component_bytes: &[u8]) -> Result<(), AdminError> {
    // Caller-owned state type. The three imported host interfaces
    // (core-engine / timers / sqlink) get their `Host` trait impls
    // on this type.
    struct MyHost { /* wasi ctx, sqlink handle, timers ctx */ }

    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg).map_err(AdminError::Instantiate)?;
    let component = Component::from_binary(&engine, component_bytes)
        .map_err(AdminError::Instantiate)?;

    // Caller-side linker wiring. See "World imports the caller must
    // satisfy" above.
    let linker: Linker<MyHost> = Linker::new(&engine);

    let client = ClientBuilder::new(engine, component, linker).build();
    let state = MyHost { /* ... */ };
    let mut store = Store::new(client.engine(), state);

    // `call_procedures` and `call_invoke` return the provider's
    // typed results; `AdminError` projects the `procedure-error`
    // variants alongside instantiate / trap failures.
    let _procs = client.call_procedures(&mut store).await?;
    Ok(())
}
```

## Example — pre-composed path (`ProviderClient`)

```rust,ignore
use wasmos_chronos_admin_client::provider::{
    empty_context, ProviderClient, ProviderError,
};
use wasmos_chronos_admin_client::ProviderHostState;

async fn run(composed_wasm_path: &str) -> Result<(), ProviderError> {
    // Load a pre-composed .wasm — the loader wires wasi:* on the
    // linker and expects every other import satisfied inside the
    // composed graph (via `wac plug` against the sqlink runtime
    // component; core-engine + timers typically get LLVM-DCE'd on
    // the shape-baseline chronos-guest build).
    let client = ProviderClient::from_provider_path(composed_wasm_path)?;
    let mut store = client.new_store(ProviderHostState::inherit_stdio());

    // Catalog + a read-only round-trip. `list-jobs` on a fresh
    // in-memory store returns `Rows(vec![])`.
    let procs = client.procedures(&mut store).await?;
    assert_eq!(procs.len(), 10); // 10 wasmos.chronos.* procedures

    let ctx = empty_context("example-corr-id");
    let _result = client.invoke(&mut store, "list-jobs", &[], &ctx).await?;
    Ok(())
}
```

## Related

- `wit/deps/wasmos-chronos/chronos-admin.wit` — the upstream WIT
  contract this crate binds to (vendored under
  `wit/chronos-admin-world/deps/` here).
- `docs/adr/ADR-0015-chronos-scheduler.md` §Rollout — S3 lands the
  wasm-component variant; S3b (this crate) lands the Rust client
  for it.
- `crates/wasmos-audit-provider/` — the guest-side sibling
  pattern; that crate SATISFIES a WIT world, this one CONSUMES one.
- `src/admission.rs` + `src/configuration.rs` — the two in-workspace
  precedents for `wasmtime::component::bindgen!`-based host-side
  clients that load a `.wasm` component and drive its exports.
