# WasmOS API redesign — friction ledger (Phase 1)

**Purpose.** Evidence for the redesign proposal in `docs/design/wasmos-api-redesign/` (draft from 2026-09-24). This ledger inventories every place a consumer of `wasmos-runtime-api` bumps into a store-shaped, linker-shaped, or otherwise wasmtime-shaped concept — regardless of whether the *type name* is `wasmtime::…` or a wasmos alias. Frequency counts are `wc -l` / `grep -c` on actual code, not estimates. Use this as input to Phase 2+ scoping; do not treat findings as design decisions.

The ledger deliberately catalogues *shape leaks* — API concepts that arrived via wasmtime and were preserved under a wasmos name — alongside literal `wasmtime::…` imports. §29 of the design doc frames this as the correct scope: it is not enough for `wasmtime::Store<T>` to be renamed; the *conceptual model* must not require a consumer to reason about it.

## Consumer coverage

Nine consumers audited (`.rs` files under `src/` only, tests excluded):

| Consumer | wasmtime imports | Store<T> refs | Linker refs | ResourceTable | WasiCtx | HostCall/host_iface | AsContext | bindgen! |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| sqlink-host                       | 14 | 53 | 15 | 24 | 33 | 280 |  0 |  1 |
| ducklink-runtime                  | 10 | 22 |  3 | 63 | 14 | 233 |  0 |  0 |
| girder-wasmtime                   |  7 | 15 | 11 |  1 |  2 |  57 |  2 |  2 |
| ducklink-host                     |  1 |  5 |  4 | 30 | 24 |  68 |  2 |  2 |
| fc-runtime-wasmtime-v48 (adapter shim) |  5 |  3 | 10 |  4 |  7 |   6 |  0 |  4 |
| fc-broker-fs-host                 |  0 |  0 |  0 | 11 |  0 |  14 |  0 |  1 |
| fc-broker-http-host               |  0 |  0 |  0 |  4 |  0 |   7 |  0 |  0 |
| fc-broker-attenuation-host        |  0 |  0 |  0 |  0 |  0 |   4 |  0 |  1 |
| feature-creature/host-wasmtime    |  0 |  0 |  0 |  0 |  0 |   3 |  0 |  0 |
| wasm-machine/webmachine-execd     |  0 |  0 |  0 |  0 |  0 |   0 |  0 |  0 |
| wasm-continuity (3 crates)        |  0 |  1 |  0 |  0 |  0 |   0 |  0 |  0 |

Two consumers are **fully abstracted**: `webmachine-execd`, `wasm-continuity`. Two more (`feature-creature/host-wasmtime`, `fc-broker-attenuation-host`) reach the abstraction with only `HostCall`/`host_iface`. `fc-broker-fs-host` / `fc-broker-http-host` add `ResourceTable` but no store/linker. `sqlink-host`, `ducklink-runtime`, `girder-wasmtime` still leak wasmtime substantially. This asymmetry — *the same abstraction cleanly hosts some workloads and refuses others* — is the redesign's evidence base.

---

## Findings by category

### Store propagation

| Location | Concept | Operation | Why current API is insufficient | Frequency |
|---|---|---|---|---:|
| `sqlink/host/src/wasmos_mutating_dispatch.rs:85–281` | `&mut Store<BridgeState>` threaded through 13 `mutating_*` fn signatures | dispatch each mutating vtab callback | Consumer chose to keep raw `Store<T>` in its own internal API rather than route through `HostCallContext`; the abstraction's `consumer_state::<T>()` slot doesn't cover the case where the consumer wants `TypedFunc::call(&mut store, …)` shape. | 53 in sqlink-host |
| `sqlink/host/src/compose_provider.rs:157,745,763` | `pub store: Store<ProviderState>` on ProviderInstance / BridgeInstance | own wasmtime store per composed provider | Consumer holds Store because compose-driven per-provider isolation isn't in the wasmos surface. `Instance` is the missing shape. | field on 3 structs |
| `ducklink-runtime/src/extension.rs` | Store used as scratch across compose/sync-loader paths | one wasmos-driven exec per extension load | consumer_state slot exists but wasmos exposes no notion of "per-load isolated instance" | 22 in ducklink-runtime |
| `girder-wasmtime/src/lib.rs:18,2281` | `use wasmtime::{Config, Engine, Linker, Store, …}` | girder-specific SharedMemory setup for continuation workloads | `wasmos-runtime-api` has `SharedMemory` and `SharedMemoryImports`, but no primitive for the "instantiate module against pre-built SharedMemory with reentry" pattern girder needs | 15 in girder |
| `wasmos_runtime_api::HostCallCtxImpl::consumer_state` (runtime/api/src/host_imports.rs:137) | `fn consumer_state(&mut self) -> Option<&mut (dyn Any + Send)>` | expose consumer's store data | This IS the store-state slot, just renamed. Type-erased return + downcast_mut is a straight replay of `Store::data_mut::<T>()`. Currently 99 call sites across consumers. | API-level; 99 use sites |

