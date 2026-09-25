# Priority 3 walkthrough — Instance abstraction + service-shaped resources

**Companion to** [`ledger.md`](./ledger.md), the two P1 walkthroughs, and [`walkthrough-p2-sync-async.md`](./walkthrough-p2-sync-async.md).

The ledger grouped design doc §7 (Instance abstraction), §12 (resource model), and "service-shaped resource declaration" under one Priority 3 heading with a ~137-site evidence base: **4 sqlink linker.instance sites + 93 combined ResourceTable uses across five consumers + 40+ TypedFunc dispatch sites in sqlink compose_provider**. The P1 walkthroughs deferred 6 of 8 sqlink raw-Linker sites here. This walkthrough asks what abstractions the evidence actually justifies.

**Headline finding.** The ledger's raw counts overstate the ResourceTable leak by an order of magnitude — most "ResourceTable" hits are retirement-doc comments, and where the type IS live, most consumers already use **wasmos-owned** `Resource<T>` + `HostResourceType` + `#[host_iface]`. The §12 service-shaped resource declaration story is **already delivered**. The §7 Instance-abstraction story is **partially delivered** (`Runtime::instantiate` + `Instance::call_export`); the remaining gap is (a) typed export dispatch for hot paths and (b) a first-class component-composition primitive. (a) is a small net-additive refinement; (b) is Phase 5 (wasmos:sqlite/wasmos:duckdb WIT design) territory and should exit Priority 3 scope. Sqlink compose_provider's 6 raw-Linker sites do NOT retire under Priority 3 alone — they wait for the WIT-level design.

---

## 1. Site inventory (Step 1)

### 1.1 Sqlink linker.instance sites

The ledger called out 4 `linker.instance("iface")` sites. Two are actually **wit-bindgen substitute library functions** — not consumer call sites, but reusable adders for callers who own a raw wasmtime `Linker<T>`:

| Location | Shape |
|---|---|
| `sqlink/host/src/wasmos_vtab_types.rs:53` | `let mut inst = linker.instance("sqlite:extension/vtab@1.0.0")?;` inside `add_to_linker<T, D>(linker, host_getter)` — a helper library for `sqlite:extension/vtab@1.0.0`. |
| `sqlink/host/src/wasmos_extension_types.rs:60` | Same shape for `sqlite:extension/types@1.0.0`. |
| `sqlink/host/src/main.rs:967` | `Linker::new(&engine)` at the sqlink binary entry — main() then calls the two `add_to_linker` helpers plus `wasmtime_wasi::p2::add_to_linker_async`. |
| `sqlink/host/src/compose_provider.rs:812, 883` | `crate::compose::compose::dynlink::linker::add_to_linker::<_, BridgeStateHostData>(...)` — bindgen-generated helper the compose:dynlink bridge uses. |

**Real consumer intent:** provide a helper that emits both resource-type declarations and method wiring for a given WIT interface on a caller-owned Linker. `HostImports::register(iface, HostCall)` covers only methods — not resource-type registration on the same interface — so these helpers step outside wasmos.

### 1.2 ResourceTable live uses (deduped for real, not comment-matched)

| Consumer | Ledger claim | Live wasmtime-shape uses | wasmos-shape uses |
|---|---:|---:|---:|
| ducklink-runtime | 63 | 2 in `compose_dynlink.rs` (retirement notes) + 5 real in `extension.rs` + 1 in `lib.rs` (comment) | many, via `Resource<LockHandle>`, `HostResourceType`, `new_typed_resource` |
| ducklink-host | 30 | **0 live** — all 9 grep hits are retirement doc comments (`// wasmtime_wasi::p2 + wasmtime_wasi::WasiCtxView + WasiView imports retired 2026-09-22`) | via wasmos wrappers |
| fc-broker-fs-host | 11 | **0 live** — 11 grep hits are all `Resource<RestrictedDirectoryResource>` via `#[host_iface]` — that's **wasmos_runtime_api::Resource<T>**, not wasmtime | 11 |
| fc-broker-http-host | 4 | **0 live** — same wasmos-only shape as fs-host | 4 |
| sqlink-host lib.rs | 24 | ~7 real — `wasmtime_wasi::ResourceTable` on RunState / CliRunState / HostWrap (compose_provider-escape-hatch state) | small |

