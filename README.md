# WasmCM

A portable implementation of the WebAssembly Component Model, itself
implemented substantially in WebAssembly.

**Status:** Phase 0 (feasibility spike) complete. Cargo workspace
scaffolded. No implementation yet.

## Thesis

> Core WebAssembly is the machine. WasmCM supplies the Component Model
> above that machine.

WasmCM lets standard components execute on runtimes that support only
core WebAssembly. The initial acceptance target is
[Endive](https://github.com/bytecodealliance/endive), an unmodified
JVM-native core-Wasm runtime.

Full architectural argument: [ADR-001](docs/decisions/ADR-001-portable-component-runtime.md).

## Docs

- [Milestone index](docs/milestones/) — design docs, one per milestone.
- [Phase 0 feasibility spike](docs/phase-0/) — the six deliverables that
  established the architecture:
  1. [Operation inventory](docs/phase-0/01-operation-inventory.md)
  2. [Classification](docs/phase-0/02-classification.md)
  3. [Host ABI rationale](docs/phase-0/03-host-abi.md) &nbsp;·&nbsp; [`wit/core-engine.wit`](wit/core-engine.wit)
  4. [Endive mapping](docs/phase-0/04-endive-mapping.md)
  5. [Endive gaps](docs/phase-0/05-endive-gaps.md)
  6. [Feasibility verdict](docs/phase-0/06-feasibility-verdict.md)
- ADRs:
  - [ADR-001 — Portable Component Runtime](docs/decisions/ADR-001-portable-component-runtime.md)
  - [ADR-002 — Core Engine Boundary](docs/decisions/ADR-002-core-engine-boundary.md)
  - [ADR-003 — Component IR](docs/decisions/ADR-003-component-ir.md)
- [Dispatcher frame layout (v1)](docs/dispatcher-frame.md) — host↔guest import callback wire format.

The feasibility spike returned **yes**: WasmCM can implement the
Component Model above a small core-engine interface on unmodified Endive.
[Milestone 1](docs/milestones/M1-parser-validator-ir.md) (parser +
validator + IR), [Milestone 2](docs/milestones/M2-core-engine-abstraction.md)
(core-engine abstraction: mock + wasmtime-core adapters against a
`HostEngine` trait), and
Milestones 1-8 and 11 are all landed (M9 Fiji/Svalinn deferred as
Tegmentum-internal; M10 generated adapters deferred as optimization
work). WasmCM parses + validates + executes standard synchronous
Component Model binaries end-to-end through both the Rust
`adapters/wasmtime-core` reference and the Java `adapters/endive`
target. `crates/wasmcm-runtime-guest/` cross-compiles to
`wasm32-unknown-unknown` — the Component Model as a portable Wasm
blob. See [`docs/milestones/`](docs/milestones/) for the per-
milestone status.

## Repository layout

```
wasmcm/
├── Cargo.toml                          workspace root
├── wit/
│   └── core-engine.wit                 the wasmcm:host/core-engine ABI
├── docs/
│   ├── phase-0/                        feasibility spike deliverables
│   ├── decisions/                      ADRs
│   └── dispatcher-frame.md             import-callback wire format
├── crates/
│   ├── wasmcm-parser/                  component binary decoder
│   ├── wasmcm-validator/               component validation
│   ├── wasmcm-ir/                      execution IR
│   ├── wasmcm-linker/                  import/export matching + component linking
│   ├── wasmcm-canonical/               canonical ABI runtime (lift/lower)
│   ├── wasmcm-resources/               resources, own/borrow, generational handles
│   ├── wasmcm-runtime/                 top-level runtime orchestration
│   ├── wasmcm-host-api/                bindings for wasmcm:host/core-engine
│   └── wasmcm-cli/                     `wasmcm inspect` and friends
├── adapters/
│   ├── mock/                           deterministic in-Rust engine for tests
│   ├── wasmtime-core/                  Wasmtime with CM support unused
│   └── endive/                         Java adapter (Maven, not in this Cargo workspace)
├── tests/
└── examples/
```

Rust crate boundaries first; subsystems are promoted to component
boundaries later once semantics stabilize (see plan §6).

## Getting started

Nothing runs yet. `cargo check --workspace` should succeed against the
current stub crates once dependencies are added.

## The tegmentum wasm ecosystem

Nine repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-p2-rs`](https://github.com/tegmentum/wasi-p2-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (JS) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

Apache-2.0.
