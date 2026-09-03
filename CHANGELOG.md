# Changelog

All notable changes to the wasmos runtime-abstraction crates
(`wasmos-runtime-api`, `wasmos-runtime-api-macros`,
`wasmos-runtime-wasmtime-v48`, `wasmos-runtime-wasmtime-edge`,
`wasmos-runtime-wasmtime-v46`, `wasmos-runtime-wamr`,
`wasmos-runtime-select`, `wasmos-runtime-conformance`).

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
this project uses [SemVer](https://semver.org/) and is pre-1.0, so
0.y.z minor bumps may break API.

## [Unreleased]

## [0.3.2] — 2026-09-03

Patch-level vendored-dep sync. No API changes.

### Changed

- Vendored `sys-compose/plan.wit` (both `wit/deps/sys-compose/` and
  `wit-latest/deps/sys-compose/`) refreshed against upstream
  `webassembly-component-orchestration` v0.2.0 + `consumer-id`
  follow-up. The `import-binding` record now carries
  `rename: option<string>` and `consumer-id: option<component-id>`
  so a future wit-bindgen regeneration stays in sync with the
  canonical WIT. No code impact — wasmos does not construct
  `ImportBinding` directly.

## [0.3.1] — 2026-09-03

Patch-level fix on the v48 adapter's data-copy fuel budget. No API
changes; additive to v0.3.0.

### Changed

- **`wasmos-runtime-wasmtime-v48`**: `Store::set_hostcall_fuel`
  raised to `usize::MAX` in `Runtime::instantiate`. Wasmtime 48
  defaults the component-model per-hostcall data-copy budget to
  128 MiB, which trips on every AI-inference workload carrying
  model bytes across the guest→host boundary in a single
  `session::load` (Piper voices ~60 MiB, ONNX/OpenVINO hundreds of
  MiB, LLM weights GB-scale). Empirically even 1 GiB proved
  insufficient for a 60 MiB Piper model — the component-model call
  machinery consumes fuel at some multiple of the payload; the
  exact ratio is a follow-up. Setting `usize::MAX` takes the DoS
  guard off the critical path without weakening real limits;
  hostcall fuel is a byte-copy budget, not a compute or memory
  limit. Hard caps live in `effective_limits.memory_bytes` and the
  epoch deadline.

Closes follow-up G from the org-wide dep-discipline arc — the
concrete concern (nomic embed-e5 + inflect piper voices tripping
the wasmtime-48 default fuel) is addressed at the adapter level
without needing a new `ExecutionContext::with_hostcall_fuel(u64)`
consumer knob.

## [0.3.0] — 2026-09-02

Retires the wasmtime bindgen path on `wasmos-artifact-service-host`.
The abstraction handler landed in v0.2.0 is now the sole shipped
satisfier shape. Breaking for direct consumers of the wasmtime path;
consumers on `tag = "v0.2.x"` continue to build unchanged.

### Breaking changes

- **`wasmos-artifact-service-host`**: the wasmtime bindgen surface
  is deleted. Removed items:
  - `wasmos_artifact_service_host::add_to_linker`
  - `wasmos_artifact_service_host::HostArtifactServiceCtx`
  - `wasmos_artifact_service_host::HostArtifactServiceData`
  - The `host::artifact_service::service::{Host, HostArtifact,
    ArtifactError, ArtifactManifest}` bindgen module and its
    re-exports.

  Consumers on a raw wasmtime `Linker<S>` reach for the abstraction
  handler and the v48 adapter's escape-hatch bridge instead:

  ```rust
  use std::sync::Arc;
  use wasmos_artifact_service_host::{
      FsRootBackend,
      abstraction::{HostArtifactServiceHost, INTERFACE_NAME},
  };
  use wasmos_runtime_api::SyncHostCall;
  use wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call;

  let handler: Arc<dyn SyncHostCall> = Arc::new(
      HostArtifactServiceHost::new(FsRootBackend::new(root)),
  );
  install_host_call::<HostState>(
      &engine, &mut linker, &component, INTERFACE_NAME, handler,
  )?;
  ```

  Consumers on the ADR-0029 abstraction pipeline continue to call
  `HostArtifactServiceHost::new(backend).install_on(imports)` as
  they did in v0.2.0 — that path is unchanged. See cognition's
  `wasi-nn-native-host` for a worked raw-wasmtime example.

### Changed

- **`wasmos-artifact-service-host`**: `ArtifactError` and
  `ArtifactManifest` are now standalone Rust structs at the crate
  root (`wasmos_artifact_service_host::ArtifactError`,
  `wasmos_artifact_service_host::ArtifactManifest`), carrying the
  `#[derive(WitVariant / WitRecord)]` derives the abstraction
  dispatch needs. Through v0.2.x these names resolved to the
  wasmtime-bindgen-generated types (with parallel derives-carrying
  mirrors in the `abstraction` module + `From` impls between the
  two). With bindgen retired, the mirror types are promoted to be
  the canonical types; the `abstraction` module re-exports them
  under the same names for source compatibility with v0.2.x
  callers that named them `abstraction::ArtifactError` /
  `abstraction::ArtifactManifest`. Wire shape is unchanged.
- **`wasmos-artifact-service-host`**: `HostArtifactServiceBackend`
  trait signatures now return the canonical crate-root types
  directly (previously the bindgen-generated same-named types).
  Downstream backend impls compile unchanged in the common case
  (the WIT-facing shape is identical).

### Removed

- `wasmtime` dep from `wasmos-artifact-service-host`. The crate is
  now wasmtime-free; only `anyhow` + `wasmos-runtime-api` remain in
  its non-dev graph.

## [0.2.1] — 2026-09-02

Patch-level dep bump. No API changes, no consumer-visible surface
changes.

### Changed

- Workspace wasmtime + wasmtime-wasi pins bumped from `48.0.0` to
  `48.0.1`. Same-major patch; the v48 adapter's Runtime + Instance
  behaviour is unchanged. Consumers on the abstraction path
  transparently pick up the patch when they upgrade the tag pin.

## [0.2.0] — 2026-09-02

Ships the two abstraction-side additions consumers need for the
ADR-0029 cognition port arc (`crates/*-wasmos-linked` migration).
Additive on top of v0.1.0 — no consumer built against v0.1.0
breaks; a bump to `tag = "v0.2.0"` is opt-in for consumers that
want the new leaf crate + the artifact-service abstraction path.

### Added

- **`wasmos-provider-manifest`** (new leaf crate) — wasm-custom-
  section parser (`parse_manifest_from_wasm`) + one-shot boot
  pipeline (`resolve_from_wasms`) + `BootError` + resolver-type
  re-exports. Extracted from the umbrella `wasmos-runtime::boot`
  module so consumers on the abstraction path (which is wasmtime-
  free) can walk a provider manifest without depending on the
  whole umbrella + its wasmtime pin. The umbrella `boot::` module
  is a thin re-export shim for backward compatibility — every
  historical `wasmos_runtime::boot::*` import continues to resolve.
- **`wasmos-artifact-service-host::abstraction`** — abstraction-
  side satisfier for `host:artifact-service/service@0.2.1` via
  `wasmos_runtime_api::SyncHostCall`. Sibling to the crate's
  existing wasmtime-bindgen path (`add_to_linker`), which stays
  intact for consumers driving raw wasmtime. Both entry points
  wrap the same `HostArtifactServiceBackend` trait; a backend
  impl (`FsRootBackend`, custom OCI, in-memory) plugs into either
  side identically. Register via
  `HostArtifactServiceHost::new(backend).install_on(imports)` in
  the chained-imports style ducklink + girder already use.

### Changed

- Umbrella `wasmos-runtime/src/boot.rs` shrunk from 321 LOC to a
  32-line re-export shim over the new leaf crate. Zero call-site
  changes required at any downstream consumer.

## [0.1.0] — 2026-09-02

First tagged release of the ADR-0029 runtime-abstraction surface.

Consumers can now pin to a tag instead of a git rev:

```toml
wasmos-runtime-api           = { git = "https://github.com/tegmentum/wasmos", tag = "v0.1.0" }
wasmos-runtime-wasmtime-v48  = { git = "https://github.com/tegmentum/wasmos", tag = "v0.1.0" }
```

### Highlights of the v0.1.0 shape

- **`wasmos-runtime-api`** — engine/instance-agnostic runtime facade
  (`Runtime`, `CompiledComponent`, `Instance`, `ExecutionContext`,
  `RuntimeConfig`, `RuntimeError`, `HostImports`) that consumers
  program against. No `wasmtime::*` types on the consumer surface.
- **`ExecutionContext`** — per-instantiation state: memory limit,
  execution deadline, host imports, and (new in this release)
  `consumer_state` + `epoch_callback` for consumers that need
  actor/host state visible to host-call sites and periodic
  preemption respectively.
- **`HostImports`** — typed host-call routing built on the
  `#[host_iface]` and `#[host_iface(sync)]` proc-macros: mirror
  types with `#[derive(WitBridge/WitRecord/WitVariant/WitEnum)]`
  replace `wit-bindgen::bindgen!` type generation.
- **`EpochCallback`** — periodic tick primitive (`on_tick`
  returning `EpochDecision::YieldAndUpdate` or `Trap`) with an
  engine-side ticker owned by the adapter. Enables preemption
  policies such as fairness limits, liveness deadlines, and
  budget enforcement without consumer access to raw
  `wasmtime::Store::epoch_deadline_callback`.
- **`Instance::memory_limit_tripped()`** — first-class signal
  consumers read after a failed `call_export{,_handle}` to
  distinguish memory-limit traps from generic guest traps
  without walking the wasm backtrace. Works for any guest
  language, not just Rust.
- **`RuntimeConfig::epoch_tick_period`** — configurable engine
  epoch-tick cadence (default: no ticker).
- **Two wasmtime adapters** shipping in parity:
  - `wasmos-runtime-wasmtime-v48` — the LTS-channel adapter
    (wasmtime 48.x, tracks the current LTS line).
  - `wasmos-runtime-wasmtime-edge` — the edge-channel adapter
    (tracks the current wasmtime release; used by consumers
    validating upstream changes ahead of the LTS bump).
- **`wasmos-runtime-select`** — feature-gated re-export crate
  that lets consumers depend on one adapter selected at build
  time (default: `wasmtime-lts`).
- **`wasmos-runtime-conformance`** — differential-testing
  harness that runs the shared conformance suite against
  two adapters and diffs check-by-check; used to validate
  wasmtime upgrades and edge-adapter promotion.

### Consumers currently on the abstraction

- girder (all four actor types: turn, tvm-turn, loop, control)
- tvm-wasm (Phase D2 landed)
- wasm-continuity (`wasm-continuity-preemption-wasmos`)
- wasm-cm (differential harness, `--features wasmos-backed`)

Consumers currently git-rev-pinned to pre-v0.1.0 wasmos
snapshots (datalink, ducklink, sqlink) will migrate to
`tag = "v0.1.0"` at their peers' cadence.

### Reference material

- ADR-0028 — host artifact service
- ADR-0029 — wasmos runtime abstraction (this release closes
  the D1 wholesale-adoption arc)
- `docs/design/runtime-abstraction/state-of-the-abstraction.md`
  — living map of what's landed, what's in flight, and which
  consumer owns each remaining migration.

[Unreleased]: https://github.com/tegmentum/wasmos/compare/v0.3.2...HEAD
[0.3.2]: https://github.com/tegmentum/wasmos/releases/tag/v0.3.2
[0.3.1]: https://github.com/tegmentum/wasmos/releases/tag/v0.3.1
[0.3.0]: https://github.com/tegmentum/wasmos/releases/tag/v0.3.0
[0.2.1]: https://github.com/tegmentum/wasmos/releases/tag/v0.2.1
[0.2.0]: https://github.com/tegmentum/wasmos/releases/tag/v0.2.0
[0.1.0]: https://github.com/tegmentum/wasmos/releases/tag/v0.1.0
