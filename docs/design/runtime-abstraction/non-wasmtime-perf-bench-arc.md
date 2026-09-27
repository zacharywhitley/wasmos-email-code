# Non-wasmtime perf bench arc — roadmap §D2 (opens after §A1a)

**Scope:** `roadmap-post-second-adapter.md` §D2. Extend the
existing `runtime/perf/` cross-runtime perf harness to compare
wamr-cm vs wasmtime-lts on realistic workloads. Feeds
consumer-adapter-choice guidance (interpreter-vs-JIT costs on
real code paths).

**Prerequisite:** §A1a (WASI in wamr-cm) or a specific WASI-free
workload sufficient to exercise both engines end-to-end.
Without WASI, wamr-cm cannot instantiate most real consumer
components and any perf comparison degenerates to
capability-refusal timing.

## Existing perf harness

`runtime/perf/` (`wasmos-runtime-perf` crate) already runs the
conformance suite through both wasmtime adapters + optionally
runtime/wamr (core-Wasm-only). Shape:
- `src/main.rs` compiles all enabled runtimes, then times the
  conformance-suite pass through each N times, prints
  mean/min/max + cross-runtime deltas.
- `wamr` feature toggles the core-Wasm wamr adapter.
- No `wamr-cm` variant today — this arc adds it.

## Slices

- **Slice 0 (this doc)** — plan + inventory of existing
  harness + scope.
- **Slice 1 — wamr-cm perf variant.** Add `wamr-cm` feature to
  `runtime/perf/Cargo.toml` gating a `wasmos-runtime-wamr-cm`
  optional dep. Extend `main.rs`'s per-runtime timing loop with
  a wamr-cm branch. Because wamr-cm is CM-only (no core-Wasm),
  the timing entry differs from the `wamr` (core-only) branch —
  filter the conformance suite to CM-capable checks when the
  wamr-cm variant is active.
- **Slice 2 — realistic workload set.** The current perf-report
  runs the CONFORMANCE suite, which is designed for correctness
  not perf realism. Add a `perf-workloads` module with
  candidates:
  - a compute-heavy component (SHA-256 hashing a fixed byte
    stream) — measures interpreter vs JIT dispatch cost with
    minimal marshaling
  - a marshaling-heavy component (round-trip a 1 KB record 1000
    times) — measures canon-ABI cost
  - a startup-cost component (10 successive
    compile+instantiate+call+drop cycles) — measures per-instance
    overhead
- **Slice 3 — reporting.** Extend the delta output to include
  per-workload columns (not just per-suite means), and a summary
  line naming the winning adapter per workload. Feed the output
  back into `state-of-the-abstraction.md` as a perf-comparison
  section.
- **Slice 2b — CM-shaped mirror.** **LANDED 2026-09-26.** The
  original Slice 2 shipped three core-Wasm workloads
  (compute/marshal/startup); wamr-cm (CM-only) showed `n/a`
  across all three because it doesn't do core-Wasm. Slice 2b
  adds `compute_component_wat` / `marshal_component_wat` /
  `startup_component_wat` — the same profiles wrapped in a
  `canon lift` over a core module — so wamr-cm exercises the
  same shape via `compile_component` + `instantiate` +
  `call_export`. Report now has 6 workload rows; wamr-cm shows
  real numbers on the `-cm` variants. First measurement:
  **wamr-cm wins on `startup-cm`** (~0.33ms vs wasmtime ~0.83ms)
  because wasmtime's LinkerBuilder amortises across many
  instances but pays a hefty fixed cost per-instance; wamrx's
  simpler instance construction wins when the workload is many
  short-lived instances.

## Estimated size

Slice 1: ~half day. Slice 2: ~1-2 days per workload. Slice 3:
~half day. Slice 2b (CM mirror): half a day.
Total: ~1 week.

## Not in scope

- **Cross-machine perf comparison.** The harness runs on the
  operator's local machine; comparing timings across dev
  machines is not covered. CI-hosted perf tracking would be its
  own arc (needs a stable CI runner class).
- **JIT-warmup separation.** wasmtime's compile step is
  amortized differently than an interpreter's; distinguishing
  compile-time from execute-time cost is possible but adds
  measurement complexity. Kept as a follow-on.
- **Preview2 workloads.** Preview2 pipeline needs A1a-Slice-2's
  preview1↔preview2 shim landed first. Perf-report will use
  preview1 fixtures (or WASI-free ones) at Slice 1 landing;
  preview2 workloads move to a follow-on after A1a Slice 2.

## Cross-references

- Post-second-adapter roadmap: `roadmap-post-second-adapter.md` §D2
- Existing harness: `runtime/perf/`
- Prerequisite arc: `wasi-on-wamr-cm-arc.md` (§A1a)