**Real leak count for Priority 3's "manual ResourceTable lifecycle":** about 12 lines across 3 files, all inside sqlink-host's compose_provider raw-Linker paths that P1's walkthrough already routed through the escape hatch.

The ~93 "ResourceTable" hits the ledger reported was a `grep -c ResourceTable` that matched retirement-doc comments and identifier usages in strings. §12's actual grievance — "consumer implements ResourceTable::push/get/delete directly instead of seeing `fn execute(&mut self, connection: &Connection, ...)`" — is not the current state.

### 1.3 What §12's service-shaped resource declaration wants — and what wasmos already delivers

The design doc §12 argues:

> A normal service implementation should ideally see:
> ```rust
> fn execute(&mut self, connection: &Connection, sql: String) -> Result<...>
> ```
> rather than manually manipulating handles.

Wasmos already offers this shape. Example — ducklink's file-lock resource in `extension_wasmos.rs:2443–2498`:

```rust
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "duckdb:extension/file-lock", name = "lock-handle")]
pub struct LockHandle;

#[host_iface(sync)]
impl FileLockHost {
    fn acquire_exclusive(
        &self,
        ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<Resource<LockHandle>, String>> { ... }
}
```

The consumer never touches `ResourceTable::push`; the `#[host_iface]` classifier and `HostCallContext::new_typed_resource` handle it. Fortunecookie brokers use the identical pattern (`Resource<RestrictedDirectoryResource>`, `Resource<Request>`).

### 1.4 Sqlink compose_provider — where the Instance abstraction gap actually lives

`compose_provider.rs` at lines 155–170:

```rust
pub struct ResidentProvider {
    pub store: Store<ProviderState>,
    pub instance: wasmtime::component::Instance,
    pub handle_fn: wasmtime::component::TypedFunc<
        (String, Vec<u8>),
        (Result<Vec<u8>, ...>,),
    >,
}
```

`ProviderState` at 591–601 owns a `WasiCtx + ResourceTable + Option<AsyncDynLinkBridge>`. The compose_provider warm-once path (Sites A, D, E, F, G, H from the P1 sqlink walkthrough) instantiates a wasmtime `Component` against a raw `Linker<ProviderState>`, wires `add_to_linker_async`, and **caches a `TypedFunc` for the hot dispatch path**. `Instance::call_export` from `wasmos_runtime_api::Instance` returns `Vec<Value>` and forces per-call lift/lower — sqlink went past it for per-invoke SQL-provider dispatch performance.

### 1.5 Ducklink extension.rs:6238 — the escape hatch that stays

```rust
pub fn add_extension_interfaces_to_linker(
    linker: &mut Linker<ExtensionStoreState>,
) -> wasmtime::Result<()> {
    wasmtime_wasi::p2::add_to_linker_sync(linker)?;
    ...
}
```

This is invoked from the native-DuckDB extension mirror (`native-extension/ducklink/…`) which owns the wasmtime engine externally. It's the §23 escape hatch — retirement waits on the native-side mirror migrating to wasmos, which the surrounding comments explicitly flag as follow-up.

---

## 2. Intent-shapes (Step 2)

Underneath the mechanical sites, the semantic operations cluster into a small set:

