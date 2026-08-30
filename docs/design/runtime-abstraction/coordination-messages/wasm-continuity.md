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

**Session 1 of the wasmos-side build has LANDED.** The
primitive's API surface is now live in `wasmos-runtime-api`:

* `preemption` module — `YieldDecision`,
  `PreemptionHandler`, `PreemptionOutcome`,
  `PreemptionSlot`.
* `Instance::install_preemption_handler` +
  `call_export_preemptible` methods.
* `ExecutionContext::with_preemption_slot(module, name)`
  builder.
* New capability `wasmos:cooperative-preemption`.
* Conformance-check module `preemption::` gating on the
  capability.

Adapter impls are next. Sessions 2-3 (wasmtime v48 + edge
impls; positive-path conformance checks) ship on the
wasmos side; Session 4 is your side — build
`wasm-continuity-preemption-wasmos` alongside the existing
`-preemption-wasmtime` crate.

## Coordination ask — Session 4 timing

Once Sessions 2-3 land (adapter impls; you'll see the
`wasmos:cooperative-preemption` capability declared on
both wasmtime v48 + edge adapters), you can build
`-preemption-wasmos` against the primitive. Estimated 2-3
sessions on your side.

**No hard deadline.** The wasmos-side work runs on our
schedule; ping when you're ready to start Session 4 so we
can flag any late API-shape adjustments before you build
against them.

## Migration bit tracker

  * ~~D1 vs D3 decision~~ — DONE (D1 chosen).
  * ~~Wasmos-side API surface (Session 1)~~ — DONE
    2026-08-30.
  * Wasmos-side adapter impls (Sessions 2-3) — in
    progress; wasmos schedule.
  * Peer-side `-preemption-wasmos` crate (Session 4) —
    pending Sessions 2-3; your schedule.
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
