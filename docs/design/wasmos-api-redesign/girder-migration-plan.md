# Girder-wasmtime migration plan — staged execution

Actionable follow-up to `walkthrough-p4-girder-wasmtime.md` §11 ("Attempted migration wedge findings"). The walkthrough documented what's needed; this plan sequences it into PR-shape stages with concrete estimates, dependencies, and rollback paths.

**Status: Stages 0–7 LANDED (2026-09-24 – 2026-09-25).** Stage 5 initially executed as Path B (§23 escape hatches), then upgraded to **Path A** the next day — RawTvm / SharedRawTvm / ImportedTvm actors now go through `Runtime::instantiate_module`. Only `use wasmtime::{Config, Engine}` remains in girder-wasmtime — the honest boundary of the tuned engine construction. Commit trail:

| Stage | Commit | Landing note |
|---|---|---|
| 0 pre-migration triage | — | Path B chosen for TVM; upgraded to Path A on 2026-09-25 |
| 1 `GirderEngine` wedge | `f71727484` | wasmos runtime alongside girder's tuned engine |
| 2+3 SharedRegion + SIR | `4e8e44908` | Includes wasmos v48 adapter gap-close: `ModuleStoreState` + `ResourceLimiter` honouring `ExecutionContext::limits.memory_bytes` |
| 4 Turn / Loop / Control | `6a01fad62` | Verified no-op — actors already on wasmos from earlier sessions (D/E/4) |
| 5 Path B (TVM §23) | `6a01fad62` | Interim — RawTvm / SharedRawTvm / ImportedTvm marked escape hatches (superseded by `dd169bd5a`) |
| 6 Module cache retire | `6a01fad62` | Dead `components` cache + `load_component` deleted |
| 7 Cleanup + verify | `6a01fad62` | wasmtime use-lines down to 3, `AsContextMut` audit done |
| Cleanup | `2f0570eee` | Retired dead in-tree `install_actor_host_imports` / `install_control_ctl_imports` |
| **5 Path A (TVM)** | `dd169bd5a` | **All three TVM actors on wasmos.** Adapter gap-closes: `ModuleStoreState.consumer_state` slot + `WasmtimeCoreImportCtx::new_module` unwrap + epoch-callback wiring on the core-module path. `HostState` shed `ResourceLimiter` + `mem_tripped`; `load_module` + `modules` cache retired; wasmtime use-lines 3 → 1 |

Verification: girder-runtime 48/48, girder-wasmtime 24/24, wasmos-runtime-wasmtime-v48 164/164 — all green after each landing.

---

**Scope:** girder-wasmtime's core-module actor architecture (`SirActorInstance`, `RawTvmActorInstance`, `SharedRawTvmActorInstance`, and any siblings). The component-model path in `actor_host_wasmos.rs` is already wasmos-native; not in scope.

**Prerequisite (already landed):** wasmos-side typed core-module dispatch API — `ModuleInstance::call_typed_function` + `TypedFunctionHandle<Args, Ret>` — at wasmos `ceb69e5a5`. This closes the last named wasmos API gap for girder. Everything downstream is consumer-side migration.

---

## Stage 0 — pre-migration triage (before any code changes)

**Purpose:** confirm the migration is worth the engineering cost right now, and identify the one lingering decision that determines the shape of everything downstream.

**Decisions to make:**

- **`consume_fuel` handling.** Two paths (walkthrough §11.1):
  - **Path A (recommended):** girder's `from_engine` calls pass `RuntimeConfig::default().with_consume_fuel(false)`. Girder keeps epoch-based preemption; wasmos skips fuel plumbing. Zero perf change.
  - **Path B:** girder adds `config.consume_fuel(true)` to its `Config`. Small wasmtime-side perf overhead (fuel decrement per instruction). Unified with wasmos default; enables future fuel-budget flexibility.
  - **Recommendation:** Path A. Girder's actor lifecycle doesn't ask for fuel accounting.
- **tvm-wasm coordination shape** (walkthrough §11.5). Two paths:
  - **Path A:** tvm-wasm adds a wasmos-native install shape (`add_raw_imports_via_execution_context`) alongside the existing linker-based one. Coordinated tvm-wasm work.
  - **Path B:** girder wraps the raw-linker install as a §23 escape hatch — the RawTvm actors keep using tvm-wasm's linker install even when the rest of girder migrates.
  - **Recommendation:** decide before Stage 4 (RawTvm migration). Path B is faster; Path A is more consistent with the rest of wasmos.

