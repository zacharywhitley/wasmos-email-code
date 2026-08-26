# Phase 0 inventory — `girder`

- **Repo:** `~/git/girder`
- **Scan date:** 2026-08-26
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`)
- **Raw matches:** 144 lines mention `wasmtime::` / `wasmtime_wasi::` across 8 files
- **`wasmtime_wasi_http::*`:** none used anywhere (verified — no dep, no `.rs` symbol)

Wasmtime symbol use is centralised in `crates/girder-wasmtime` (~79%) with a thin bleed into `crates/girder-runtime` (~21%) that is mostly `wasmtime::Result` in constructors/spawn returns, plus one map value `HashMap<u64, wasmtime::component::Component>`. `girder-core`, `girder-cli`, `girder-transport` have zero direct wasmtime hits.

**First repo in the inventory where advanced runtime features are actively exercised** — epoch interruption, `ResourceLimiter` for memory bounds, and `PoolingAllocationConfig` all appear in the girder-wasmtime engine construction.

## Cargo.toml pins

| file | line | dep | version | features |
|---|---:|---|---|---|
| `Cargo.toml` (workspace) | 27 | `wasmtime` | `48.0.0` | `default-features = false`; `component-model, async, pooling-allocator, cranelift, threads, wat` |
| `Cargo.toml` (workspace) | 41 | `wasmtime-wasi` | `48.0.0` | default |
| `crates/girder-wasmtime/Cargo.toml` | 18 | `wasmtime` | workspace | inherits |
| `crates/girder-wasmtime/Cargo.toml` | 20 | `wasmtime-wasi` | workspace | inherits |
| `crates/girder-runtime/Cargo.toml` | 18 | `wasmtime` | workspace | inherits |

No `wasmtime-wasi-http` anywhere. Stale doc-comment headers say "Wasmtime 44" (`girder-wasmtime/src/lib.rs:1`) and "Wasmtime 46" (`girder-wasmtime/Cargo.toml`); actual pin is 48.0.0.

## `wasmtime::component::bindgen!` blocks — 4 total

All in `crates/girder-wasmtime/src/lib.rs`:

| module | line | world | path | knobs |
|---|---:|---|---|---|
| `pub mod bind` | 25 | `turn-actor` | `../../wit/actor.wit` | `imports/exports { default: async }`, `require_store_data_send: true` |
| `pub mod bind_loop` | 41 | `loop-actor` | `../../wit/actor.wit` | same async knobs; `with:` reuses `bind::girder::actor::{types, host}` |
| `pub mod bind_tvm` | 63 | `tvm-actor` | `../../wit-tvm` | reuses girder host+types + `tvm_wasmtime::bindings::tvm::memory::{types, manager, bytes}` via `with:` |
| `pub mod bind_control` | 85 | `control` | `../../wit-control` | only `exports { default: async }` (host imports sync); `require_store_data_send: true` |

## Category rollup

| category | count | note |
|---|---:|---|
| **error** | 68 | dominant — `wasmtime::Result<…>` returns, `wasmtime::Error::{msg,new}`, `wasmtime::Trap`, `Trap::Interrupt` |
| linking | 12 | `Linker::new`, `component::HasSelf`, `use Linker`, `Result<Linker<…>>` |
| **memory-limits** | 10 | `impl wasmtime::ResourceLimiter` × 3 (`HostState`, `RawTvmState`, `SharedRawTvmState`); `store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter)` × 7 |
| component-model | 8 | `component::{Component, Linker, HasSelf, ResourceTable}`, `bindgen!` |
| **epochs** | 8 | `wasmtime::UpdateDeadline::Yield(EPOCH_SLICE)` in 7 `epoch_deadline_callback`s + 1 test |
| core-modules | 8 | `Module`, `SharedMemory`, `MemoryType::shared`, sibling `use wasmtime::Module` |
| wasi | 6 | `WasiCtx`, `WasiView`, `WasiCtxView`, `WasiCtxBuilder`, `p2::add_to_linker_async` |
| **engine** | 5 | `PoolingAllocationConfig::new`, `InstanceAllocationStrategy::Pooling`, `use {Config,Engine,Store}` |
| types | 5 | `wasmtime::TypedFunc<(i64,i64), i64>` × 5 (SIR + raw-tvm + shared-raw-tvm wr/rd + imported-tvm) |
| bindgen-macro | 4 | see table above |
| compilation | 3 | fn returns `Result<Component>`, `Result<Module>`, `Result<SharedRegion>` — actual call sites (`Component::from_file`, `Module::from_file`, `Module::new`) use unprefixed method calls (not counted in the 144) |
| resources | 2 | `component::ResourceTable{, ::new()}` — WASI table only |
| other | 3 | doc comments + `use wasmtime::AsContextMut;` in S6-C spawn |
| **fuel, caching, debugging, profiling, serialization** | **0** | not used |

### Advanced-feature call sites not in the grep-visible 144

Many wasmtime API calls carry no `wasmtime::` prefix (method calls on values), so they're architecturally load-bearing but don't appear in the row counts:

- **Epoch config/store**: `config.epoch_interruption(true)` (lib.rs:726; test:1991); `eng.increment_epoch()` (lib.rs:803; test:2091); `store.set_epoch_deadline(…)` at lib.rs:{913, 1094, 1187, 1291, 1537, 1673, 1817, 1901} + tests; `store.epoch_deadline_callback(…)` at lib.rs:{914, 1188, 1292, 1538, 1674, 1818, 1902}; `store.epoch_deadline_async_yield_and_update(EPOCH_SLICE)` (lib.rs:1095).
- **Pooling / memory knobs**: `config.memory_may_move(false)` (lib.rs:746, test:1997); `PoolingAllocationConfig::{total_component_instances, total_core_instances, total_memories, total_tables, total_stacks, max_component_instance_size, max_core_instance_size, max_memory_size, table_elements}` (lib.rs:778-786; test:2001-2005).
- **Compilation**: `Component::from_file` (lib.rs:847), `Module::from_file` (lib.rs:1466), `Module::new` (lib.rs:{2051, 2079, 2164} in tests).
- **Instantiation**: `Store::new` (lib.rs:{903, 1082, 1179, 1280, 1534, 1670, 1814, 1898} + tests); `{TurnActor,Control,TvmActor,LoopActor}::instantiate_async` (lib.rs:{933, 1098, 1208, 1313}); `linker.instantiate_async` (lib.rs:{1559, 1695, 1830, 1946}); `linker.instantiate` (tests).
- **Linking**: `Linker::new` (lib.rs:{863, 1077, 1557, 1693, 1828, 1943} + tests); `bind::girder::actor::host::add_to_linker` (lib.rs:864); `bind_control::girder::host::ctl::add_to_linker` (lib.rs:1078); `linker.define` (lib.rs:{1558, 1945} + tests).
- **SharedMemory usage**: `SharedMemory::new(&engine, ty)` (lib.rs:1482; test:2026); `mem.data()` unsafe fill (lib.rs:1488).

**Girder's actual API surface use is broad**: engine + config knobs (epoch, pooling, memory-may-move, threads), core-module + component-model compilation, sync + async instantiation, WASI-p2 async linker, `ResourceLimiter` for enforcing memory bounds, `TypedFunc` calls into TVM guests, and `SharedMemory` for the shared-region TVM path.

## Files with heaviest usage (top 10)

| rank | file | hits |
|---:|---|---:|
| 1 | `crates/girder-wasmtime/src/lib.rs` | 114 |
| 2 | `crates/girder-runtime/src/lib.rs` | 24 |
| 3 | `crates/girder-runtime/src/supervisor.rs` | 1 |
| 4 | `crates/girder-runtime/src/sir.rs` | 1 |
| 5 | `crates/girder-runtime/src/shared_raw_tvm.rs` | 1 |
| 6 | `crates/girder-runtime/src/raw_tvm.rs` | 1 |
| 7 | `crates/girder-runtime/src/imported_tvm.rs` | 1 |
| 8 | `crates/girder-runtime/src/actor_loop.rs` | 1 |

Only 8 files touch wasmtime in the whole repo.

## Public API surface exposing wasmtime types

### `girder-wasmtime` — the natural adapter home

- **Deliberate raw-engine leak:** `GirderEngine::engine(&self) -> &wasmtime::Engine` (lib.rs:830), explicitly documented as "needed by external integrators that wire their own Linker/Store lifecycle". Single most explicit wasmtime-type leak in the repo.
- **Constructor/loader returns:**
  - `GirderEngine::new/new_pooled/build(…)` → `wasmtime::Result<Self>` (lib.rs:696, 705, 712)
  - `GirderEngine::load_component(…) -> wasmtime::Result<Component>` (lib.rs:843)
  - `GirderEngine::load_module(…) -> wasmtime::Result<Module>` (lib.rs:1462)
  - `GirderEngine::create_region(…) -> wasmtime::Result<SharedRegion>` (lib.rs:1478) — `SharedRegion` internally holds `wasmtime::SharedMemory`
- **Spawn constructors take wasmtime compiled artefacts by reference:**
  - `TurnActorInstance::spawn(engine, component: &Component, …)` (lib.rs:892)
  - `ControlActorInstance::spawn(…, component: &Component, …)` (lib.rs:1071)
  - `TvmTurnActorInstance::spawn(…, component: &Component, …)` (lib.rs:1168)
  - `LoopActorInstance::spawn(…, component: &Component, …)` (lib.rs:1269)
  - `SirActorInstance::spawn(…, module: &Module, region: &SharedRegion, …)` (lib.rs:1526)
  - `RawTvmActorInstance::spawn(…, module: &Module, …)` (lib.rs:1662)
  - `SharedRawTvmActorInstance::spawn(…, module: &Module, …)` (lib.rs:1806)
  - `ImportedTvmActorInstance::spawn(…, module: &Module, …)` (lib.rs:1887)
- **Error-classification surface:** `pub fn classify_failure(err: &wasmtime::Error, mem_tripped: bool) -> girder_core::FailureClass` (lib.rs:1385) — downcasts to `wasmtime::Trap` internally.
- **Trait impls on public types (force embedders to depend on wasmtime traits):**
  - `impl wasmtime::ResourceLimiter for HostState` (lib.rs:404) — `HostState` is `pub`
  - `impl wasmtime::ResourceLimiter for RawTvmState` (lib.rs:1629)
  - `impl wasmtime::ResourceLimiter for SharedRawTvmState` (lib.rs:1772)
  - `impl wasmtime_wasi::WasiView for HostState` (lib.rs:309) — returns `wasmtime_wasi::WasiCtxView<'_>`
