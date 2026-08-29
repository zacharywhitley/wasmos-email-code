# Phase 0 inventory — `datalink`

- **Repo:** `~/git/datalink`
- **Scan date:** 2026-08-26
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`)
- **Raw matches:** 83 lines mention `wasmtime::` / `wasmtime_wasi::` across 9 files
- **`wasmtime_wasi_http::*`:** none anywhere

Only two library crates and five test-harness binaries touch wasmtime; the rest of the datalink workspace (`extcore`, `policy`, `prefix`, `valuemodel`, `shim-*`, plus the `browser/`, `extensions/`, `tooling/`, `docs/` trees) has zero direct wasmtime references.

## Cargo.toml pins

Uniformly `48.0.0` everywhere; no `wasmtime-wasi-http` dep in the tree. Only `datalink-dynlink` opts into the `async` feature.

| file | line | dep | features |
|---|---|---|---|
| `crates/datalink-dynlink/Cargo.toml` | 14 | `wasmtime` | `component-model, async` |
| `crates/datalink-dynlink/Cargo.toml` | 15 | `wasmtime-wasi` | (default) |
| `crates/datalink-contract/Cargo.toml` | 14 | `wasmtime` | `component-model` |
| `components/{compression,gdal,http,redis,s3}-endpoint/harness-rs/Cargo.toml` | 15/16 | `wasmtime` + `wasmtime-wasi` | `component-model` / default |

`datalink-contract` pulls `wasmtime` alone (no wasi). Every harness carries an identical `wasmtime` + `wasmtime-wasi` pair — see §"Public API surface" for the observed duplication.

## `wasmtime::component::bindgen!` blocks — 12 total

Every block targets the **same** `compose-dynlink` WIT package (path is `wit/compose-dynlink` in-crate or `../wit` from a harness):

| file | line | world | flavour |
|---|---:|---|---|
| `crates/datalink-dynlink/src/lib.rs` | 54 | `dynlink-guest` | sync |
| `crates/datalink-dynlink/src/lib.rs` | 65 | `dynlink-provider` | sync |
| `crates/datalink-dynlink/src/lib.rs` | 79 | `dynlink-provider` | async imports+exports |
| `crates/datalink-dynlink/src/lib.rs` | 93 | `dynlink-guest` | async imports |
| `crates/datalink-dynlink/src/reentrant.rs` | 97 | `dynlink-guest` | async imports |
| `crates/datalink-dynlink/src/reentrant.rs` | 106 | `dynlink-provider` | async imports+exports |
| `crates/datalink-dynlink/src/reentrant.rs` | 117 | `dynlink-provider-cli` | async imports+exports |
| `components/compression-endpoint/harness-rs/src/main.rs` | 18 | `dynlink-provider` | sync |
| `components/gdal-endpoint/harness-rs/src/main.rs` | 24 | `dynlink-provider` | sync |
| `components/http-endpoint/harness-rs/src/main.rs` | 24 | `dynlink-provider` | sync |
| `components/redis-endpoint/harness-rs/src/main.rs` | 29 | `dynlink-provider` | sync |
| `components/s3-endpoint/harness-rs/src/main.rs` | 24 | `dynlink-provider` | sync |

Seven of the twelve live inside `datalink-dynlink` — the sync/async × guest/provider × plain/cli matrix. All four async-flavour blocks live there. The five harness blocks are all pure-sync `dynlink-provider`.

## Category rollup

| category | count | note |
|---|---:|---|
| wasi | 42 | `WasiCtx`, `WasiCtxBuilder`, `WasiCtxView`, `WasiView`, `FsPerms`, `p2::pipe::{MemoryInputPipe, MemoryOutputPipe}`, `p2::add_to_linker_{sync,async}`, `p2::bindings::Command::instantiate_async` |
| engine | 34 | `Engine`, `Config`, `Engine::new`/`default` |
| resources | 33 | `Resource`, `ResourceTable`, `ResourceType`, `HasData` (2 impls) |
| linking | 30 | `Linker::new`, `LinkerInstance`, `add_to_linker*`, `func_new`, `resource`, `instance`, `root`, `define_unknown_imports_as_traps` |
| compilation | 16 | `Component::from_binary`/`from_file`/`new` |
| error | 12 | `wasmtime::Result` return, `wasmtime::Error::msg` — no `Trap`/`TrapCode` uses |
| bindgen-macro | 12 | see table above |
| component-model (pure) | 9 | `component::types::ComponentItem`, `component_type().imports/exports(engine)` |
| instantiation | 8 | `Store::new` (7) + `Command::instantiate_async` (1) |
| async | 6 | `add_to_linker_async` ×3, `Command::instantiate_async` ×1, `default: async` in macros |
| **fuel, epochs, memory-limits, caching, serialization, debugging, profiling, core-modules, types** | **0** | not exercised |

Total ≈ 202 category tags across 83 unique line hits (many single lines carry multiple symbols, e.g. `use wasmtime::{Engine, Store}` counts twice).

## Files with heaviest usage (top 10)

| rank | file | hits |
|---:|---|---:|
| 1 | `crates/datalink-dynlink/src/lib.rs` | 40 |
| 2 | `crates/datalink-dynlink/src/reentrant.rs` | 15 |
| 3 (tie) | `components/{compression,gdal,http,redis,s3}-endpoint/harness-rs/src/main.rs` | 5 each |
| 8 | `crates/datalink-contract/src/lib.rs` | 2 |
| 9 | `crates/datalink-dynlink/tests/reentrant_streaming.rs` | 2 |

## Public API surface that leaks wasmtime types

### `datalink-contract` — very thin leak

Two `pub fn` entries take wasmtime types by reference; no wasmtime types in return values.

- `pub fn component_contract_major(engine: &Engine, component: &Component, package: &str) -> Option<u64>` (line 45)
- `pub fn component_contract_version(engine: &Engine, component: &Component, package: &str) -> Option<(u64, u64)>` (line 81)

Consumers must materialize `wasmtime::Engine` + `wasmtime::component::Component` before calling. Helper wrappers (`check_component_contract`, `check_component_version` at lines 123/161) are wasmtime-free — return `Option<u64>` / `anyhow::Result`.

### `datalink-dynlink` — extensive leak

This is the shared linker-installer; its entire vocabulary is wasmtime-shaped.

Root-level `pub` items exposing wasmtime types:

- **Four whole bindgen surfaces re-exported publicly** — `pub mod bindings` (l.53), `pub mod provider` (l.64), `pub mod provider_async` (l.78), `pub mod async_bindings` (l.92) — the full generated tree (Instance, Host traits, `add_to_linker`, `HasData`) is public.
- Bindgen-generated types re-exported at crate root: `pub use bindings::compose::dynlink::linker::Instance` (l.100), `pub use bindings::sys::compose::types::{Error, ErrorCode}` (l.101), `pub use async_bindings::…::Instance as AsyncInstance` (l.106), `pub use async_bindings::sys::compose::types::{Error as AsyncError, ErrorCode as AsyncErrorCode}` (l.113).
- `pub fn lower_provider_error(e: provider::sys::compose::types::Error) -> Error` (l.135) — takes bindgen-generated wasmtime types.
- `pub struct DynLinkBridge<B>` (l.206) — methods `resolve_by_id`/`resolve_by_digest` return `Resource<Instance>`; `invoke` takes `Resource<Instance>`; `drop_handle(&mut self, rep: Resource<Instance>) -> wasmtime::Result<()>` (l.261).
- `pub struct HasSelf<T>` (l.324) with `impl<T: 'static> wasmtime::component::HasData for HasSelf<T>` (l.325) — public helper explicitly implementing a wasmtime trait.
- `pub fn imports_linker(engine: &Engine, component: &Component) -> bool` (l.332).
- `pub fn add_to_linker<T>(linker: &mut Linker<T>) -> wasmtime::Result<()>` (l.343). Trait bounds on `T` reference bindgen-generated Host traits.
- `pub struct AsyncDynLinkBridge<B>` (l.428) — every method leaks `&mut ResourceTable` + `Resource<AsyncInstance>`.
- `pub fn add_to_linker_async<T>(linker: &mut Linker<T>) -> wasmtime::Result<()>` (l.606).
- `pub struct ProviderRegistry::new(engine: Engine)` (l.705) — `wasmtime::Engine` by value.
- `pub struct AsyncProviderRegistry::new(engine: Engine)` (l.1099) — same.
- `#[macro_export]` macros `impl_datalink_dynlink_host!` (l.276) and `impl_datalink_dynlink_async_host!` (l.528) inline `::wasmtime::component::Resource<..>` and `::wasmtime::Result<()>` into consumer code — leaks the version pin into downstream call sites through macro hygiene.

