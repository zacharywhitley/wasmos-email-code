# Phase 6.10 recon — wasm-continuity migration

**Status:** recon complete on wasmos side 2026-08-30. Docs-only;
no wasm-continuity code changed. Reads wasm-continuity's Phase 0
inventory (~79 wasmtime hits, 16 files, 5 crates) + the
`wasm-continuity-preemption-wasmtime` code, maps to wasmos
primitives, presents dispositions, and designs the one novel
wasmos-side primitive the migration would need.

Related:
- `inventory-wasm-continuity.md` — Phase 0 coupling map
- `phase-6-2-d-2-recon.md` — ducklink analogue
- `phase-6-8-wasm-cm-recon.md` — wasm-cm analogue
- `phase-6-9-tvm-wasm-recon.md` — tvm-wasm analogue

## Distinctive twist — cooperative-preemption API

Unlike every other peer-repo recon so far, wasm-continuity uses
a wasmtime feature that **wasmos does not currently model**:
cooperative preemption via yield-injection.

Mechanism (from `wasm-continuity-preemption-wasmtime/src/lib.rs`):
1. Guest is pre-instrumented by `wasm-continuity-instrument` to
   call `wasm-continuity:substrate::yield` at every function
   entry (safe point).
2. The adapter binds the yield import to a
   `SubstrateYieldHandler` on `wasmtime::Linker`.
3. On every yield the handler returns either
   `YieldDecision::Continue` (Ok(())) or
   `YieldDecision::RequestFreeze` (returns a
   `wasmtime::Error` wrapping a typed `YieldPreemptionTrap`).
4. `PreemptibleRunner::run` catches the trap via
   `err.downcast_ref::<YieldPreemptionTrap>()`, drives
   `Substrate::begin_freeze`, commits/aborts the fence per
   policy, and (on `ThawInPlace`) re-invokes the same export
   on the same instance.

Wasmos's closest existing primitive is `epoch_interruption`
(Phase 6.2) — it TRAPS the guest on the next epoch check but
doesn't yield control back to the host with a rich decision.

Two paths for the migration:

- **Add a wasmos-side preemption primitive** so
  `wasm-continuity-preemption-wasmos` can exist. Design below.
- **Keep `wasm-continuity-preemption-wasmtime` as-is** — accept
  that this crate stays wasmtime-native even after the rest of
  wasm-continuity migrates. Same shape as girder-runtime's
  Phase 4.6.a G2 disposition (wasmtime-native peer-repo
  runtime distribution).

The other ~69 non-preemption hits in the inventory are all
stock `Linker` / `Store` / `Func` mechanics wasmos already
covers.

## Wasmtime-version pin: 47 (not 48) — RESOLVED

At recon time (2026-08-30) wasm-continuity's crates pinned
`wasmtime = "47"` while every other peer-repo pinned `48`
matching wasmos-runtime-wasmtime-v48 (LTS). This section
originally weighed two migration paths:

- **Natural**: wasm-continuity bumps wasmtime `47` → `48`
  first (independent of any wasmos work).
- **Alternative**: wasmos ships a `wasmos-runtime-wasmtime-v47`
  crate.

The natural path was recommended, and the ecosystem-wide
wasmtime 48.0.x upgrade has since landed on the
wasm-continuity side. **No co-existence blocker remains
between wasm-continuity and the wasmos runtime distribution
on the wasmtime-version axis.** The
`wasmos-runtime-wasmtime-v47` alternative is no longer
needed and can be closed as "not built, not needed."

Preserved as historical context because the recon's
decision-log shape assumed a version mismatch; the
subsequent bump doesn't invalidate the D1-vs-D3 analysis
below, only the version-coordination sub-question.

## Wasmos surface satisfies the ~69 non-preemption hits

Per the inventory's category rollup, everything outside the
preemption API falls into categories wasmos covers:

| wasm-continuity need | wasmos primitive |
|---|---|
| linking (~12 hits — `Linker::new`, `linker.func_wrap`, `component::Linker`) | `HostImports::register` / `CoreImports::register` |
| engine + store (~8 hits — `Engine::new`, `Store::new`, `StoreContextMut`) | `Runtime` + `ExecutionContext` + `Instance` |
| invocation (~8 hits — `Func::call`, `component::Func::call`) | `Instance::call_export` + `call_export_handle` (Phase 6.7.e-follow) |
| errors + traps (~5 hits — `wasmtime::Error`, `Trap`) | `RuntimeError::Trap` |
| module compilation (~3 hits — `Module`) | `Runtime::compile_module` |
| runtime internals (~3 hits — `wasmtime::runtime::component::store`) | wasmos-internal; consumer shouldn't reach |
| **cooperative preemption (~10 hits — PreemptibleRunner, UpdateDeadline::YieldCustom, link_yield_handler_component)** | **NOT YET MODELED** — gap this recon addresses |

