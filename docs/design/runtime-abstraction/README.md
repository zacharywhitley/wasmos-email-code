# Runtime abstraction — Phase 0 inventory index

Companion to [ADR-0029 — Runtime abstraction + Wasmtime LTS/edge versioning](../../adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md). Executes step 1-2 of ADR §63 (inventory every direct wasmtime dependency, categorise the APIs consumed) across the six path-dep-linked repos that shared the wasmtime 47→48 upgrade in 2026-08-26.

**Scan date:** 2026-08-26. **Wasmtime version pinned everywhere:** 48.0.0 (one exception — `wasmos/tests/wasm-cm-parse-suite` still pinned to `=47.0.2`).

## Reports

- [`inventory-wasmos.md`](inventory-wasmos.md) — 709 sites, largest surface (biggest superset)
- [`inventory-wasm-cm.md`](inventory-wasm-cm.md) — 459 sites, only 1 bindgen! block
- [`inventory-ducklink.md`](inventory-ducklink.md) — 450 sites, 44 bindgen! blocks (17 duplicated to submodule)
- [`inventory-girder.md`](inventory-girder.md) — 144 sites, only repo with epoch + ResourceLimiter + pooling
- [`inventory-tvm-wasm.md`](inventory-tvm-wasm.md) — 670+ sites, densest linker/instantiation surface
- [`inventory-datalink.md`](inventory-datalink.md) — 83 sites, thinnest wasmtime consumer

## Cross-repo synthesis

### Feature coverage — what the runtime API MUST model

Union of wasmtime capabilities actually consumed across all six repos. Only categories with real usage are listed; every feature below has at least one production consumer in the inventory.

| Capability | Consumers | Note |
|---|---|---|
| **component-model** | all six | universal — the abstraction cannot make it optional |
| **core-modules** (`Module`, `Instance`, `Func`, `Memory`, `Table`, `Global`) | wasmos, wasm-cm, girder, tvm-wasm | tvm-wasm and wasm-cm use it heavily; girder for SIR/TVM paths; wasmos only in `host_wasmtime_misc.rs` |
| **wasi p2 sync + async linkers** | wasmos, ducklink, datalink, girder | both `p2::add_to_linker_sync` and `p2::add_to_linker_async` are in-use — the API can't pick one flavour |
| **wasi p1 sync** | wasmos only | `host_wasmtime_component.rs:47` |
| **wasi-http** | ducklink only | via `wasmtime_wasi_http::p2::add_only_http_to_linker_sync`; wasmos uses its own `wasmos:host/http` bindings |
| **resources** (`Resource`, `ResourceTable`, `ResourceAny`, `ResourceType`) | all six | ducklink is the densest (~140 sites); untyped `ResourceAny` used in ducklink for cross-boundary connection handles |
| **component-model async streams** (`StreamReader`, `Producer`, `Consumer`, `FutureReader`, `Accessor`) | wasmos only | ~26 sites in `host_layer1.rs` + `wasip2_host/mod.rs` |
| **async instantiation** (`Instance::new_async`, `Command::instantiate_async`, generated `*Pre::instantiate` async paths) | wasmos, ducklink, datalink, girder | fully sync in ducklink except for `Command::instantiate_async` |
| **caching** (`Cache::from_file`, `Config::cache`) | ducklink | three build_engine sites; **first-class API requirement per ADR §22-23** |
| **serialization** (`Component::deserialize`, `engine.precompile_component`) | ducklink | HMAC-sealed `.cwasm` path in `ducklink-host` |
| **epoch interruption** (`Config::epoch_interruption`, `set_epoch_deadline`, `UpdateDeadline::Yield`) | girder | ~20 call sites; required for actor cooperative scheduling |
| **memory-limits** (`ResourceLimiter` trait) | girder | 3 impls on public structs, 7 `store.limiter(…)` calls |
| **StoreLimits** (`StoreLimits`, `StoreLimitsBuilder`) | wasmos | 6 sites in `internal.rs` + `host_wasmtime_core.rs` |
| **pooling allocator** (`PoolingAllocationConfig`, `InstanceAllocationStrategy::Pooling`) | girder + wasmos | girder wires 9 knobs; wasmos-runtime-provider mirrors the shape |
| **WasmGC** (`StructType`, `ArrayType`, `Collector::*`) | wasmos only | ~20 sites in `host_wasmtime_misc.rs` + `lib.rs`; drives the `gc, gc-drc` feature pins across the workspace |
| **profiling** (`ProfilingStrategy::{PerfMap, JitDump, VTune, Pulley}`) | wasmos only | 5 arms; exposed as host-invocation surface |
| **debugging / backtrace** (`WasmBacktrace`, `FrameInfo`, `WasmBacktraceDetails::*`) | wasmos only | 5 sites; also host-invocation surface |
| **shared memory** (`SharedMemory`, `MemoryType::shared`) | girder + wasmos | 2 sites each; wasmos exposes as host-invocation, girder uses for TVM shared-region |
| **TypedFunc** (`TypedFunc<(i64,i64), i64>`) | girder, tvm-wasm, ducklink (tests) | 5 sites girder, extensive in tvm-wasm, 1 test in ducklink |
| **`Engine::same`** | ducklink | linker-cache key at `extension.rs:5869` — requires stable "same-runtime-instance" identity in the abstraction |
| **fuel** | none | zero direct references across all six repos |
| **serialization** | ducklink only | contained; other five have zero |

