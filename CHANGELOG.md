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

[Unreleased]: https://github.com/tegmentum/wasmos/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/tegmentum/wasmos/releases/tag/v0.1.0
