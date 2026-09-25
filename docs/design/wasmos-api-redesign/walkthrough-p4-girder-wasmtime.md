# Priority 4 walkthrough — girder-wasmtime

**Companion to** [`ledger.md`](./ledger.md), the two P1 walkthroughs, [`walkthrough-p2-sync-async.md`](./walkthrough-p2-sync-async.md), and [`walkthrough-p3-instance-services.md`](./walkthrough-p3-instance-services.md).

The ledger's coda called girder-wasmtime the third of three "heavy pre-ADR-0029 consumers" (sqlink-host, ducklink-runtime, girder-wasmtime). P1/P2/P3 audited the first two; this walkthrough audits girder. Same 6-step method; same wrong-first-verdict watch as P1's §9 codas.

**Headline finding.** Girder-wasmtime is **entirely migration territory, not new-abstraction territory**. The raw-wasmtime paths that produce the ledger's high counts (Store × 15, Linker × 11, SharedMemory, TypedFunc, ResourceLimiter, epoch_deadline_callback) all concentrate in **four core-module actor structs** (`SirActorInstance`, `RawTvmActorInstance`, `SharedRawTvmActorInstance`, `ImportedTvmActorInstance`), and every intent shape underneath them is **already served by an existing wasmos primitive** that girder simply hasn't migrated to. The component-model side of girder (`actor_host_wasmos.rs`, `control_ctl_wasmos.rs`) is already routed through the §23 escape hatch (`async_bridge::install_stateless_host_call` / `sync_bridge::install_stateless_host_call`) and does not leak wasmtime types outside those two files. Scope: **multi-session migration arc, not a redesign.**

