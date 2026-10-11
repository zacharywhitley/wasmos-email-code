# ORT CoreML EP — tuned-options decision

**Date:** 2026-09-19
**Status:** Deferred; ships as `CoreMLExecutionProvider::default()`.
**Author:** engine backlog #5 (see `MEMORY.md`, session 6fa1b494).

Follow-up to `crates/wasmos-host-primitives-w48/src/onnx.rs:244` where the
CoreML execution provider is registered with defaults. This doc records why
the natural next step — turning on the CoreML tuning knobs the `ort` crate
exposes — is **not** on the near-term punch list.

## Options considered

The `ort` crate wraps ONNX Runtime's `SessionOptions_AppendExecutionProvider_CoreML`
surface. The relevant tuning knobs are:

- `CoreMLModelFormat::MLProgram` — use the newer ML Program container instead
  of the older NeuralNetwork format. Required for anything beyond the FP32
  op subset the classic format supports (mixed-precision, some fused ops).
- `CoreMLSpecializationStrategy::FastPrediction` — hint the CoreML compiler
  toward lower first-inference latency at the cost of steady-state
  throughput.
- `CoreMLComputeUnits::CPUAndNeuralEngine` — restrict to CPU + ANE, keeping
  the discrete GPU out of the partitioning search. On Apple Silicon this
  usually reduces partitioning overhead when the op mix is small.

`CoreMLComputeUnits::CPUAndGPUAndNeuralEngine` (the widest choice) is the
`default()`'s pick today.

## Why they aren't wired

The MobileNetV2 native bench — the smallest workload wasi-nn-native-host
runs — has a small op mix: a handful of convs, pointwise ops, and an
argmax at the tail. CoreML's ANE partitioner has fixed per-invocation
overhead (dispatch, tensor marshalling across the ANE boundary,
result readback). For small graphs this overhead exceeds the compute
savings, so an all-knobs-on config **regresses** wall-clock time vs the
default even though the tuning is nominally "more aggressive".

The `default()` config lets ONNX Runtime's own partitioner steer nodes
between CoreML and its CPU fallback based on the runtime's cost model,
which for small graphs is well-calibrated. Turning the knobs on removes
its degrees of freedom and forces work through the higher-overhead path.

## What would change the call

1. **Larger workloads land on wasi-nn-native-host.** The current lane
   mix (MobileNetV2, e5-small-v2, WaveNet ONNX) all sit in the "small
   graph" regime where the default wins. If a Stable-Diffusion-sized or
   Whisper-large model gets a native lane, the ANE overhead amortizes
   and MLProgram + CPUAndNeuralEngine likely flip to a win.

2. **First-inference latency becomes a KPI.** FastPrediction trades
   steady-state throughput for cold-start; today the bench harness
   already discards cold iterations (per `perf-mitigation-plan.md`
   §11.1), so the option's win case is invisible to us. If a lane
   starts caring about single-shot latency (interactive UI serving
   requests one at a time), the knob is worth re-evaluating.

3. **Direct measurement of steady-state ANE dispatch cost.** The
   `ort` crate does not surface CoreML's own runtime counters, so the
   overhead story above is inferred from wall-clock A/Bs, not directly
   attributed. Instrumenting via CoreML's own MLModelProfiler would
   let a future decision be based on actual dispatch numbers rather
   than end-to-end wall time.

## Not doing

- No `ORT_COREML_OPTIONS` env-var handshake (parallel to `LITERT_DELEGATE`
  and `ORT_EP`). Adding one now would freeze a surface the workload
  hasn't earned; better to add it when a lane needs a specific config.
- No decision-time A/B harness — the existing bench scripts can flip
  the knob under a feature-gate build when the decision comes up again.

## Related

- `docs/ort-104s-bench-investigation.md` — the general wasi-nn ORT bench
  attribution work; the CoreML EP is one of the levers considered there.
- `crates/wasmos-host-primitives-w48/src/onnx.rs:244` — the code site.
- `docs/perf-mitigation-plan.md` §11 — cold vs steady bench methodology
  that shapes which CoreML knob buys anything measurable.
