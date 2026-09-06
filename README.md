# WasmCM

A portable implementation of the WebAssembly Component Model, itself
implemented substantially in WebAssembly.

**Status:** Milestones 1–8 and 11 landed (M9 deferred, M10 POC). WasmCM
parses, validates, and executes standard synchronous Component Model
binaries end-to-end through both the Rust `wasmtime-core` adapter and
the Java Endive adapter. 425 Rust tests + 17 Java tests, clippy clean.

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
Component Model above a small core-engine interface on unmodified
Endive. Milestones 1–8 and 11 are all landed: M1 parser + validator +
IR, M2 core-engine abstraction (mock + wasmtime-core adapters against
a `HostEngine` trait), M3–M5 canonical ABI (scalars, aggregates,
post-return), M6 resources, M7 synchronous composition, M8 Endive
execution, and M11 portable packaging. M9 (Fiji/Svalinn acceptance)
is deferred as Tegmentum-internal; M10 (generated canonical adapters)
landed as a POC and is deferred as optimization work. WasmCM parses,
validates, and executes standard synchronous Component Model binaries
end-to-end through both the Rust `adapters/wasmtime-core` reference
and the Java `adapters/endive` target.
`crates/wasmcm-runtime-guest/` cross-compiles to
`wasm32-unknown-unknown` — the Component Model as a portable Wasm
blob. See [`docs/milestones/`](docs/milestones/) for per-milestone
status.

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
│   ├── wasmcm-value-codec/             self-describing wire codec for ComponentValue frames (shared guest + native)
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

Requires a stable Rust toolchain (pinned in `rust-toolchain.toml`) and
[`just`](https://github.com/casey/just).

```sh
just check       # cargo check --workspace --all-targets
just test        # cargo test --workspace  (425 tests)
just lint        # clippy --workspace -- -D warnings
just ci          # fmt-check + check + lint + test
```

Inspect a component binary:

```sh
cargo run -p wasmcm-cli -- inspect path/to/component.wasm
```

Optional: `just fetch-corpus` stages the external wasm-tools and
wasmtime spec corpora under `tests/corpus/` for the differential
harness. See [`docs/toolchain.md`](docs/toolchain.md).

## The tegmentum wasm ecosystem

Ten repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmjs`](https://github.com/tegmentum/wasmjs) | Ergonomic JS API — three layers (WebAssembly-mirror + `launch()` + fluent builder) composing the whole stack |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| ~~`tegmentum/wasmbrowsers`~~ | *Deprecated — superseded by the wit-js-bindgen browser scaffold [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser).* |
| ~~`tegmentum/wasmworkers`~~ | *Deprecated — the Cloudflare Workers deploy shape lives at [`wasm-continuity/examples/deploy-cloudflare-workers`](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-cloudflare-workers) (workerd requires a pre-decomposed component; the runtime-guest browser scaffold applies directly to Deno).* |
| [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (JS) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## WIT conventions

Shared style rules for the tegmentum WIT families live at
[browser-wit/docs/wit-conventions.md](https://github.com/tegmentum/browser-wit/blob/main/docs/wit-conventions.md).

## License

Apache-2.0.