From `datalink-dynlink/src/reentrant.rs`:

- `pub fn add_to_linker(linker: &mut Linker<DynState>) -> anyhow::Result<()>` (l.654).
- `pub fn imports_linker(engine: &Engine, component: &Component) -> bool` (l.685).
- `pub async fn run_cli_dlopen(engine: &Engine, guest_bytes: &[u8], ..) -> anyhow::Result<RunOutput>` (l.717).
- `pub struct DynState::new(engine: Engine, ..)` (l.421); private fields hold `WasiCtx`, `ResourceTable`, `Engine`, `Arc<Linker<DynState>>`.
- `pub struct DynInstance` (l.373) — private field is `Store<DynState>`.

**Concrete leak set (datalink-dynlink public vocabulary):** `wasmtime::Engine`, `wasmtime::component::{Component, Linker, LinkerInstance, Resource, ResourceTable, ResourceType, HasData}`, `wasmtime::Result`, `wasmtime::Error`, plus the four re-exported bindgen surfaces (themselves wasmtime-shaped Host traits + `add_to_linker` fns).

WASI types (`WasiCtx`, `WasiCtxBuilder`, `WasiCtxView`, `WasiView`, `FsPerms`) do **not** appear in any public signature — they are internal to `materialize_resident*` and `build_provider_*_linker`. This crate owns the `WasiCtxBuilder` + preopens + `FsPerms::ReadWrite` construction entirely; `FsPerms` is used only at `src/lib.rs:962` (the site touched by the 47→48 migration).

