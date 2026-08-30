# To the tvm-wasm team

The ADR-0029 wasmos runtime-abstraction arc landed
(2026-08-30). Full recon of tvm-wasm's migration is at
`phase-6-9-tvm-wasm-recon.md`.

## Recommended disposition: D2 — in-place rewrite

Your `tvm-wasmtime` crate deliberately exposes a
wasmtime-shaped public API (`TvmBuilder::build` returns
`(Engine, Store, Linker)`) — this isn't accidental coupling,
it's a design decision so consumers can drop into wasmtime
internals when they need to.

The recon recommends **D2 (in-place rewrite)** — rewrite
`tvm-wasmtime` to consume `wasmos-runtime-api` internally
while keeping the public API's wasmtime shape stable. **6-8
sessions on tvm-wasm side + 2-3 on girder-side pickup.
Zero wasmos-side work required.**

## The perf concern

The recon flagged a potential perf concern around
`raw_linker.rs`'s 104 `func_wrap` closures — the
wasmtime-native monomorphised path could become vtable
dispatch through `wasmos_runtime_api::CoreImportFn`. **Before
merging D2**, run:

    just perf-report                                              # LTS vs edge
    cargo run --release -p wasmos-runtime-perf --features wamr    # cross-runtime

The harness catches >10% macroscopic regressions. If it
flags a divergence, look at the `invocation` or
`shared_memory` per-module timings first.

The Phase 6.11 WAMR execution answered "does anyone else's
runtime give us monomorphisation for free?" — no, WAMR does
the same trait-object dance for host imports. So the vtable
cost isn't unique to wasmos-runtime-api; the question is
whether it's noticeable at your workload.

## Coordination note — girder is downstream

The 2-3 girder-side sessions happen AFTER your migration
lands. Girder switches from consuming `tvm-wasmtime`'s
wasmtime-shaped API to consuming your migrated version
through wasmos-runtime-api. Coordinate the timing with
girder so they can pick up the switch soon after your
merge.

Divergent-rev discipline: same as every other consumer —
run `cargo check --workspace` on tvm-wasm after any
migration touches the `[patch]` block target between
tvm-wasm and wasmos. Long-term fix (crates.io publish) is
in the operator's queue.

## Timing

Runs entirely on your schedule. Wasmos side is stable.