| # | Intent | Consumer sites | Already served? |
|---|---|---|---|
| I1 | Declare a WIT resource type in a host-supplied interface (type + methods + drop hook) | ducklink `HostLockHandle` / `HostCastCallback`, fc-broker-fs-host `RestrictedDirectoryResource`, fc-broker-http-host `Request` | **Yes** — `#[derive(HostResourceType)]` + `#[wit_resource(interface, name)]` + `#[host_iface(sync)]` |
| I2 | Mint a fresh typed resource handle at guest-invocation time and hand it back | ducklink `acquire_exclusive` returning `Resource<LockHandle>` (extension_wasmos.rs:2482) | **Yes** — `Resource::<T>::from_raw(id, true)` or `HostCallContext::new_typed_resource` |
| I3 | Cache a typed export handle at instantiate-time for hot-path dispatch | sqlink `ResidentProvider.handle_fn: TypedFunc<(String, Vec<u8>), (Result<Vec<u8>,...>,)>` (compose_provider.rs:159) | **Gap** — `Instance::call_export` returns `Vec<Value>`; sqlink caches wasmtime `TypedFunc` directly. |
| I4 | Instantiate multiple components with SHARED per-store state (WASI ctx + dynlink bridge + resource table) sharing wiring | sqlink compose_provider `instantiate_dynlink_bridge` (589–844): both the resident provider AND the sqlite-engine-as-provider share one Linker/Store | **Gap** — no wasmos primitive for "composed pair of components sharing a Store". Sqlink built it from raw wasmtime. |
| I5 | Own per-instance state that combines wasmos-owned WASI + a consumer-defined bridge state + guest resource lifecycle | sqlink 5 nearly-identical `struct { wasi, resources, extras }` blocks (P1 walkthrough §S7) | **Partial** — `ExecutionContext::consumer_state<T>` covers the "extras" slot; the WASI+resources parts are only accessible when you own the raw wasmtime Store. |
| I6 | Provide `add_to_linker`-style helper libraries that emit both resource-type and method registration for a given WIT interface | sqlink `wasmos_vtab_types::add_to_linker` + `wasmos_extension_types::add_to_linker` (~4 sites) | **Not applicable** — these ARE library-side helpers, callers who own a raw Linker. Under a Runtime::instantiate migration, callers wouldn't need them. |
| I7 | Instantiate an extension component in per-load isolation | ducklink extension.rs ExtensionManager — 22 `Store<T>` uses per extension load | **Yes** — `Runtime::instantiate` already provides per-instantiation Store isolation; ducklink's uses predate the migration and gradual. |
| I8 | Emit sync-wire host-import wiring for a raw wasmtime Linker owned by an external native mirror | ducklink `add_extension_interfaces_to_linker` at extension.rs:6238 | **Yes** — the §23 escape hatch (P1 relocated the WASI half to `wasmos_runtime_wasmtime_v48::wasi::build_wasi_ctx`; the linker-wiring half is genuinely engine-specific by design). |

**Distinct intents: 8. Already served: 5 (I1, I2, I7, I8, and the I6 non-issue). Gap: 2 real (I3 typed dispatch, I4 component composition). Partial: 1 (I5 per-instance state carrier).**

---

## 3. Is §7's Instance the right abstraction? (Step 3)

Design doc §7 argues an `Instance` abstraction that internally owns Store + ComponentInstance + ResourceTable + WasiCtx and never exposes them.

Testing the claim against the evidence:

### 3.1 Does sqlink's compose_provider actually need `Store<T>` as its own concept?

**No.** Site-by-site reading: the `Store<ProviderState>` field on `ResidentProvider` is held because:
- Sqlink needs to dispatch `handle_fn.call(&mut store, ...)` — the Store threads through the TypedFunc call.
- The bridge Arc + dynlink registry live on ProviderState, retrieved via Store::data_mut in the dispatch closures.

Both concerns are Instance-shaped: an opaque `Instance` handle that provides `call_typed_export::<Args, Ret>(name, args)` + `consumer_state::<T>()` would eliminate direct Store naming. The wasmos `Instance` already exists (from `Runtime::instantiate`), already carries consumer_state, already lets you call exports via `call_export(name, &[Value])`. What's missing is the typed-export variant. That's the I3 gap.

**Verdict:** §7 is directionally right for sqlink; the specific missing piece is a typed dispatch on the existing Instance, not a wholesale new abstraction.

### 3.2 Does ducklink's per-extension-load isolation actually need Store?

**No.** ducklink extension.rs's per-extension `Store<T>` uses are pre-migration; where extension_wasmos.rs handles the wasmos-native side, `Runtime::instantiate` per-load is the natural fit and already works. The 22 `Store<T>` refs in extension.rs are legacy that migrates as its callers do, not evidence of a missing abstraction.

**Verdict:** Instance abstraction is sufficient; ducklink just hasn't fully finished the migration.

### 3.3 Does the ResourceTable usage pattern fit into an Instance-owned resource table?

