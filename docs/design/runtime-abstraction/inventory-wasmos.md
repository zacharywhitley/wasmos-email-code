# Phase 0 inventory — `wasmos`

- **Repo:** `~/git/wasmos`
- **Scan date:** 2026-08-26
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`, and the six deferred excluded workspace members — `wasmos-audit-provider`, `wasmos-chronos-admin-client`, `wasmos-chronos-girder-dispatcher`, `wasmos-chronos-zenoh-workers`, `wasmos-chronos-continuity`, `wasmos-chronos-browser-delegate`)
- **Raw matches:** 709 categorised sites across the top ~20 files
- Comments stripped before matching. Doc-string mentions of wasmtime symbols are NOT counted.

The primary consumer in the ecosystem. Deepest and broadest wasmtime API surface of any repo in the inventory — this is where every capability that has to be modelled in the runtime API lives.

## Cargo.toml pins

Uniformly `48.0.0` except `tests/wasm-cm-parse-suite` (pinned `=47.0.2`). No `wasmtime-wasi-http` dep anywhere in the tree.

| file | line | dep | features / notes |
|---|---:|---|---|
| `Cargo.toml` (workspace) | 282 | `wasmtime` | default features |
| `Cargo.toml` (workspace) | 283 | `wasmtime-wasi` | default features |
| `Cargo.toml` (root `wasmos-runtime`) | 506 | `wasmtime` | `component-model-bytes` |
| `Cargo.toml` (root `wasmos-runtime`) | 507 | `wasmtime-wasi` | default |
| `crates/adapter-endive/Cargo.toml` | 28 | `wasmtime` | `component-model-bytes` |
| `crates/adapter-js/Cargo.toml` | 21 | `wasmtime` | `component-model-bytes` |
| `crates/adapter-wamr/Cargo.toml` | 28 | `wasmtime` | `component-model-bytes` |
| `crates/host-wamr/Cargo.toml` | 20 | `wasmtime` | default |
| `crates/wasmos-artifact-service-host/Cargo.toml` | 41 | `wasmtime` | `component-model, runtime` |
| `crates/wasmos-component-manager/Cargo.toml` | 43 | `wasmtime` | `component-model-bytes` |
| **`crates/wasmos-runtime-provider/Cargo.toml`** | 18 / 39 | `wasmtime` (Cargo-feature-gated: `wasmtime = ["dep:wasmtime"]`) | **optional dep** — `cranelift, runtime, component-model, gc, gc-drc, threads`. Only in-scope precedent for hiding wasmtime behind a Cargo feature. |
| `crates/wasmos-transport-iroh/Cargo.toml` | 179 | `wasmtime` | example dev-dep |
| `crates/wasmosctl/Cargo.toml` | 65 / 81 | `wasmtime` + `wasmtime-wasi` | `component-model, async, runtime, cranelift` (deliberately different feature-set than root — the exclude-list rationale in workspace root) |
| `examples/fc-admission-demo/Cargo.toml` | 36 | `wasmtime` | default |
| `tests/e2e-wasm32/host/Cargo.toml` | 31 / 32 | `wasmtime` + `wasmtime-wasi` | `component-model-bytes` / default |
| `tests/e2e-audit-wasm/host/Cargo.toml` | 33 / 34 | same | same |
| `tests/e2e-wasmosctl-composed/host/Cargo.toml` | 45 | `wasmtime-wasi` | (no wasmtime dep of its own) |
| `tests/wasm-cm-parse-suite/Cargo.toml` | 49 | `wasmtime` (`=47.0.2` pinned) | `component-model, component-model-async, component-model-bytes, cranelift, runtime, gc, gc-drc, gc-null, threads, stack-switching, async` |

**Union of features across all in-scope consumers:** `component-model, component-model-bytes, component-model-async, async, runtime, cranelift, gc, gc-drc, gc-null, threads, stack-switching`. The abstraction must model all of these as either capabilities or engine-config knobs.

## `wasmtime::component::bindgen!` blocks — 22 total

**Twelve are in the root `wasmos-runtime` crate**, and five of those are `pub mod {...}` sub-invocations in `src/lib.rs` that copy-paste a shared `with:` table mapping every `host:wasmtime/*` resource type to a `Host*` Rust type in `crate::internal`:

| file | line | world | path | notable options |
|---|---:|---|---|---|
| `src/grants_introspect.rs` | 38 | `grants-introspect-world` (inline pkg) | `wit` | |
| `src/host_invocation.rs` | 113 | `host-invocation` (inline pkg) | `wit` | |
| `src/host_kv.rs` | 28 | `host-kv` (inline pkg) | `wit` | |
| `src/host_network.rs` | 80 | `host-network` (inline pkg) | `wit` | `imports { "wasmos:host/network@0.1.0": async }`, resource `with:` |
| `src/continuity.rs` | 43 | `continuity-host` (inline pkg) | `wit` | |
| `src/zerofs.rs` | 81 | `object-store-host` (inline pkg `zerofs:component@0.1.0`) | (inline) | `imports { default: async }`, `require_store_data_send: true` |
| `src/configuration.rs` | 43 | `wasmos:configuration/configuration-provider` | `wit` | `exports { default: async }` |
| `src/admission.rs` | 34 | `fc-admission` | `wit/admission-world` | `imports { default: trappable }` |
| `src/wasip2_host/mod.rs` | 258 | `wasip2-host-native` | `wit` | `imports { "wasmos:runtime/timers@0.3.0": async, "wasip2:host/primitives.net-wait": store \| trappable }` |
| `src/lib.rs` | 435 | `runtime-host` (root `pub mod bindings`) | `wit` | huge `imports:` list (async for host:wasmtime/{refs,component,linker,instance} + wasmos:host/{timers,http,http-streaming,websocket}); huge `with:` mapping every `host:wasmtime/*` resource to a `Host*` type in `crate::internal` + `wasmos:host/websocket.connection` |
| `src/lib.rs` | 504 | `control-plane-actor` (`pub mod actor`) | `wit` | same `imports:` / `with:` as `runtime-host` minus `websocket`; `exports { default: async }` |
| `src/lib.rs` | 563 | `control-plane-frontend` (`pub mod frontend`) | `wit` | same shape as `actor` |
| `src/lib.rs` | 618 | `wasmos:manifest/manifest-seed` (`pub mod seed`) | `wit` | `exports { default: async }` |
| `src/lib.rs` | 830 | `runtime-host-latest` (`pub mod latest`) | `wit-latest` | (no other opts) |
| `crates/wasmosctl/src/lib.rs` | 75 | `audit-client` | `wit/wasmosctl-audit-world` | `exports { default: async }` |
| `crates/wasmos-artifact-service-host/src/lib.rs` | 48 | `artifact-service-native-host` | `../../wit/deps/host-artifact-service` | resource `with:` |
| `crates/host-wamr/src/lib.rs` | 216 | `runtime-host` | `../../wit/host-wamr` | resource `with:` |
| `tests/e2e_{browser,continuity,node}_to_wasmtime.rs` | 85 / 56 / 70 | `wasmos:continuity/counter-workload` | `wit` | 3 identical blocks — good candidates to consolidate |
| `tests/e2e-wasm32/host/tests/smoke.rs` | 28 | `smoke-world` | `../guest/wit` | `exports { default: async }` |
| `tests/e2e-audit-wasm/host/tests/smoke.rs` | 70 | `smoke-world` | `../guest/wit` | `exports { default: async }` |

Observations:
- The **five `pub mod`-scoped bindgen! blocks in `src/lib.rs`** (`bindings`, `actor`, `frontend`, `seed`, `latest`) share a common `with:` mapping to `Host*` Rust types in `crate::internal`. Any runtime abstraction has to either keep those five blocks or hoist the shared `with:` table into a re-usable definition.
- The three `tests/e2e_{browser,continuity,node}_to_wasmtime.rs` blocks import the same `wasmos:continuity/counter-workload` world with no `with:` — consolidatable.

## Category rollup

| category | count | note |
|---|---:|---|
| **error** | 140 | dominant — `wasmtime::Result` ~130 sites, `wasmtime::Error::msg`, `wasmtime::Trap`, `wasmtime::error::Ok` |
| **types** | 121 | `Val`, `ValType`, `Ref`, `RefType`, `HeapType`, `StorageType`, `FieldType`, `Mutability`, `ExternType`, `component::Val`, `component::Type`, `component::types::ComponentItem` — biggest single crate is `src/conversions.rs` (93 refs, all `Val`/`ValType`/`Ref` marshalling) |
| **engine** | 86 | `Engine`, `Config`, `Config::new`, `Engine::new`, `OptLevel::{None,Speed,SpeedAndSize}`, `Strategy::{Auto,Cranelift}`, `RegallocAlgorithm::{Backtracking,SinglePass}` |
| **linking** | 69 | `component::Linker`, `component::Linker::new`, `component::HasData`, `component::HasSelf`, `wasmtime::Linker` (core, host_wasmtime_component only) |
| **wasi** | 62 | `WasiCtx`, `WasiCtxBuilder`, `WasiView`, `WasiCtxView`, `DirPerms`, `FilePerms`, `p2::add_to_linker_async` + `p1::add_to_linker_sync`, `p2::bindings::sync::Command`, `p2::bindings::Command`, `WasiP1Ctx`, sub-view traits `WasiCliView`, `WasiClocksView`, `WasiRandomView`. **`wasmtime_wasi_http` not used anywhere.** |
| **instantiation** | 55 | `Store::new`, `StoreContextMut`, `Instance::new_async`, `component::Instance`, `StoreLimits*` (see note below) |
| **component-model** | 36 | `component::Component` (bare type refs) |
| **resources** | 33 | `component::Resource`, `component::ResourceTable`, `Resource::new_borrow`, `component::ResourceTableError` |
| **async** | 26 | `component::{StreamReader, StreamProducer, StreamConsumer, StreamResult, FutureReader, Source, Destination, Access, Accessor}` — component-model async streaming/concurrency surface, only in `src/host_layer1.rs` + `src/wasip2_host/mod.rs` + one streaming test |
| **bindgen-macro** | 22 | see table above |
| **other:gc-heap** | 20 | WasmGC surface — `StructType`, `StructRef`, `StructRefPre`, `ArrayType`, `ArrayRef`, `ArrayRefPre`, `OwnedRooted`, `Collector::{Auto, DeferredReferenceCounting, Null, Copying}` — not covered by any §42 category; **first repo where WasmGC is used** |
| core-modules | 7 | `Module`, `Func`, `Memory`, `Table`, `Global`, `SharedMemory`, `MemoryType::shared` |
| compilation | 19 | `component::Component::from_binary/new`, `Module::from_binary/new/validate` |
| **profiling** | 5 | `ProfilingStrategy::{None, PerfMap, JitDump, VTune, Pulley}` — **only repo that uses profiling** |
| **debugging** | 5 | `WasmBacktrace`, `FrameInfo`, `WasmBacktraceDetails::{Enable, Disable, Environment}` — **only repo that uses backtrace/debug** |
| **caching** | 3 | `CacheConfig::new`, `Cache::new`, `Cache` — plus indirect via runtime config knobs |
| **fuel / epochs / memory-limits / serialization** | **0** | none |

**Note on memory-limits**: `wasmtime::StoreLimits`, `StoreLimits::default`, and `StoreLimitsBuilder::new` are counted under `instantiation` per the grep rule (any `Store*` symbol → instantiation). There are 6 such rows (5 in `src/internal.rs`, 1 in `src/host_wasmtime_core.rs`) that logically belong to `memory-limits`. Girder's `ResourceLimiter` play does not appear here — wasmos ships `StoreLimits*` but not the trait-impl-based limiter.

## Files with heaviest usage (top 10)

| rank | file | hits |
|---:|---|---:|
| 1 | `src/conversions.rs` | 93 (nearly all `Val`/`ValType`/`Ref` marshalling) |
| 2 | `src/internal.rs` | 81 (host state + big `wasmtime::Result` return surface) |
| 3 | `src/host_wasmtime_misc.rs` | 45 (WasmGC + profiling + backtrace + shared memory) |
| 4 | `src/lib.rs` | 40 (5 bindgen! blocks + host-type re-exports at 338-401) |
| 5 | `src/host_wasmtime_core.rs` | 38 (Config knobs + Engine construction + core-Module linker) |
| 6 | `src/host_wasmtime_component.rs` | 31 (component::Linker construction + Val marshalling) |
| 7 | `src/host_layer1.rs` | 20 (component streams: StreamReader/Producer/Consumer + Accessor) |
| 8 | `src/host_invocation.rs` | 20 (Store::new + bindgen! for host-invocation world) |
| 9 | `src/wasip2_host/mod.rs` | 19 (wasip2 native host: FutureReader + bindgen!) |
| 10 | `src/component_manager_boot.rs` | 17 (10× Component::from_binary + engine construction) |

Next tier: `crates/wasmosctl/src/lib.rs` (15), `tests/e2e_streaming_sandwich.rs` (14), `src/zerofs.rs` (13), `src/configuration.rs` (12), `crates/host-wamr/src/wit_impls.rs` (11).

## Distinctions the ADR should flag

1. **Only repo with WasmGC (~20 sites).** `StructType`, `ArrayType`, `Collector::*` in `src/host_wasmtime_misc.rs` + `src/lib.rs`. The wasmos-runtime-api must expose WasmGC as a capability (`wasm:gc`) and the LTS adapter must satisfy it — this is where the `gc, gc-drc` feature pin comes from.
2. **Only repo with profiling + debugging surface.** `ProfilingStrategy::{PerfMap, JitDump, VTune, Pulley}` (5 arms) and `WasmBacktraceDetails::{Enable, Disable, Environment}` (3 arms) in `host_wasmtime_misc.rs`. These are exposed as host-invocation surface (the `host:wasmtime/*` WIT interfaces map to these Rust types). Any abstraction needs a way for host-invocation guests to configure profiling/backtrace without the abstraction hiding the strategy enum.
3. **Only repo with component-model async streams (~26 sites).** `StreamReader`, `StreamProducer`, `StreamConsumer`, `StreamResult`, `FutureReader`, `Source`, `Destination`, `Access`, `Accessor` in `host_layer1.rs` + `wasip2_host/mod.rs`. This is the wasip2 async surface — foundational for the runtime API's async story (ADR §18).
4. **Component-model `Val` marshalling is enormous — 93 hits in one file.** `src/conversions.rs` is the entire host-side marshalling layer between wasmtime `Val` variants and wasmos-side types (bool/int/float/list/record/variant/enum/option/result/tuple/resource). Any abstraction has to either keep `Val` as a first-class opaque type or provide an equivalent marshalling protocol.
5. **`wasmos-runtime-provider` is the ONLY in-scope precedent for optional wasmtime.** `wasmtime = ["dep:wasmtime"]` in `Cargo.toml:18` + `optional = true` on the dep. It builds without wasmtime when the feature is off. This is the closest existing shape to what the `wasmos-runtime` selector crate should look like.
6. **Five `pub mod`-scoped bindgen! blocks share a copy-paste `with:` table.** `src/lib.rs:435, 504, 563, 618, 830` all map every `host:wasmtime/*` resource type to a `Host*` Rust type in `crate::internal`. Any abstraction has to either preserve the five separate blocks or hoist the shared `with:` map into a reusable macro/definition. The `pub mod latest` block at 830 is the newest and points at `wit-latest` — this is likely the shape the runtime API's bindgen wrapper should take.
7. **`wasmtime::Result` return type dominates.** 130+ sites, most in `src/internal.rs` (the host trait impls have ~60 `-> wasmtime::Result<()>` returns) and `src/host_wasmtime_*.rs`. Every host trait impl generated by the five bindgen! blocks in `src/lib.rs` returns `wasmtime::Result<...>` — replacing that with a first-party `RuntimeResult<T>` alias would ripple across all 130 sites.
8. **Sync + async wired in parallel.** `wasmtime_wasi::p1::add_to_linker_sync` for the wasip1 path (`host_wasmtime_component.rs:47`); `wasmtime_wasi::p2::add_to_linker_async` for the wasip2 path (11 sites). The runtime API's linker abstraction has to support both — cannot force everything through one flavour.
9. **wasmos hosts ALL of ducklink + girder + tvm-wasm + wasm-cm's capabilities plus its own.** The Phase 1 runtime API design has to satisfy: caching (dcuk), WasmGC (wasmos), profiling (wasmos), backtrace/debug (wasmos), pooling allocator (girder), epoch interruption (girder), ResourceLimiter (girder), async streams (wasmos), sync + async linkers (wasmos + ducklink), core-Wasm + component-model (all), TypedFunc (tvm-wasm + girder), `Val` marshalling (wasmos). This is the largest superset.
10. **No `wasmtime_wasi_http` anywhere** — the HTTP capability is exposed through wasmos's own `wasmos:host/http` + `http-streaming` bindings, not through `wasmtime_wasi_http`. Ducklink is the only inventory repo that uses `wasmtime_wasi_http` directly. The runtime API's `wasi:http` capability has to be satisfiable by both flavours.