### Feature knobs actually flipped on `Config`

| knob | consumers |
|---|---|
| `wasm_component_model(true)` | all six |
| `wasm_exceptions(true)` | ducklink, wasmos, girder (transitively via feature `gc` unlocking) |
| `Config::cache(Some(_))` | ducklink only |
| `epoch_interruption(true)` | girder only |
| `allocation_strategy(InstanceAllocationStrategy::Pooling(…))` | girder |
| `memory_may_move(false)` | girder |
| `wasm_reference_types` / `wasm_threads` / `wasm_multi_value` / `wasm_bulk_memory` / `wasm_multi_memory` / `wasm_simd` / `wasm_tail_call` | wasm-cm, tvm-wasm (per-feature toggles in `adapters/wasmtime-core/engine.rs` + `builder.rs`) |
| `OptLevel::{None, Speed, SpeedAndSize}` / `Strategy::{Auto, Cranelift}` / `RegallocAlgorithm::{Backtracking, SinglePass}` | wasmos (exposed as `host:wasmtime/*` WIT surface) |

### `bindgen!` block counts

| repo | blocks | note |
|---|---:|---|
| ducklink | 44 (17 duplicated primary ↔ submodule) | 34 payload blocks in the two `lib.rs` files declare identical 17-world surfaces |
| wasmos | 22 | 5 are `pub mod`-scoped sub-invocations in `src/lib.rs` sharing a copy-paste `with:` table |
| datalink | 12 | all against `wit/compose-dynlink` (sync/async × guest/provider × plain/cli matrix) |
| girder | 4 | one per actor world (turn/loop/tvm/control); all async-heavy |
| tvm-wasm | 2 | 1 production + 1 test |
| wasm-cm | 1 | `hosts/rust-cm/src/lib.rs:61` — the entire wasm-cm CM-bindgen surface |
| **total** | **85** | |

### Leak-surface concentration

Which repos leak wasmtime types through their **downstream-visible public API** (versus using wasmtime internally-only):

| repo | leak severity | note |
|---|---|---|
| **wasmos** | **highest** | Root crate; `Host*` types in `crate::internal` re-exported via 5 bindgen `pub mod` blocks; ~130 `wasmtime::Result` returns; `wasmtime::Val`/`ValType`/`Ref` marshalling is the whole `conversions.rs` module (93 sites) |
| **tvm-wasm** | **high** | `RuntimeMemoryRegion<wasmtime::Store<T>>` trait impl parameterised on `wasmtime::Store` — leakiest single surface in the whole inventory; `TvmBuilder::build` returns `(Engine, Store<TvmHost>, Linker<TvmHost>)` |
| **ducklink** | high | `ExtensionStoreState` (`pub struct` with `WasiCtx`+`WasiHttpCtx`+`ResourceTable`+`ExtensionServices`); `load_component_with_dynlink(engine: &Engine, component: &Component, …) -> wasmtime::Result<ExtensionInstance>`; `impl WasiView`, `impl WasiHttpView`, `impl HasData` on public types |
| **girder** | medium | 15 `Runtime` methods return `wasmtime::Result` (this is what downstream wasmos crates see); one deliberate `GirderEngine::engine() -> &wasmtime::Engine` leak; `impl ResourceLimiter` on 3 public structs |
| **wasm-cm** | medium | 65+ `wasmtime::Result` returns across `hosts/rust*`; single bindgen! site is the whole CM surface |
| **datalink** | contained | `datalink-contract` leaks just `&Engine + &Component` on 2 fns; `datalink-dynlink` leaks extensively but only to itself + wasmos (through re-exported bindgen surfaces + `#[macro_export]` `impl_datalink_dynlink_host!`) |

### Uniform patterns across the ecosystem

- **`wasmtime::Result` return type is the single largest common leak.** All six repos use `wasmtime::Result<T>` extensively on public functions. Introducing a first-party `wasmos_runtime::Result<T>` alias (or a re-export shim inside each adapter) is the single highest-leverage change to reduce leak-surface. Estimated ~500 sites across all six repos.
- **`wasmtime::Error::msg(fmt!)` for ad-hoc error construction.** Present in wasmos, wasm-cm, ducklink, girder, datalink — always the same pattern. A first-party `RuntimeError::msg(fmt!)` needs to exist and be trivial to migrate to.
- **Nothing does `pub use wasmtime::*`.** Leaks are all via function signatures + struct fields + trait impls, not via re-exports. That's actually good news — no need to hunt down re-export chains.
- **Every consumer builds its own `WasiCtxBuilder`.** Datalink harnesses, ducklink extension loader, wasmos configuration/zerofs, wasmosctl. The 47→48 `FsPerms` migration hit datalink's single `preopened_dir` site directly. A first-party `Preopens` builder would keep the API stable across wasmtime-wasi's future churn.
- **No consumer uses `wasmtime::Store::add_fuel` or `set_fuel`.** Fuel is a zero-consumer capability in the inventory. It can be modelled as a capability (`wasmos:fuel`) but the LTS adapter doesn't need to implement it to satisfy any current consumer.