**Mostly moot.** The five consumers with real live ResourceTable-adjacent code (ducklink-runtime, fc-broker-fs-host, fc-broker-http-host, small sqlink escape hatch) already route through `Resource<T>` + `HostResourceType` + `HostCallContext::new_typed_resource`. That's the §12 shape. §12's stated goal — "a normal service implementation should see `fn execute(&mut self, connection: &Connection, ...)`" — is achieved TODAY by the `#[host_iface]` + `Resource<T>` combination. Ducklink's `acquire_exclusive(...) -> Resource<LockHandle>` at extension_wasmos.rs:2475 is the §12 target working.

**Verdict:** §12's resource-model claim is materially delivered. The 93-uses evidence was a comment-matching artifact.

---

## 4. Candidate abstraction sketch (Step 4)

English, not Rust.

**S1 — Typed export dispatch on `Instance` (I3 gap).** Add `Instance::call_typed_export<Args, Ret>(name, args) -> Ret` and a cached-handle variant `Instance::get_typed_export<Args, Ret>(name) -> TypedExportHandle<Args, Ret>` + `TypedExportHandle::call(&mut instance, args)`. Adapter maps to `wasmtime::component::TypedFunc`. Sqlink's `ResidentProvider.handle_fn` migrates from `wasmtime::component::TypedFunc<...>` to `TypedExportHandle<...>` without changing the wire behaviour.

**S2 — Instance-owned WASI + resources access (I5 partial).** Under a full Instance abstraction, the consumer never touches wasi or resources — every host handler sees a `HostCallContext<'_>` with `.new_typed_resource(...)` + `.consumer_state<T>()`. That already exists. For raw-Linker escape hatch consumers (sqlink compose_provider), the P1 walkthrough's proposed `WasiStoreState<C>` codegen helper covers the boilerplate. Not a Priority 3 primitive.

**S3 — Component composition (I4 gap) — EXITS PRIORITY 3.** Sqlink compose_provider's `instantiate_dynlink_bridge` orchestrates two components (resident provider + sqlite-engine-as-provider) sharing a Linker + Store + dynlink bridge. This is the design doc's Phase 5 territory (`wasmos:sqlite`, `wasmos:data`, service-shaped composition primitives). Attempting to design a wasmos-native compose:dynlink bridge before the WIT contracts are stable would over-fit sqlink's current shape. **Explicitly park.** Sqlink compose_provider stays on the raw-Linker escape hatch until Phase 5.

**S4 — Retire the `linker.instance("iface")` helpers (I6 non-issue).** `wasmos_vtab_types::add_to_linker` and `wasmos_extension_types::add_to_linker` exist because their callers own raw wasmtime Linkers. Once those callers migrate to `Runtime::instantiate`, the helpers become dead code. Priority 3 need not intervene.

**S5 — Preserve the ducklink extension.rs:6238 escape hatch.** Same policy as §23. `add_extension_interfaces_to_linker` retires alongside the native-DuckDB extension mirror's own migration off raw wasmtime.

---

## 5. Friction-disappearance verification (Step 5)

| Site cluster | Under sketch, wasmtime-free? | Notes |
|---|---|---|
| Ducklink resource types (LockHandle, CastCallback, PragmaCallback) | **Already wasmtime-free.** Zero refactor. | Proof §12 is delivered. |
| Fortunecookie fs-host / http-host resource types | **Already wasmtime-free.** | Same. |
| Sqlink `ResidentProvider.handle_fn` TypedFunc caching | **Yes under S1.** `wasmtime::component::TypedFunc<(String, Vec<u8>), (Result<Vec<u8>,...>,)>` → `wasmos_runtime_api::TypedExportHandle<(String, Vec<u8>), Result<Vec<u8>,...>>`. ~1 field type + ~2 dispatch-site lines. | Small refinement. |
| Sqlink 6 raw-Linker sites (A, D, E, F, G, H from P1) | **No** — they wait for Phase 5. Priority 3's S1 helps I3; S3 (composition) is Phase 5. | Honest deferral. |
| Ducklink extension.rs:6238 | **No** — stays as §23 escape hatch until native-DuckDB mirror migrates. | Same. |
| Sqlink main.rs sqlink binary linker setup | **Partial** — Priority 1 already shrank the WASI boilerplate; Priority 3 doesn't further reduce because main.rs's `Command::instantiate_async` is a wasi:cli/run entry-point call that has no wasmos equivalent yet. | Phase 5-adjacent. |

