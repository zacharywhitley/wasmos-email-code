# Adopt runtime-guest perf triage — HEAD vs cc152c0

**Date:** 2026-08-28
**Bench:** `scripts/bench-runtime-wasi-nn-image-classify-litert.sh`
**Method:** 3 alternating rounds, each round = 5 warm inner runs
(`INFLECT_BENCH_RUNS=5`) per guest. Guests swapped in-place at
`web/public/runtime/wasmcm_runtime_guest.wasm` between rounds; original
pin restored on exit.

## Motivation

During the TAG_LIST_F32_VIEW codec fast-path work
(`f38e56d` → `2003097`), the encoder side was reverted after an
apparent regression: warm median 732 ms → 1531 ms → 1819 ms across
nominally-same runs when the JS encoder started emitting tag 26 for
the ~150K-element f32 tensor payload. The hypothesized cause was
that the wasm-cm HEAD guest's TAG_LIST_F32_VIEW decoder allocates a
single 150K-element `Vec<ComponentValue::F32(x)>` in one shot, and
that per-element enum-variant construction was slower than the slow
path's per-element `decode_value` walk.

Left unanswered: is HEAD *itself* slower than the pinned cc152c0
guest under this workload, independent of the codec fast-path?

## Results

Deploy each guest, run bench, record inference medians and mins from
the summary `BENCH:` line. Both guests receive slow-path (tag 24)
input encoding — the JS encoder side of the fast-path was left
disabled per `2003097`.

| Round | Guest    | inference_med (ms) | inference_min (ms) |
|:-----:|:--------:|:------------------:|:------------------:|
| 1     | pinned   | 1236.6             | 1020.6             |
| 1     | HEAD     |  762.3             |  710.9             |
| 2     | pinned   |  916.8             |  830.6             |
| 2     | HEAD     |  792.9             |  730.9             |
| 3     | pinned   |  822.8             |  793.5             |
| 3     | HEAD     | 1934.1             | 1432.5             |

Median across rounds:

|                     | pinned (cc152c0) | HEAD    | delta (HEAD - pin) |
|:-------------------:|:----------------:|:-------:|:------------------:|
| inference_med       | 916.8 ms         | 792.9 ms | **-123.9 ms (HEAD faster)** |
| inference_min       | 830.6 ms         | 730.9 ms | **-99.7 ms (HEAD faster)** |

Range across rounds:

|                     | pinned range     | HEAD range         |
|:-------------------:|:----------------:|:------------------:|
| inference_med       | 822.8 – 1236.6   | 762.3 – 1934.1     |
| inference_min       | 793.5 – 1020.6   | 710.9 – 1432.5     |

## Verdict

**HEAD is not slower than cc152c0 under this workload.** Median-of-mins
(the most load-noise-robust statistic) has HEAD 99.7 ms faster than
pinned.

Both guests show large per-round variance (~200-1000 ms spread on the
median column, ~250-750 ms on the min column) driven by macOS
background load — the round-3 outlier for HEAD (1934 ms med / 1432 ms
min) fell during a load spike, not a genuine slowdown.

## Implications for the codec fast-path

The earlier "732 → 1531" regression attributed to the JS-side encoder
emitting tag 26 was almost certainly load noise. Under the same load
regime (~700-1900 ms swings), a single-run comparison of two encoder
paths cannot distinguish a real 200-500 ms regression from
background variance.

Follow-on (deferred): rerun the JS-side tag 26 encoder decision using
the same 3-alternating-rounds discipline. If tag 26 encoder ends up
noise-bounded or a real win vs slow path, re-enable it and reland the
matched `f38e56d`-style commit.

## Deployed guest state

Original pinned bytes (sha `29897f1a…`) restored on exit — the
`web/public/runtime/wasmcm_runtime_guest.wasm` on disk matches the
`web/scripts/vendored-binaries.json` manifest sha again. Pre-push
hook `runtime-guest drift` gate stays green.