**Cross-consumer verdict.** `consumer_state::<T>()` is used everywhere host-import handlers need per-instance state; it works but replays the `Store<T>` shape exactly. Consumers that *don't* use it (feature-creature, webmachine-execd) have simple workloads. The pattern isn't broken; it just isn't a semantic abstraction over what Store<T> does — it *is* Store<T> with an Any-downcast in front.

### AsContext / AsContextMut

| Location | Notes |
|---|---|
| `girder-wasmtime/src/lib.rs:2192` | `use wasmtime::AsContextMut;` — inside a helper that reaches out to a bridged store for the continuation dispatch |
| `ducklink-host/src/lib.rs:3217,3319` | comments only — recording a wasmtime dispatch requirement in a `wall #2 REFUTED` audit doc block; the actual code moved off it |

**Verdict.** Not a real category. 2 comment-only sites in ducklink-host, 1 real use in girder-wasmtime. Do NOT add an abstraction for this — the wasmtime-Caller shape only reaches consumers through `ReentryCapability`, which is already the semantic abstraction.

### Linker manipulation

| Location | Concept | Operation | Why current API is insufficient | Frequency |
|---|---|---|---|---:|
| `sqlink/host/src/wasmos_vtab_types.rs:53` | `linker.instance("sqlite:extension/vtab@1.0.0")?` | declare a per-instance import scope for vtab | consumer needs to declare BOTH resources and functions on the same interface; wasmos `HostImports::register(iface, HostCall)` covers functions but not per-resource lifecycle wiring | 3 sites in sqlink-host |
| `sqlink/host/src/wasmos_extension_types.rs:60` | `linker.instance(…)` | same pattern for extension types | same | see above |
| `sqlink/host/src/main.rs:13,14` | `use wasmtime::component::Linker; use wasmtime::Store;` | main() setup for the sqlink binary before wasmos handoff | consumer wants a `Linker<S>` for old wit-bindgen sites still being migrated; wasmos surface is orthogonal | 1 site |
| `ducklink-runtime/src/lib.rs:31,32` | `pub use wasmtime::component::Component as ComponentHandle;` + `pub use wasmtime::Engine as EngineHandle;` | intentional re-export of wasmtime types under an alias | consumer decided to expose wasmtime under a rename because the wasmos handles were insufficient for what its own consumers need (see below) | **explicit re-export** |
| `fc-runtime-wasmtime-v48/src/wasmos_install.rs:5+` | comments: "Retiring the `wasmtime::component::bindgen!` invocation" | migrating away from raw bindgen | ongoing arc | 4 sites in retirement |

**Cross-consumer verdict.** The `HostImports::register(iface, HostCall)` shape works for MOST consumers (10 crates use it cleanly). The specific hole is per-resource lifecycle wiring — 4 sqlink sites need `linker.instance(...)` because they attach resource type declarations, not just methods. This is a real gap.

### ResourceTable access

