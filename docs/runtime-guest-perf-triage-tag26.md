# JS-side TAG_LIST_F32_VIEW encoder A/B — reland decision

**Date:** 2026-08-28
**Bench:** `scripts/bench-runtime-wasi-nn-image-classify-litert.sh`
**Method:** 3 alternating rounds, each round = 5 warm inner runs
(`INFLECT_BENCH_RUNS=5`) per config. Configs alternated per round to
dampen time-of-day load effects. Deployed guest was HEAD (`b9918a7`)
for the whole triage since only HEAD supports the tag 26 decoder;
the encoder side of the fast path was gated at bench time on
`INFLECT_CODEC_TAG26_ENC=1` (unset = slow path, `=1` = fast path).

## Motivation

The initial TAG_LIST_F32_VIEW encoder attempt was reverted in commit
`2003097` after a single-round measurement showed warm-median
regression 732 ms → 1531 ms → 1819 ms. The follow-on HEAD-vs-cc152c0
triage (`docs/adopt-runtime-guest-perf-triage.md`) found the guest
itself was not slower — variance was load-driven. That triage
recommended re-A/B'ing the fast-path encoder under the same
alternating-rounds discipline before deciding to reland it.

## Results

| Round | Config             | inference_med (ms) | inference_min (ms) |
|:-----:|:------------------:|:------------------:|:------------------:|
| 1     | SLOW (encoder off) | 643.4              | 635.6              |
| 1     | FAST (encoder on)  | 594.3              | 545.6              |
| 2     | SLOW               | 648.0              | 631.3              |
| 2     | FAST               | 550.6              | 550.0              |
| 3     | SLOW               | 647.6              | 633.3              |
| 3     | FAST               | 561.1              | 545.9              |

Median across rounds:

|                     | SLOW    | FAST    | delta (FAST - SLOW)   |
|:-------------------:|:-------:|:-------:|:---------------------:|
| inference_med       | 647.6   | 561.1   | **-86.5 ms** faster   |
| inference_min       | 633.3   | 545.9   | **-87.4 ms** faster   |

Range across rounds:

|                     | SLOW range     | FAST range     |
|:-------------------:|:--------------:|:--------------:|
| inference_med       | 643.4 – 648.0  | 550.6 – 594.3  |
| inference_min       | 631.3 – 635.6  | 545.6 – 550.0  |

**No round overlap on either statistic** — every FAST measurement is
faster than every SLOW measurement.

## Verdict

Reland the fast path unconditionally. Under load-noise-controlled
measurement (alternating rounds, tight per-round grouping), the
TAG_LIST_F32_VIEW encoder is a real 86.5 ms warm-median win for the
wasi-nn-image-classify-litert bench — not a regression.

## Changes landed

- `web/src/runtime/codec.js` — encoder emits TAG_LIST_F32_VIEW for any
  `Float32Array` payload, no gate.
- `web/src/runtime/wasmos-image-impl.js` — `to-tensor` hands the
  `Float32Array` straight to the codec (no per-element wrapping).
- `web/scripts/vendored-binaries.json` — runtime-guest pin bumped
  from wasm-cm `cc152c0` (pre-tag-26) to `b9918a7` (adds the tag 26
  decoder). Manifest sha updated from `29897f1a…` to `d4f3c4b3…`.
- `web/public/runtime/wasmcm_runtime_guest.wasm` — rebuilt via
  `scripts/build-pinned-runtime-guest.sh`.

## Why the initial single-round measurement misled

The initial "732 → 1531 ms" swing was 1 SLOW baseline + 1 FAST retry
under different system-load conditions. Load-driven variance on this
workload is 100-1000 ms per bench invocation (see the HEAD-vs-cc152c0
triage for evidence). A single-run comparison of two encoder paths
cannot cleanly distinguish a real 86 ms fast-path win from ±800 ms
background noise — you can end up with any signed delta.

The alternating-rounds discipline (SLOW, FAST, SLOW, FAST, SLOW, FAST)
keeps load conditions matched at pair-level: each SLOW→FAST pair
experiences nearly the same background load, so the intra-pair delta
is the actual codec-path effect, and the inter-round variance is just
the load axis. Median-of-mins across 3 pairs then washes out any
remaining per-pair noise.

Rule of thumb: any perf claim under load-variable measurement needs
paired-comparison discipline — never trust an unpaired single-run A vs
B on this workload.