One genuine API gap surfaces: **`ModuleInstance` has no typed-function sibling** to Priority 3's `Instance::call_typed_export`. Girder's four actor variants cache `wasmtime::TypedFunc<(i64, i64), i64>` for hot-path dispatch; the wasmos-side `ModuleInstance::call_function(name, args: &[CoreValue])` is untyped. Small refinement (~40 lines, mirrors P3's typed-export shape).

---

## 1. Site inventory (Step 1)

Real-live grep of live wasmtime references, excluding comments, doc lines, and `#[cfg(test)]` modules. See `girder-wasmtime/src/lib.rs:802` and `:2279` for the two test-mod boundaries — those account for ~30 of the ledger's raw hits.

### 1.1 lib.rs (2481 lines) — non-test wasmtime touches

| Site | Live use | Concept | Serves intent |
|---|---|---|---|
| `lib.rs:17-19` | `use wasmtime::{component::Component, Config, Engine, Store, Module, SharedMemory}` | Full raw-wasmtime import set on the crate root | Baseline |
| `lib.rs:358, 2047` | `impl wasmtime::ResourceLimiter for HostState` (and `SharedRawTvmState`) | Per-store memory-veto callback | I4 (memory-growth veto) |
| `lib.rs:497–592` | `GirderEngine::new{_pooled,_with}` — `Config::new()` + `Engine::new()` + `PoolingAllocationConfig::new` | Wasmtime engine construction | Baseline (already dual-wasmos: line 631 constructs `WasmtimeV48Runtime` alongside) |
| `lib.rs:733–737, 1712–1721` | `load_component / load_module` — file-to-`Component` / file-to-`Module` cache | Component/module compilation | I6 |
| `lib.rs:1627–1650` | `classify_failure(err: &wasmtime::Error, mem_tripped)` — downcasts `Trap::Interrupt`, formats trap | Failure-class classification | I9 (only truly engine-specific shape) |
| `lib.rs:1728–1745` | `create_region(data)` — `SharedMemory::new(&engine, MemoryType::shared(pages, 65536))` + one host-side `copy_nonoverlapping` fill (§13.3 SIR seal) | Cross-actor read-in-place dataset | I2 |
| `lib.rs:1770–1811` | `SirActorInstance { store: Store<HostState>, handle: TypedFunc<(i64, i64), i64> }` + `spawn()`: `Store::new`, `store.limiter`, `set_epoch_deadline`, `epoch_deadline_callback`, `Linker::new`, `linker.define("girder:sir", "region", region.mem)`, `instantiate_async`, `get_typed_func` | Core-module actor with SIR region import | I1+I2+I3+I4+I5+I6 (composite) |
| `lib.rs:1911–1995` | `RawTvmActorInstance { store: Store<RawTvmState>, handle: TypedFunc<(i64, i64), i64> }` + `spawn()`: same shape, but with `tvm_wasmtime::raw_linker_wasmos::add_raw_imports_per_actor_projected::<T>` (**already wasmos-routed**) followed by adapter's `core_import_bridge::install_core_imports` | Per-actor TVM host, raw imports | I1+I3+I4+I5+I6 + I8 (already served) |
| `lib.rs:2075–2154` | `SharedRawTvmActorInstance { store: Store<SharedRawTvmState>, wr/rd: TypedFunc<(i64, i64), i64> ×2 }` + `spawn()` using `tvm_wasmtime::raw_linker_wasmos::add_raw_shared` | Cross-actor shared TVM host | I1+I3+I4+I5+I6 + I8 (already served) |
| `lib.rs:2175–2262` | `ImportedTvmActorInstance { store: Store<HostState>, handle: TypedFunc<(i64, i64), i64>, _region: ImportedRegion }` + `spawn()` using `tvm_wasmtime::prelude::ImportedRegion` + `linker.define("tvm", &iname, region.memory())` | Per-actor tvm imported region | I1+I2+I3+I4+I5+I6 (composite) |
| `lib.rs:2192` | `use wasmtime::AsContextMut` — the ledger's "2 AsContext" hit | Reach `store.as_context_mut()` for `ImportedRegion::new` | Composite (I6 helper) |

**Not counted:** every `wasmtime::Result<...>` return, `wasmtime::Error::msg(...)` construction, and `wasmtime::UpdateDeadline::Yield` in preemption bodies — those are propagation glue, not conceptual leakage.

### 1.2 actor_host_wasmos.rs (816 lines) — non-test wasmtime touches

| Site | Live use |
|---|---|
| `actor_host_wasmos.rs:54` | `use wasmtime::component::{Component, Linker}` |
| `actor_host_wasmos.rs:483–495` | `install_actor_host_imports(engine: &wasmtime::Engine, linker: &mut Linker<HostState>, component: &Component)` — inside body: single call to `wasmos_runtime_wasmtime_v48::async_bridge::install_stateless_host_call` |

**Verdict:** two live raw-wasmtime types in this file, both **inside the signature of a helper that terminates in the §23 escape hatch**. The escape hatch IS the abstraction; the helper is doing exactly what P1 designed it to do. No leak beyond the boundary.

### 1.3 control_ctl_wasmos.rs (471 lines) — non-test wasmtime touches

| Site | Live use |
|---|---|
| `control_ctl_wasmos.rs:52` | `use wasmtime::component::{Component, Linker}` |
| `control_ctl_wasmos.rs:155–172` | `install_control_ctl_imports(engine, linker, component)` — inside body: single call to `wasmos_runtime_wasmtime_v48::sync_bridge::install_stateless_host_call` |

Same shape as 1.2. Same verdict.

### 1.4 girder-runtime (5 files with wasmtime hits)

| File | wasmtime touches | Nature |
|---|---:|---|
| `lib.rs` | 39 | Mostly `.map_err(|e| wasmtime::Error::msg(...))` boilerplate for error propagation up girder's public surface + one `wasmtime::Result<ActorRef>` return type |
| `actor_loop.rs` | 7 | Error-conversion boilerplate |
| `imported_tvm.rs` | 2 | `wasmtime::Module` re-export + one error-conversion |
| `raw_tvm.rs` / `shared_raw_tvm.rs` / `sir.rs` | 2 each | Same shape |
| `supervisor.rs` | 1 | Re-export of `wasmtime::Result` |
| `mailbox.rs` / `registry.rs` | 0 | Fully abstracted |

**Verdict:** girder-runtime is **the layer above girder-wasmtime that would naturally clean up once girder-wasmtime's four core-module actor structs migrate**. Its wasmtime touches are almost entirely error-propagation glue that would collapse to `wasmos_runtime_api::RuntimeError` under a completed migration.

---

## 2. Intent-shapes (Step 2) — nine distinct intents, all already served

For each cluster of wasmtime-type uses, the semantic operation girder is trying to accomplish, and whether an existing wasmos primitive covers it.

| # | Intent | Consumer sites | Already served? |
|---|---|---|---|
| **I1** | Actor lifecycle isolation — one `Store<T>` per actor, dropped at actor shutdown | `SirActorInstance`, `RawTvmActorInstance`, `SharedRawTvmActorInstance`, `ImportedTvmActorInstance` — 4 structs × `Store<T>` field + `Store::new(&engine, HostState::new(...))` on spawn | **Yes** — `Runtime::instantiate_module(module, ExecutionContext::new().with_consumer_state(HostState::new(...)))` returns an opaque `ModuleInstance` that owns the Store internally |
| **I2** | Cross-actor read-in-place shared memory — one `SharedMemory` filled once host-side, mounted as an import in each actor's linker | `create_region` (SIR: `SharedMemory::new` + `data().as_ptr()` unsafe fill) + `SirActorInstance::spawn` `linker.define(&store, "girder:sir", "region", region.mem.clone())`; also `ImportedTvmActorInstance` via `tvm_wasmtime::ImportedRegion::memory()` on the linker | **Yes** — `Runtime::create_shared_memory(SharedMemoryDescriptor)` returns opaque `SharedMemory`; `ExecutionContext::with_shared_memory_import(module, name, SharedMemory)` mounts it |
| **I3** | Cached typed export handle for the hot `handle(i64, i64) -> i64` dispatch (each actor calls it every turn) | `SirActorInstance::handle: TypedFunc<(i64, i64), i64>` + `.call_async(&mut store, (off, count))`. Also `RawTvm` (1 handle), `SharedRawTvm` (2 handles), `ImportedTvm` (1 handle). Six typed handles total | **Gap on core-module side** — Priority 3's `Instance::call_typed_export` covers COMPONENT-model. `ModuleInstance` has `call_function(name, &[CoreValue])` (untyped) but no `call_typed_function` sibling. Small API extension needed (~40 lines mirroring P3's shape). |
| **I4** | Per-actor memory-growth veto with a `ResourceLimiter` that flips a `mem_tripped` flag the supervisor reads to distinguish `ResourceExhausted` from generic `Trap` | `impl wasmtime::ResourceLimiter for HostState` (lib.rs:358) + `store.limiter(\|s\| s as &mut dyn wasmtime::ResourceLimiter)` per spawn | **Yes** — `ExecutionLimits.memory_bytes: Option<u64>` on `ExecutionContext` + `Instance::memory_limit_tripped() -> bool`. The wasmos version is more portable (no `wasmtime::ResourceLimiter` trait in consumer signature); the `mem_tripped` flag consumer state carries the same info |
| **I5** | Per-actor state carrier holding `HostState` (routing, cancel flag, budgets, slice counter) accessible to preemption callbacks + host imports | `Store<HostState>::data_mut()` / `ctx.data_mut()` in every actor's callbacks (~15 sites across the 4 variants) | **Yes** — `ExecutionContext::with_consumer_state<T>(HostState)` + `Instance::consumer_state_mut::<HostState>()` + `HostCallContext::consumer_state::<HostState>()`. Already used in `actor_host_wasmos.rs` for the component-model side; core-module side just hasn't adopted it |
| **I6** | Core-module compile + instantiate — `Module::from_file` + `Linker::new` + `linker.define(import)` + `linker.instantiate_async(&mut store, &module)` + `get_typed_func(&mut store, "handle")` | `load_module` + the four `spawn()` bodies | **Yes** — `Runtime::compile_module(ComponentSource, CompileOptions) -> CompiledModule` (girder passes `ComponentSource::Bytes` from `std::fs::read`) + `Runtime::instantiate_module(module, ExecutionContext)` returns `ModuleInstance`. The `linker.define` for named imports maps to `ExecutionContext::with_shared_memory_import` (see I2) and `ExecutionContext::core_global_imports` / `core_table_imports` (Phase 6.18 already landed) |
| **I7** | Cooperative preemption — per-turn `epoch_deadline_callback` that reads consumer state (cancel Arc load, turn_slices increment), returns `Yield(EPOCH_SLICE)` under budget or `Err(DeadlineExceededError)` over budget | `store.set_epoch_deadline(EPOCH_SLICE)` + `store.epoch_deadline_callback(\|ctx\| {...})` on every spawn — 4 instances of nearly-identical closure body | **Yes** — `ExecutionContext::with_epoch_callback(Arc<dyn EpochCallback>)` returns `EpochDecision::YieldAndUpdate {new_deadline}` / `Trap {reason}` from a callback that reads consumer state (Phase 6.5.e Session A landed 2026-09-02). Same shape as girder's current bodies. |
| **I8** | Component-model host-import wiring on an externally-owned wasmtime linker (component-model actor host `girder:actor/host@0.1.0`, control-ctl surface) | `actor_host_wasmos::install_actor_host_imports` + `control_ctl_wasmos::install_control_ctl_imports` — both terminate in `{async,sync}_bridge::install_stateless_host_call` | **Yes, and already adopted** — this IS the §23 escape hatch and girder already uses it. Wasmtime types survive at the helper signature (`&wasmtime::Engine`, `&mut Linker<T>`, `&Component`) but that's the escape hatch's honest boundary. |
| **I9** | Wasmtime trap classification for the girder supervisor's `FailureClass::{Trap, ResourceExhausted, ...}` mapping — downcasts `wasmtime::Trap::Interrupt`, formats trap text | `classify_failure(err: &wasmtime::Error, mem_tripped) -> FailureClass` (lib.rs:1627) | **Partially served** — `RuntimeError::Trap { info }` on the wasmos side carries trap kind / message, but girder's `Trap::Interrupt` distinction (cooperative-preemption exit vs. deterministic trap) is not exposed on `RuntimeError` today. Small mapping helper needed OR `RuntimeError::Trap` carries a `TrapKind` enum. Optional, low priority. |

