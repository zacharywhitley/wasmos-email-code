# Phase 0 inventory — `ducklink`

- **Repo:** `~/git/ducklink` + submodule at `~/git/ducklink/native-extension/ducklink` (branch `feat/storage-write-dispatch-2.1`, HEAD `ed3afaf`)
- **Scan date:** 2026-08-26
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`)
- **Raw matches:** ~450 categorisable sites across 36 files (26 in primary repo, 10 in submodule)

Densest wasmtime consumer in the inventory by site count. The bulk lives in `ducklink-host/src/lib.rs` (158 references) and the two mirror-image `ducklink-runtime/src/extension.rs` files (56 + 46 references) — 100% duplication of the 17-block `bindgen!` payload between primary crate and submodule.

## Cargo.toml pins

Uniformly `48.0.0`. No workspace-level pin — each crate's `Cargo.toml` duplicates the version.

| file | line | dep | features | notes |
|---|---:|---|---|---|
| `crates/ducklink-runtime/Cargo.toml` | 14 | `wasmtime` | `component-model, cache` | |
| `crates/ducklink-runtime/Cargo.toml` | 17 | `wasmtime-wasi` | default | |
| `crates/ducklink-runtime/Cargo.toml` | 24 | `wasmtime-wasi-http` | default | primary crate only |
| `crates/ducklink-host/Cargo.toml` | 11 | `wasmtime` | `component-model, cache` | |
| `crates/ducklink-host/Cargo.toml` | 12 | `wasmtime-wasi` | default | |
| `crates/ducklink-host/Cargo.toml` | 19 | `wasmtime-wasi-http` | default | uses `add_only_http_to_linker_sync` to avoid double-add with `p2::add_to_linker_sync` |
| `crates/storage-boundary-test/Cargo.toml` | 16/20 | `wasmtime` + `wasmtime-wasi` | `component-model` / default | |
| `crates/table-stream-boundary-test/Cargo.toml` | 15/16 | `wasmtime` + `wasmtime-wasi` | `component-model` / default | |
| `tools/catalog-sig-extract/Cargo.toml` | 18/19 | `wasmtime` + `wasmtime-wasi` | `component-model, cache` / default | |
| `benches/columnar-abi-prototype/host/Cargo.toml` | 8/9 | `wasmtime` + `wasmtime-wasi` | `component-model, cache` / default | |
| `native-extension/ducklink/Cargo.toml` | 44/45 | `wasmtime` + `wasmtime-wasi` | `component-model` / default | (no cache) |
| `native-extension/ducklink/runtime/Cargo.toml` | 14/17 | `wasmtime` + `wasmtime-wasi` | `component-model, cache` / default | **no `wasmtime-wasi-http`** — see submodule delta below |

`native-extension/ducklink-native/Cargo.toml`, `extensions/mosaic-component/Cargo.toml`, `extensions/cache-component/Cargo.toml`, `extensions/sqlite-loader-stub/Cargo.toml` — no wasmtime dep at all; comment mentions only.

## `wasmtime::component::bindgen!` blocks — 44 total

**17 blocks duplicated verbatim** between `crates/ducklink-runtime/src/lib.rs` and `native-extension/ducklink/runtime/src/lib.rs` — the additive capability-world surface (`storage`, `index`, `files`, `copy`, `secret`, `storage-write`, `table-stream`, `aggregate-incr`, `conn`, `file-write`, `index-write`, `settings`, `parser`, `optimizer`, `log-storage`, `arrow-ext`), each with `require_store_data_send: true` and each reusing the base `types@5.0.0` module via `with:`.

| file | count | world set |
|---|---:|---|
| `crates/ducklink-runtime/src/lib.rs` | 17 | `duckdb:extension-host/duckdb-extension` + 16 additive worlds (see full list in §Bindgen blocks below) |
| `native-extension/ducklink/runtime/src/lib.rs` | 17 | identical 17-world set (verbatim mirror) |
| `crates/ducklink-host/src/lib.rs` | 4 | `duckdb:component/libduckdb`, `duckdb:cli/duckdb-cli`, `duckdb:dotcmd/dotcmd`, `duckdb:driver-tool/cron-driver-tool` |
| `crates/ducklink-host/src/handler.rs` | 1 | `duckdb:handler/request-handler` |
| `crates/storage-boundary-test/tests/{boundary,write_boundary}.rs` | 2 | `boundary-test` variants |
| `crates/table-stream-boundary-test/tests/boundary.rs` | 1 | `boundary-test` |
| `benches/columnar-abi-prototype/host/src/main.rs` | 1 | `dispatch` |

### Full 17-world set (both `lib.rs` files, in `wit/` path)

`duckdb-extension` (base — line 379); then `-storage`, `-index`, `-files`, `-copy`, `-secret`, `-storage-write`, `-table-stream`, `-aggregate-incr`, `-conn`, `-file-write`, `-index-write`, `-settings`, `-parser`, `-optimizer`, `-log-storage`, `-arrow-ext`. All non-base worlds share `duckdb:extension/types@5.0.0` via `with:`.

## Category rollup

| category | files | sites | note |
|---|---:|---:|---|
| **resources** | 17 | ~140 | `Resource`, `ResourceTable`, `ResourceAny`, `component::__internal::{String, Vec}`, ~26 pending-capability capture buffers per store state, `HasData` impls |
| **wasi** | 14 | ~110 | `WasiCtx`, `WasiCtxBuilder`, `WasiView`, `WasiCtxView`, `FsPerms`, `DirPerms`, `p2::pipe::{MemoryInputPipe, MemoryOutputPipe}`, `p2::bindings::sync::Command`, `p2::add_to_linker_sync`; `wasmtime_wasi_http::{WasiHttpCtx, WasiHttpView, WasiHttpCtxView, p2::add_only_http_to_linker_sync}` (primary only) |
| linking | 13 | ~90 | `Linker::new`, `add_to_linker` (~26 per base_linker in extension.rs), `linker.instance().func_wrap` |
| engine | 21 | ~90 | `Engine`, `Config`, `wasm_component_model(true)`, `wasm_exceptions(true)`, `Config::cache`, `Engine::same` (linker cache key), `Engine::new` |
| error | 6 | ~60 | `wasmtime::Result`, `wasmtime::Error::msg`, per-Host `map_extension_trap`, `map_extension_trap` and per-capability variants |
| instantiation | 11 | ~40 | `Store::new`, `linker.instantiate_pre`, `*Pre::new`, `pre.instantiate(store.as_context_mut())` |
| bindgen-macro | 8 | 44 blocks | see table above |
| compilation | 15 | ~25 | `Component::from_file` (loader entry), `Component::new` (bytes tests) |
| component-model | 7 | ~25 | `component::{Instance, HasSelf, HasData}`, `StoreContextMut`, `AsContextMut` |
| core-modules | 1 | ~14 | `Module`, `Instance::get_typed_func`, `linker.func_wrap` with `Caller` — **only in the reentrancy_poc test** |
| **caching** | 3 | ~6 | `Cache::from_file(None)` + `Config::cache(Some(_))` — three separate build_engine sites |
| **serialization** | 1 | 2 | `unsafe { Component::deserialize(engine, &trusted) }` + `engine.precompile_component(&bytes)` — HMAC-sealed `.cwasm` load path in `ducklink-host` only |
| types | 1 | 3 | `Instance::get_typed_func::<(), ()>` — only `TypedFunc` use in the tree |
| **async / fuel / epochs / memory-limits / debugging / profiling** | **0** | **0** | not exercised |

**Config knobs actually set:** only `wasm_component_model(true)`, `wasm_exceptions(true)`, and `Config::cache(Some(_))`. Every linker call is sync (`p2::add_to_linker_sync`, `add_only_http_to_linker_sync`); every guest export is called synchronously via generated bindings. This is a **fully-sync integration**.

## Files with heaviest usage (top 10)

| rank | file | hits |
|---:|---|---:|
| 1 | `crates/ducklink-host/src/lib.rs` | 158 |
| 2 | `crates/ducklink-runtime/src/extension.rs` | 56 |
| 3 | `native-extension/ducklink/runtime/src/extension.rs` | 46 (submodule mirror of #2, minus `wasi_http` + `file_lock`) |
| 4 | `crates/ducklink-runtime/src/lib.rs` | 27 (16 are `bindgen!` blocks) |
| 5 | `native-extension/ducklink/runtime/src/lib.rs` | 27 (submodule mirror of #4) |
| 6 | `crates/storage-boundary-test/tests/boundary.rs` | 22 |
| 7 | `crates/table-stream-boundary-test/tests/boundary.rs` | 22 |
| 8 | `crates/ducklink-host/src/driver_exec.rs` | 19 |
| 9 | `crates/ducklink-host/tests/reentrancy_poc.rs` | 17 (only file exercising the core-module API) |
| 10 | `crates/storage-boundary-test/tests/write_boundary.rs` | 13 |

## Central load flow (Engine/Store lifecycle)

Pre-ADR, the wasmtime engine is created inside ducklink-host and passed by `&Engine` reference into ducklink-runtime; a `Store<ExtensionStoreState>` is created per component load inside the runtime and never handed back out to the host. This is important — the wasmos subdirectory of the repo (`ducklink/wasmos/`) has ZERO direct wasmtime dependency; the coupling is entirely mediated through ducklink's crate boundaries.

1. **`ducklink-host::build_engine()`** (lib.rs:8407) — single process-wide engine. `Config::new` + `wasm_component_model(true)` + `wasm_exceptions(true)` + `Cache::from_file(None)` + `config.cache(Some(_))`, then `Engine::new(&config)`.
2. **`ducklink-host::instantiate_core`** (lib.rs:7990) — `CoreStoreState` + `Store::new` + `Linker<CoreStoreState>::new` + `p2::add_to_linker_sync` + `add_only_http_to_linker_sync` + core-world imports + `linker.instantiate_pre(&component)?` + `DuckdbCorePre::new` + `pre.instantiate(store.as_context_mut())?`.
3. **Extension loader thread** (lib.rs:3611) clones the engine, builds a per-extension `WasiCtxBuilder` (with `DUCKLINK_NETWORK_GRANT`-gated `inherit_network()` and cache/sqlitewasm preopens), calls `Component::from_file(&engine, ..)`, dispatches through `ducklink_runtime::load_component_with_dynlink(&engine, &component, wasi, Box::new(CoreServices { .. }), callback_registry, extension_name, Some(dynlink_registry))`.
4. **`ducklink_runtime::load_component_with_dynlink`** (extension.rs:5996):
   - `check_component_contract(engine, component, name)`
   - clone of `base_linker(engine)` (cached in `OnceLock<Mutex<Option<(Engine, Linker<ExtensionStoreState>)>>>`, keyed by `Engine::same`)
   - optionally `compose_dynlink::add_to_linker`
   - `Store::new(engine, ExtensionStoreState::with_dynlink(wasi, services, callback_registry, name, dynlink))`
   - `linker.instantiate_pre(component)?.instantiate(store.as_context_mut())?`
   - `DuckdbExtension::new(store.as_context_mut(), &instance)?` + `call_load(store.as_context_mut())`
   - returns `ExtensionInstance` owning `Store<ExtensionStoreState>` + bindings + `wasmtime::component::Instance`.
5. **Direction-2 native extension** (`native-extension/ducklink/src/engine.rs`) has its OWN `build_engine` and its own `Engine2::load` — same `ducklink_runtime::load_component` call with `NativeServices` in place of `CoreServices`. `Engine2` internally owns `Engine + HashMap<String, ExtensionInstance>`; no `Engine` value crosses back to any external caller.

## Public API surface exposing wasmtime types

Nothing does `pub use wasmtime::…` in the tree. Leaks are through function signatures + struct-field types.

**`ducklink-host` public leaks:**

- `build_engine_for_driver() -> anyhow::Result<wasmtime::Engine>` (lib.rs:8256)
- `CliRunner::run(&mut self) -> wasmtime::Result<Result<(), ()>>` (lib.rs:9334)
- `precompile_component_to_file(&Path, &Path) -> anyhow::Result<()>` (lib.rs:8236) — internally uses `Engine`
- `run_backup` / `run_restore` (src/replicate.rs) — internally take `wasmtime::component::ResourceAny` handles through re-exported `CoreExecution`
- `compose_dynlink_test_support::{add_to_linker, imports_linker, DynState}` (lib.rs:147) — publicly re-exports the shared dynlink test surface
- `ProviderRegistry::new(engine: Engine)` (lib.rs:1260) — takes wasmtime `Engine` by value

**`ducklink-runtime` public leaks (this is the layer wasmos consumers see):**

- `extension::ExtensionStoreState` (extension.rs:761) — `pub struct` whose fields include `WasiCtx`, `WasiHttpCtx` (primary only), `ResourceTable`, `Box<dyn ExtensionServices>`, ~26 `pending_*` capture buffers, `Option<DynLinkBridge>`
- `extension::ExtensionInstance` (extension.rs:2814) — holds `Store<ExtensionStoreState>` + `wasmtime::component::Instance` internally; dispatch methods return `wasmtime::Result<..>`
- `extension::load_component` / `load_component_with_dynlink` (extension.rs:5970/5996) — take `&Engine`, `&Component`, `WasiCtx`; return `wasmtime::Result<ExtensionInstance>`
- `check_component_contract(engine: &Engine, component: &Component, name: &str) -> wasmtime::Result<()>` (lib.rs:192)
- `component_contract_major/version(engine: &Engine, component: &Component)` (lib.rs:161, 177)
- `add_extension_interfaces_to_linker(linker: &mut Linker<ExtensionStoreState>) -> wasmtime::Result<()>` (extension.rs:5888)
- `pub use datalink_dynlink` (lib.rs:359) — re-export of the whole datalink-dynlink crate (see `docs/design/runtime-abstraction/inventory-datalink.md` for its own leak surface)
- `compose_dynlink::{DynState, DynLinkBridge, add_to_linker, imports_linker, new_resident, ResidentBackend, ProviderPreopen, ProviderRegistry}` (compose_dynlink.rs)
- `ExtensionServices` trait (extension.rs) — the direction-specific seam impl'd by `CoreServices` (host) and `NativeServices` (submodule). Does NOT reference wasmtime — a wasmos abstraction can sit above it cleanly.

**Trait impls forcing embedders to depend on wasmtime traits:**

- `impl WasiView for ExtensionStoreState` (extension.rs:1130)
- `impl WasiHttpView for ExtensionStoreState` (extension.rs:1139) — primary only
- `impl wasmtime::component::HasData for ExtensionStoreState` (extension.rs:1149) — `type Data<'a> = &'a mut ExtensionStoreState`
- `impl_compose_dynlink_host!(ExtensionStoreState, dynlink_bridge)` (extension.rs:1157)
- `impl WasiView for CoreStoreState/DotcmdState/HostState` (ducklink-host/src/lib.rs)
- `impl WasiHttpView for CoreStoreState/DotcmdState/HostState` (ducklink-host/src/lib.rs)

## Submodule vs primary delta

The submodule (`native-extension/ducklink/runtime`, branch `feat/storage-write-dispatch-2.1` HEAD `ed3afaf`) and the primary crate (`crates/ducklink-runtime`) are the "same" reusable runtime crate, but diverge in three material ways:

1. **No `wasmtime-wasi-http` dependency** in submodule. `sub-r/extension.rs` has no `use wasmtime_wasi_http::…`, no `WasiHttpCtx` field, no `impl WasiHttpView`, and its `add_extension_interfaces_to_linker` does not call `add_only_http_to_linker_sync`.
2. **No `extension_file_lock` / `extension_collation` interfaces** in submodule's linker; correspondingly no `HostLockHandle` impl.
3. Both files declare the identical 17 `bindgen!` blocks and world names, but the submodule loader only wires a subset. **The generated code for every additive world exists on both sides — the split is entirely at the linker-registration seam.**

Directly load-bearing for the ADR: any wasmos abstraction that owns the `Engine` and hands out a store-state trait must reconcile the two `WasiHttpView` positions (present in primary, absent in submodule).

## Distinctions the ADR should flag

1. **Uses caching + serialization — first repo where cache is real.** `Cache::from_file(None)` + `Config::cache(Some(_))` at three distinct build_engine sites (`ducklink-host`, `native-extension/ducklink`, `catalog-sig-extract`); `unsafe { Component::deserialize }` + `engine.precompile_component` in the HMAC-sealed `.cwasm` load path. The wasmos runtime API MUST model runtime-private caching (per ADR §22-23) since ducklink already depends on it.
2. **`Engine::same` used as a linker-cache key.** `base_linker(engine)` in `extension.rs:5869` caches an assembled `Linker<ExtensionStoreState>` in a `OnceLock<Mutex<Option<(Engine, Linker<ExtensionStoreState>)>>>`, keyed by pointer identity of the engine. If the runtime abstraction hides `Engine`, it needs to expose a stable "same-runtime-instance" identity concept.
3. **44 bindgen! blocks — but only ~20 unique worlds.** The 17 additive capability worlds are duplicated verbatim between primary crate and submodule. The abstraction should not need 44 separate `bindings::` re-exports; a single `bindings::add_extension_worlds_to_linker(&mut runtime_linker)` fed by the capability set would collapse them.
4. **`ExtensionServices` trait is already wasmtime-free.** The direction-specific seam impl'd by `CoreServices` / `NativeServices` doesn't reference wasmtime. This is the natural boundary the wasmos runtime API can sit above.
5. **Densest resource-passing surface in the inventory.** ~140 `Resource<..>` sites, ~26 per-capability pending-capture buffers on `ExtensionStoreState`, `ResourceAny` used for cross-boundary connection handles. Whatever the runtime API's opaque handle type is, it needs to support both typed `Resource<T>` and untyped `ResourceAny` semantics.
6. **Fully sync integration.** Every linker call is `add_to_linker_sync`; every guest export is called synchronously. This directly contradicts girder's async-heavy pattern (see `inventory-girder.md`) — the runtime API's `Instance` type must offer both sync and async invoke, and the adapter has to satisfy both without forcing consumers to pick one.
7. **wasmos itself doesn't depend on wasmtime through this stack.** The engine is created in ducklink-host and never leaves through ducklink-runtime's public API without a wasmtime-typed signature. This is actually good news: the leak surface to fix is narrow (the ~15 pub fns/types listed above), not a full-workspace bleed.