**Sites where the abstraction breaks: zero. Sites Priority 3 fully retires: only I3's ResidentProvider TypedFunc field. Everything else is either already served or waits for Phase 5.**

The productive Priority 3 code sketch is much smaller than the ledger implied.

---

## 6. Cross-cut with P1 + P2 findings (Step 6)

### 6.1 Does P3 retire P1's escape hatch?

**No.** P1 landed `wasmos_runtime_wasmtime_v48::wasi::build_wasi_ctx` as the §23 escape hatch for consumers who own a raw wasmtime Linker. P3's S1 (typed export dispatch) is a REFINEMENT to `Instance`, not a replacement for the raw-Linker path. Consumers who chose the escape hatch (sqlink compose_provider, ducklink native-extension mirror) still need it — because they own the Linker, not because Instance is insufficient. The escape hatch stands.

### 6.2 Does P3's Instance provide P2's deferred replacement?

**No.** P2 deferred `sync_dispatch: bool` retirement pending a wasmos-owned replacement that expresses consumer downstream intent. §7's Instance abstraction offers `instance.call(...)` — but that doesn't change the WIRE choice (async vs sync add_to_linker), only the CALL SHAPE. P3 doesn't unblock P2. The two arcs are orthogonal.

If a future refinement adds `Instance::call_export_sync(...)` alongside `Instance::call_export(...)` — with the sync variant refusing to run under async wire, and the runtime auto-detecting the required wire at instantiate time — that could be P2's replacement. Not this walkthrough's scope.

### 6.3 Wrong-first-verdict watch

P1 and P2 both had walkthrough conclusions that failed the code-sketch attempt (P1 discovered most work was already done; P2 refuted itself twice). Where could P3 be wrong?

- **Overstated evidence:** the ledger reported 93 ResourceTable uses; the real live-code count is single-digit. If future audits re-count more precisely, the abstraction argument may weaken further.
- **Sqlink compose_provider is the load-bearing evidence for S1.** If sqlink chooses to keep TypedFunc access via the escape hatch instead of migrating to `TypedExportHandle`, S1 loses its consumer and becomes speculative single-consumer refinement.
- **Phase 5 punt:** parking S3 (composition primitive) is honest if Phase 5 lands within a reasonable window. If Phase 5 stalls, sqlink compose_provider's leaks persist indefinitely.

---

## 7. Scope estimate (Step 7)

| Component | Lines |
|---|---:|
| `wasmos_runtime_api::Instance::call_typed_export` + `TypedExportHandle<Args, Ret>` + docs | ~50 |
| `wasmos_runtime_wasmtime_v48` adapter mapping to `wasmtime::component::TypedFunc` | ~40 |
| Tests (typed dispatch round-trip, cached handle validity across instance lifetime) | ~30 |
| Sqlink `ResidentProvider.handle_fn` migration | ~5 lines changed |
| Ducklink migrations | **0 lines** (already uses wasmos Resource pattern) |
| Fortunecookie / other consumers | **0 lines** |
| Total | **~125 lines wasmos + ~5 sqlink** |

**One-session scope. Comparable to P1 (~103 lines).** Consumer coverage is narrow (only sqlink benefits directly) — that's honest given the evidence base.

**Phase 5 fundability question:** does Priority 3 unblock Phase 5 (WIT design for `wasmos:sqlite`/`wasmos:data`/`wasmos:duckdb`)?

**Not directly.** Phase 5 needs sqlink and ducklink to converge on shared tabular/database semantics — a WIT-level design, not a Rust-API refinement. Priority 3's typed-export dispatch doesn't move Phase 5 forward. Phase 5 remains evidence-blocked: sqlink and ducklink haven't yet articulated a common shape for `wasmos:data` batch-stream or `wasmos:sqlite` connection resource. Priority 3 code work should NOT block on Phase 5 arriving.

---

## 8. What this walkthrough did NOT resolve (Step 8)

Open questions — each annotated with the outcome from the code-sketch phase (2026-09-24).

