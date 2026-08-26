# Phase 0 inventory — `tvm-wasm`

- **Repo:** `~/git/tvm-wasm`
- **Scan date:** 2026-08-26
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`; `bench-framework/runner-wasmer` uses `wasmer::*`, not wasmtime, excluded)
- **Raw matches:** ~670+ symbol hits across 24 files
- **`wasmtime_wasi::*` / `wasmtime_wasi_http::*`:** none anywhere

The largest wasmtime consumer in the inventory. The bulk of the hits are core-Wasm host mechanics — `Linker::new` + `linker.func_wrap` closures + `Caller`/`Extern`/`Memory` — driving the TVM (TypedFunc-based Virtual Machine) integration.

## Cargo.toml pins

| file | line | dep | version | features |
|---|---:|---|---|---|
| `Cargo.toml` (workspace) | 42 | `wasmtime` | `48.0.0` | `component-model, cranelift, runtime` |
| `crates/tvm-wasmtime/Cargo.toml` | 10 | `wasmtime` | workspace | `[dependencies]` (production) |
| `crates/tvm-guest-mm/Cargo.toml` | 30 | `wasmtime` | workspace | `[dev-dependencies]` only |
| `crates/tvm-guest-mm-link/Cargo.toml` | 17 | `wasmtime` | workspace | `[dev-dependencies]` only |
| `bench-framework/runner/Cargo.toml` | 11 | `wasmtime` | workspace | `[dependencies]` (binary) |

No `wasmtime-wasi` / `wasmtime-wasi-http` deps anywhere. Note: `engine_config.rs:19-21` comment references a `pooling-allocator` feature not listed in the workspace root pin — probably relying on wasmtime defaults.

## `wasmtime::component::bindgen!` blocks — 2 total

| # | file | line | world | path | notes |
|---:|---|---:|---|---|---|
| 1 | `crates/tvm-wasmtime/src/bindings.rs` | 8 | `tvm-guest` | `../../wit` | Root world for the crate; `pub mod bindings` in `src/lib.rs:41` exposes it |
| 2 | `crates/tvm-wasmtime/tests/end_to_end_guest.rs` | 18 | `tvm-guest-demo` | `../../wit` | Test-only; `with:` remaps `tvm:memory/{types,manager,bytes}` → production bindings |

## Category rollup

| category | count | note |
|---|---:|---|
| **linking** | 168 | `Linker::new`, `Linker::define`, `linker.func_wrap` (52 in `raw_linker.rs` alone, plus 52 more for shared), `add_to_linker` |
| **instantiation** | 158 | `Store::new` (dominant), `linker.instantiate`, `AsContext*`, `StoreContextMut` |
| **core-modules** | 137 | `Memory`, `MemoryType`, `Extern`, `Caller`, `Global*`, `Mutability`, `Instance` |
| **engine** | 108 | `Engine`, `Config`, `Engine::default`/`::new`, `Config::new` |
| **compilation** | 60 | `Module::new` (dominant), `Component::from_binary`, `Component::new` |
| error | 20 | `wasmtime::Result` returns only — no `Error`/`Trap`/`TrapCode` anywhere |
| component-model (pure) | 12 | `component::{Component, Linker, HasSelf}`, `bindgen!` |
| types | 4 | 2 lines only — `Val::I32`, `ValType::I32`, `GlobalType::new`, `Mutability::Const` |
| other | 3 | `InstanceAllocationStrategy`, `PoolingAllocationConfig`, `use` |
| bindgen-macro | 2 | see table above |
| **wasi / async / resources / fuel / epochs / memory-limits / caching / serialization / debugging / profiling** | **0** | not exercised anywhere |

Zero advanced-feature use — no fuel, no epochs, no `StoreLimits*`, no `Config::cache_*`, no serialize/precompile, no async, no resources, no WASI. Everything is core-Wasm mechanics plus one CM binding.

## Files with heaviest usage (top 10)

| rank | file | approximate hits |
|---:|---|---:|
| 1 | `crates/tvm-wasmtime/src/raw_linker.rs` | ~125 (52× `linker.func_wrap`, ~70× `Caller`/`Extern`/`Memory` inside closures) |
| 2 | `bench-framework/runner/src/main.rs` | ~50 |
| 3 | `crates/tvm-guest-mm/benches/full_matrix.rs` | ~64 |
| 4 | `crates/tvm-wasmtime/tests/guest_rt_integration.rs` | ~25 |
| 5 | `crates/tvm-wasmtime/src/imported.rs` | ~23 (public API surface) |
| 6 | `crates/tvm-guest-mm/tests/pool_grow_on_demand.rs` | ~20 |
| 7 | `crates/tvm-guest-mm-link/tests/element_segments.rs` | ~18 |
| 8 | `crates/tvm-guest-mm/benches/guest_mm_dispatch.rs` | ~16 |
| 9 | `crates/tvm-wasmtime/src/builder.rs` | ~15 |
| 10 | `crates/tvm-wasmtime/tests/cross_region_above_4gib.rs` | ~13 |

## Public API surface exposing wasmtime types

Only **`tvm-wasmtime`** exposes wasmtime types publicly. `tvm-guest-mm`, `tvm-guest-mm-link`, `tvm-tests`, `tvm-guest-rt` have zero wasmtime types in their public API — wasmtime lives in `[dev-dependencies]` for the first two, isn't declared at all in the third. The src-side references in `tvm-guest-mm/src/module.rs`, `tvm-guest-mm-link/src/lib.rs`, and `tvm-guest-mm/src/{lib,dispatch,wasi_spill}.rs` are all doc comments (`///`, `//!`).