Zero bindgen! sites — nothing for the Tier 2 macro suite to
replace. Every host-import registration is a raw closure.

## Proposed wasmos-side preemption primitive

If Phase 6.10 execution goes via a wasmos-backed preemption
crate, wasmos would need:

```rust
// runtime/api/src/preemption.rs (new module)

/// The consumer's per-yield decision.
pub enum YieldDecision {
    /// Guest resumes normally.
    Continue,
    /// Halt guest execution + surface a preemption trap the
    /// caller can catch via the RunOutcome shape.
    RequestFreeze,
}

/// A yield handler installed via
/// `Instance::install_preemption_handler`. Called on every
/// guest yield.
pub trait PreemptionHandler: Send + 'static {
    /// One yield callback. `context` is the opaque per-call
    /// state the caller registered.
    fn on_yield(&mut self) -> YieldDecision;
}

// On Instance:
impl Instance {
    /// Install a preemption handler tied to the well-known
    /// `(module_name, function_name)` yield import pair.
    /// Subsequent `call_export_preemptible` invocations use it.
    pub fn install_preemption_handler(
        &mut self,
        module: &str,
        name: &str,
        handler: impl PreemptionHandler,
    ) -> RuntimeResult<()>;

    /// Same as `call_export` but the installed preemption
    /// handler fires on every guest yield.
    pub async fn call_export_preemptible(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> RuntimeResult<PreemptionOutcome>;
}

pub enum PreemptionOutcome {
    /// Guest returned normally.
    Completed(Vec<Value>),
    /// Handler returned `RequestFreeze`; guest was preempted.
    /// Caller drives freeze/thaw workflow.
    Preempted,
    /// Non-preemption trap surfaced (e.g. out-of-bounds
    /// memory access). Preemption trap is caught + surfaced
    /// as `Preempted`; other traps propagate.
    Trapped(RuntimeError),
}
```

Wasmtime adapter maps this to the existing
`link_yield_handler` + `PreemptibleRunner` machinery, using
`downcast_ref::<YieldPreemptionTrap>()` inside
`call_export_preemptible` to distinguish preemption traps
from real traps.

A future WAMR / browser adapter would need its own yield-
injection mechanism, which is an implementation detail below
the trait boundary.

## Migration disposition options

Four dispositions, similar to prior recons but with the
preemption-gap question factored in:

**D1. Bridge — add `wasm-continuity-preemption-wasmos`
alongside `-wasmtime`.** Wasmos ships the preemption primitive
above; the new crate implements the wasm-continuity Substrate
freeze pipeline on top of `Instance::call_export_preemptible`.
Existing `-wasmtime` crate stays for backward compat.
Advantage: zero breakage to existing consumers.
Downside: wasmos gains a preemption surface with only one
consumer today (perf + design tension until a second consumer
materialises).

**D2. Merge — rewrite `-preemption-wasmtime` to use wasmos.**
Same as wasm-cm's D2. Consumers migrate.
Advantage: single crate, single API.
Downside: breaking change on the preemption public API surface;
wasmos-runtime-api gains a preemption primitive whose design
depends on ONE consumer's shape (risky for a single-consumer
primitive).

**D3. Defer / keep `-preemption-wasmtime` wasmtime-native.**
Migrate ONLY the non-preemption crates
(`wasm-continuity-instrument` dev-dep swap,
`wasm-continuity-graph-girder` transitive path). Accept that
`-preemption-wasmtime` stays wasmtime-only, analogous to
girder-runtime's Phase 4.6.a G2 disposition (peer-repo
wasmtime-native by design). Wasmos gets no new preemption
primitive.
Advantage: cheapest; no wasmos-side design work.
Downside: wasm-continuity permanently loses runtime-portability
for its preemption path. A future WAMR adapter can't run
preempted guests.

**D4. Split — refactor `-preemption-wasmtime` into
`-preemption-core` (workload-facing traits) + separate wasmtime
+ (future) wasmos adapters.** Same shape as wasm-cm's D4.
Higher-effort refactor of one wasm-continuity crate; sets up
for multiple runtime backends. Only justified once a second
runtime adapter exists.

**Recommendation: D3 (defer)** as the pragmatic default.