| Location | Notes | Frequency |
|---|---|---:|
| `wasmos_runtime_api::resource::ResourceTable` (runtime/api/src/resource.rs:217) | The type. Docstring says "The shape mirrors wasmtime's `wasmtime::component::ResourceTable` method-for-method — that IS the wasm-level shape". | API-level |
| `ducklink-host/src/lib.rs` + `ducklink-runtime/src/*` | 30 + 63 refs — per-connection / per-appender / per-stream / per-prepared tracking, one table per Store | 93 combined |
| `sqlink/host/src/lib.rs:177` | `use wasmtime::component::{Component, HasData, Linker, Resource};` — uses raw wasmtime `Resource` handle | 1 import, 24 uses |
| `fc-broker-fs-host/src/*` | 11 uses — one table per host state | 11 |
| `fc-broker-http-host/src/*` | 4 uses | 4 |
| `main.rs:15` (sqlink) | `use wasmtime_wasi::{ResourceTable, WasiCtxBuilder};` — imports the wasmtime_wasi version, not wasmos's | 1 |

**Cross-consumer verdict.** ResourceTable is the single API surface most consistent with the wasmtime shape. The API docstring explicitly defends this: "that IS the wasm-level shape, not a wasmtime-specific artifact." That's defensible for WIT resource semantics but the design doc §12 argues the opposite — that a service implementation should see `fn execute(&mut self, connection: &Connection, …)` and never see a `ResourceTable::push` at all. The evidence supports the design doc: 132 combined uses of ResourceTable across five consumers is a strong recurring pattern that a higher-level "typed service-local resources" abstraction could subsume.

### WasiView / WasiCtx

| Location | Concept | Operation | Frequency |
|---|---|---|---:|
| `sqlink/host/src/compose_provider.rs:592,604,674,683,820,891,1443,1541` | `wasmtime_wasi::WasiCtx` fields on struct, `WasiCtxView` impls, `WasiCtxBuilder::new()` calls | build a per-provider WASI environment for compose-driven instantiation | 33 in sqlink-host |
| `ducklink-runtime/src/lib.rs:40,41` | `pub use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder};` — deliberate re-export | expose WASI construction to consumers of ducklink-runtime | **explicit re-export** |
| `wasmos_runtime_api::wasi::WasiEnvironment` (runtime/api/src/wasi.rs) | wasmos's WASI-neutral shape (Preopen, WasiStdinPipe, WasiStdioSink) — this exists! | one WASI-per-instance | fine on API side |
| `feature-creature/host-wasmtime/src/main.rs` + `webmachine-execd/src/backend/wasm.rs` | Use wasmos `WasiEnvironment` cleanly — 0 wasmtime_wasi refs | proves the abstraction fits when the workload is simple | 0 |

**Cross-consumer verdict.** `WasiEnvironment` works for simple stdio+preopens+env-vars workloads (feature-creature, webmachine-execd) but the two heavy consumers (sqlink, ducklink) reach past it to raw `wasmtime_wasi` because they need finer control: FsPerms (ducklink), WasiCtxView (sqlink for compose-driven providers), per-provider builder setup. This is one of the two biggest recurring leaks and matches the design doc §17 exactly ("SQLite MUST NOT require environment-specific path semantics") — sqlink already hit this wall.

### Generated binding plumbing (bindgen!)

| Location | Notes |
|---|---|
| `ducklink/crates/storage-boundary-test/tests/*.rs` + `table-stream-boundary-test/tests/*.rs` | 3 uses of `wasmtime::component::bindgen!` — but ONLY in test code | tests scoped |
| `girder-wasmtime/src/actor_host_wasmos.rs:52` + `control_ctl_wasmos.rs:52` | `wasmtime::component::{Component, Linker}` imports for the wasmos-side dispatch | 2 sites |
| `fc-runtime-wasmtime-v48/src/wasmos_install.rs` + `values.rs` | Comments record a multi-slice retirement of `wasmtime::component::bindgen!` | 4 in-flight retirement notes |
| `ducklink-host/Cargo.toml:101` | Comment: "retire `wasmtime::component::bindgen!` sites while keeping direct" — migration signal | intent noted |
| The `#[host_iface]` proc-macro (runtime/api/src/lib.rs:129) | The wasmos-native alternative | used at 24 sites |