- **Public struct fields (private, but the WasiView impl re-exposes them):**
  - `pub struct HostState { …, wasi: wasmtime_wasi::WasiCtx, wasi_table: wasmtime::component::ResourceTable }` (lib.rs:305-306)
- **Generated-binding re-exports (indirectly wasmtime-typed):**
  - `pub mod bind`, `pub mod bind_loop`, `pub mod bind_tvm`, `pub mod bind_control` — bindgen expansions whose public items are wasmtime-generated types.
  - `pub use bind::girder::actor::types::{ActorRef as WitActorRef, IncarnationId as WitIncarnationId, Lane as WitLane, Message as WitMessage};` (lib.rs:1412).

### `girder-runtime` — the surface downstream wasmos crates consume

This is the layer whose wasmtime coupling actually leaks into `wasmos-girder-continuity` and `wasmos-chronos-girder-dispatcher`.

- `pub use girder_wasmtime::SharedTvmHost;` (lib.rs:30) — direct re-export.
- **Fifteen public methods return `wasmtime::Result<…>`:** `Runtime::new`, `::new_tvm_spill`, `::new_managed`, `::new_pooled`, `::new_cooperative` (l.487, 501, 513, 523, 533); `::relocate_on_down` returns `tokio::task::JoinHandle<wasmtime::Result<ActorRef>>` (l.843); `::create_region` (l.916); `::spawn_sir` (l.928→934); `::spawn_tvm_raw` (l.973→979); `::spawn_tvm_imported` (l.1012→1018); `::create_tvm_region` (l.1049); `::spawn_tvm_raw_shared` (l.1057→1062); `::precompile` (l.1098); `::spawn` (l.1108); `::set_control_actor` (l.1187).
- **`wasmtime::component::Component` in a private field:** `SpawnCtx` (l.166) and `Runtime` (l.424) hold `Arc<Mutex<HashMap<u64, wasmtime::component::Component>>>` — private, but forces the crate to link wasmtime.
- No bare `wasmtime::Component` / `Module` / `Engine` / `TypedFunc` / `Trap` / `SharedMemory` in `girder-runtime`'s signatures — those stay behind girder-wasmtime's `ActorRef`, `ModuleRef`, `SharedRegionId`, `girder_core::FailureClass` facade.