**Distinct intents: 9. Already served by existing wasmos primitive: 8 (I1, I2, I4, I5, I6, I7, I8 fully; I9 partially). Gap: 1 (I3 core-module typed dispatch — a small mirror of P3).**

This is the same pattern P1/P3 found: the ledger's raw-grep counts imply a big design surface, but the underlying intents are already covered by existing wasmos primitives. The consumer just hasn't finished migrating.

---

## 3. §23 escape hatch or new-abstraction territory? (Step 3)

Design doc §23: escape hatches for "functionality WasmOS does not expose."

For each intent, apply the §24 rule: **do not add an abstraction because it occurred once; attack recurring semantic patterns**.

| Intent | §23 escape hatch, new primitive, or migration? |
|---|---|
| I1 Actor lifecycle | **Migration** — `Runtime::instantiate_module` exists; girder just needs to switch |
| I2 Shared memory | **Migration** — `SharedMemory` + `SharedMemoryImports` exist |
| I3 Typed core dispatch | **New primitive** — `ModuleInstance::call_typed_function` sibling of P3's `Instance::call_typed_export`. Consumer count: girder × 6 handles (across 4 variants) is sufficient evidence — §24 satisfied (real recurring pattern in one consumer, plus latent utility for anyone else using core modules with predictable ABIs) |
| I4 Memory veto | **Migration** — `ExecutionLimits.memory_bytes` + `memory_limit_tripped()` exist |
| I5 Per-actor state | **Migration** — `consumer_state<T>` exists and girder ALREADY USES IT on the component-model side (actor_host_wasmos.rs:31–37 "pulls `&mut HostState` from `ctx.consumer_state::<HostState>()`") |
| I6 Core-module compile+instantiate | **Migration** — `Runtime::compile_module` + `Runtime::instantiate_module` exist |
| I7 Preemption / epoch | **Migration** — `EpochCallback` on `ExecutionContext` exists (Phase 6.5.e Session A) |
| I8 Raw-linker host wiring | **§23 escape hatch, already adopted** — no change |
| I9 Trap classification | **Optional refinement** — small `RuntimeError::Trap { kind }` enrichment, or leave as engine-specific classification helper. §24 threshold not clearly met — one consumer |