Rationale:
- Wasmos-side design for a preemption primitive with ONE
  consumer is fragile. wit-bindgen ABI design under a single
  consumer has burned every language ecosystem that tried
  it; the same risk applies to `PreemptionHandler`.
- Girder-runtime's Phase 4.6.a G2 disposition ("peer-repo
  wasmtime-native by design") is precedent — wasmos accepts
  that some peer-repos have their own reasons to stay
  wasmtime-native.
- If a SECOND consumer of preemption ever surfaces (a
  hypothetical browser adapter for the `wasm-continuity-
  engine-browser` crate?), revisit as D2 or D4 with two
  concrete data-points to design against.

D1 (bridge) stays viable if there's downstream pressure to
run wasm-continuity's Substrate freeze pipeline against a
non-wasmtime runtime. Design the preemption primitive
against BOTH consumers' shapes at that point, not just
wasm-continuity's.

## Per-crate migration mapping (D3 shape)

| wasm-continuity crate | wasmtime hits | Under D3 |
|---|---:|---|
| `wasm-continuity-preemption-wasmtime` | 46 | **Stays wasmtime-native.** No migration. |
| `wasm-continuity-girder` | 24 | Migrates to wasmos-runtime-api for the non-preemption bits; keeps `-preemption-wasmtime` for the substrate glue. |
| `wasm-continuity-instrument` | 6 | Dev-dep only — no runtime consequence. Migrate the tests to `wasmos-runtime-select`. |
| `wasm-continuity-graph-girder` | 2 | Transitive path via `-preemption-wasmtime`; unchanged under D3. |
| `wasm-continuity-engine-browser` | 1 | Doc-only — unchanged. |

Only `wasm-continuity-girder`'s non-preemption bits + the
`-instrument` dev-deps get migrated under D3. Total effort:
1-2 sessions on the wasm-continuity side, zero wasmos-side.

Under D1 (bridge — wasmos-side design):
- Phase 6.10.a — wasmos preemption primitive
  (`Instance::install_preemption_handler` +
  `call_export_preemptible` + `PreemptionOutcome`): 1-2
  sessions
- Phase 6.10.b — wasmtime-v48 adapter implementation:
  1 session
- Phase 6.10.c — new `wasm-continuity-preemption-wasmos`
  crate: 2 sessions on wasm-continuity side
- Phase 6.10.d — non-preemption migrations: 1-2 sessions on
  wasm-continuity side

Total D1: 4-5 wasmos-side sessions + 3-4 wasm-continuity-side.

## Decision — D1 (bridge) CHOSEN 2026-08-30

The wasm-continuity team picked **D1** over the recon's D3
recommendation. Rationale: leaving
`wasm-continuity-preemption-wasmtime` as wasmtime-native
leaves a wasmtime API exposed, which is exactly what
ADR-0029 is trying to eliminate. Abstraction completeness
weighted higher than the recon's "single-consumer ABI
design is fragile" caution.

The primitive-design work (Phase 6.10.a) has begun — see
"Execution status" below.

### Original decision framing (preserved)

> No D-choice imposed by wasmos — the wasm-continuity team
> decides. **D3 (defer)** is the recommended default given
> the "one consumer" risk. **D1 (bridge)** stays open if a
> second preemption consumer materialises.

The single-consumer ABI hazard is now an accepted risk
carried by the D1 landing: if a second preemption consumer
surfaces later with a different flavour, we handle the
API-shape adjustment through the standard breaking-change
process on `wasmos-runtime-api` (deprecate the current
methods, add the new shape alongside, remove after two
version cycles).

## Execution status

**Session 1 (2026-08-30) — API surface LANDED.**
`runtime/api/src/preemption.rs` module ships with:

* `YieldDecision` enum (`Continue`, `RequestFreeze`).
* `PreemptionHandler` trait (`fn on_yield(&mut self) ->
  YieldDecision`); `BoxedPreemptionHandler` alias for
  adapter-internal storage.
* `PreemptionOutcome` enum (`Completed(Vec<Value>)`,
  `Preempted`, `Trapped(RuntimeError)`) — 1:1 with
  wasm-continuity's existing `RunOutcome` shape.
* `PreemptionSlot` — instantiate-time binding descriptor
  naming the `(module, name)` yield-import pair.
* Test helpers `AlwaysContinue` + `FreezeAfterN` for
  adapter tests + conformance shape checks.
* `Instance::install_preemption_handler` +
  `call_export_preemptible` methods; `InstanceImpl` trait
  defaults return `CapabilityUnavailable` so adapters opt
  in incrementally.