**Cross-consumer verdict.** `#[host_iface]` is winning. The fortunecookie ADR-0029 arc has already retired bindgen! from three broker crates. Consumers still using bindgen! are either (a) in test code where a raw wasmtime call is fine or (b) in ducklink-runtime/girder mid-migration. Do NOT redesign this — the retirement path is proven.

### sync/async adaptation

| Location | Notes |
|---|---|
| `wasmos_runtime_api::config::RuntimeConfig::sync_dispatch` | Boolean flag on RuntimeConfig. Consumers who want sync host bodies pass `sync_dispatch: true` |
| `wasmos_runtime_api::HostImports::register_sync(SyncHostCall)` | Sync-side sibling of register(HostCall) |
| `wasmos_runtime_api::SyncHostCallBuilder` + `SyncHostCall` + `SyncMethodHandler` + `SyncTypedMethodHandler` + `SyncHostCallAdapter` + `SyncTypedMethodEntry` | Six sync-siblings of async types |
| `runtime.rs:474+` `Instance::install_preemption_handler` + `call_export_preemptible` | Third dispatch mode for cooperative preemption |
| `runtime/wasmtime/v48/src/sync_runtime.rs` | A parallel SyncRuntime crate |

**Cross-consumer verdict.** The public API has DOUBLED to serve sync + async + preemption dispatch modes. This exactly matches the design doc §14 warning: "Do not expose Wasmtime's sync/async bifurcation as the WasmOS programming model." The current shape leaks it wholesale. High-priority: consumers now have to pick which of 3 registration methods to call (`register`, `register_sync`, `call_export_preemptible`) as a wasmtime-shape choice, not a semantic one.

### Host state slot

| Location | Frequency |
|---|---:|
| `consumer_state::<T>()` call sites across all consumers | **99** |

This IS the store-state pattern. See "Store propagation" above — the two categories collapse.

### Filesystem / storage

| Location | Notes |
|---|---|
| No wasmos primitive above `WasiEnvironment` today | 0 abstractions |
| Consumers reaching past `WasiEnvironment`: sqlink (33 WasiCtx sites), ducklink (24 WasiCtxBuilder sites) | 57 |
| `wasmos-object-store-memory` + `wasmos-object-store-disk` | Recent (git log): `05f1dcc40` — an object-store composition path emerging outside runtime-api |

**Cross-consumer verdict.** The 57 sites where sqlink + ducklink reach past `WasiEnvironment` for filesystem control are exactly the design doc §17 "storage capability" hole. The emerging `wasmos-object-store-*` composition path is orthogonal (guest-visible storage), not a host-side capability grant. High-priority gap.

### Error conversion

| Location | Notes |
|---|---|
| `ducklink-runtime/src/lib.rs:263,264` + `src/extension.rs:6375,6380,6452,…6499` | 8+ sites of `wasmtime::Error::msg(format!(…))` — consumer error type IS wasmtime::Error |
| `ducklink-host/src/lib.rs:10069` comment | "text the pre-migration `wasmtime::Error.to_string()` did" — migration acknowledgment |
| `wasmos_runtime_api::RuntimeError` | The wasmos side — 12-arm enum for RuntimeResult |

**Cross-consumer verdict.** ducklink-runtime specifically stayed on `wasmtime::Error::msg` even after migration. Whether to force RuntimeError uniformly is a taste call, not a load-bearing leak. Do NOT redesign.

### Instance lookup

| Location | Notes |
|---|---|
| `wasmos_runtime_api::Instance::call_export(name, &[Value])` | works cleanly for 4 consumers |
| `wasmos_runtime_api::Instance::get_export` + `call_export_handle` | opaque ExportHandle path for cached-lookup use cases |
| `sqlink/host/src/compose_provider.rs` — 40+ sites reaching directly to `wasmtime::component::{Component, TypedFunc}` for compose-driven provider dispatch | 40+ |

**Cross-consumer verdict.** compose_provider is a real gap — sqlink needs typed-func dispatch on a composed component's inner instance. `Instance::call_export` returns `Vec<Value>` which forces per-call lift/lower — sqlink went past this for perf. Medium-priority; the redesign doc §7 ("Instance is probably the most important missing abstraction") already frames it.