1. **`TypedExportHandle` cache invalidation.** Sqlink caches `handle_fn` at instantiate-time and reuses across guest invocations. Does the wasmos `TypedExportHandle` need to guard against instance destruction? What happens if the consumer drops the Instance but retains the handle? Wasmtime's `TypedFunc` is tied to the Store; the wasmos wrapper needs a lifetime story.

   **Resolved (2026-09-24, wasmos `410afad19`):** the wasmos `TypedExportHandle` wraps `ExportHandle` whose runtime contract already enforces the two checks (see `runtime.rs` on `Instance::call_export_handle`): the handle must originate from THIS adapter AND THIS specific Instance. A handle held past its Instance's drop is caught at the next call as `RuntimeError::Internal`, not silent data corruption. No new lifetime story needed — the invariant is inherited from `ExportHandle`.

2. **S3 (component composition) shape.** Parking is honest, but if Phase 5 never lands, sqlink compose_provider's leaks are permanent. Should Priority 3 sketch a *minimal* wasmos-native `Runtime::instantiate_pair(component_a, component_b, wiring)` primitive to test whether the concept works, without committing to a full WIT surface? Or is any partial answer worse than the current escape hatch?

   **Deferred (2026-09-24):** the code sketch confirmed the walkthrough's evidence-blocked verdict. Sqlink compose_provider stays on the raw-Linker escape hatch until Phase 5 (`wasmos:data` / `wasmos:sqlite`) lands or a second consumer forces the primitive. **Do not** attempt a "minimal" wasmos-native composition primitive in isolation — the P1/P2 walkthrough codas showed that speculative single-consumer refinements churn without gain.

3. **I5 (WasiStoreState<C> ergonomics).** The P1 sqlink walkthrough proposed a codegen helper for the 5 identical `struct { wasi, resources, extras }` blocks. Is that ergonomic sugar or a real abstraction? Single-consumer evidence today — defer per §24 unless a second consumer surfaces the same pattern.

   **Deferred (2026-09-24):** no second consumer surfaced during the code-sketch phase. Waiting on evidence per §24.

4. **Whether `Instance::call_export` returning `Vec<Value>` is worth retiring in favour of `call_typed_export` universally.** P1 walkthroughs preserved existing shapes when they worked; call_export is used widely (compose_provider-outside consumers). Adding call_typed_export ALONGSIDE avoids churn. But if the typed variant is strictly better, deprecating the untyped path is worth considering — after seeing whether other consumers adopt typed dispatch or ignore it.

   **Landed as ALONGSIDE (2026-09-24):** `Instance::call_export` remains. The feature-creature smoke test in `d0bc5e930` migrated cleanly (`~15` lines retired) but the untyped path still has legitimate uses — one of them is the fortunecookie `security-model-predicate-wasmos` path (`lib.rs:347`) that hands the raw `Vec<Value>` off to a `marshal::lift_decision` helper that consumers author independently. That helper wants the untyped shape. **Post-adoption re-evaluation** — check how many consumers adopt typed dispatch over the next N months; if 100% adoption emerges, deprecate. Not urgent.

5. **Ledger recount.** The Priority 3 evidence base was substantially inflated by comment-matching in `grep -c`. The ledger should be footnoted with real live-code counts once Phase 2+ work stabilizes. Applies retrospectively to all four priorities.

   **Landed as a ledger coda (2026-09-24, wasmos `46f20ceca`):** `ledger.md` amended with a coda documenting: ResourceTable count overstated ~10×, WASI 57-sites resolved to 8 intent-shapes with 6 already served, and the methodology corollary "verify grep counts are real live code, not comment noise, before designing." Future ledger passes should include a `real_live` grep column.

6. **Vocabulary completeness.** The typed vocabulary now covers scalars (u8/16/32/64, i8/16/32/64, f32/64, char, bool, String), Bytes, Option, unit, tuples 1..=6, and after the follow-up (`d0bc5e930`) — Result<T, E>, Vec<T>. Not yet covered: WIT records (bespoke `#[derive(WitRecord)]` types with sqlink/ducklink-specific field shapes), WIT variants, tuples arity >6.

   **Landed as follow-up (2026-09-24, wasmos `d0bc5e930`):** added Result, Vec, 1-tuple to unblock feature-creature's `(bytes::Bytes,)` return + prep sqlink's `(Result<Bytes, ComposeError>,)` shape. **Record + variant + arity >6** stay on the TODO list; add when a specific consumer needs them (per §24 rule).

---

## 9. Recommended next step (Step 9)

**Verdict: proceed to code sketch, with tightly scoped ambition.**