### Cross-repo duplication worth calling out

1. **17 bindgen! blocks duplicated verbatim** between `ducklink/crates/ducklink-runtime/src/lib.rs` and `ducklink/native-extension/ducklink/runtime/src/lib.rs`. The additive capability worlds (`storage`, `index`, `files`, `copy`, `secret`, `storage-write`, `table-stream`, `aggregate-incr`, `conn`, `file-write`, `index-write`, `settings`, `parser`, `optimizer`, `log-storage`, `arrow-ext`) share `duckdb:extension/types@5.0.0` via `with:` — a single `bindings::add_extension_worlds_to_linker(&mut runtime_linker)` fed by a capability set would collapse them.
2. **5 `pub mod`-scoped bindgen! blocks in wasmos** (`bindings`, `actor`, `frontend`, `seed`, `latest`) copy-paste a large `with:` table mapping `host:wasmtime/*` resource types. Hoisting the shared `with:` into a macro or reusable definition would collapse them.
3. **3 identical bindgen! blocks in wasmos `tests/e2e_{browser,continuity,node}_to_wasmtime.rs`** — same world, same path, no `with:`. Consolidatable into a shared test helper.
4. **5 identical `struct Host { wasi: WasiCtx, table: ResourceTable } + impl WasiView`** across `datalink/components/*/harness-rs/src/main.rs`. Each of the 5 harnesses carries its own private bindgen + `Host` struct. Not a code-sharing crate boundary today, but a candidate for a shared `wasmos-runtime-conformance` fixture layer.

## Categories that dropped to zero across the whole ecosystem

Six categories from ADR §42 have **zero direct consumers** in the whole inventory:

- `fuel` — no `Config::consume_fuel` / `Store::add_fuel` anywhere
- `debugging` — only wasmos (5 sites); every other repo zero
- `profiling` — only wasmos (5 sites); every other repo zero

Three more have single-repo use only (WasmGC, caching, serialization). The runtime API MUST model these because they have real consumers, but the LTS adapter shape can defer implementation until the specific consumer needs it.

## Implications for Phase 1 API design

Phase 1 (per ADR §43) defines the smallest `wasmos-runtime-api` capable of representing the inventory's requirements. The inventory suggests:

- **`Runtime` trait must be async-first.** Girder's 4 bindgen blocks all use `imports/exports { default: async }`; wasmos wires `p2::add_to_linker_async` in 11 sites; ducklink is the outlier (fully sync). The API needs to support both flavours without forcing consumers to pick one.
- **`CompiledComponent` and `CompiledModule` must be separate opaque handles.** Both are load-bearing (tvm-wasm + girder use `Module`, everyone uses `Component`). The runtime API shouldn't collapse them.
- **`RuntimeResource<T>` and `RuntimeResourceAny` are both needed.** Ducklink's connection-handle path uses `ResourceAny` (untyped); everyone else uses `Resource<T>` (typed).
- **`ExecutionContext` needs to carry `WasiCtx`, optional `WasiHttpCtx`, `ResourceTable`, and a `Box<dyn HostState>` slot.** All the store-state shapes in the inventory follow this pattern — the abstraction can be data-driven rather than trait-parameterised.
- **`Config`-style knobs must be a capability set, not a bag of setters.** Wasmos alone exposes `OptLevel`, `Strategy`, `RegallocAlgorithm`, `ProfilingStrategy`, `WasmBacktraceDetails`, `Collector`, WasmGC types as host-invocation surface — the abstraction has to represent them all without hard-coding wasmtime enum variants at the top level.
- **The `wasmos-runtime-conformance` crate has real fixtures to poach.** ducklink's `crates/storage-boundary-test` + `crates/table-stream-boundary-test`, wasmos's `tests/e2e_*_to_wasmtime.rs`, wasm-cm's `tests/differential` — these are natural sources for the executable-specification conformance suite in ADR §29.

## Excluded from this pass

The six deferred wasmos workspace members are inventoried in a follow-up pass:

- `wasmos-audit-provider` (wasm32-wasip2 cdylib)
- `wasmos-chronos-admin-client`
- `wasmos-chronos-girder-dispatcher`
- `wasmos-chronos-zenoh-workers`
- `wasmos-chronos-continuity`
- `wasmos-chronos-browser-delegate`

These are excluded from the primary workspace to avoid feature-union blowup; each has its own `[workspace]` block. They inherit the ecosystem's wasmtime pin but their leak-surface has not been scanned. Add before Phase 5 (dependency-graph CI).