### Resource lifetime

Subsumed by ResourceTable (above). No separate finding.

---

## Findings that don't fit §24's categories

**A — `SharedMemoryImports` + `SharedMemoryDescriptor` — a category the design doc doesn't name.** Used by girder for continuation-workload core-module wiring. 5 files reference it. Girder's usage patterns are complex enough that this is a real abstraction (`SharedMemory` handle passed at instantiate time), not a leak. Do not touch.

**B — `WitBridge`/`WitEnum`/`WitFlags`/`WitRecord`/`WitVariant` derives + `#[host_iface]` proc-macro.** A parallel serialization layer that sits alongside Value/CoreValue for typed lift/lower. Adopted by fortunecookie broker crates + object-store crates. The design doc §15 ("faithful WIT API") predicts this shape; wasmos already delivered it. Not a leak.

**C — `EpochCallback` + `PreemptionHandler`** — two orthogonal scheduling primitives on Instance. Neither leaks wasmtime, both used by ~2 consumers each. Ignore.

**D — `HttpAllowlist` + `SocketAllowlist`** — outbound network capabilities glued into `ExecutionContext`. Fully wasmos-side, matches design doc §11's capability model. Not a leak; nascent capability API.

---

## Cross-consumer patterns (Phase 2+ candidates)

Ranked by frequency × difficulty-of-current-workaround.

**Priority 1 — WASI shape past stdio/preopen/envvar (57 leaks in 2 heavy consumers).** Both sqlink and ducklink reach past `WasiEnvironment` to `wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, FsPerms}` because the current wasmos abstraction only exposes stdio + preopen + env-vars. Storage/filesystem access needs a semantic capability model. §17 target.

**Priority 2 — Store<T>-shape state slot renamed as `consumer_state<T>` (99 uses, universal).** This works and is preferable to raw Store propagation, but the design doc §8's argument is that a service-local shape (`ctx.service_state::<SqliteService>()`) is a real refinement. The 99 uses are evidence that the current shape is workable AND that a better shape would touch a lot of code — that cuts both ways. Evaluate whether the refinement is worth the migration cost.

**Priority 3 — sync/async/preemption bifurcation exposed as three separate registration APIs (universal).** `register` vs `register_sync` vs `call_export_preemptible` — consumers pick based on adapter capability, not on their own semantic. The design doc §14 wants ONE `instance.call(…)`. The migration cost is real (all consumers currently choose consciously) but the API surface halves.

**Priority 4 — Per-resource lifecycle wiring beyond `HostImports::register` (4 sites in sqlink; 63+30 uses of ResourceTable in ducklink).** Consumers who need to declare a WIT `resource` type in a host-supplied interface currently either drop to `linker.instance(iface)` (sqlink) or manage the lifetime through ResourceTable manually (ducklink). A service-shaped abstraction that owns resource types would subsume both. §12 target.

---

## What the API already handles well (guard against strawman)

Six consumers reach the abstraction without wasmtime leaks: `webmachine-execd`, `wasm-continuity` (3 crates), `feature-creature/host-wasmtime`, `fc-broker-attenuation-host`. Five more (`fc-broker-fs-host`, `fc-broker-http-host`, `fc-authz-*`, `wasmos-object-store-*`, `wasm-machine`) reach it with only `HostCall` + `#[host_iface]` + `ResourceTable`, no wasmtime imports. The `Runtime + ExecutionContext + Instance` composition works for these workloads. The design doc's §1 blanket "too much of the Wasmtime embedding model remains visible" overstates the situation — the leaks are concentrated in 3 heavy consumers (sqlink-host, ducklink-runtime, girder-wasmtime), and 2 of those 3 predate the ADR-0029 arcs that made the abstraction workable.

The retirement pattern for `wasmtime::component::bindgen!` — replaced by `#[host_iface]` — is proven across 3 fortunecookie broker crates (2026-09-23) and is not a redesign target.

---

## Explicit non-findings