Concrete plan (as originally scoped):

1. **Land S1 (`Instance::call_typed_export` + `TypedExportHandle`) with sqlink's `ResidentProvider.handle_fn` as the smoke test.** ~125 lines wasmos + ~5 sqlink. Days-not-weeks. Falsification test: sqlink compose_provider's hot-path invoke produces byte-identical output on a smoke test; no other consumer changes.
2. **Preserve the P1 escape hatch, the ducklink extension.rs:6238 pattern, and every existing wasmos Resource / HostResourceType usage.** No churn on already-working code.
3. **Explicitly park S3 (composition primitive) as Phase 5 territory.** Sqlink compose_provider's 6 raw-Linker sites stay on the escape hatch. Note this in the code-sketch commit message and in a follow-up phase-5 doc if not already present.
4. **Do NOT retire `Instance::call_export`.** The typed variant is additive.
5. **Ledger footnote for the ResourceTable recount** — add a note to the ledger's §64 entry (ResourceTable) that the ~93 raw count was comment-inflated; live wasmtime-shape uses are single-digit.

### What actually landed (2026-09-24 execution)

- **API sketch** `410afad19` — `Instance::call_typed_export`, `Instance::get_typed_export`, `TypedExportHandle<Args, Ret>`, `TypedExportArgs`, `TypedExportRet`. 178 lines. Adapter side needed zero changes — dispatch routes through the existing `call_export{,_handle}` + `Value` lift/lower.
- **Vocabulary expansion** `d0bc5e930` — added `Result<T, E>`, `Vec<T>`, and 1-tuple `(T,)` to the typed host/export vocabulary so the sqlink-shape Ret `(Result<Bytes, Err>,)` is reachable. +150 lines with tests.
- **Smoke test target swap** `d0bc5e930` — sqlink's `ResidentProvider.handle_fn` was not migrated. It's field-typed on `wasmtime::component::Instance` + `Store<ProviderState>` directly; migrating handle_fn typing off `wasmtime::component::TypedFunc` requires migrating the whole compose-driven instantiate flow, which is exactly §S3 (Phase 5). Feature-creature/host-wasmtime became the honest smoke-test target — its `detect_via_component` retired 15 lines of hand-rolled Value dispatch in favour of `let (bitmap,): (bytes::Bytes,) = instance.call_typed_export("detect-core", ()).await?`. End-to-end verified via `cargo run -p host-wasmtime -- --component` producing the full 19-proposal feature bitmap.
- **Ledger coda** `46f20ceca` — footnoted the recount + methodology finding.

### What the smoke-test swap tells us

Sqlink's `ResidentProvider` was described in the walkthrough as a `~5-line` migration. The reality is the migration requires migrating the compose-driven instantiate flow first — the walkthrough's own §S3 verdict ("EXITS Priority 3") was correct, and the sqlink smoke test was infeasible as scoped. Feature-creature was a genuine substitute: same abstraction, different consumer, real end-to-end verification.

**Priority 3 delivers, honestly:** a small refinement to `Instance` that lets consumers on the `Runtime::instantiate` + `call_export` path retire hand-rolled `match-on-Value` dispatch. Feature-creature validates the abstraction. Sqlink's adoption is Phase-5-gated.

**What Priority 3 delivers:** a small refinement to `Instance` that lets sqlink retire its `wasmtime::component::TypedFunc` field. Not the sweeping "Instance is the most important missing abstraction" §7 predicted — because most of §7 is already there.

**What Priority 3 does NOT deliver:** wasmos-native component composition; sqlink compose_provider retirement; unification of sync/async wire choice; Phase 5 WIT design.

**What §7's overstatement means for future readers:** by the time three priorities' walkthroughs have concluded, the design doc's opening claim ("too much of the Wasmtime embedding model remains visible") has been walked back for each priority the evidence tested. The redesign proposal was written from a pre-migration snapshot; the actual leaks concentrate in 2–3 heavy consumers that predate the ADR-0029 arcs, and each priority's "sweeping" refactor turns out to be a small refinement on top of what already works. That is not a failure of the design doc — it is the design doc's own §30 method operating correctly: begin with the workload, translate mechanism back to intent, and refuse to build abstractions the evidence doesn't demand.
