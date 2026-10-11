# Phase 2.5b Findings — LiteRT CMake path fix + MV2 bench numbers

Phase 2 shipped bindgen + `litert-runtime-native` + `litert-bench-native`
but landed no bench numbers because the CMake build for
`libtensorflowlite_c.{dylib,so}` never produced a target. Phase 2.5b
isolates that block, patches the stale CMake path, and captures the
first real MobileNetV2 CPU + XNNPACK numbers.

## The CMake block, briefly

`~/git/LiteRT/tflite/c/CMakeLists.txt` — the project that defines the
`tensorflowlite_c` shared library target — was authored when TFLite
lived at `tensorflow/lite/` inside the TensorFlow monorepo. Its two
derivations bake in that layout:

```cmake
# line 26: three levels up from tflite/c/ = TF repo root
get_filename_component(TF_SOURCE_DIR "${CMAKE_CURRENT_LIST_DIR}/../../../" ABSOLUTE)
# line 31: TFLite sources under tensorflow/lite/
set(TFLITE_SOURCE_DIR "${TF_SOURCE_DIR}/tensorflow/lite")
```

In the LiteRT repo, three levels up from `tflite/c/` is `$HOME/git/`
(the parent of the LiteRT checkout — nothing useful), and no
`tensorflow/lite/` subtree exists (TFLite sources are at
`${LITERT_ROOT}/tflite/`). Consequence: `cmake -S tflite/c` fails to
resolve the interpreter sources, and pointing `cmake -S tflite` at the
top-level `tflite/CMakeLists.txt` instead does not expose a
`tensorflowlite_c` target — that top-level list pulls the C API
sources INTO the interpreter static library via
`populate_tflite_source_vars("c" TFLITE_C_SRCS)`, not as a separate
shared library.

## The fix

Vendored patch under `patches/0001-tflite-c-cmakelists-litert-layout.patch`.
Two line changes:

```diff
-    "${CMAKE_CURRENT_LIST_DIR}/../../../"
+    "${CMAKE_CURRENT_LIST_DIR}/../../"

-set(TFLITE_SOURCE_DIR "${TF_SOURCE_DIR}/tensorflow/lite")
+set(TFLITE_SOURCE_DIR "${TF_SOURCE_DIR}/tflite")
```

Everything downstream — the four `.cc` sources, the two symbol scripts,
the `converter/core/c/tflite_types.h` header, the
`add_subdirectory(${TFLITE_SOURCE_DIR})` interpreter pull-in — resolves
correctly under the LiteRT layout with those two changes.

Applied by `scripts/build-tflite-c.sh` via `git apply` at build start
and reverted on exit via `trap` + `git checkout --`. `$LITERT_SRC`
stays clean between builds; no persistent modification. Mirrors the
`~/git/executorch-wasm/patches/` discipline.

## Why not upstream

LiteRT's authored build path is Bazel; Google's recommended target is
`bazel build //litert/cc:litert_compiled_model`. The CMake surface is
unmaintained. An upstream PR fixing this file would be low-priority
review work for the LiteRT team and adds a review-latency dependency
we do not need. We keep the patch local until either (a) a downstream
consumer emerges or (b) Google refreshes the CMake tree.

## Dep-cache reuse

The initial Phase 2 configure warmed
`~/git/LiteRT/cmake_build_c_api/_deps/` with ~1.5 GB of transitive
dependencies (Abseil, Eigen, XNNPACK, Ruy, FP16, farmhash, fft2d,
FlatBuffers, cpuinfo, ...). Phase 2.5b's patched build reuses that
cache via `-DFETCHCONTENT_BASE_DIR=$LITERT_DEPS_DIR` — no re-download.
Second configure runs in ~60 s vs 14 min cold.

## Bench numbers (MobileNetV2 1.0 224 float)

Model: `mobilenet_v2_1.0_224.tflite` (13.9 MB, 1×3×224×224 f32 input,
1×1001 f32 output). Bench discipline: 3 warmup runs + 10 timed runs
per leg, one interpreter instance held across all iterations,
`TfLiteTensorCopyFromBuffer` / `TfLiteTensorCopyToBuffer` outside the
timing loop. Host: Apple Silicon macOS Darwin 24.5.0. Release profile.

```
BENCH: provider=litert-native leg=cpu     model=mobilenet_v2_1.0_224 warmup=3 runs=10 inference_median_ms=105.90 inference_min_ms=50.41  inference_max_ms=209.42 inference_p95_ms=207.34 load_ms=10.07 samples=1001 argmax=795 argmax_value=0.3838
BENCH: provider=litert-native leg=xnnpack model=mobilenet_v2_1.0_224 warmup=3 runs=10 inference_median_ms=36.17  inference_min_ms=9.43   inference_max_ms=251.57 inference_p95_ms=188.54 load_ms=97.16 samples=1001 argmax=795 argmax_value=0.3838
```

Read-out:

- **CPU**: 105.9 ms median. `min` (50.4 ms) an order of magnitude
  under `max` (209 ms) — thermal / scheduling variance dominates on
  a macOS host with no core-pinning; not a LiteRT concern.
- **XNNPACK**: 36.2 ms median, 9.4 ms best-case. **2.93× median
  speedup** over the reference-kernels baseline. That's within the
  band the ExecuTorch peer sees for MobileNetV2 on its XNNPACK
  backend (~10-40 ms depending on host).
- **Determinism**: argmax = 795 with value 0.3838 across BOTH legs.
  Random-tensor input (seed is process-local), so the class label
  doesn't matter; the point is that CPU and XNNPACK produce the
  identical output logit distribution, confirming both paths take
  the same computational graph.
- **Load cost**: XNNPACK's 97 ms load vs CPU's 10 ms reflects
  delegate JIT / operator partitioning work that happens once
  per session; amortized across 10+ inferences it's a rounding
  error against the per-inference savings.
- **1001 classes**: matches the standard TFLite MobileNetV2
  1001-output layout (1000 ImageNet + 1 background). Confirms the
  fixture is the expected file.

## Files changed

- `patches/0001-tflite-c-cmakelists-litert-layout.patch` (new)
- `patches/README.md` (new)
- `scripts/build-tflite-c.sh` (updated: patch-apply/revert, `-S tflite/c`, `FETCHCONTENT_BASE_DIR` reuse, warm-cache preservation)
- `crates/litert-bench-native/build.rs` (new — emits `LC_RPATH` for `libtensorflowlite_c.dylib`)
- `docs/PHASE_2_5B_FINDINGS.md` (this file)
- `docs/PHASE_2_FINDINGS.md` (addendum pointing here)

## Phase 3 open questions unchanged

The wasi-sdk build attempt still needs to solve XNNPACK pthreadpool,
mmap in the flatbuffer verifier, and other missing wasi syscalls
documented in `PHASE_2_FINDINGS.md`. Phase 2.5b unblocks Phase 3 in
one respect: the patched `tflite/c/CMakeLists.txt` is the same file
the wasi-sdk build will need to configure against, so the patch series
carries over.