- **AsContext / AsContextMut leakage.** Predicted by §24. Real count: 1 non-comment use (girder-wasmtime). Not a category.
- **WasiView leakage.** Predicted by §24. Real count: 0 direct uses (WasiCtxView appears in sqlink 2×; those are the same file).
- **Instance lookup complexity.** Only 1 consumer (compose_provider) hits it. Do not add abstractions on 1 workload (§24 rule).
- **Error conversion leaking.** Only ducklink-runtime keeps `wasmtime::Error`. Taste, not a load-bearing leak.
- **Generated binding plumbing.** In-flight retirement covers it; no design work needed.

---

## Recommended Phase 2 targets (evidence-ranked)

1. **WASI-past-basics → capability model.** Phase 4 in the design doc — pull it forward. 57 leak sites in 2 consumers, both migrating away and hitting the same wall.
2. **sync/async/preemption unification.** Phase 2/3 in the design doc. Universal impact but bounded: the 3 registration methods collapse to 1 semantic call. Bright-line refactor.
3. **Service-shaped resource declaration.** Phase 3 in the design doc. Subsumes both linker.instance() (sqlink, 4 sites) and manual ResourceTable lifecycle (ducklink, 93 sites).

Deferred (evidence too sparse for redesign investment):
- Instance-lookup refinement (1 consumer)
- Error taxonomy unification (1 consumer)
- Any `wasmos:data` / `wasmos:sqlite` / `wasmos:duckdb` WIT design (Phase 5) — sqlink and ducklink have not yet expressed a shared shape; the ledger evidence is native-side, not WIT-side.

**Do not** begin Phase 2 by designing Rust types. Begin by pairing each Priority 1–3 finding with a candidate refactor of ONE representative consumer and verifying the friction disappears. If it does not, the abstraction is wrong.

---

## Coda (2026-09-24) — what the walkthroughs and code sketches found

Every Priority in this ledger was pushed through the walkthrough → sketch → migrate → verify loop the closing paragraph specified. The findings below AMEND but do not replace the ledger — future readers should treat §§ 1–7 as first-pass evidence and this coda as the correction from actually attempting the work. Cross-references: `walkthrough-p1-wasi-capability{,-sqlink}.md`, `walkthrough-p2-sync-async.md`, `walkthrough-p3-instance-services.md`.

### Corrections to specific counts

- **ResourceTable — overstated ~10×.** This ledger reports "132 combined uses of ResourceTable across five consumers" and "93 in ducklink alone." The P3 walkthrough re-audited with `grep -v 'comment|doc'` and found the live-code count is single-digit per consumer. The grep-inflated counts survived here because comments and doc lines mention `ResourceTable` by name in migration notes. The typed-service argument in §6 still stands but the leak's SIZE was dramatically overstated.
- **WASI sites — overstated by intent-shape conflation.** §7 reports "57 sites in sqlink + ducklink reach past `WasiEnvironment` for filesystem control." The P1 walkthroughs found 24 real sites in ducklink resolve to 8 distinct intent-shapes; 6 of 8 were ALREADY served by `WasiEnvironment`. The gap was 1 refinement (`with_stdin_bytes`) + 1 §23 escape hatch (`wasmos_runtime_wasmtime_v48::wasi::build_wasi_ctx`), which landed in ~103 lines total. Not the sweeping capability-model rewrite §S17 implied.
- **`consumer_state<T>()` count of 99 uses is accurate but non-actionable.** This ledger frames it as a Priority 2 candidate ("`Store<T>`-shape state slot renamed"). The P2 walkthrough concluded the shape is defensible: 99 uses is evidence the abstraction WORKS at scale, not a leak. A `service_state<Service>` refinement would touch 99 sites for cosmetic-scale wins. **De-prioritise from evidence-driven arcs.**

### Axis mis-conflations

