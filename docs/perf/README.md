# Cognition perf docs — orientation

Consolidates the trace collectors, probes, and diagnoses
that landed across the recent perf arc.  Use this file as
the entry point for a new perf session; it names what's
been measured, what levers exist, and what's been retired.

## Framework

**Instrument → measure → act → retire the lever if it
doesn't move `warm-min`.**  Median flaps with variance;
`warm-min` tracks the no-microtask-interleaving case and
is the load-bearing signal for whether a wire-crossing
lever is landing at all.  See `ort-fork-jspi-variance-
floor.md` for the reasoning.

## Available trace collectors

### LiteRT WebGPU delegate — CPU-side dispatch trace
`crates/litert-webgpu-delegate/src/trace.rs`.  Env-gated
by `LITERT_WGPU_TRACE=1`.  Wraps encode / submit / poll
around each `litert_wgpu_dispatch` and
`litert_wgpu_dispatch_batch`.  On flush, emits per-label
count / total / min / p50 / p95 / max in µs.

Read `litert-webgpu-delegate-trace.md` for the API and
the split interpretation guide.

### ggml-adapter — per-token decode trace
`crates/cognition-ggml-adapter/src/llama_cpp.rs::run_decode`.
Env-gated by `COGNITION_LLM_TRACE=1`.  Emits per-phase
totals (prefill / sample / piece / batch / decode) per
generate() call, plus derived `per_token_decode_us` /
`per_token_total_us`.

Read `ggml-webgpu-consumer-trace.md` for how to interpret
the phase split and pick the next perf lever.

## Baselines captured

- `litert-webgpu-baseline-2026-09-23.md` — MobileNetV2
  bench on Apple M2 Max.  argmax=795 preserved at HEAD,
  warm-median 65.7 ms / warm-min 61.5 ms.  E.j session-
  cold amortization + E.k Add-fusion disabled pending
  correctness fix.

## Probes

- `mps-probe` — feature-gated Rust module in
  `litert-webgpu-delegate/src/mps.rs`.  Confirms the wgpu
  HAL escape hatch reaches the raw MTLDevice.  Apple M2
  Max: `supports_family_apple7=true`.
- MPS eligibility count — `LITERT_MPS_TRACE=1` on the
  delegate side prints how many claimed Conv2D nodes
  would MPS-route.  MobileNetV2: 29/36 eligible.

## Diagnoses (no-code artifacts)

- `ort-fork-jspi-variance-floor.md` — why 349 wire-crossing
  savings don't move Node+JSPI median; four ordered levers
  a future session can pick.
- Retired lever list in that doc: batched dispatch
  attempts #1-9, tiled Conv WGSL, Dims_buf pool.  **Do
  not re-run these.**

## Follow-up items open (2026-09-23)

- **E.k Add-fusion correctness fix.**  Peephole disabled;
  investigation notes in `litert-webgpu-baseline-2026-09-
  23.md` §investigation-notes.  Pick this up cold with
  the ranked hypotheses listed there.
- **Trace collector flush wiring** (C-side).
  `LITERT_WGPU_TRACE=1` reaches the delegate but
  `litert_wgpu_trace_flush()` isn't called from
  `WebGpuKernelInvoke`.  One-line follow-up.
- **C1 MPS-Conv routing** (3-5 sessions).  Eligibility
  data supports the investment: 29/36 Conv2D nodes
  routable on MobileNetV2.  The C probe confirmed the
  HAL escape hatch is viable.  Blockers listed in
  `src/mps.rs` docstring.
- **A3 chat perf baseline.**  `COGNITION_LLM_TRACE=1`
  instrumentation shipped but never run against the
  chat E2E test; needs a workstation with the ggml
  toolchain wired.
- **D level 1 in ORT-fork.**  `~/git/onnxruntime-wasm`,
  not cognition.  Instrument JSPI hops per Session.Run
  under Node vs Chrome.

## Related memory notes

Load before restarting a perf thread:

- `litert_webgpu_dispatch_batch` — E.b→E.k arc summary
- `ort_fork_static_uniform_cache` — session-lifetime
  uniform cache
- `ort_fork_allocator_pool` — buffer pool across
  Session.Runs
- `ort_fork_fused_dispatch_verb` — 5× native win
- `batched_dispatch_stage_a_stage_b_attempt` — retired
- `tiled_conv_wgsl_design` — retired
- `web_adopt_xet_cache_live` — weight delivery pattern