**The precedent: does a `wasmos_runtime_wasmtime_v48::shared_memory::*` module (mirroring `wasmos_runtime_wasmtime_v48::wasi::build_wasi_ctx`) make sense?**

**No.** Girder's `SharedMemory::new` + `linker.define` is already covered by `Runtime::create_shared_memory` + `ExecutionContext::with_shared_memory_import` — those are portable abstractions, not escape-hatchable engine-specifics. This isn't the same shape as WASI where a raw `wasmtime::component::Linker<T>` is externally-owned; girder's linker is internally-owned per-spawn. So the SharedMemory work is **migration to a portable primitive**, not carving out a new engine-specific helper.

---

## 4. Cross-cut with existing wasmos primitives (Step 4) — the migration map

The ledger's coda called out that "the redesign work is at ~85% already delivered" — girder is a stronger version of that story: **every intent except I3 (typed core dispatch) has an existing wasmos primitive girder simply doesn't call**. Concrete migration map:

| Girder site (before) | Wasmos primitive (after) |
|---|---|
| `Store::new(&engine.engine, HostState::new(...))` | `ExecutionContext::new().with_consumer_state(HostState::new(...))` passed to `Runtime::instantiate_module` |
| `store.limiter(\|s\| s as &mut dyn wasmtime::ResourceLimiter)` + `impl wasmtime::ResourceLimiter for HostState` | `ExecutionLimits { memory_bytes: Some(cap), .. }` on `ExecutionContext`; the veto flag is read via `Instance::memory_limit_tripped()` |
| `store.set_epoch_deadline(EPOCH_SLICE)` + `store.epoch_deadline_callback(\|ctx\| {...})` | `ExecutionContext::with_epoch_callback(Arc::new(TurnFairnessCallback{...}))` — girder already writes this pattern in `actor_host_wasmos.rs`'s `TurnFairnessCallback` for the component path |
| `Linker::new(&engine.engine)` + `linker.define("girder:sir", "region", region.mem.clone())` | `ExecutionContext::with_shared_memory_import("girder:sir", "region", shared_memory)` |
| `let module = Module::from_file(&engine, path)?` | `runtime.compile_module(ComponentSource::Bytes { bytes: fs::read(path)?.into(), name: Some(path.into()) }, CompileOptions::default()).await?` |
| `let instance = linker.instantiate_async(&mut store, &module).await?` | `let mut inst = runtime.instantiate_module(&module, ctx).await?` (returns `ModuleInstance`) |
| `let handle = instance.get_typed_func::<(i64, i64), i64>(&mut store, "handle")?` | **Gap** — needs `ModuleInstance::get_typed_function::<Args, Ret>(name)` returning `TypedFunctionHandle<Args, Ret>` (see §5.S1). Interim: `inst.call_function("handle", &[CoreValue::I64(off), CoreValue::I64(count)]).await?` and destructure `Vec<CoreValue>` at the call site |
| `handle.call_async(&mut store, (off, count))` | Either the interim `call_function` above, or `TypedFunctionHandle::call(&mut inst, args)` under S1 |
| `SharedMemory::new(&engine, MemoryType::shared(pages, 65536))` + unsafe seal-fill | `let mem = runtime.create_shared_memory(SharedMemoryDescriptor::new(pages, pages)).await?` — API question: is host-side seal-fill exposed on `SharedMemory`? Currently `SharedMemory::write(offset, &[u8]) -> RuntimeResult<()>` covers a filled write, but does not model "seal" as a state transition. Girder's §13.3 seal is a trust-boundary convention, not an engine enforcement, so `write` + a girder-side comment covers it |
| `classify_failure(err: &wasmtime::Error, mem_tripped)` | Consumer helper stays engine-adjacent; feed `RuntimeError` into a similar classifier that reads `Instance::memory_limit_tripped()` for the mem-tripped side |

**Nothing on this list is a new abstraction.** Everything is already-shipped wasmos plumbing that girder hasn't rewired for its four core-module actor structs yet.

---

## 5. Candidate abstraction sketch (Step 5)

Only one item requires new wasmos code. Everything else is consumer-side migration.