### `tvm-wasmtime` public items whose signature contains a `wasmtime::` type

| item | file:line | leaked types |
|---|---|---|
| `TvmHost::register_imported` | `src/host.rs:732-736` | `wasmtime::StoreContextMut`, `Linker`, `Result` |
| `CachedGuestMemory::memory` (pub field) | `src/host.rs:7-8` | `wasmtime::Memory` |
| `ImportedSetup<T>` (public type alias) | `src/imported.rs:41-46` | `wasmtime::{Result, Engine, Store, Linker}` |
| `ImportedRegion::memory` (pub field) | `src/imported.rs:50-52` | `wasmtime::Memory` |
| `ImportedRegion::{new, read, write, memory()}` | `src/imported.rs:61-202` | `StoreContextMut`, `AsContext`, `AsContextMut`, returns `Memory` |
| `build_imported_setup{,_with_data}` | `src/imported.rs:220, 268` | returns `ImportedSetup<_>` |
| `create_imported_in_store` | `src/imported.rs:305-309` | `&mut wasmtime::Store<crate::TvmHost>` |
| `add_to_linker` / `add_shared_to_linker` / `add_concurrent_to_linker` / `add_per_actor_to_linker` / `add_to_linker_with` | `src/linker.rs:12-73` | `component::Linker`, `component::HasSelf`, `Result` |
| `WasmtimeMemoryRegion` (struct + `new` + `from_memory` + `raw`) | `src/memory_factory.rs:29-51` | `Memory`, `MemoryType`, `StoreContextMut` |
| `impl RuntimeMemoryRegion<wasmtime::Store<T>> for WasmtimeMemoryRegion` | `src/memory_factory.rs:53-90` | **trait impl parameterized on `wasmtime::Store` — the leakiest surface** |
| `RuntimeMemoryRegion` (trait) | `src/memory_factory.rs:13-27` | generic in `Cx` but every impl in-tree uses `wasmtime::Store<T>` |
| `TvmBuilder::build` | `src/builder.rs:102` | `-> wasmtime::Result<(Engine, Store<TvmHost>, Linker<TvmHost>)>` |
| `TvmBuilder::build_component` | `src/builder.rs:110-112` | `-> wasmtime::Result<(Engine, Store<TvmHost>, component::Linker<TvmHost>)>` |
| `imported_region_engine_config` / `pooling_imported_region_engine_config` | `src/engine_config.rs:39, 61` | return `wasmtime::Config` |
| `add_raw_imports{,_with_memory_name}` / `add_raw_shared{,_with_memory_name}` | `src/raw_linker.rs:116, 124, 715, 724` | `&mut Linker<T>` in, `wasmtime::Result<()>` out; closures internally use `Caller`, `Extern`, `Memory` |
| `spill_runtime_region` / `load_runtime_region` | `src/runtime_persist.rs:30, 49` | generic in `Cx, M`; usage-site fixes `M = WasmtimeMemoryRegion`, `Cx = wasmtime::Store<T>` |
| `pub mod bindings` (re-exports of `bindgen!`) | `src/lib.rs:41`, `src/bindings.rs` | every `Host` trait / `Handle` / `RegionKind` is wasmtime-component-model output |