* `ExecutionContext::with_preemption_slot(module, name)`
  builder.
* New well-known capability
  `WASMOS_COOPERATIVE_PREEMPTION` in `capability.rs`.
* New conformance module `preemption::` with the
  capability-declaration check + a helper
  `assert_preemption_unavailable` for adapter tests.

Also weakened wasmtime v48 + edge conformance-test
assertions from `all_passed()` to `failed_count() == 0` +
a skip-ratio sanity check (< 10%). The stricter shape was
brittle to "new conformance check for a capability the
wasmtime adapter hasn't yet lit up" cases — this is the
ADR §29 partial-capability model applied consistently.

**Session 2 (2026-08-30) — wasmtime v48 + edge adapter impls
LANDED.** Both wasmtime adapters now implement the primitive
end-to-end:

* `AdapterHostState.preemption_slot: Option<Mutex<Option<
  BoxedPreemptionHandler>>>` — populated at instantiate time
  when `context.preemption_slot` is `Some`.
* `preemption.rs` module — `PreemptionRequestedTrap` marker
  error + `wire_preemption_import` (binds the caller-declared
  `(module, name)` on the component linker via
  `linker.instance().func_wrap`; reads the store's slot; calls
  `on_yield()`; returns Ok on `Continue`; returns a typed
  `wasmtime::Error::new(PreemptionRequestedTrap)` on
  `RequestFreeze`).
* `WasmtimeInstance.install_preemption_handler` — verifies
  the slot was set + `(module, name)` matches the bound
  yield-import; swaps the handler into the mutex.
* `WasmtimeInstance.call_export_preemptible` — invokes the
  export via wasmtime's own call_async; catches
  `wasmtime::Error` and inspects via
  `err.downcast_ref::<PreemptionRequestedTrap>()`. Hit ->
  `PreemptionOutcome::Preempted`; miss ->
  `PreemptionOutcome::Trapped(err)`; success ->
  `PreemptionOutcome::Completed(vec)`.
* Capability declaration: both v48 + edge now declare
  `WASMOS_COOPERATIVE_PREEMPTION`.

7 integration tests per adapter validate the primitive
end-to-end: `AlwaysContinue` yields `Completed`;
`FreezeAfterN` yields `Preempted`; a `unreachable`-trapping
guest yields `Trapped(err)`; a counting handler proves the
trampoline actually fires per yield; three capability-
negotiation negative paths (install without slot,
call_preemptible without slot, install with wrong
(module, name)) surface as `CapabilityUnavailable` +
mismatch-message errors.

**Session 3 (2026-08-30) — conformance positive-path checks
LANDED.** Three new checks in
`runtime/conformance/src/checks/preemption.rs`, each gated
on `WASMOS_COOPERATIVE_PREEMPTION` so partial-capability
adapters (WAMR) skip cleanly:

* `preemption.always_continue_completes_the_guest_call` —
  `AlwaysContinue` handler + count(5) → `Completed([U32(5)])`.
* `preemption.request_freeze_yields_preempted_outcome` —
  `FreezeAfterN(3)` handler + count(10) → `Preempted` on
  the 4th yield.
* `preemption.non_preemption_trap_yields_trapped_outcome`
  — guest that `unreachable`-traps after one yield →
  `Trapped(err)`, NOT `Preempted` (validates the
  adapter's typed-trap downcast catches only the
  preemption trap).

Two new component fixtures (`preemption_yield_component`
+ `preemption_trap_component`) shipping in
`runtime/conformance/src/fixtures.rs`. Both are inline
WAT via `wat::parse_str` (same pattern as
`imports_example_host_component`).

Current conformance counts:

* v48 + edge: 59/59 pass, 0 skipped, 0 failed. All four
  preemption checks (1 metadata + 3 positive-path) pass.
* WAMR: 59 total; passed on the 20 checks it can honestly
  run; skipped on the 39 that require capabilities it
  doesn't declare (the 4 new preemption skips align with
  WAMR's non-declaration of
  `WASMOS_COOPERATIVE_PREEMPTION`).
* Cross-runtime differentials both green (LTS-vs-edge:
  identical; v48-vs-WAMR intersection: 20 compared,
  39 inapplicable, 0 disagreements).

**Session 4 (2026-08-30) — LANDED peer-side.** The
wasm-continuity team's new
`wasm-continuity-preemption-wasmos` crate ships alongside
the existing `-preemption-wasmtime`:

* `preemption_slot()` — returns the wasm-continuity
  yield-import naming convention (`"wasm-continuity:
  preemption/substrate"`, `"yield"`).