**S1 — `ModuleInstance::call_typed_function` + `TypedFunctionHandle<Args, Ret>` (mirrors P3's `Instance::call_typed_export`).** Adds `ModuleInstance::call_typed_function<Args, Ret>(name, args)` and a cached-handle variant `ModuleInstance::get_typed_function<Args, Ret>(name) -> TypedFunctionHandle<Args, Ret>`. `Args` / `Ret` bounds route through the existing `TypedCoreArgs` / `TypedCoreRet` traits (or an analogous `TypedFunctionArgs`/`TypedFunctionRet` pair — the wasmos-runtime-api already ships tuple + primitive impls for core-Wasm side under `core_imports.rs`; check whether they cover the return direction too). Adapter side maps to `wasmtime::TypedFunc<Args, Ret>::call_async`. Consumer-facing shape at girder:

```
let handle: TypedFunctionHandle<(i64, i64), i64> = inst.get_typed_function("handle").await?;
// per turn:
let r: i64 = handle.call(&mut inst, (off, count)).await?;
```

Sizing: mirror the P3 sketch. Estimated ~40 lines wasmos + ~40 lines adapter (though adapter may be zero if the ModuleInstance's untyped `call_function` route + typed wrapping in wasmos-runtime-api suffices — same as P3's zero-adapter-change outcome).

**S2 — Everything else is consumer migration in girder-wasmtime.** No new wasmos types.

**S3 — DO NOT retire `wasmtime::TypedFunc` at girder's call sites until S1 lands.** The interim (untyped `call_function` + destructure) is available today; if girder wants to start the migration incrementally, it can migrate everything else (I1, I2, I4, I5, I6, I7) and hold I3 hot-path dispatch on wasmtime `TypedFunc` until S1 arrives.

**S4 — I9 optional refinement stays parked.** The `wasmtime::Trap` classification helper is engine-adjacent by nature (mapping wasmtime's error taxonomy to girder's `FailureClass`); it doesn't obviously benefit from a wasmos-native replacement unless a second consumer surfaces the same classification pattern.

---

## 6. Friction-disappearance verification (Step 6)

| Site cluster | Under sketch + migration, wasmtime-free? | Notes |
|---|---|---|
| `SirActorInstance::spawn` (lib.rs:1776–1812) | **Yes** — `Store::new` → `ExecutionContext::with_consumer_state`; `store.limiter` → `ExecutionLimits.memory_bytes`; `set_epoch_deadline`+`epoch_deadline_callback` → `with_epoch_callback(TurnFairnessCallback)`; `Linker::new`+`define`+`instantiate_async` → `Runtime::instantiate_module` + `with_shared_memory_import`; `get_typed_func` → S1's `get_typed_function` | Full retirement pending S1 |
| `RawTvmActorInstance::spawn` (lib.rs:1917–1976) | **Yes** — same shape, plus the TVM raw-imports install stays as-is (`raw_linker_wasmos::add_raw_imports_per_actor_projected` + `core_import_bridge::install_core_imports` — already wasmos-routed) | Requires tvm-wasm to expose a `Runtime`-compatible install shape or a small adapter |
| `SharedRawTvmActorInstance::spawn` (lib.rs:2088–2130) | **Yes** — same as above with `add_raw_shared` | Same tvm coordination note |
| `ImportedTvmActorInstance::spawn` (lib.rs:2183–2249) | **Yes** — same core migration, plus `ImportedRegion::new(&mut cx, ...)` — need to expose a store-context equivalent OR compute the region host-side before instantiate | Small tvm coordination — likely a `tvm_wasmtime::ImportedRegion::new_via_wasmos(&Runtime, &ExecutionContext)` |
| `create_region` (lib.rs:1728) | **Yes** — `Runtime::create_shared_memory` + `SharedMemory::write`; the unsafe `copy_nonoverlapping` retires since `SharedMemory::write` handles the seal-fill safely | Direct swap |
| `classify_failure` (lib.rs:1627) | **No** — stays; girder-side helper reading `RuntimeError::Trap` fields. Intentional §24 park | I9 |
| `actor_host_wasmos.rs:483` `install_actor_host_imports` | **No** — already an §23 escape hatch; retirement waits for whichever future arc removes external-Linker consumers | I8 |
| `control_ctl_wasmos.rs:167` `install_control_ctl_imports` | **No** — same shape | I8 |

**Sites where the abstraction breaks: zero.** Sites the migration would fully retire: 4 actor structs + `create_region`, ~200 lines of `Store<T>` / `Linker` / `SharedMemory::new` / `epoch_deadline_callback` boilerplate replaced by ~80 lines of wasmos primitive calls.

---

## 7. Cross-cut with P1 + P2 + P3 findings (Step 7)

### 7.1 Does P4 retire P1's escape hatch?

**No.** The wasi escape hatch (`wasmos_runtime_wasmtime_v48::wasi::build_wasi_ctx`) is a separate axis. Girder doesn't have live WasiCtx sites in the four core-module actor structs — WASI touches only the component-model paths already covered by the §23 escape hatch in `actor_host_wasmos.rs`.

### 7.2 Does P4 unblock P2's sync/async replacement?

**No.** Same reason P3 didn't: sync/async wire choice is orthogonal to which surface the consumer names.

### 7.3 Does S1 (`ModuleInstance::call_typed_function`) generalize P3's typed dispatch?

**Yes, symmetrically.** P3 added typed dispatch on the component-model `Instance`; S1 adds the same pattern on the core-module `ModuleInstance`. The typed vocabulary would need to cover core-Wasm's `i32/i64/f32/f64` (which `TypedCoreArgs`/`TypedCoreRet` already handles for core-imports — see runtime/api/src/core_imports.rs). Whether to reuse those traits or introduce parallel `TypedFunctionArgs`/`TypedFunctionRet` is an API-authoring taste call; either works.

### 7.4 Wrong-first-verdict watch

The P1 and P2 codas surfaced two failure modes: **wrong scoping** (§9.1 P2 auto-derivation blocked by wasmtime introspection that wasn't actually needed on the portable path) and **wrong migration target** (§9.3 P2 register_sync migration measured against a churn-y intermediate form instead of the real target). Where could P4 be wrong?

- **The 4 actor structs may have hidden coupling to `Store<T>` in ways this walkthrough hasn't traced.** In particular, the `epoch_deadline_callback` closure captures `&mut hs` and mutates fields — the wasmos `EpochCallback` reads via `consumer_state<T>` downcast. If girder's callback body has borrows that don't compose under `consumer_state`, the migration may need small closure-shape refactoring. Code sketch phase would surface this quickly.
- **TVM coordination.** Three of the four actor structs use tvm-wasm's `raw_linker_wasmos::add_raw_imports_per_actor_projected` and friends — those already route through wasmos, but they take a `&mut Linker<T>`. Whether an equivalent shape exists for `ExecutionContext` (or whether tvm-wasm needs a `Runtime`-compatible install method) is a tvm-wasm question. Non-trivial cross-project coordination.
- **`ImportedRegion::new(&mut cx, ...)` needs a store context.** `cx = store.as_context_mut()`. Migrating this to wasmos means either exposing a compatible context from `ModuleInstance` OR letting `ImportedRegion` compute host-side before `instantiate_module` and be handed in via `ExecutionContext`.
- **Overstated evidence trap.** The ledger reported "17 Store<T> refs" for girder-wasmtime. Real live-code count: **8 Store<T> field declarations / new() sites** across 4 actor variants (the rest are inside test modules). Same 10× inflation pattern the P3 walkthrough surfaced for ResourceTable.

---

## 8. Scope estimate (Step 8)

| Component | Lines |
|---|---:|
| `wasmos_runtime_api::ModuleInstance::call_typed_function` + `get_typed_function` + `TypedFunctionHandle<Args, Ret>` + tests | ~50 |
| `wasmos_runtime_wasmtime_v48` mapping to `wasmtime::TypedFunc<Args, Ret>::call_async` (may be zero — see S1 note) | ~40 |
| Girder-wasmtime migration — `SirActorInstance::spawn` | ~30 |
| Girder-wasmtime migration — `RawTvmActorInstance::spawn` | ~30 |
| Girder-wasmtime migration — `SharedRawTvmActorInstance::spawn` | ~30 |
| Girder-wasmtime migration — `ImportedTvmActorInstance::spawn` | ~40 (needs tvm-wasm `ImportedRegion` coordination) |
| Girder-wasmtime migration — `create_region` → `Runtime::create_shared_memory` + `SharedMemory::write` | ~10 |
| Girder-wasmtime migration — `classify_failure` stays; drop `impl wasmtime::ResourceLimiter for HostState` (retire, since memory_bytes covers it) | ~-30 lines net (deletes) |
| tvm-wasm — expose `Runtime`-compatible install methods (`add_raw_imports_per_actor_projected_wasmos_ctx` etc.) | ~unknown (external repo, ~40–100 lines) |
| girder-runtime — collapse `.map_err(\|e\| wasmtime::Error::msg(...))` boilerplate to `RuntimeError` pass-through (~48 sites) | ~-60 lines net (cleanup) |
| Total wasmos-side | **~90 lines API + adapter** |
| Total girder-side | **~90 net insertions + ~90 net deletions across 3 crates** |
| Total tvm-wasm coordination | **unknown — external repo** |

**Multi-session arc, not one-session.** Comparable to sqlink compose_provider Phase-5 gating in scope, but categorically different: this is migration to existing primitives (§23 has NOT been contaminated), whereas sqlink's compose_provider retirement needs Phase 5's WIT design first. Girder-wasmtime can proceed now — the primitives exist.

Recommended sequencing:
1. Land S1 (`ModuleInstance::call_typed_function` + `TypedFunctionHandle`) in wasmos, with tests. One-session scope.
2. Coordinate with tvm-wasm to expose `Runtime`-compatible install shapes. Cross-project session.
3. Migrate `SirActorInstance` first (simplest: no tvm) as smoke test. Verify byte-identical `handle()` output on a fixture.
4. Migrate `RawTvmActorInstance`, `SharedRawTvmActorInstance`, `ImportedTvmActorInstance` in sequence — each is its own PR.
5. Retire the `impl wasmtime::ResourceLimiter for HostState` blocks + `classify_failure`'s wasmtime dependence (`RuntimeError::Trap { kind }` refinement, S4).

**Phase 5 relationship:** none. Unlike sqlink compose_provider, girder-wasmtime does not depend on `wasmos:data` / `wasmos:sqlite` WIT design. Its migration path is fully unblocked by shipped primitives.

---

## 9. What this walkthrough did NOT resolve (Step 9) — outcomes from the code sketch

Open questions annotated with the code-sketch stage outcome (2026-09-24, wasmos `ceb69e5a5`).

1. **Does `ModuleInstance::call_typed_function` need a cached-handle variant, or does per-call typed lookup suffice at girder's dispatch rate?** Girder's `handle()` fires per turn — potentially millions of times over an actor lifetime. P3's `TypedExportHandle` cached lookup exists to avoid name resolution on each call. Same argument applies: **land the cached variant**, matching P3's shape.

   **Resolved (2026-09-24, wasmos `ceb69e5a5`):** `TypedFunctionHandle<Args, Ret>` landed as the cached variant. Current shape carries just the export name (mirrors `SyntheticExportHandle` on the component path) — correct + portable, not cache-optimised at the wasmtime layer. A future adapter refinement MAY stash a native `wasmtime::Func` inside a wasmos wrapper if profiling shows the name resolution is hot.

2. **Should the typed core-Wasm vocabulary reuse `TypedCoreArgs`/`TypedCoreRet` or introduce parallel `TypedFunctionArgs`/`TypedFunctionRet`?** Reuse is cheaper; parallel is more discoverable. Follow P3's precedent: reuse existing traits with marker sibling traits (`TypedFunctionArgs: TypedCoreRet`, `TypedFunctionRet: TypedCoreArgs`) — same "empty marker over blanket-compatible existing trait" pattern.

   **Resolved (2026-09-24, wasmos `ceb69e5a5`):** followed the P3 precedent exactly. `TypedFunctionArgs: TypedCoreRet` + `TypedFunctionRet: TypedCoreArgs` blanket-impl. Zero migration cost for existing typed core-value shapes. Semantic-direction naming matches the P3 export shape (`TypedExportArgs: TypedHostRet`).

3. **Should `classify_failure`'s `Trap::Interrupt` distinction migrate to `RuntimeError::Trap { kind: TrapKind }` on the wasmos side?** Interesting §24 test. Cooperative-preemption exit is a semantic distinction (guest yield vs. hard trap) other runtimes may want. **Defer** until a second consumer surfaces it; girder's classifier can stay engine-adjacent as a helper.

   **Deferred (2026-09-24):** no second consumer during the code-sketch phase. Waiting on evidence per §24.

4. **How does the tvm-wasm coordination proceed?** External-repo dependency; needs a walkthrough in tvm-wasm-scope if girder wants to fully migrate. Alternatively, wrap tvm-wasm's existing `Linker`-shaped install calls in a girder-side helper that internally still touches `wasmtime::Linker` — an §23-style bounded escape hatch until tvm-wasm catches up.

   **Parked to girder-side migration arc (2026-09-24):** not a wasmos concern. Girder can proceed on its own timeline; §23 escape-hatch shape is the interim if tvm-wasm coordination is slow.

5. **Does girder-runtime's error-propagation collapse (48 `wasmtime::Error::msg` sites) happen alongside the migration or separately?** Almost certainly separately — the migration is per-actor-struct; the error collapse is a cross-crate boundary type change. Ordered second.

   **Parked to girder-side migration arc (2026-09-24):** separate refactor from the wasmos-side primitive landing.

---

## 10. Recommended next step

**Verdict: land S1 (`ModuleInstance::call_typed_function` + `TypedFunctionHandle`) in wasmos, then park girder migration as multi-session external arc.**

Rationale:
- Priorities 1–3 already landed the abstractions girder needs (Runtime::instantiate_module, ExecutionContext with all knobs, SharedMemory, EpochCallback, consumer_state, memory_bytes limiter). Only I3 (typed core dispatch) is a genuine wasmos API gap. Landing S1 is a small mirror of P3 and closes the last named gap the girder audit surfaced.
- Girder-wasmtime migration itself is multi-session, cross-project (tvm-wasm coordination), and consumer-side. Not a wasmos redesign concern — it's an adoption arc for existing primitives.
- **No new wasmos abstractions the evidence doesn't demand.** §24 satisfied.
- **No wrong-first-verdict trap detected in this walkthrough**, but §7.4 flags the specific spots to watch: epoch callback closure shape, tvm-wasm coordination, ImportedRegion store-context.

### What Priority 4 delivers

A tightly scoped refinement (`ModuleInstance::call_typed_function` — S1) that closes the last named gap between the wasmos abstraction and girder's actual use, mirroring P3's `Instance::call_typed_export`. Estimated ~90 lines wasmos. One-session scope.

### What Priority 4 does NOT deliver

Actual girder-wasmtime migration to the wasmos primitives. That's a multi-session adoption arc requiring tvm-wasm coordination and per-actor-struct verification. Girder can proceed on its own timeline once S1 lands.

### What this walkthrough contributes to the redesign story

Three heavy consumers have now been audited (sqlink-host, ducklink-runtime, girder-wasmtime). The pattern holds in all three:

- **The ledger's raw counts overstate by ~10×** — comment / doc-line / retired-code matching inflates every priority's evidence base.
- **The design doc's "sweeping refactor" framings all collapse to targeted refinements** — P1: 103 lines; P2: 65 lines (deprecation only); P3: 178 lines (API sketch) + 60 lines (vocabulary) + 60 lines (SyncInstance mirror) + 24 lines (Value TypedHost); P4: ~90 lines projected.
- **§24 discipline** — every priority found intents already served by existing primitives; new abstractions only where two-plus consumers demonstrably need them.
- **§23 escape hatches** (WASI's `build_wasi_ctx`; async/sync `install_stateless_host_call`) are the honest boundary. They are USED (girder, sqlink compose_provider, ducklink native mirror), not eliminated. Design doc §23 is validated by the walkthroughs; §7's "Instance is the most important missing abstraction" is only ~15% right in practice.

Girder-wasmtime's story fits: the primitives exist, the consumer just hasn't finished migrating. The one small new-primitive gap (typed core dispatch) is a P3-shaped mirror, not a new axis.

---

## 11. Attempted migration wedge (2026-09-24) — blockers discovered

After the P4 API sketch landed (`ceb69e5a5`), an attempt to start the girder-side migration surfaced specific engineering-cost items future migration should plan for. Not blockers *per se* — every one has a concrete resolution — but they are cross-cutting behavior changes that make the migration genuinely multi-session as the walkthrough anticipated.

### 11.1 `WasmtimeV48Runtime::from_engine` requires `consume_fuel(true)` + `epoch_interruption(true)` on the passed-in engine

Girder's `Config` at `lib.rs:519` sets `epoch_interruption(true)` conditionally (only when `preempt` is set — production paths always are) but **never sets `consume_fuel(true)`**. The wasmos runtime's per-instantiate `Store::set_fuel(u64::MAX)` sentinel traps with "fuel is not configured in this store" against an engine built without `consume_fuel(true)`.

**Two resolutions, both consumer-side:**

Option A — set `RuntimeConfig::default().with_consume_fuel(false)` at the `from_engine` call. Wasmos honours this by skipping the sentinel (per the gate at `runtime.rs:1123` and the mirror at `runtime.rs:1423`). Girder loses no functionality; the wasmos runtime just doesn't try to touch fuel on this engine.

Option B — add `config.consume_fuel(true)` to girder's `build_with` at `lib.rs:519`. Introduces a small wasmtime-side perf overhead (fuel decrement on every instruction, plus store-init cost), but unifies with the wasmos default. Not free.

**Recommended: Option A.** Girder's actor architecture uses cooperative preemption via epoch, not fuel-based budgeting. Preserve that.

### 11.2 `SharedRegion` construction currently uses `unsafe` raw-pointer fill; migration to wasmos `SharedMemory::write(offset, &[u8])` is a code-safety improvement but shape-invasive

Girder's `create_region` (`lib.rs:1728-1745`) allocates via `wasmtime::SharedMemory::new` then does an unsafe raw-pointer `std::ptr::copy_nonoverlapping` to fill the region before sealing. The wasmos-side equivalent is:

```rust
let mem = runtime.create_shared_memory(SharedMemoryDescriptor::new(pages, pages)).await?;
mem.write(0, data)?;  // safe; retires the unsafe block
```

**But** the migration requires `SharedRegion.mem` to switch type from `wasmtime::SharedMemory` to `wasmos_runtime_api::SharedMemory`, which cascades:

- `SirActorInstance::spawn` currently does `linker.define(&store, "girder:sir", "region", region.mem.clone())` — must become `ExecutionContext::with_shared_memory_import("girder:sir", "region", region.mem.clone())` on the wasmos side
- The `.clone()` still works — `wasmos_runtime_api::SharedMemory` is Arc-backed (per `shared_memory.rs:100`)
- But the actor struct + spawn + handle all migrate atomically — this is why the migration is per-actor-flavor, not per-primitive

### 11.3 `EpochDeadlineCallback` closure captures `wasmtime::StoreContextMut` — needs conversion to `EpochCallback` trait impl

Girder's `spawn` (`lib.rs:1788-1805`) sets the epoch callback as a wasmtime closure that captures `wasmtime::StoreContextMut<'_, HostState>`. Under the wasmos `ExecutionContext::with_epoch_callback(Arc<dyn EpochCallback>)` shape, the callback receives a `EpochCallbackContext` (or similar; check the trait) and reaches `HostState` via `consumer_state<T>()`. Semantic-equivalent conversion, but the closure needs to become an `impl EpochCallback for TurnFairnessCallback`.

Girder ALREADY writes this pattern in `actor_host_wasmos.rs`'s `TurnFairnessCallback` for the component path — mirror that pattern for the core-module actors.

### 11.4 `GirderEngine` should hold `WasmtimeV48Runtime` as a peer field to `Engine`

Cheapest wedge: `GirderEngine` gains a `runtime: WasmtimeV48Runtime` field constructed via `WasmtimeV48Runtime::from_engine(engine.clone(), RuntimeConfig::default().with_consume_fuel(false))` at build time. Existing wasmtime-native paths continue to use `.engine`; new wasmos-native paths use `.runtime`.

Both coexist during the migration. Each actor flavor migrates atomically when its turn comes.

**Cost:** clones the engine handle (Arc-backed, cheap) at build time. Adds one field. Not perf-relevant.

### 11.5 Genuine cross-project coordination on tvm-wasm

Girder's TVM-related actors (`RawTvmActorInstance`, `SharedRawTvmActorInstance`) call `raw_linker_wasmos::add_raw_imports_per_actor_projected` + `core_import_bridge::install_core_imports` from `tvm-wasm`. Those helpers install imports on a `wasmtime::Linker` directly. Migration to `Runtime::instantiate_module` requires either:

- Adding a wasmos-owned analog to `tvm-wasm` that installs imports via `ExecutionContext::with_core_imports(CoreImports::…)` — coordinated tvm-wasm work
- OR an §23 escape hatch on the girder side that keeps the raw linker install for the TVM path only, wrapping the wasmos side around it

**Neither is bad.** Both are honest engineering shapes. The choice is a girder + tvm-wasm coordination call.

### 11.6 Verdict

The walkthrough's original "multi-session external arc" is correct. Individual actor flavors can migrate atomically; each migration is a real refactor. This attempted-wedge documentation is here so future migration doesn't repeat the discovery cost.

**Concrete migration order** if girder chooses to start:

1. Add `GirderEngine.runtime: WasmtimeV48Runtime` via `from_engine` (11.4). Zero behavior change.
2. Migrate `create_region` + `SharedRegion.mem` to wasmos `SharedMemory` (11.2). Retires the unsafe block.
3. Migrate `SirActorInstance` end-to-end (spawn + handle) — first atomic actor flavor migration.
4. Repeat for LoopActorInstance, TurnActorInstance, etc. — each is its own atomic unit.
5. Coordinate with tvm-wasm on the linker-install shape (11.5) — parallel arc.
6. `TurnFairnessCallback` for core-module actors mirrors the component-path impl already in `actor_host_wasmos.rs` (11.3).

Approximate scope: 200-400 lines per actor flavor. **Girder's team knows their own architecture better than any walkthrough** — this is a shopping list, not a mandate.