### Harnesses (5 × `components/*/harness-rs/src/main.rs`)

Not libraries — `main.rs` binaries. Each carries a duplicated `struct Host { wasi: WasiCtx, table: ResourceTable }` + `impl WasiView`, its own private `bindgen!` block, and instantiates the composed `dynlink-provider` directly. None of the five depends on `datalink-dynlink` (verified — Cargo.toml carries only `wasmtime`, `wasmtime-wasi`, `anyhow`, `ciborium`, …). Five parallel self-contained wasmtime consumers whose duplication is itself the observation.

## Extra notes

- `FsPerms::ReadWrite` migration site (47→48): `crates/datalink-dynlink/src/lib.rs:962`. Reached from `materialize_resident` (sync `ResidentBackend`). The async analog at `src/lib.rs:1377` (`materialize_resident_async`) also builds a `WasiCtxBuilder` and applies preopens.
- `datalink-contract` is the thinnest reasonable contract-major introspection wrapper — two `&Engine` + `&Component` inputs, zero wasmtime types in returns, no wasi dep. A natural first candidate for the wasmos-runtime-api abstraction.
- No usage anywhere of `fuel`, `epochs`, `StoreLimits*`, `Config::cache_*` / `ModuleCache`, `Config::debug_info`, `profiler_*` / `ProfilingStrategy`, `serialize`/`deserialize`/`precompile`, `Val`/`ValType`/`FuncType`/`TypedFunc`, or `Module`/`Func`/`Table`/`Memory`/`Global`. Entire footprint is component-model + WASI-p2 + engine/config/store.