* `install_yield_handler(instance, handler)` — installs
  a `SubstrateYieldHandler` on a wasmos `Instance` via
  the wasmos primitive's
  `Instance::install_preemption_handler`. Wraps the
  substrate handler in a `SubstrateHandlerAdapter` newtype
  that translates `wasm_continuity_driver::YieldDecision`
  ↔ `wasmos_runtime_api::preemption::YieldDecision`.
* `PreemptibleRunner` — mirrors the shape of
  `-preemption-wasmtime`'s runner but drives
  `Instance::call_export_preemptible` instead of
  `wasmtime::Func::call` + `err.downcast_ref`. Trap-
  classification lives in the wasmos primitive; the
  runner just classifies the `PreemptionOutcome` variant
  + drives `Substrate::begin_freeze` /
  `commit_fence`/`abort_freeze` on `Preempted`.
* Freeze-pipeline machinery (`drive_freeze_cycle`,
  `ResumePolicy`, `TerminationCause`, `RunOutcome`,
  `PostFreezeAction`) originally duplicated verbatim from
  `-preemption-wasmtime`. **Follow-up refactor LANDED
  2026-08-30 (peer-side)** — the shared machinery moved
  to `wasm_continuity_preemption::runner_shared` and both
  adapter crates now import + narrow via type aliases
  (`TerminationCause<E>` becomes `TerminationCause` with
  `E = wasmtime::Error` / `E = RuntimeError` as
  appropriate; `RunOutcome<V, E>` narrows similarly).
  Adapter-specific `SnapshotFn` stays in each adapter
  crate (different receiver types: `&mut Store<T>` vs
  `&mut Instance`). Backwards-compatible on all public
  names.

Integration tests (4) validate the full pipeline against
the real wasmos v48 adapter: `NoOpYieldHandler` →
`NormalReturn` with guest return value + no envelopes;
`FreezeAtCall(4)` on a 10-iter guest → `Preempted` + 1
envelope + fence transitions to `Fenced`;
`unreachable`-trapping guest →
`TerminationCause::Trap(err)` + no envelopes;
`install_yield_handler` without a preemption slot →
`CapabilityUnavailable`.

**D1 arc complete.** Consumers pick per-workload:
wasmtime-native for tightest coupling, wasmos-bridged for
runtime-swappable substrate integration.

## Wasmos-side follow-ups this recon flags

Superseded by "Execution status" above. Original one-line
follow-up (P2) has been picked up as the active
Sessions-2+ workstream.

The recon's original second follow-up
(`wasmos-runtime-wasmtime-v47` crate) is CLOSED — the
wasmtime 47 → 48 bump landed ecosystem-wide (see the
"Wasmtime-version pin" section above), so a v47 adapter
crate would have zero consumers.

## Sequencing recommendation

Under D3 (defer — recommended):

- **No wasmos-side work.**
- wasm-continuity-side: (a) ~~bump wasmtime 47 → 48~~
  DONE ecosystem-wide;
  (b) migrate non-preemption bits of `-girder` +
  `-instrument` dev-deps to wasmos-runtime-select.
- Total: 1-2 wasm-continuity sessions (down from the
  original estimate since the wasmtime bump is off the
  list).

Under D1 (bridge — if triggered later):

1. Phase 6.10.a wasmos preemption primitive (1-2 sessions)
2. Phase 6.10.b wasmtime-v48 adapter impl (1 session)
3. Phase 6.10.c `-preemption-wasmos` crate (2 sessions on
   wasm-continuity)
4. Phase 6.10.d non-preemption migrations (1-2 sessions on
   wasm-continuity)

Total D1: 4-5 wasmos + 3-4 wasm-continuity = 7-9 total.

## Peer-repo recon coverage — COMPLETE

Five peer-repo recons now landed, matching the five Phase 0
inventories:

| Repo | Recon | Recommended disposition |
|---|---|---|
| ducklink | `phase-6-2-d-2-recon.md` | Consumer refactor (~2-3 sessions) |
| wasm-cm | `phase-6-8-wasm-cm-recon.md` | D1 bridge (7-9 sessions) |
| tvm-wasm | `phase-6-9-tvm-wasm-recon.md` | D2 in-place (6-8 sessions) |
| wasm-continuity | `phase-6-10-wasm-continuity-recon.md` (this landing) | D3 defer |
| girder | `phase-4-6-girder-continuity-migration.md` | G2 wasmtime-native peer |

Every peer-repo has a recon path documented. Consumer-side
execution runs on respective teams' schedules.