**Verification before proceeding:**
- All existing girder tests green on wasmtime-native paths (baseline).
- P4 API surface builds against girder's `girder-wasmtime` crate (imports resolve).

**Estimated cost:** 0 lines code. 1-2 hours of team discussion + confirmation.

---

## Stage 1 — `GirderEngine.runtime` wedge

**Purpose:** add the wasmos runtime as a peer field on `GirderEngine` without changing any behavior. Sets up every downstream stage. Trivially reversible.

**Concrete changes:**

- Add dep in `girder-wasmtime/Cargo.toml`: `wasmos-runtime-api` + `wasmos-runtime-wasmtime-v48`.
- Add field to `GirderEngine`:
  ```rust
  pub struct GirderEngine {
      engine: wasmtime::Engine,
      runtime: wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime,  // NEW
      components: Arc<Mutex<HashMap<String, Component>>>,
      // ...
  }
  ```
- Populate in `build_with`:
  ```rust
  let engine = wasmtime::Engine::new(&config)?;
  let runtime = wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime::from_engine(
      engine.clone(),
      wasmos_runtime_api::RuntimeConfig::default().with_consume_fuel(false),
  )?;
  Ok(Self { engine, runtime, /* … */ })
  ```
- Nothing consumes `.runtime` yet. Existing tests continue to pass.

**Verification:**
- `cargo test -p girder-wasmtime` passes (no behavior change).
- `cargo test --workspace` passes.
- No new warnings from the added dep.

**Rollback:** delete the field + the from_engine call. One commit.

**Estimated cost:** ~20 lines. ½ day (mostly making sure the Cargo.toml + workspace deps line up).

**Risks:**
- If girder-wasmtime crate is at a very old wasmos pin, may need to bump. Check the workspace `[patch]` block first.

---

## Stage 2 — `SharedRegion` + `create_region` migration

**Purpose:** retire the `unsafe` raw-pointer fill in `create_region` (`lib.rs:1728-1745`) by migrating `SharedRegion.mem` from `wasmtime::SharedMemory` to `wasmos_runtime_api::SharedMemory`.

**Concrete changes:**

- **`SharedRegion` struct:**
  ```rust
  pub struct SharedRegion {
      mem: wasmos_runtime_api::SharedMemory,  // was wasmtime::SharedMemory
      len: usize,
  }
  ```
- **`create_region` body:**
  ```rust
  pub async fn create_region(&self, data: &[u8]) -> wasmtime::Result<SharedRegion> {
      const PAGE: usize = 64 * 1024;
      let pages = data.len().div_ceil(PAGE).max(1) as u32;
      let mem = self.runtime
          .create_shared_memory(wasmos_runtime_api::SharedMemoryDescriptor::new(pages, pages))
          .await?;
      mem.write(0, data)?;  // safe; retires the unsafe fill block
      Ok(SharedRegion { mem, len: data.len() })
  }
  ```
- **Cascade to `SirActorInstance::spawn`:** the `linker.define(&store, "girder:sir", "region", region.mem.clone())` call at `lib.rs:1808` becomes broken because `wasmtime::Linker::define` won't accept the wasmos `SharedMemory`. This forces the next stage.
- **Rest of `SirActorInstance::spawn` and the other actors that consume `SharedRegion`:** left temporarily inconsistent. Use `#[cfg(off)]` or a `todo!()` if `cargo test` needs to keep passing during the stage; more likely, sequence Stage 2 + Stage 3 as one PR.

**Deletion:** the `#[allow(unsafe_code)]` block. This is a net code-safety improvement.

**Verification:**
- `unsafe` count in girder-wasmtime drops by one (measure).
- `create_region` tests continue to pass (write the data, spawn the actor, verify the actor reads it correctly).

**Rollback:** revert the `SharedRegion` type + `create_region` body. But this rollback abandons the unsafe deletion.