- **Priority 2 was three orthogonal axes, not one.** This ledger's "sync/async adaptation" section groups `register` vs `register_sync`, `RuntimeConfig::sync_dispatch`, and preemption together. The P2 walkthrough separated them: (a) sync-vs-async body is partially cosmetic (`#[host_iface(sync)]` already routes); (b) `sync_dispatch` is a wire choice that isn't derivable from `RuntimeConfig::async_support` because the two describe SEMANTICALLY DIFFERENT axes (capability declaration vs wire choice); (c) preemption is completely orthogonal — 1 consumer, 1 site, unrelated. **Priority 2's real deliverable was a deprecation marker + a walkthrough documenting the axes for future work.** No consumer migration; the "22 register_sync sites" migration is churn without semantic gain until a wasmos-owned replacement (probably `Instance::call_export_sync` — waiting on Phase 5) lands.

### The 6-consumer surprise

This ledger's "What the API already handles well" section notes "Six consumers reach the abstraction without wasmtime leaks." The P1 walkthroughs went further: **6 of 9 consumers audited are already fully abstracted.** Only sqlink-host (compose_provider), ducklink-runtime (mid-migration), and girder-wasmtime carry real leaks — and all three predate the ADR-0029 arcs that made the abstraction workable. The design doc's opening claim ("too much of the Wasmtime embedding model remains visible") is **wrong for the majority of the consumer base and right only for a specific pre-migration tail.**

### Sizes of what actually landed vs what the ledger implied

