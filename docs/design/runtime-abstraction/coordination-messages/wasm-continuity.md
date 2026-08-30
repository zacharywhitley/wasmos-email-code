# To the wasm-continuity team

The ADR-0029 wasmos runtime-abstraction arc landed
(2026-08-30). Full recon of wasm-continuity's migration is at
`phase-6-10-wasm-continuity-recon.md`.

## Recommended disposition: D3 — defer preemption

wasm-continuity is the only peer-repo whose inventory shows
advanced-runtime feature usage wasmos doesn't model:
cooperative preemption via yield-injection
(`SubstrateYieldHandler`, `PreemptibleRunner`,
`UpdateDeadline::YieldCustom`).

The recon recommends **D3 (defer)** — keep
`wasm-continuity-preemption-wasmtime` as wasmtime-native by
design (same shape as girder-runtime's Phase 4.6.a G2
disposition). Migrate only the ~69 non-preemption
wasmtime hits (1-2 sessions on your side).

**Zero wasmos-side work required for D3.**

## Why D3 not D1

The recon designed a wasmos-side preemption primitive
(`PreemptionHandler` trait + `install_preemption_handler` +
`call_export_preemptible`) but flagged a real hazard:
**"single-consumer preemption primitive is fragile;
wit-bindgen ABI design under a single consumer has burned
every ecosystem that tried it."** Building the primitive
prescriptively — with only wasm-continuity to validate the
shape against — risks a breaking-change situation
if a future second consumer wants a different flavour.

D1 stays on the table: if you'd rather have the wasmos-side
primitive (so your `-preemption-wasmos` crate can exist
alongside `-preemption-wasmtime`), the recon designs it in
detail (`## Proposed wasmos-side preemption primitive`
section). Estimate: 4-5 wasmos-side sessions + 3-4 on your
side.

## Decision — D1 chosen (2026-08-30)

Your team picked D1 (bridge) over the recon's D3
recommendation. Rationale: keeping
`-preemption-wasmtime` wasmtime-native leaves a wasmtime
API exposed, which is exactly what ADR-0029 exists to
eliminate. Abstraction completeness weighted higher than
the recon's "single-consumer ABI design is fragile"
caution — we're carrying that risk explicitly.

**Sessions 1 + 2 of the wasmos-side build have LANDED.**
The primitive's API surface + both wasmtime adapter impls
are live in `wasmos-runtime-api` +
`wasmos-runtime-wasmtime-{v48,edge}`:

* `preemption` module — `YieldDecision`,
  `PreemptionHandler`, `PreemptionOutcome`,
  `PreemptionSlot`.
* `Instance::install_preemption_handler` +
  `call_export_preemptible` methods.
* `ExecutionContext::with_preemption_slot(module, name)`
  builder.
* New capability `wasmos:cooperative-preemption` — now
  DECLARED on both wasmtime v48 + edge adapters.
* Yield-import binding via `linker.instance().func_wrap`
  at instantiate time; typed-trap catch via
  `err.downcast_ref::<PreemptionRequestedTrap>()`; handler
  swap post-instantiate via a per-instance `Mutex` cell.
* 7 integration tests per wasmtime adapter (v48 + edge)
  validate `Continue`/`Preempted`/`Trapped` outcomes +
  three capability-negotiation negative paths + a
  counting handler proving the trampoline fires per
  yield.

**You can start Session 4 now** — the primitive is
ready to build against. Session 3 (positive-path
conformance-suite checks) is a wasmos-side polish item
that doesn't block your work.

## Coordination ask — Session 4 timing

Build `wasm-continuity-preemption-wasmos` alongside the
existing `-preemption-wasmtime` crate. Estimated 2-3
sessions on your side. The API surface you build against:

    // instantiate with preemption enabled
    let ctx = ExecutionContext::new()
        .with_preemption_slot("wasm-continuity:substrate", "yield");
    let mut inst = runtime.instantiate(&component, ctx).await?;

    // install the SubstrateYieldHandler shape
    inst.install_preemption_handler(
        "wasm-continuity:substrate",
        "yield",
        my_yield_handler,   // impl PreemptionHandler
    ).await?;

    // run under preemption
    match inst.call_export_preemptible("run", &args).await? {
        PreemptionOutcome::Completed(vals) => ...,
        PreemptionOutcome::Preempted => ...,     // drive freeze/thaw
        PreemptionOutcome::Trapped(err) => ...,  // real trap
    }

`PreemptionOutcome`'s three variants map 1:1 with your
existing `RunOutcome` shape — the migration should be a
mechanical rewrite of your PreemptibleRunner + freeze-
pipeline code against the wasmos types.

**No hard deadline.** Ping when ready — if you surface
any late API-shape adjustments before you build against
them, we can address in Sessions 2/3.

## Migration bit tracker

  * ~~D1 vs D3 decision~~ — DONE (D1 chosen).
  * ~~Wasmos-side API surface (Session 1)~~ — DONE
    2026-08-30.
  * ~~Wasmos-side wasmtime adapter impls (Session 2)~~ —
    DONE 2026-08-30. Both v48 + edge declare
    `wasmos:cooperative-preemption` + implement the
    primitive end-to-end.
  * ~~Wasmos-side conformance positive-path checks
    (Session 3)~~ — DONE 2026-08-30. Three checks +
    two component fixtures land in
    `runtime/conformance/src/checks/preemption.rs`;
    v48 + edge conformance now 59/59 (100% of the suite,
    0 skipped).
  * ~~Peer-side `-preemption-wasmos` crate (Session 4)~~ —
    DONE 2026-08-30. `wasm-continuity-preemption-wasmos`
    ships alongside `-preemption-wasmtime` with
    `preemption_slot()` +
    `install_yield_handler(instance, handler)` +
    `PreemptibleRunner` + 4 e2e tests against the wasmos
    v48 adapter. The `SubstrateHandlerAdapter` newtype
    translates `SubstrateYieldHandler` to the wasmos
    `PreemptionHandler` primitive.
  * Non-preemption ~69 wasmtime hits — migrate at your
    pace; the wasmos abstraction already covers all of
    them per the recon's per-crate mapping table.

## Historically also — wasmtime 47 → 48

At recon time (2026-08-30) wasm-continuity pinned
`wasmtime = "47"` while every other peer-repo pinned `48`.
That was a co-existence blocker. **Resolved** — the
ecosystem-wide wasmtime 48.0.x upgrade has since landed on
the wasm-continuity side. No further action needed on the
version-pin axis.

## Coordination note

Same divergent-rev discipline as every other consumer — run
`cargo check --workspace` on wasm-continuity after any
migration touches the `[patch]` block target between
wasm-continuity and wasmos.

## Historically also — wasmtime 47 → 48

At recon time (2026-08-30) wasm-continuity pinned
`wasmtime = "47"` while every other peer-repo pinned `48`.
That was a co-existence blocker. **Resolved** — the
ecosystem-wide wasmtime 48.0.x upgrade has since landed on
the wasm-continuity side. No further action needed on the
version-pin axis.

## Coordination note

Same divergent-rev discipline as every other consumer — run
`cargo check --workspace` on wasm-continuity after any
migration touches the `[patch]` block target between
wasm-continuity and wasmos.
