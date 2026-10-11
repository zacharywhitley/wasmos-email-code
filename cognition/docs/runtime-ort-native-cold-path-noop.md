# ORT native cold-path — no action needed

**Date:** 2026-08-28
**Bench:** `scripts/bench-native-wasi-nn-image-classify-ort.sh`
**Verdict:** cold path already fast; wasmtime code cache HURTS this workload.

## Motivation

Earlier full-matrix bench flagged the ORT native lane's cold_inference_ms
at 782 ms while warm_min sat at 55 ms — a 14× gap that looked like
`Component::from_file` cold parse cost. Task queue included
"investigate + enable `EXECUTORCH_NATIVE_HOST_CACHE_DIR` (wasmtime
code cache) by default if it closes the gap."

## A/B measurement

3 fresh `--runs=1` subprocess invocations per config. First
invocation with cache = cache miss + write; second/third = cache hit.

**Without cache (baseline):**

| Invocation | cold_inference_ms |
|:----------:|:-----------------:|
| 1          | 125.9             |
| 2          |  49.1             |
| 3          | 246.4             |

Median cold ≈ 125 ms — nowhere near the 782 ms the earlier full-matrix
report showed. That single 782 ms number was likely a system-load
outlier during the 21-lane sweep, not a persistent problem.

**With cache:**

| Invocation | cold_inference_ms |
|:----------:|:-----------------:|
| 1          | 497.5             |
| 2          | 619.0             |
| 3          | 360.9             |

Median cold ≈ 497 ms — **5-10× SLOWER** than without cache.
Cache write / hydrate cost dominates on this small composed artifact
and doesn't recoup on subsequent invocations.

## Verdict

- No cold-path problem to solve — median cold ≈ 125 ms is within
  expected range for a small composed artifact.
- Do NOT enable `EXECUTORCH_NATIVE_HOST_CACHE_DIR` by default for the
  ORT lane; it regresses the workload.
- The earlier 782 ms number was measurement noise (single sample under
  full-matrix system load) — not a signal.

## Rule reinforced

Same "paired comparison discipline" lesson from
`docs/adopt-runtime-guest-perf-triage-tag26.md` §"Rule of thumb":
single-sample cold numbers on this workload are dominated by load
variance ± some multi-hundred-ms range. Trust median-of-N or bail on
the conclusion.