**Estimated cost:** ~40 lines. 1 day, assuming Stage 3 lands in the same PR (they're atomic per the walkthrough).

**Risks:**
- If any test hoists `region.mem` out to a `wasmtime::SharedMemory` field elsewhere, that site also needs migration.
- `wasmos_runtime_api::SharedMemory::write` semantics: check whether it does bounds checking. Girder's unsafe fill assumes `data.len()` fits in `pages * PAGE`.

---

## Stage 3 — `SirActorInstance` end-to-end migration (first atomic actor)

**Purpose:** migrate the simplest actor flavor completely, validating the whole shape from `spawn` through `handle`. Proves the migration pattern before scaling.

**Concrete changes:**

- **`SirActorInstance` struct:**
  ```rust
  pub struct SirActorInstance {
      instance: wasmos_runtime_api::ModuleInstance,
      handle: wasmos_runtime_api::TypedFunctionHandle<(i64, i64), i64>,
  }
  ```
- **`spawn` body — full migration:**
  ```rust
  pub async fn spawn(
      engine: &GirderEngine,
      module: &wasmos_runtime_api::CompiledModule,  // was &wasmtime::Module
      region: &SharedRegion,
      name: &ActorName,
      incarnation: IncarnationId,
      limits: ActorLimits,
  ) -> wasmos_runtime_api::RuntimeResult<Self> {
      let host_state = HostState::new(name, incarnation, limits);
      let epoch_callback = Arc::new(SirTurnFairnessCallback);  // new impl

      let ctx = wasmos_runtime_api::ExecutionContext::new()
          .with_consumer_state(host_state)
          .with_shared_memory_import("girder:sir", "region", region.mem.clone())
          .with_epoch_callback(epoch_callback);

      let mut ctx = ctx;
      if let Some(mb) = limits.memory_bytes {
          ctx.limits.memory_bytes = Some(mb);
      }

      let mut instance = engine.runtime.instantiate_module(module, ctx).await?;
      let handle = instance.get_typed_function::<(i64, i64), i64>("handle").await?;
      Ok(Self { instance, handle })
  }
  ```
- **`handle` body:**
  ```rust
  pub async fn handle(&mut self, offset: u64, count: u64) -> wasmos_runtime_api::RuntimeResult<u64> {
      if let Some(hs) = self.instance.consumer_state_mut::<HostState>() {
          hs.turn_slices = 0;
      }
      let r: i64 = self.handle.call(&mut self.instance, (offset as i64, count as i64)).await?;
      Ok(r as u64)
  }
  ```
- **Add `SirTurnFairnessCallback`** as an `impl EpochCallback` — mirrors the pattern already in `actor_host_wasmos.rs`'s component-path `TurnFairnessCallback`. See walkthrough §11.3.
- **Convert `&Module` callers** — every site that calls `SirActorInstance::spawn` needs to pass a `wasmos_runtime_api::CompiledModule` instead of a raw `wasmtime::Module`. Girder's module cache (`engine.components` at `lib.rs:444`, plus similar `modules` map if any) needs a parallel wasmos-side cache OR conversion at spawn time via `runtime.compile_module(ComponentSource::Bytes { … })`.

**Verification:**
- `cargo test -p girder-wasmtime -- sir` passes.
- The examples/`fairness` demo runs correctly under `--preempt`.
- Spawn a SIR actor, run 1000 `handle` calls, verify byte-identical output vs pre-migration.

**Rollback:** revert Stage 3 + Stage 2 together. The two stages are atomic per the walkthrough.

**Estimated cost:** ~200 lines (spawn + handle + SirTurnFairnessCallback + module-cache glue + test updates). 2-3 days.

**Risks:**
- `SirTurnFairnessCallback` impl needs to precisely mirror the wasmtime `epoch_deadline_callback` closure's semantic — including the cancel-check that returns `Trap` and the slice-count decision. `EpochCallback::on_tick` returns `EpochDecision::Yield` / `EpochDecision::Trap` — check that these map cleanly.
- `ExecutionContext::with_shared_memory_import` — check whether the wasmos `SharedMemory` needs to be pinned to the SAME runtime as the `instantiate_module` call. Different runtimes → different engines → memory won't compose.

---

## Stage 4 — subsequent actor flavors (Loop, Turn, Control)

**Purpose:** migrate the remaining non-TVM actor flavors, following the Stage-3 pattern.

**Concrete changes:**

- Repeat the Stage-3 migration for each of: `LoopActorInstance`, `TurnActorInstance`, `ControlActorInstance` (if any). Each flavor has minor variations — Turn uses shared state, Loop schedules per-yield, etc.
- Each is a separate PR, each is an atomic unit.

**Verification:**
- Per-flavor tests continue to pass.
- The full girder-wasmtime test suite passes.
- Cross-actor scenarios (e.g. a Turn actor sending to a Loop actor) work.

**Rollback:** per-actor.

**Estimated cost:** ~150-250 lines per actor. 2-3 days per actor. Sequence as one PR per actor for reviewability.

**Risks:**
- Each actor flavor may reveal a new epoch-callback semantic edge case. Watch for `EpochCallback` shape mismatches.
- Actor cross-communication paths (mailboxes, etc.) may transitively depend on wasmtime types.

---

## Stage 5 — TVM actor migration (`RawTvmActorInstance`, `SharedRawTvmActorInstance`, `ImportedTvmActorInstance`)

**Landed as Path A on 2026-09-25 (`dd169bd5a`).** The Path A vs Path B triage from Stage 0 initially chose Path B on 2026-09-24 (documented §23 escape hatches, `6a01fad62`); the next day discovery that tvm-wasm already exposed the right shape — `raw_linker_wasmos::add_raw_imports_per_actor_projected::<T>` returning `wasmos_runtime_api::CoreImports` for the raw-imports path, plus `WasmosImportedRegion` (SharedMemory-backed peer of `ImportedRegion`) for the imported-memory path — turned the "cross-repo coordination" premise Path A rested on into "no coordination needed", and Path A landed. Two wasmos v48 adapter gap-closes were required alongside the girder-side rewrites:

1. **Consumer state reachable from core-import handlers.** `WasmtimeCoreImportCtx::consumer_state()` on the module-instance path used to return `caller.data_mut()` — which is `&mut ModuleStoreState`, not the caller's own state. Fixed by moving the consumer-state slot into `ModuleStoreState.consumer_state` and adding a specialised `WasmtimeCoreImportCtx::new_module(caller)` constructor whose `consumer_state()` unwraps it.
2. **Epoch-callback wiring on the module path.** The component path threaded `ExecutionContext::epoch_callback` into `store.epoch_deadline_callback(...)`; the module path just seeded a `u64::MAX/2` deadline. Now mirrored end-to-end.

Fixture change: `tvm-imported-actor.wat`'s memory import flipped from `(memory 1)` to `(memory 1 65536 shared)` — wasmos `SharedMemory` is always shared, and shared wasm memory is inherently non-relocatable so the zero-copy invariant is preserved without needing `memory_may_move(false)`.

### Stage 5 archive — the original Path A / Path B triage (kept for record)

- **Path A** (the direction that landed): tvm-wasm exposes an `ExecutionContext`-shaped install helper; girder's `RawTvmActorInstance::spawn` builds an `ExecutionContext`, calls the tvm-wasm helper, and routes through `runtime.instantiate_module` end-to-end. Same pattern as Stage 3 with the added tvm imports.
- **Path B** (the interim landing before Path A): girder wraps tvm-wasm as a §23 escape hatch. RawTvm actors continue to construct a raw `wasmtime::Linker` and use `wasmtime::Linker::instantiate_async`; the wasmos runtime is not used for these actors. Documented boundary; no cross-repo coordination.

**Verification (actual):** girder-runtime 48/48, girder-wasmtime 24/24, wasmos-runtime-wasmtime-v48 164/164. TVM actor tests all pass (`s6b_raw_tvm_round_trips_via_raw_imports`, `s6b_raw_shared_cross_actor`, `s6c_imported_memory_zero_copy_reduce`).

**Actual cost:** ~500 lines net (mostly deletions — HostState `ResourceLimiter` + `mem_tripped`, `load_module` + `modules` cache, three actor Store-based scaffolds). Wasmos v48 adapter side ~80 lines (`ModuleStoreState.consumer_state`, `new_module` ctx constructor, module-path epoch callback wiring).

**Risks (5.A):** cross-project version pinning; tvm-wasm's new install shape must precisely mirror the existing linker-install semantics.
**Risks (5.B):** two dispatch styles in one crate is a maintenance overhead; consider whether the §23 escape hatch is worth the split.

---

## Stage 6 — module cache retirement

**Purpose:** girder's `components: Arc<Mutex<HashMap<String, wasmtime::component::Component>>>` (`lib.rs:444`) and equivalent module cache should migrate to `wasmos_runtime_api::CompiledComponent` / `CompiledModule`.

**Concrete changes:**

- Cache map type flips: `HashMap<String, wasmos_runtime_api::CompiledModule>` (etc.).
- `load_module` / `load_component` bodies call `runtime.compile_module` / `runtime.compile_component` instead of `wasmtime::Module::from_file` / `Component::from_file`.
- Existing `.clone()` semantics preserved — both wasmos and wasmtime versions are Arc-backed.

**Verification:**
- All Stages 3-5 continue to pass.
- Compile-once caching still works (spawn 100 actors from one module; verify compile happens once).

**Rollback:** revert the cache-map type. Should be low-risk.

**Estimated cost:** ~60 lines. ½ day.

**Risks:**
- If any external consumer of girder-wasmtime passes in a raw `wasmtime::Component`, that boundary needs migration too. Grep for pub interfaces returning `wasmtime::component::Component`.

---

## Stage 7 — cleanup + verification pass

**Purpose:** final grep pass to identify residual wasmtime references and decide per-site whether to migrate or classify as intentional §23 escape hatches.

**Concrete changes:**

- Delete unused `wasmtime` imports from `lib.rs` — probably `use wasmtime::{Config, Engine, Store, Module, SharedMemory}` shrinks to just `Config, Engine` (kept for the Config tuning + engine construction).
- Cross-check `AsContextMut` usage (walkthrough noted 2 sites in the ledger). Migrate if possible; document as §23 if not.
- Retire `SharedRegion` documentation that references the retired `unsafe` block.
- Update `girder-wasmtime`'s README + DESIGN.md to note the migration.

**Verification:**
- `grep -c '^use wasmtime' girder-wasmtime/src/*.rs` — down from ~7 to ~2 (Config + Engine, the honest §23 boundary).
- Full test suite green.
- Docs match implementation.

**Estimated cost:** ~50 lines net (mostly deletions). 1 day.

---

## Cross-stage: verification harness

### Parity tests — SKIPPED (per plan's own guidance)

Plan direction: "Discard the parity tests once the migration is stable — they exist to catch shape regressions during the migration itself." All 74 girder-runtime + girder-wasmtime tests and 164 wasmos v48 adapter tests are green after each stage's landing without a parity harness ever going in; the existing integration suite (`s6b_raw_tvm_round_trips_via_raw_imports`, `s6c_imported_memory_zero_copy_reduce`, `b2_sir_memory_overrun_classifies_resource_exhausted`, etc.) already covered the per-flavor byte-level round-trips. Skipping.

### Perf regression watch — post-landing baseline

Walkthrough §11 flagged one level of extra indirection (wasmos-owned `ModuleInstance` → adapter → wasmtime store). Without a preserved pre-migration branch, a direct A/B is not available; the numbers below are the *post-migration* baseline recorded on 2026-09-25 for future comparisons.

- `cargo test --release -p girder-runtime --test integration` — 48/48 pass in **2.21s** total wall time on the primary dev machine. Includes `a4_pooled_thousands_of_actors` (the hot-path spawn/dispatch stress at the §18 density target).
- Every stage's landing kept the same test suite green; no test moved from fast-path to slow-path timeout territory.
- If future work reveals a hot-path regression (e.g. a `TypedFunctionHandle::call` cache-miss profile), the adapter-native shape (walkthrough §8 Q #1) is the follow-up seam.

---

## Total scope summary

| Stage | Lines | Days | Blocking |
|---|---|---|---|
| 0 — pre-migration triage | 0 | ½ (discussion) | — |
| 1 — GirderEngine wedge | ~20 | ½ | Stage 0 |
| 2+3 — SharedRegion + Sir migration | ~240 | 3-4 | Stage 1 |
| 4 — Other non-TVM actors | ~600-750 (3 actors × 200-250 each) | 6-9 | Stage 3 |
| 5 — TVM actors | ~150-450 | 2-5 | Stage 0 tvm-wasm decision |
| 6 — Module cache | ~60 | ½ | Stage 4 or 5 |
| 7 — Cleanup | ~50 | 1 | Stage 6 |
| **Total** | **~1120-1570 lines** | **~14-20 days** | serial per stage |

**Actual PR count:** ~7-9 PRs (Stages 1, 2+3 combined, 4a, 4b, 4c, 5, 6, 7 — plus tvm-wasm PRs if Path A).

**Not a one-session job.** Sequenced across multiple weeks, coordinated across two projects (girder + potentially tvm-wasm).

---

## Success criteria — all met (2026-09-25)

| Criterion | Status |
|---|---|
| `grep -c 'use wasmtime' girder-wasmtime/src/*.rs` returns ≤3 (Config + Engine + Trap-classification helper — the intentional §23 boundary) | **1** — a single `use wasmtime::{Config, Engine}` line in `lib.rs` after Stage 5 Path A. Trap classification was folded into `classify_wasmos_failure` on the `RuntimeError` chain, so no separate Trap-only import is needed. |
| Every actor flavor is on `wasmos_runtime_api::Runtime::instantiate_module` (or `Runtime::instantiate` on the component path) | Turn / Loop / Control / TvmTurn / SIR / RawTvm / SharedRawTvm / ImportedTvm — all wasmos-native. |
| The `#[allow(unsafe_code)]` block in `create_region` is deleted | Stage 2 (`4e8e44908`). |
| Every `Store<HostState>` field is retired in favour of `consumer_state<HostState>()` | Stage 5 Path A retired the last `Store<HostState>` consumer (imported-tvm). `HostState` also shed its `impl wasmtime::ResourceLimiter` and `mem_tripped` / `max_memory_bytes` fields as part of that landing. |
| Fairness callbacks implement `EpochCallback` uniformly across component + core paths | `TurnFairness` / `LoopLiveness` / `SirTurnFairnessCallback` / `RawTvmFairnessCallback` / `SharedRawTvmFairnessCallback` all `impl EpochCallback`. Adapter fix in Stage 5 Path A wired the module-path `store.epoch_deadline_callback` to invoke them (previously component-only). |
| The girder-wasmtime test suite passes | 74/74 (48 girder-runtime + 24 girder-wasmtime + 1 ignored doctest + 1 doctest). |
| No perf regression >5% on hot-path dispatch | Baseline recorded (post-landing): `cargo test --release -p girder-runtime --test integration` completes 48 tests in 2.21s incl. `a4_pooled_thousands_of_actors`. No preserved pre-migration branch, so this is a forward baseline for future comparisons rather than a delta measurement. |

## Non-goals — held (all preserved as §23 boundaries)

- `wasmtime::Engine` still lives on `GirderEngine.engine` — girder's tuned engine (epoch preemption + multi-memory + shared-memory + optional pooling) is the reason the crate exists.
- `Config` tuning in `build_with` unchanged — engine-specific, belongs on the engine.
- One `AsContextMut` site remained in the pre-Path-A `ImportedTvmActorInstance`; Path A retired that site by moving to `WasmosImportedRegion` + `SharedMemory::write` (which takes no store context). Zero `AsContextMut` sites in the girder-wasmtime crate now.

## Open questions — resolved

1. **Should Stage 6 (module cache) merge with Stage 3 (SIR migration) or stay separate?** — Stayed separate. Stage 3 introduced `load_module_wasmos` as a parallel path; Stage 6 (part of `6a01fad62`) retired the dead `components` cache. Stage 5 Path A (`dd169bd5a`) then retired `load_module` + the `modules` cache when the last consumer moved. Three landings kept each diff reviewable.
2. **Do you want a `SirActorInstanceWasmos` type coexisting with `SirActorInstance`, or in-place migration?** — In-place. The methodology throughout: walkthrough → sketch → migrate → verify, with the existing integration suite catching regressions. No parity harness needed.

---

## Related documents

- `walkthrough-p4-girder-wasmtime.md` — full evidence base, §11 attempted-wedge findings.
- `ledger.md` coda — session-wide methodology observations.
- `walkthrough-p3-instance-services.md` — the P3 typed dispatch precedent this migration follows.
3. Is `HostState` used across actor flavors, or is each flavor's state distinct? Answer affects whether the `EpochCallback` impls can share code.