`src/lib.rs:57-76` re-exports the above under the crate root and `src/prelude.rs:11-24` bundles the ergonomic subset — every downstream `use tvm_wasmtime::prelude::*` inherits the wasmtime 48.0.0 pin through `TvmBuilder`, `ImportedRegion`, `add_to_linker`, and `WasmtimeMemoryRegion`.

### Downstream surfaces (the `girder` edge)

- `tvm-wasmtime` is the sole "wasmtime edge" of tvm-wasm — what girder pulls via `tvm-wasmtime`.
- `tvm-guest-mm`, `tvm-guest-mm-link` are wasmtime-clean at the API level (dev-deps only).
- `tvm-tests` has no wasmtime dep in Cargo.toml at all; only uses `tvm_wasmtime::TvmHost`.
- `bench-framework/runner` is a binary crate — no public API — but drives wasmtime directly in `src/main.rs` for the M32 / M64 / TVM baselines.

## Distinctions the ADR should flag

1. **The whole crate's raison d'être is a wasmtime-shaped API.** Unlike wasm-cm (where the `HostEngine` trait already sits in front of wasmtime), tvm-wasmtime's public surface is deliberately parameterised on `wasmtime::Store<T>`, `wasmtime::Linker<T>`, `wasmtime::component::Linker<T>`, etc. — this is not a leak-by-accident, it's the design. Moving it behind the runtime API means recreating the `TvmBuilder` / `ImportedRegion` / `add_raw_imports` surface with adapter-owned handle types.
2. **The `RuntimeMemoryRegion<wasmtime::Store<T>>` trait impl is the leakiest single surface.** Any adapter must offer an equivalent "region memory backed by a runtime store" abstraction that keeps the guest-side unchanged. Not obvious how to model this generically.
3. **~104 `linker.func_wrap` closures.** `raw_linker.rs` alone has 52 sync closures for `add_raw_imports*` and 52 more for `add_raw_shared*`. Each uses `Caller<'_, T>` + `Extern::Memory` + `Memory::data`. This is the single biggest "host-import registration" body in the inventory. The runtime API's import-registration abstraction has to be efficient enough here to not regress this hot path.
4. **Zero advanced features used.** tvm-wasm is purely core-Wasm + one CM binding — no epoch, no fuel, no `StoreLimits`, no async, no WASI, no resources. Its needs are a subset of girder's.
5. **The girder integration point is the sole leak that matters upstream.** tvm-wasm consumers are (a) girder via `girder-wasmtime` and (b) internal tests / benchmarks. Removing tvm-wasm's wasmtime leak into girder is what breaks the girder → tvm chain of the version pin.
6. **`wasmtime::Result` return type without corresponding `wasmtime::Error` usage.** All 20 error-category hits are `wasmtime::Result<…>` returns; there is no `wasmtime::Error::msg`, no `Trap`, no `TrapCode` construction in the whole tree. Whatever a first-party `Result<T>` alias is, it needs to be `From<anyhow::Error>` (or equivalent) so these return sites stay short.