**Downstream inheritance:** `wasmos-girder-continuity` and `wasmos-chronos-girder-dispatcher` transitively inherit the wasmtime version pin through every `Runtime` constructor / spawn method (the `wasmtime::Result` return type), plus the `SharedTvmHost` re-export.

## Distinctions the ADR should flag

1. **girder-wasmtime is already the natural adapter crate** — 114/144 wasmtime hits (79%) live here. Its shape (`GirderEngine` + per-actor `*ActorInstance` types + `SharedRegion`) is already close to what an adapter crate should look like; the gap is that its return/argument surface names wasmtime types.
2. **girder-runtime is where the leak actually matters for wasmos.** 24 hits, of which 15 are `wasmtime::Result` returns and one is the `pub use SharedTvmHost` re-export. The `girder-runtime` surface is the one downstream wasmos crates consume, and it's the one that needs to stop naming `wasmtime::Result`.
3. **First repo with advanced-feature use.** wasm-cm and datalink use zero advanced features. Girder uses epoch interruption (~20 sites), `ResourceLimiter` (10 sites, 3 impl blocks on public types), pooling allocator config (9 knobs), `SharedMemory` for the TVM shared-region path, and `TypedFunc<(i64,i64), i64>` for direct TVM guest calls. **The wasmos-runtime-api MUST model these** — the "narrow API sufficient for wasm-cm/datalink" would leave girder unsupported.
4. **All four bindgen! blocks are async-heavy.** Every actor world uses `imports/exports { default: async }` + `require_store_data_send: true`. The runtime API must model async as a first-class concept, not an optional flag.
5. **The compilation-return-type leak is small but load-bearing.** Three `Result<Component>` / `Result<Module>` / `Result<SharedRegion>` returns are the only place `wasmtime::component::Component` and `wasmtime::Module` appear in return types across all of girder — hiding them behind an opaque `CompiledComponent` / `CompiledModule` handle would eliminate the "compiled artefact" leak entirely.
6. **`classify_failure(&wasmtime::Error, bool)`** is a natural fit for the adapter's error-translation seam — it already does what the ADR describes (map runtime error → wasmos error taxonomy), but takes `wasmtime::Error` by reference so the caller has to name that type. The adapter should own this function; consumers would call `girder_core::FailureClass::from(runtime_error)` instead.
