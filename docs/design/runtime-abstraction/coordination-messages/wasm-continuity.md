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

## One coordination ask — D1 vs D3

If D3 (defer): we don't build the wasmos-side primitive.
`wasm-continuity-preemption-wasmtime` stays wasmtime-native
peer to wasmos's runtime distribution. You migrate the
non-preemption ~69 wasmtime hits in ~1-2 sessions.

If D1 (bridge): we schedule the 4-5 wasmos-side sessions.
You get a `-preemption-wasmos` crate alongside the existing
wasmtime one; consumers pick per-workload.

**Please let us know which.**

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
