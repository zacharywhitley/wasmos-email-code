# LiteRT-adopt warm perf — SOLVED by enabling XNNPACK through the satisfier

**Status:** SOLVED 2026-08-25. The prior "cache already wired, next win needs
runtime engineering" framing was wrong. Root cause was CPU baseline TFL
kernels vs XNNPACK, not CM plumbing or per-compute overhead in
`litert-runtime-native`.

## The one-line fix

`web/src/runtime/speech.js` env allowlist did not include `LITERT_` prefix,
so `LITERT_DELEGATE=xnnpack` never reached the guest. Adding `LITERT_` to
`_ENV_ALLOWLIST_PREFIXES` lets the wasi-nn-litert-component satisfier read
the override and attach XNNPACK at load time — the wiring was already
complete end-to-end in `crates/litert-runtime-native/` (line 263,
`Xnnpack(*mut ffi::TfLiteDelegate)`) and `crates/wasi-nn-litert-component/`
(line 437 reads `LITERT_DELEGATE`).

## Before / after (INFLECT_BENCH_RUNS=3, 1 cold + 3 warm)

Before (CPU baseline, `LITERT_DELEGATE` unset):

```
cold:    591.6ms
warm:    466.6ms / 468.0ms / 466.8ms  → median 466.8
```

After (XNNPACK, `LITERT_DELEGATE=xnnpack`):

```
cold:    205.3ms
warm:     74.2ms /  73.9ms /  72.9ms  → median 73.9
```

**6.3× warm speedup.** Adopt-mode LiteRT is now within 20% of the native
`litert` row (62ms warm-median under raw `wasmtime run`) — the remaining
~12ms delta is real CM overhead but small.

## Why the earlier finding was wrong

The 2026-08-25 morning doc concluded "the cache slice is already wired,
remaining 466ms is per-compute overhead in the wasi:nn seam" and listed
three engineering paths (Path A: profile per-compute cost, Path B:
native-vs-adopt delta, Path C: enable XNNPACK).

Path C turned out to be the ENTIRE story. Paths A and B were premised on
"per-compute overhead is inherent to the seam" — a premise the XNNPACK
result refutes. There is no meaningful per-compute overhead in the seam
once the interpreter uses XNNPACK; the "466ms" was just the CPU baseline
TFL kernels running MobileNetV2.

## Followup: should the aggregator's `litert-adopt` row default to XNNPACK?

Two options for a future session:

- **Option 1** (aggressive): change `scripts/bench-runtime-wasi-nn-litert-cpu.sh`
  to `export LITERT_DELEGATE=xnnpack` by default. The row's semantics
  shift from "CPU baseline" to "XNNPACK" — apples-to-apples with the
  native `litert` row (which already uses XNNPACK). Rename the script to
  `bench-runtime-wasi-nn-litert-xnnpack.sh` for clarity.

- **Option 2** (conservative): keep CPU-baseline the default, add a NEW
  aggregator row `litert-adopt-xnnpack` that runs with
  `LITERT_DELEGATE=xnnpack`. Preserves the "how much does XNNPACK save?"
  comparison.

Not deciding here; landing the enabler + measurement. User picks.

## Cross-references

- `crates/wasi-nn-litert-mobilenet-smoke/src/lib.rs` — the cache slice
  (already landed).
- `crates/wasi-nn-litert-component/src/lib.rs:437` — the
  `LITERT_DELEGATE` env override the guest satisfier reads.
- `crates/litert-runtime-native/src/lib.rs:263` — XNNPACK delegate
  attachment.
- `web/src/runtime/speech.js` — env allowlist (this commit adds `LITERT_`).
