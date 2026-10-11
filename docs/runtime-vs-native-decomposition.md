# Where the 10× adopt-vs-native gap lives (image-classify-litert)

**Date:** 2026-08-28
**Bench:** `image-classify-litert` (adopt via wasmos-browser + sharp)
vs `image-classify-litert-native` (native via wasi-nn-native-host).
Both drive the SAME MobileNetV2 TFLite through the SAME wasi:nn seam
+ SAME wasmos:image WIT surface.
**Method:** Instrumented `wasi-nn-image-classify-smoke`'s
`classify()` with per-phase `STEP=` timings via `std::time::Instant`
(gated behind `INFLECT_SMOKE_PROFILE=1`). Compared warm-iter numbers
across both lanes.

## Numbers

Warm iteration 3, both lanes, on macOS/arm64:

| Phase       | Native (ms) | Adopt (ms) | Ratio | Note                                                    |
|:-----------:|:-----------:|:----------:|:-----:|:-------------------------------------------------------:|
| load-image  | 0.15        | 0.83       | 5.5×  | fs read of PNG (~200KB)                                 |
| preprocess  | 0.82        | 36.22      | 44×   | wasmos:image decode+resize+normalize+tensor emit        |
| load-model  | 4.34        | 26.73      | 6.2×  | fs read of TFLite model (~14MB)                         |
| graph-load  | 33.00       | 50.51      | 1.5×  | LiteRT parse + XNNPACK microkernel prep                 |
| compute     | 10.80       | **617.05** | **57×** | wasi:nn set-input + compute + get-output               |
| **total**   | ~49         | ~731       | 15×   |                                                         |

## Attribution

Of the ~682 ms of adopt-vs-native overhead:

- **~606 ms (89%) is inside `wasi:nn.compute`.** CORRECTED
  2026-08-28: this is NOT a wasi:nn seam crossing cost — the LiteRT
  runtime is wac-plugged into the composed artifact as
  `litert-runtime-component`, so the compute call stays entirely
  inside wasm. The cost is **wasm-vs-native LiteRT runtime
  substrate**: native lane runs `libtensorflowlite_c.dylib` compiled
  for macOS/arm64 with full ARM64 SIMD/NEON; adopt lane runs
  `libtensorflowlite_c.a` compiled for wasi-sdk (wasm32-wasip1),
  executed under wasmtime with wasm SIMD. XNNPACK's wasm microkernels
  are optimized but still 30-50× slower than native NEON on this
  workload. That accounts for the ~57× gap.

- **~35 ms (5%) is inside preprocessing.** Sharp does the same
  logical work as native's `image` crate (decode + resize + normalize
  + tensor emit) but pays a wasmos:image WIT crossing per verb (decode
  → resource handle → resize → resource handle → to-tensor → payload).
  Each verb round-trips guest → JS. Native path is pure Rust, no
  crossing.

- **~40 ms (6%) is spread across load-image / load-model / graph-load.**
  fs reads through wasi:filesystem shim + graph-load through wasi:nn
  shim. Individually small; collectively noticeable. The 2026-08-28
  session cache drops the warm graph-load cost to ~0 ms **for iter 2+
  within the same wasm instance** — a bulk-inference win only, not a
  single-shot improvement. See
  `docs/image-classify-cache-correction.md` for the honest
  characterization; the earlier commit message overstated a "4-11×
  warm speedup" that in fact only applies to iters 2+ in a
  multi-classify workload.

## Reproduce

```
# native
INFLECT_SMOKE_PROFILE=1 target/release/wasi-nn-native-host \
    --component target/wasm32-wasip1/release/wasi-nn-image-classify-litert-native-composed.wasm \
    --dir /tmp/img-fixture:/img --dir "$MOBILENET_LITERT_ROOT:/models" \
    --image /img/img.png --model /models/mobilenet_v2_1.0_224.tflite \
    --runs 3 --env INFLECT_SMOKE_PROFILE=1

# adopt (guest env not yet propagated; see below)
INFLECT_INNER_RUNS=3 node web/test/bench-runtime-wasi-nn-image-classify-litert.mjs
```

The guest STEP= gate reads `INFLECT_SMOKE_PROFILE` via
`std::env::var`; on the native lane the wasi-nn-native-host binary
threads it through `--env` to the guest. The adopt lane does NOT
currently thread process env vars to the guest; the STEP= lines
appear only when the smoke crate is edited to force `profile = true`
temporarily. Follow-on: wire an env-passthrough into
`configureRuntimePipeline` so `INFLECT_SMOKE_PROFILE=1 node
bench-driver.mjs` propagates without a source edit.

## Implications for future perf work

1. **Adopt-lane compute is a wasm-vs-native LiteRT substrate gap.**
   The 606 ms cost is native ARM64 NEON (10 ms) vs wasm SIMD
   (600+ ms) — not a JS crossing. Options for closing the gap:
   - **Different backend**: browser:webgpu (already used for the
     tvm-mobilenet-webgpu-adopt row at 18 ms warm-min) — WebGPU
     compute shaders are close to native. Would need a
     `litert-runtime-component` variant that uses browser:webgpu
     instead of XNNPACK wasm microkernels.
   - **Better wasm SIMD**: XNNPACK's wasmrelaxedsimd microkernels
     use the WebAssembly relaxed-SIMD proposal — probably already
     enabled in the current build; further tuning is upstream work
     (google/XNNPACK).
   - **Batching across frames**: amortize the graph-load / warmup
     across a sequence of images. The session cache landed
     2026-08-28 already does this within a single instance.
2. **Preprocessing overhead is minor absolutely.** 35 ms/frame won't
   dominate any real workload; wasmos:image's WIT surface is fine
   as-is.
3. **Native lane graph-load is 33 ms and repeats per iteration.** No
   session cache in the smoke. For any "run N images through the
   same model" workload, a cached session would drop native to
   ~15 ms per call (compute+preprocess only). Same story on the adopt
   lane — cached session would drop it to ~650 ms per call still, but
   graph-load isn't the bottleneck there.
4. **The tag-26 f32 codec fast-path already helped.** Before it, adopt
   compute was even slower (an earlier bench measured ~758 ms warm-med
   for the full lane). Post-fast-path: 617 ms in compute alone. Some of
   the remaining 606 ms of overhead may still be reducible with sibling
   codec optimizations on other tag types (e.g. TAG_LIST_U8_VIEW for
   the output tensor if it were uint8, or a symmetric decoder-side
   fast-path for tag 26 on the RECEIVE direction).