| Priority | Ledger implied | Actual API delta | Consumer migration |
|---|---|---|---|
| **P1 — WASI capability** | "Phase 4 target, 57 sites in 2 consumers" | +103 lines wasmos (`with_stdin_bytes` + escape hatch) | ducklink -9 lines (retire the wasi re-export) |
| **P2 — sync/async unification** | "22 sites across 5 repos" | +65 lines wasmos (deprecation + docs only) | 0 lines — walkthrough surfaced the axis was wrong-framed |
| **P3 — Instance + service-shaped resources** | "93 ResourceTable sites + 4 linker.instance + 40 wasmtime type refs" | +362 lines wasmos (`Instance::call_typed_export` + `TypedExportHandle` + vocabulary: `Result<T, E>`, `Vec<T>`, 1-tuple `(T,)`, `Value` opaque, records/variants via macro; SyncInstance mirror; sync-facade migration) | feature-creature -14 lines (typed dispatch smoke test); ducklink extension load() -14 lines (SyncInstance typed dispatch smoke test); sqlink's compose_provider deferred to Phase 5 (§S3 composition primitive) |
| **P4 — girder-wasmtime core-module dispatch** | "7 wasmtime imports, 15 Store<T>, 11 Linker refs — heavy core-module leak" | +219 lines wasmos (`ModuleInstance::call_typed_function` + `TypedFunctionHandle` — core-module mirror of P3) | 0 lines — 8 of 9 girder intent-shapes turned out to be MIGRATION gaps (girder just doesn't call existing wasmos primitives); girder-side adoption parked as multi-session external arc |

Total: **~749 net lines wasmos-side**, ~-37 across three consumer migrations. Design-doc scope suggested >2 orders of magnitude more.

### Priority 4 addendum (2026-09-24, wasmos `cbd02178a` + `ceb69e5a5`)

Girder-wasmtime is the 3rd heavy consumer the ledger flagged. The P4 walkthrough audit found:

- **9 intent-shapes** underneath ~57 raw wasmtime touches — the highest intent count of any priority, driven by 5 actor flavors (Turn / TurnWasi / Loop / Tvm / Control) each combining lifecycle + memory + preemption + typed dispatch + linker.define.
- **~95% migration gap, ~5% design gap.** 8 of 9 intents map to existing wasmos primitives (`Runtime::instantiate_module`, `SharedMemory` + `SharedMemoryImports`, `ExecutionLimits.memory_bytes`, `with_epoch_callback`, `consumer_state<T>`) that girder simply doesn't call yet.
- **1 genuine design gap:** typed dispatch on core-module `ModuleInstance` (girder names raw `wasmtime::TypedFunc<Args, Ret>` at per-actor sites). Landed as `ModuleInstance::call_typed_function` + `TypedFunctionHandle<Args, Ret>` — mirrors P3's component-model typed dispatch, +219 lines.
- **§23 escape hatches already in place** (`async_bridge` + `sync_bridge`) cover component-model consumers; stay honest for cases where consumers own their own linker.

**The design-doc thesis update from P4:** The "Instance is the most important missing abstraction" claim is ~15% right — for BOTH component (P3) and core-module (P4) paths, the missing piece was **typed dispatch, not the whole abstraction**. Everything else was already there. The consistent methodology finding across all four priorities: **the abstraction was ~85% delivered before this session started**; the remaining work is targeted refinements the ledger's grep counts overstated by ~10×.

### Where evidence-blocked work still lives

- **§S3 composition primitive** — sqlink compose_provider's `TypedFunc` + `Store<ProviderState>` + compose-driven bridge cannot migrate without a wasmos-owned composition primitive. That's the design doc's Phase 5 (`wasmos:data` / `wasmos:sqlite`), which the P3 walkthrough explicitly parked as needing WIT-level convergence between sqlink and ducklink first.

  **2026-10-01 update:** Phase 5 WIT contracts have LANDED in-tree: `wit/deps/wasmos-data/data.wit` (`74211ae78`), `wit/deps/wasmos-sqlite/sqlite.wit` (`070bf9f42`), `wit/deps/wasmos-duckdb/duckdb.wit` (`2db759c8a`), plus Slice B/C follow-ons (`dc7713170`). The blocker is now specifically **consumer-side adoption** — sqlink and ducklink don't yet import these packages from their world.wit, so compose_provider still runs on raw wasmtime. The P3 walkthrough's "do not attempt a 'minimal' wasmos-native composition primitive in isolation" verdict stands (walkthrough-p3-instance-services.md line 235): the WIT exists; the next move is sqlink/ducklink migrating their world.wit to import `wasmos:sqlite/engine` + `wasmos:data/types`, after which the raw-Linker escape hatch retires.
- **P2 replacement for `sync_dispatch`** — **CLOSED 2026-10-01** by Slices 1/2/5/6 of `p2-sync-async-close-plan.md`. HostImportShape carrier on `HostImports` + auto-derive at instantiate time replaced the config knob; the knob is behind the `legacy-sync-dispatch` feature (default-on this release) pending final removal.
- **§7's Instance abstraction growth** — the abstraction was ~85% delivered before this session; P3 added the last named refinement (typed dispatch). Further growth (§7's "instance.call(...)" for guest exports as a fluent builder over resources / capabilities) awaits Phase 5.

  **2026-10-01 update:** The current Instance surface — `call_export` (dynamic), `call_typed_export` (static typing), `get_typed_export` (cached), `get_export` + `call_export_handle` (handle-based), `call_wasi_command`, `call_wasi_http_incoming_handler`, `install_preemption_handler` + `call_export_preemptible` — covers every workload shape in the tree today. A fluent builder would be speculative per the walkthrough's §24 rule (do not add abstractions for one hypothetical use). The honest status is **"growth not needed yet"**, not "deferred waiting for Phase 5": no evidence base justifies a new builder shape. If Phase 5 consumer migration surfaces a repeating pattern (e.g., per-call resource injection or capability scoping that `ExecutionContext` can't express), the fluent builder lands then from that evidence; without it, it stays speculative single-consumer refinement and should not be built. Formally no longer "deferred" — reclassified as **not scheduled; evidence-gated**.

### Methodology finding

The walkthrough → sketch → migrate → verify loop caught wrong-first-verdict cycles TWICE in the P2 arc (§9 codas). It caught scope-inflation TWICE (P1 shrank from "57 sites" to "1 refinement + 1 escape hatch"; P3 shrank from "wholesale Instance abstraction" to "typed dispatch"). This IS the methodology working — the ledger's own §24 rule was "do not add an abstraction because it occurred once; attack recurring semantic patterns." The corollary the codas surfaced: **do not add an abstraction because a grep count is large; verify the count is real live code, not comment noise, before designing.**

Future ledger passes should include a `real_live` grep column alongside the raw count. A `TODO(ledger-methodology)` for that improvement.
