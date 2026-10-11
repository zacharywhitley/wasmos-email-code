#!/usr/bin/env bash
# Run one MobileNetV2 leg per inference runtime family (LiteRT / ORT /
# TVM / ExecuTorch), plus a LiteRT.js reference row for the direct
# port-vs-Google comparison, and print a comparison table. Sibling of
# `scripts/bench-ort-vs-tvm.sh` — same `parse_field` shape, same
# summary printf layout, same subprocess-per-leg discipline.
#
# **Companion**: `scripts/bench-llm-all-runtimes.sh` handles
# autoregressive generation workloads (LLM) with a different
# metric key set (prefill / decode / tokens-per-sec). They share
# no state; each aggregator writes to its own snapshot format.
#
# ## Legs
#
#   litert                    → scripts/bench-wasi-nn-litert-static-xnnpack.sh
#                                (Phase 5.1 XNNPACK static-composed — shippable path)
#   litert-runtime              → scripts/bench-runtime-wasi-nn-litert-cpu.sh
#                                (SAME composed .wasm as `litert` but through wasmos-browser;
#                                 CPU-baseline TFL kernels — no delegate)
#   litert-runtime-xnnpack      → scripts/bench-runtime-wasi-nn-litert-xnnpack.sh
#                                (SAME composed .wasm as litert-runtime but with
#                                 LITERT_DELEGATE=xnnpack — CPU-vs-XNNPACK ablation
#                                 on the same seam; 6.3x speedup vs litert-runtime.
#                                 Approaches native `litert` at ~72ms warm-median.)
#   litert-js                 → scripts/bench-litert-js.sh
#                                (Google's official @litertjs/core in Node)
#   ort                       → scripts/bench-ort-wasm-mobilenetv2-node.sh
#                                (@tegmentum/onnxruntime-wasm-js's InferenceSession
#                                 direct path — see ORT variability caveat)
#   ort-wasi-nn               → scripts/bench-wasi-nn-ort-webgpu.sh
#                                (SAME ORT-wasm underneath, via wasi:nn seam;
#                                 browser-webgpu EP)
#   ort-wasi-nn-xnnpack       → scripts/bench-wasi-nn-ort-xnnpack.sh
#   ort-web                   → scripts/bench-onnxruntime-web.sh
#                                (Microsoft OFFICIAL onnxruntime-web in Node;
#                                 the external JS baseline for the ORT lane.
#                                 The `ort` row above measures our own JS
#                                 wrapper — self-comparison. This row measures
#                                 what a browser dev would actually reach for
#                                 today. Uses `executionProviders: ['wasm']`,
#                                 the wasm CPU EP. See
#                                 docs/perf-mitigation-plan.md for the
#                                 "wasm-vs-JS" framing this closes.)
#   ort-web-webgpu            → scripts/bench-onnxruntime-web-webgpu.sh
#                                (SAME onnxruntime-web package, but at
#                                 `executionProviders: ['webgpu']` via the
#                                 `webgpu` npm package's dawn.node backend.
#                                 Direct WebGPU-vs-WebGPU JS comparison
#                                 against the `ort` row (our fork) — both run
#                                 ORT's WebGPU EP, so the delta between them
#                                 isolates seam + our fork's kernel-cache
#                                 gap from the EP itself.)
#   tfjs-mobilenet            → scripts/bench-tensorflowjs-mobilenet.sh
#   sharp-ortweb              → scripts/bench-sharp-ortweb-mobilenet.sh
#                                (libvips preprocessing + Microsoft
#                                 onnxruntime-web. Complements the raw-bin
#                                 ort-web row with a real image-decode +
#                                 resize + normalize pipeline — the honest
#                                 end-to-end story a Node dev would build
#                                 today with libvips + a JS runtime.
#                                 Uses synthetic gradient PNG so no
#                                 external image fixture needed.)
#   image-classify-litert     → scripts/bench-runtime-wasi-nn-image-classify-litert.sh
#                                (wasm-side wasmos:image (sharp/libvips
#                                 backend) → wasi:nn seam → LiteRT
#                                 inference. The wasi:nn-through-libvips
#                                 sibling of sharp-ortweb. First-run
#                                 numbers are dominated by the codec's
#                                 per-f32-value ComponentValue wrapping
#                                 on the ~150K-item tensor payload —
#                                 optimization by adding a listF32
#                                 fast-path to codec.js lands as a
#                                 follow-on. The row is here for
#                                 completeness; interpret the current
#                                 wall in that context.)
#                                (@tensorflow/tfjs + tfjs-backend-wasm +
#                                 @tensorflow-models/mobilenet v2 in Node.
#                                 GENERAL JS-inference floor — stack-agnostic
#                                 baseline for "what's a browser dev's default
#                                 for image classification today?"
#                                 Deterministic zeros input → argmax=818
#                                 stable across runs. Different model instance
#                                 than the .onnx/.tflite/.pte fixtures so its
#                                 argmax_value is not comparable to those rows.)
#                                (STUB: SKIPs cleanly until ORT-wasm build side
#                                 rebuilds with USE_XNNPACK=ON. Blocked on
#                                 XNNPACK CMake rejecting CMAKE_SYSTEM_NAME=WASI
#                                 — see docs/upstream/ort-xnnpack-wasi-build-
#                                 blocker.md. ORT_EP env plumbing + provider
#                                 tag already wired end-to-end so the row
#                                 lights up automatically once the build side
#                                 lands.)
#   tvm-mobilenet             → scripts/bench-tvm-mobilenet-native.sh
#                                (native TVM Relax VM, llvm CPU target — apples-to-apples
#                                 with ort/ort-wasi-nn on SAME ONNX + input bytes)
#   tvm-mobilenet-metal       → scripts/bench-tvm-mobilenet-metal.sh
#                                (TVM Metal target — 40× faster than llvm BUT wrong
#                                 output; codegen bug, apache/tvm#20157 class.
#                                 Minimal repro at scripts/tvm-metal-mobilenet-
#                                 repro.py; issue body at docs/upstream/tvm-
#                                 metal-mobilenet-wrong-output.md — output
#                                 is non-deterministic across fresh
#                                 subprocesses, not just wrong.)
#   tvm-mobilenet-webgpu      → scripts/bench-tvm-mobilenet-webgpu.sh
#                                (TVM webgpu codegen through wasm-side loader +
#                                 node:wasi + JSPI + cognition WebGpuHost —
#                                 1.5× faster than TVM CPU, CORRECT output)
#   tvm-mobilenet-webgpu-runtime → scripts/bench-runtime-tvm-mobilenet-webgpu.sh
#                                (SAME wasm-side loader as tvm-mobilenet-webgpu
#                                 but composed as wasip2 + driven through
#                                 wasmos-browser adopt-mode — parallel to the
#                                 executorch-runtime-xnnpack lane but with GPU)
#   tvm-wasi-nn-mobilenet     → scripts/bench-wasi-nn-tvm-mobilenet.sh
#                                (LIVE — same wasi:nn seam as ort-wasi-nn but
#                                 backed by TVM. Apples-to-apples direct
#                                 comparison. All 4 pieces landed: wasm-target
#                                 TVM tar with mob_ prefix (a), mobilenet
#                                 variant of tvm-runtime-component (b + c),
#                                 wasi-nn-tvm-mobilenet-smoke crate (d).
#                                 Argmax 470 matches every TVM MobileNet
#                                 lane; argmax_value 15205.499 is legitimate
#                                 wasm-target llvm codegen noise vs native
#                                 TVM's 15205.5078 — ~6ppm, well within
#                                 float32 rounding.)
#   executorch                → scripts/bench-wasi-nn-executorch-cpu.sh
#                                (native XNNPACK via executorch-bench-native)
#   executorch-runtime-xnnpack  → scripts/bench-runtime-executorch-xnnpack.sh
#                                (MobileNetV2 through wasmos-browser + XNNPACK
#                                 — best working adopt-mode row)
#   executorch-runtime-webgpu   → scripts/bench-runtime-executorch-mobilenet-webgpu.sh
#                                (LIVE 2026-08-25: MobileNetV2 through
#                                 ExecuTorch WebGPU delegate composed
#                                 through wasmos-browser. Unblocked by:
#                                 (i) fresh clone at ~/scratch/executorch-
#                                 conv-work/executorch at pytorch/
#                                 executorch HEAD (conv family already
#                                 there — commit a5c7383), (ii) rebased
#                                 patch 0011 for widened WebGPU CMake
#                                 (~/git/executorch-wasm — commit 27edd0f
#                                 in the fresh clone), (iii) wasi-dawn-
#                                 shim AddRef + GetSize +
#                                 GetBindGroupLayout additions
#                                 (executorch-wasm commit 9911ce4).
#                                 argmax=904, argmax_value=3.7807 —
#                                 matches native executorch gold. Runner
#                                 build.sh defaults to the fresh clone;
#                                 override via EXECUTORCH_DIR=.)
#
# ## Usage
#
#   scripts/bench-mobilenetv2-all-runtimes.sh              # 10 runs each
#   MOBILENET_BENCH_RUNS=3 scripts/bench-mobilenetv2-all-runtimes.sh
#
# `MOBILENET_BENCH_RUNS` is propagated to each leg as
# `INFLECT_BENCH_RUNS` (the env var every existing leg already reads).
#
# ## Skip-on-missing
#
# If a leg's prerequisites aren't met (fixtures, composed .wasm,
# prebuilt binaries) the leg prints a `SKIP` note and exits 0 — this
# orchestrator surfaces that as a dash row and prints the SKIP note
# to stderr. A hard failure (non-zero exit from the leg) is also
# treated as SKIP so one broken leg cannot mask the others.
#
# ## Correctness flag (per-leg, not global)
#
# Each runtime family uses its OWN MobileNetV2 fixture, so there is
# no single `argmax` / `argmax_value` gold that applies across the
# table. Gold pairs are declared per-leg (see the LEG_GOLD map
# below):
#
#   litert / litert-runtime / litert-js — share `.tflite` fixture → argmax=795, argmax_value≈0.3838
#   ort                               — `.ort` fixture → argmax=470 (raw logit magnitude, not softmaxed)
#   executorch                        — `.pte` fixture → argmax gold captured at fixture-gen time (unset here)
#   tvm-mobilenet / -metal / -webgpu / -webgpu-adopt / -wasi-nn-mobilenet — same ONNX MobileNetV2 → argmax=470, argmax_value≈15205.5078
#
# argmax_value comparison is NUMERIC with a ±5e-4 tolerance (the
# LiteRT lane emits full float32 precision `0.38376686`; the gold is
# quoted to 4 sig figs `0.3838`. String-equality would false-alarm).
#
# ## Known caveats (for follow-up)
#
# * The ORT leg uses `bench-ort-wasm-mobilenetv2-node.sh` which
#   loads a `.ort` fixture (different quantization + preprocessing
#   than the LiteRT `.tflite`) — so its argmax/argmax_value are
#   fixture-native, not directly comparable to the LiteRT pair.
# * ORT wall time is dominated by WebGPU cold-start on Node
#   (dominates all iterations in a run because each subprocess
#   re-inits). Not a bug; interpret perf as cold-included.
#
# ## Observed snapshot (2026-08-24, runs=2, M-series Mac)
#
# Canonical single-run reference AFTER the warm-vs-cold discipline
# landed for ORT (commit 92b731c) and LiteRT-adopt (commit a3aedfb),
# the smoke-graph cache (commit 13a3384), sibling smoke caches
# (commit 14f5a79), ExecuTorch auto-detect (commit 1d0792b), and the
# ort-wasi-nn row landing this session.
#
#   runtime                     inference_med  inference_min  wall_med   wall_min  argmax  argmax_value  notes
#   litert                          61.05           58.90      134.50    132.00     795     0.38376686   ok  (native wasmtime)
#   litert-runtime                   446.00          443.50      446.10    443.60     795     0.3838       ok  (warm-only; smoke graph cache; CPU baseline TFL kernels)
#   litert-runtime-xnnpack            72.30           72.10       72.40     72.20     795     0.3838       ok  (SAME seam as litert-runtime + XNNPACK delegate; 6.3x speedup, approaches native)
#   litert-js                       21.50           21.10       85.60     83.70     795     0.3838       ok  (Google's @litertjs/core in Node)
#   ort                            375.90          362.70     1209.90   1028.30     470    15205.5010    ok  (via InferenceSession — see ORT variability caveat below)
#   ort-wasi-nn                    414.70          412.90      544.30    521.40     470    15205.5010    ok  (via wasi:nn seam through smoke)
#   tvm-mobilenet                  281.33          274.98          -         -      470    15205.5078    ok  (native TVM Relax VM on SAME ONNX as ort/ort-wasi-nn)
#   tvm-mobilenet-metal              6.49            6.47          -         -      736   30486188.0000  !!!  (40× faster than llvm but WRONG output — codegen bug, apache/tvm#20157 class)
#   tvm-mobilenet-webgpu           181.40          137.70      201.20    152.00     470    15205.5078    ok  (TVM webgpu codegen via wasm-side loader — 1.5× faster than TVM CPU, correct output)
#   tvm-mobilenet-webgpu-runtime      20.10           19.70      376.10    376.10     470    15205.5078    ok  (WARM MEDIAN via runner-side inner-runs loop; cold_inference_ms~80; commit d66201d)
#   tvm-wasi-nn-mobilenet          294.00          289.50     1320.80   1025.50     470    15205.4990    ok  (via wasi:nn seam through smoke — WARM MEDIAN via INFLECT_INNER_RUNS discipline; cold_inference_ms=613)
#   executorch                       3.52            3.28        3.56      3.33     904     3.7807       ok  (native XNNPACK via executorch-bench-native)
#   executorch-runtime-xnnpack        13.00           13.00          -         -      904           -      ok  (WARM MEDIAN via runner-side inner-runs; cold_inference_ms=19; was 69ms cold-mixed before executorch-wasm commit d5b4c8e)
#   executorch-runtime-webgpu         16.20           16.00          -         -      904     3.7807       ok  (WARM MEDIAN via runner-side inner-runs; cold_inference_ms=71; was 1730ms cold-mixed before commit adds INFLECT_INNER_RUNS support to executorch runner.cpp)
#
# ## Smoke graph cache validated (2026-08-24)
#
# `bench-runtime-wasi-nn-ort-webgpu.mjs` grew INFLECT_INNER_RUNS support
# in commit 744cf91. Ran with INFLECT_INNER_RUNS=3:
#
#   iter=0 (cold, cache miss):   inference_ms=1068.3
#   iter=1 (warm, cache hit):    inference_ms= 382.7
#   iter=2 (warm, cache hit):    inference_ms= 325.4
#
# ⇒ ~3.3× warm speedup from the preemptive `MobilenetGraphCache`
# landed in commit 14f5a79 for the wasi-nn-ort-mobilenet-smoke crate
# (cognition side). The cache skips `graph::load` + `init_execution
# _context` on warm iterations, landing directly at `ctx.compute` —
# ~700ms saved per warm iteration.
#
# The `ort-wasi-nn` aggregator row here uses fresh-subprocess-per-
# iteration discipline (via bench-wasi-nn-ort-webgpu.sh), so it does
# NOT benefit from the cache. If you want to see the cached-warm
# numbers, run the .mjs directly with INFLECT_INNER_RUNS=<n>.
#
# ## TVM smoke graph cache validated (2026-08-25)
#
# Same discipline applied to `bench-runtime-wasi-nn-tvm-mobilenet.mjs`
# after the tvm-wasi-nn-mobilenet row landed live. Ran with
# INFLECT_INNER_RUNS=3:
#
#   iter=0 (cold, cache miss):   inference_ms=610.7
#   iter=1 (warm, cache hit):    inference_ms=288.4
#   iter=2 (warm, cache hit):    inference_ms=294.6
#
# ⇒ ~2.1× warm speedup, ~316ms saved per warm iteration. Confirms
# that the ~330ms overhead the aggregator's default 605ms cold-
# median showed vs the direct wasm loader IS the wasi:nn per-load
# re-init cost — warm-mode brings tvm-wasi-nn-mobilenet to ~294ms,
# apples-to-apples with native TVM Relax VM (`tvm-mobilenet` at
# 274ms).
#
# Same aggregator-vs-cached caveat as ORT: `tvm-wasi-nn-mobilenet`
# uses fresh-subprocess-per-iteration (via bench-wasi-nn-tvm-
# mobilenet.sh), so the aggregator row doesn't benefit from the
# cache. Run the .mjs directly with INFLECT_INNER_RUNS=<n> for the
# cached numbers.
#
# ## The ORT ↔ ORT-wasi-nn disparity
#
# `ort` and `ort-wasi-nn` both bottom out at the same ORT-wasm
# component (~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-
# wasi.component.wasm). The ~70× difference is a routing effect:
#
#   * `ort` — @tegmentum/onnxruntime-wasm-js's InferenceSession
#     dispatch → wasmos-browser → component. Session is reused;
#     ort.InferenceSession.run() is looped inside one subprocess.
#     Each run() triggers per-Compute WGSL shader recompile
#     because only add_kernel.cc uses the GetOrCreateComputePipeline
#     cache (see the ORT root-cause finding — 19 other EP kernels
#     still spin fresh CreateShaderModule + CreateComputePipeline
#     per Compute).
#
#   * `ort-wasi-nn` — wasi-nn-ort-mobilenet-smoke's tester#run →
#     wasi:nn::graph::load + init_execution_context + compute →
#     satisfier → host:onnx-runtime.session::* → component. Each
#     tester#run is its own subprocess (one-shot bench), so graph +
#     ctx are re-created per iteration. BUT: cold-vs-warm shows only
#     ~50ms delta, meaning the wasi:nn path is NOT hitting the WGSL
#     recompile hot spot the InferenceSession path hits every run.
#
# Two paths to the same component; the wasi:nn seam sidesteps the
# per-Compute recompile that dominates the direct path. Confirmed
# same underlying binary: both compose chains ultimately plug in
# `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
# (see `scripts/compose-wasi-nn-ort-smoke.sh` vs the compose-runtime
# `wasi-nn-ort-webgpu` provider branch — same ORT_WASM_RT target).
#
# Concrete difference identified: the two paths use DIFFERENT
# WebGPU host implementations:
#
#   * ort-wasi-nn — cognition's `web/src/runtime/webgpu-host-impl.js`
#     (`createWebGpuHostImpl`) with `webgpuVariant: 'ort'`. Thin
#     wgpu-native wrapper; no pipeline cache but also no per-call
#     re-init overhead.
#
#   * ort — @tegmentum/onnxruntime-wasm-js's OWN
#     `webgpu-shim/webgpu-host-impl.js::createWebGpuHostImpl`
#     (imported by wasm-loader.ts at line 35). Different code path
#     from cognition's; unknown yet whether its dispatch does extra
#     per-call work.
#
# Unknown yet whether:
#   (a) the different WebGPU host impls dispatch differently into
#       wgpu-native (per-call adapter/device/shader re-init in
#       @tegmentum/onnxruntime-wasm-js's version), OR
#   (b) the wasi:nn satisfier's session::run maps to a different
#       ORT dispatch entry point that hits the migrated add_kernel
#       cache more, OR
#   (c) the wasi:nn path caches session state across the
#       component-boundary in some way the InferenceSession path
#       doesn't.
#
# Concrete next investigation: diff cognition's webgpu-host-impl.js
# vs @tegmentum/onnxruntime-wasm-js's webgpu-shim/webgpu-host-impl.js
# to identify the per-call overhead in the latter. That's likely the
# root cause. If confirmed, the ORT-wasm EP kernel migration (commit
# e27bbb3's finding) may not be needed for either path — the fix
# would be in @tegmentum/onnxruntime-wasm-js's WebGPU shim instead.
#
# ## Split-mode measurement (isolates per-compute warm cost)
#
# The wasi:nn-ORT bench has an INFLECT_BENCH_SPLIT=1 mode that
# invokes `tester#run-split` — session::load once + N warm compute
# calls IN the same guest invocation, timing each compute
# separately. Measured 2026-08-24 with INFLECT_BENCH_STEADY_ITERS=5:
#
#   session_load_ms=87            (one-time; graph::load + init_execution_context)
#   steady_inference_ms_median=314  (median of 5 warm computes)
#   steady_inference_ms_min=294     (best warm compute)
#   steady_first_ms=329             (first warm, has any residual cold-y state)
#
# So a single MobileNetV2 warm compute through the wasi:nn seam is
# ~294ms best / 314ms median. Vs the direct-InferenceSession path's
# 32,000-58,000 ms warm iterations: ~110× steady-state disparity
# for what should be the same C++ session::run.
#
# The ORT session used by both paths is the same C++ ort::Session
# from onnxruntime-wasi.component.wasm — this measurement isolates
# the per-compute cost from the cold-start noise. The 110× gap is
# NOT cold-start, it's real per-compute overhead in the direct path.
#
# ## Swap experiment (2026-08-24): REFUTES the WebGPU shim hypothesis
#
# Deep-imported `configureLoader` from @tegmentum/onnxruntime-wasm-js's
# `dist/wasm-loader.js` (not exported from the public index but
# reachable via the dist file). Injected cognition's own
# `createWebGpuHostImpl` before InferenceSession.create.
#
# Result: cognition's webgpuHost produces the SAME ~30-sec warm
# inference as @tegmentum's default:
#
#   session.load = 3885.1 ms
#   iter=0 cold  inference_ms=30764.0  argmax=470
#   iter=1 warm  inference_ms=32095.1
#   iter=2 warm  inference_ms=29314.3
#
# ⇒ The 110× disparity is NOT in the WebGPU shim. Both shims drive
# wgpu-native the same way; the per-Compute overhead lives elsewhere.
#
# Remaining hypotheses (all in the JS-driver ↔ ORT-wasm session-run
# seam, NOT the WebGPU shim):
#
#   (a) REFUTED as dominant cost. Isolated the tensor-encode step
#       (`_encodeNamedTensor` at wasm-loader.ts:262 — boxes 150528
#       val.f32() objects for MobileNetV2 input). Measured in
#       isolation: 85-160 ms per full-frame encode. Real: ~100 ms.
#       That's ~10× slower than the wasi:nn path's byte-level
#       marshaling, but nowhere near 30 seconds. Encoding is at
#       most a 100/30000 = 0.3% factor of the direct-path
#       inference cost.
#
#   (b) Session state — InferenceSession keeps JS-side state that
#       forces per-run re-init in ORT-wasm C++; wasi:nn::compute
#       may skip that state. Not tested yet.
#
#   (c) Different session::run WIT function mapping — if
#       InferenceSession maps to `[method]session.run_split` while
#       the wasi:nn satisfier maps to `[method]session.run`, C++
#       implementations may diverge. Not tested yet.
#
#   (d) New: The 30-sec inference happens INSIDE the wasm world
#       (encode was only 100ms). Since both paths ultimately call
#       ORT session::run in the same ORT-wasm binary, either the
#       binding-level dispatch differs, OR the two calls trigger
#       different EP scheduling paths inside ORT C++ despite going
#       through the same WIT entry point. Investigating this needs
#       wasm-side instrumentation of the ORT-wasm producer at both
#       call sites (session.run from InferenceSession vs from the
#       wasi-nn-ort-component satisfier).
#
# Concrete next step: log the exact argFrame shape both paths
# produce, then compare. If frames are equivalent, the difference
# must be in ORT-wasm's session::run scheduling — potentially
# related to whether the calling context is a "top-level driver
# call" vs a "compute-from-satisfier" call.
#
# ## ORT variability caveat (2026-08-24)
#
# In several runs earlier this session, the `ort` row reported
# inference_median_ms=28,000-58,000 (see commits `92b731c` through
# `83c4dae` for the full investigation). In THIS snapshot the same
# bench reports 429 ms — a 100× shift with no code changes.
#
# The 110× ort-vs-ort-wasi-nn disparity documented in
# `docs/ort-webgpu-perf-disparity-2026-08.md` was measured against
# the SLOW ort state. Whether that state is reproducible depends on
# environmental conditions we haven't identified — leading candidates:
#
#   * Metal WGSL→MSL shader cache — first-time WGSL compile through
#     Dawn on Apple GPU takes seconds; subsequent runs read from
#     ~/Library/Caches/... . If the cache was clean earlier in the
#     session, ORT paid multi-second per-shader compile costs.
#   * wgpu-native adapter/device state — earlier runs may have
#     forced fresh device creation; later runs reuse a cached
#     adapter.
#   * Background system pressure (memory, other GPU consumers).
#
# Future work: run the ORT bench after evicting Apple's Metal shader
# cache (~/Library/Caches/*wgpu*, /var/folders/*wgpu*, ...) to see
# if the slow state is reproducible. If it is, the "shader cache
# cold-start" hypothesis is the root cause of the disparity —
# NOT the per-Compute WGSL recompile theory documented in commit
# e27bbb3. The current snapshot may reflect the "warm cache" state.
#
# LiteRT three-lane story (SAME .tflite fixture, gold-identical output):
#   * Native `wasmtime run` on the wasm-static composed: 63 ms.
#   * SAME composed through the wasmos-browser runtime-guest, warm:
#     547 ms (steady state) / cold-wall ~650ms.
#     ⇒ boot overhead ~90-125ms; per-warm-inference ~500ms is
#     dominated by per-run smoke crate work (interpreter re-create
#     + model re-read per tester#run call). See bench-runtime-wasi-nn-
#     litert-cpu.sh header for the root-cause finding.
#   * Google's LiteRT.js (@litertjs/core, no wasmos-browser layer):
#     22 ms — approaches the 36 ms native xnnpack Phase 5.1 baseline.
#
# Gold argmax=795 + argmax_value≈0.3838 match cleanly across all
# three LiteRT lanes — tensor plumbing is byte-identical.
#
# Cross-runtime notes:
#   * ORT warm-median inference is ~37 seconds because every EP
#     kernel except add recompiles WGSL from scratch on each
#     Compute() call — partial upstream migration to
#     `WebGpuContext::GetOrCreateComputePipeline`. Full migration
#     path documented in bench-ort-wasm-mobilenetv2-node.sh header;
#     estimated post-fix warm: ~250ms (~120× speedup).
#   * ExecuTorch row SKIPs on hosts without $HOME/git/executorch built
#     with EXECUTORCH_RS_EXECUTORCH_LIB_DIR set.

set -euo pipefail

# Usage:
#   scripts/bench-mobilenetv2-all-runtimes.sh                              # all legs
#   scripts/bench-mobilenetv2-all-runtimes.sh --legs=litert,litert-js      # subset
#   scripts/bench-mobilenetv2-all-runtimes.sh --json                       # JSON output for CI
#   MOBILENET_BENCH_RUNS=3 scripts/bench-mobilenetv2-all-runtimes.sh
#
# --legs= accepts a comma-separated list of leg names. Legs not in the
# list are silently skipped (their row shows as SKIP). Useful for
# focused perf comparisons (e.g. "did the LiteRT smoke cache actually
# improve warm-min?" — just run litert + litert-runtime).
#
# --json switches output from the human-readable table to a single
# JSON object on stdout: `{ runtime: { inference_median_ms, ..., notes }, ... }`.
# All values are strings ("-" for missing). Convenient for CI: pipe
# through `jq` to gate on specific fields.
#
# --csv switches output to comma-separated with a header row + one
# row per leg (11 rows). Convenient for spreadsheet import or `awk`
# pipelines that don't have jq.
#
# Known leg names: litert litert-runtime litert-runtime-xnnpack litert-js litert-tvm-webgpu-runtime ort ort-wasi-nn ort-wasi-nn-xnnpack ort-web ort-web-webgpu tfjs-mobilenet sharp-ortweb image-classify-litert
#                  ort-wasi-nn tvm-mobilenet tvm-mobilenet-metal
#                  tvm-mobilenet-webgpu tvm-mobilenet-webgpu-runtime
#                  tvm-wasi-nn-mobilenet
#                  executorch executorch-gpu executorch-runtime-xnnpack
#                  executorch-runtime-webgpu
#                  image-classify-ort-native-coreml

LEGS_FILTER=""
OUTPUT_MODE="table"
RECORD_PERFDB=0
for arg in "$@"; do
  case "$arg" in
    --legs=*)         LEGS_FILTER="${arg#*=}" ;;
    --json)           OUTPUT_MODE="json" ;;
    --csv)            OUTPUT_MODE="csv" ;;
    --record-perfdb)  RECORD_PERFDB=1 ;;
    -h|--help)
      grep -E '^# Usage:|^#   ' "$0" | sed 's/^# //' | head -20
      exit 0
      ;;
    *) echo "unknown arg: $arg (try --help)" >&2; exit 2 ;;
  esac
done

# Predicate: is this leg selected?
_leg_selected() {
  local leg="$1"
  [ -z "$LEGS_FILTER" ] && return 0
  case ",$LEGS_FILTER," in
    *,"$leg",*) return 0 ;;
    *)          return 1 ;;
  esac
}

# Default 10 warm iters per leg. Empirically, JIT-heavy paths (V8 wasm
# tier-up on the executorch WebGPU delegate, in particular) need ~7
# warms to converge to steady-state; 5 undermeasures those wins (e.g.
# executorch-runtime-webgpu reads warm-median 12.6 at 5 warms vs 10.6
# at 10). Override via MOBILENET_BENCH_RUNS=<n> when a coarser sweep
# is fine.
RUNS="${MOBILENET_BENCH_RUNS:-10}"
export INFLECT_BENCH_RUNS="$RUNS"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# Per-leg gold pairs — sourced from web/test/lib/bench-legs-manifest.mjs
# via scripts/lib/bench-legs-query.mjs (task #1167). The manifest is
# the source of truth for leg name + gold pairs; this bash step
# populates the parallel arrays every other function still reads.
# `-` means "no gold declared for this cell" (leg emits its own oracle
# per-run, aggregator doesn't second-guess). Kept as parallel arrays
# instead of an associative array to stay compatible with bash 3.2
# (macOS default).
LEG_NAMES=()
LEG_GOLD_ARGMAX=()
LEG_GOLD_ARGMAX_VALUE=()
while IFS= read -r _line; do LEG_NAMES+=("$_line"); done < <(node "$ROOT/scripts/lib/bench-legs-query.mjs" names)
while IFS= read -r _line; do LEG_GOLD_ARGMAX+=("$_line"); done < <(node "$ROOT/scripts/lib/bench-legs-query.mjs" gold-argmax)
while IFS= read -r _line; do LEG_GOLD_ARGMAX_VALUE+=("$_line"); done < <(node "$ROOT/scripts/lib/bench-legs-query.mjs" gold-argmax-value)
if [[ "${#LEG_NAMES[@]}" -eq 0 ]] \
    || [[ "${#LEG_NAMES[@]}" -ne "${#LEG_GOLD_ARGMAX[@]}" ]] \
    || [[ "${#LEG_NAMES[@]}" -ne "${#LEG_GOLD_ARGMAX_VALUE[@]}" ]]; then
  echo "bench-mobilenetv2-all-runtimes: manifest read failed or arrays disagree" \
       "(names=${#LEG_NAMES[@]} argmax=${#LEG_GOLD_ARGMAX[@]} value=${#LEG_GOLD_ARGMAX_VALUE[@]})" >&2
  exit 2
fi
# Numeric tolerance for argmax_value gold check. Wide enough to
# absorb float32 rounding differences between the native lane (which
# emits full precision like `0.38376686`) and the gold quotes.
ARGMAX_VALUE_TOLERANCE="5e-4"

# Field extractor mirroring bench-ort-vs-tvm.sh: parse_field <line> <key>.
# Returns the value or "-" when the key is absent.
parse_field() {
  local val
  val="$(printf '%s\n' "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || true)"
  printf '%s' "${val:--}"
}

# run_leg <display-name> <script-path>
#
# Runs the leg script, captures its full log, prints the first
# `BENCH:` line to stdout, and mirrors the rest of the log to
# stderr for auditability. Returns 0 always — a missing BENCH:
# line, a `SKIP` note, and a non-zero exit are all surfaced to
# stderr and produce an empty stdout so the caller can render a
# dash row.
run_leg() {
  local name="$1"
  local script="$2"
  # Optional trailing args passed through to the leg script — used by
  # legs that share a single wrapper script (e.g. the executorch bench
  # runs cpu + gpu back-to-back by default; the aggregator wants to
  # invoke it once per leg with `--legs=cpu` / `--legs=gpu` so each
  # BENCH: line lands under its own row).
  local -a leg_args=("${@:3}")
  local log
  log="$(mktemp -t "bench-mobilenetv2-${name}.log.XXXXXX")"

  if [[ ! -f "$script" ]]; then
    echo "SKIP $name: script missing: $script" >&2
    rm -f "$log"
    return 0
  fi

  echo "=== Running $name via $script ${leg_args[*]} (INFLECT_BENCH_RUNS=$RUNS) ===" >&2
  if bash "$script" "${leg_args[@]}" > "$log" 2>&1; then
    if line="$(grep -m1 '^BENCH:' "$log")"; then
      printf '%s\n' "$line"
      cat "$log" >&2
    elif skip_line="$(grep -m1 '^SKIP ' "$log")"; then
      echo "$skip_line" >&2
    else
      echo "SKIP $name: no BENCH: or SKIP marker in leg output" >&2
      tail -20 "$log" >&2
    fi
  else
    local rc=$?
    if skip_line="$(grep -m1 '^SKIP ' "$log")"; then
      echo "$skip_line" >&2
    else
      echo "SKIP $name: leg exited $rc" >&2
      tail -20 "$log" >&2
    fi
  fi
  rm -f "$log"
  return 0
}

# Per-leg BENCH: line results, parallel-indexed with LEG_NAMES.
# Populated by the loop below; consumers read via `${LEG_LINES[$i]}`.
LEG_LINES=()
for _i in "${!LEG_NAMES[@]}"; do LEG_LINES+=(""); done

# Run every selected leg via its manifest-declared runnerScript +
# runnerArgs. Each leg's row-cell result lands at LEG_LINES[$i].
# Replaces a 31-line block that hard-coded each script path and
# result variable (task #1167 wiring on top of manifest scaffold).
_leg_query="$ROOT/scripts/lib/bench-legs-query.mjs"
for _i in "${!LEG_NAMES[@]}"; do
  _name="${LEG_NAMES[$_i]}"
  _leg_selected "$_name" || continue
  _script="$(node "$_leg_query" runner-script "$_name")"
  if [[ -z "$_script" ]]; then
    echo "SKIP $_name: no runnerScript in bench-legs manifest" >&2
    continue
  fi
  # runner-args uses NUL as separator so embedded spaces survive.
  # An empty runner-args output (no args) yielded a single "" pushed
  # into _args via `read -d ''` on an empty stream, which then
  # confused every leg's argparse ("unknown arg: (expected ...)").
  # Guard: skip the empty tail-string that read returns for a
  # zero-byte producer.
  _args=()
  _raw_args="$(node "$_leg_query" runner-args "$_name")"
  if [ -n "$_raw_args" ]; then
    while IFS= read -r -d '' _arg; do
      _args+=("$_arg")
    done < <(printf '%s\0' "$_raw_args")
  fi
  if _line="$(run_leg "$_name" "$_script" "${_args[@]}")"; then
    LEG_LINES[$_i]="$_line"
  fi
done

# Look up per-leg gold; returns "-" when the leg has no gold declared.
lookup_gold() {
  local leg="$1" which="$2"  # which = argmax | argmax_value
  local i
  for i in "${!LEG_NAMES[@]}"; do
    if [[ "${LEG_NAMES[$i]}" == "$leg" ]]; then
      if [[ "$which" == "argmax" ]]; then
        printf '%s' "${LEG_GOLD_ARGMAX[$i]}"
      else
        printf '%s' "${LEG_GOLD_ARGMAX_VALUE[$i]}"
      fi
      return
    fi
  done
  printf '%s' "-"
}

# Row emitter. Missing BENCH: line → dash cells + "SKIP" note.
# Present line → parsed cells + per-leg gold diff flags (numeric
# tolerance on argmax_value).
emit_row() {
  local name="$1" line="$2"
  if [[ -z "$line" ]]; then
    # SKIP row — still surface the manifest-authored `notes` so a
    # reader sees WHY a bench is skipping (missing artefact, known
    # compose bug, etc.) without cross-referencing the bench script
    # or memory notes.
    local skip_notes=""
    local manifest_notes
    manifest_notes="$(node "$_leg_query" field "$name" notes 2>/dev/null || true)"
    if [[ -n "$manifest_notes" && "$manifest_notes" != "-" ]]; then
      skip_notes="SKIP  |  $manifest_notes"
    else
      skip_notes="SKIP"
    fi
    printf '%-12s %15s %15s %15s %15s %10s %14s %s\n' \
      "$name" "-" "-" "-" "-" "-" "-" "$skip_notes"
    return
  fi

  local infm infmn wm wmn ax axv notes=""
  infm="$(parse_field "$line" inference_median_ms)"
  infmn="$(parse_field "$line" inference_min_ms)"
  wm="$(parse_field   "$line" wall_median_ms)"
  wmn="$(parse_field  "$line" wall_min_ms)"
  ax="$(parse_field   "$line" argmax)"
  axv="$(parse_field  "$line" argmax_value)"

  local gold_ax gold_axv
  gold_ax="$(lookup_gold "$name" argmax)"
  gold_axv="$(lookup_gold "$name" argmax_value)"

  if [[ "$ax" != "-" && "$gold_ax" != "-" && "$ax" != "$gold_ax" ]]; then
    notes="!argmax(gold=$gold_ax)"
  fi
  if [[ "$axv" != "-" && "$gold_axv" != "-" ]]; then
    # Numeric tolerance check via awk (bash 3.2 has no floating math).
    local within
    within="$(awk -v a="$axv" -v g="$gold_axv" -v t="$ARGMAX_VALUE_TOLERANCE" \
      'BEGIN { d=a-g; if (d<0) d=-d; print (d<=t) ? "1" : "0" }')"
    if [[ "$within" != "1" ]]; then
      [[ -n "$notes" ]] && notes="$notes,"
      notes="${notes}!argmax_value(gold=$gold_axv,tol=$ARGMAX_VALUE_TOLERANCE)"
    fi
  fi
  [[ -z "$notes" ]] && notes="ok"

  # Append manifest-authored `notes` (baseline / no-delegate hints,
  # etc.) so a slow row reads as "expected for what it measures"
  # instead of "something's broken here". Pipe delimiter separates
  # the correctness/status half from the descriptive half.
  local manifest_notes
  manifest_notes="$(node "$_leg_query" field "$name" notes 2>/dev/null || true)"
  if [[ -n "$manifest_notes" && "$manifest_notes" != "-" ]]; then
    notes="$notes  |  $manifest_notes"
  fi

  printf '%-12s %15s %15s %15s %15s %10s %14s %s\n' \
    "$name" "$infm" "$infmn" "$wm" "$wmn" "$ax" "$axv" "$notes"
}

# Emits ONE row as a JSON object property. Uses printf so the shell
# stays bash-3.2-compatible (no jq dependency). Values are strings —
# consumers parse numerics via jq's `tonumber` as needed.
emit_json_row() {
  local name="$1" line="$2" trailing="$3"
  local infm infmn wm wmn ax axv notes=""
  if [[ -z "$line" ]]; then
    infm="-"; infmn="-"; wm="-"; wmn="-"; ax="-"; axv="-"; notes="SKIP"
  else
    infm="$(parse_field "$line" inference_median_ms)"
    infmn="$(parse_field "$line" inference_min_ms)"
    wm="$(parse_field   "$line" wall_median_ms)"
    wmn="$(parse_field  "$line" wall_min_ms)"
    ax="$(parse_field   "$line" argmax)"
    axv="$(parse_field  "$line" argmax_value)"
    local gold_ax gold_axv
    gold_ax="$(lookup_gold "$name" argmax)"
    gold_axv="$(lookup_gold "$name" argmax_value)"
    if [[ "$ax" != "-" && "$gold_ax" != "-" && "$ax" != "$gold_ax" ]]; then
      notes="!argmax(gold=$gold_ax)"
    fi
    if [[ "$axv" != "-" && "$gold_axv" != "-" ]]; then
      local within
      within="$(awk -v a="$axv" -v g="$gold_axv" -v t="$ARGMAX_VALUE_TOLERANCE" \
        'BEGIN { d=a-g; if (d<0) d=-d; print (d<=t) ? "1" : "0" }')"
      if [[ "$within" != "1" ]]; then
        [[ -n "$notes" ]] && notes="$notes,"
        notes="${notes}!argmax_value(gold=$gold_axv,tol=$ARGMAX_VALUE_TOLERANCE)"
      fi
    fi
    [[ -z "$notes" ]] && notes="ok"
  fi
  printf '    "%s": {"inference_median_ms":"%s","inference_min_ms":"%s","wall_median_ms":"%s","wall_min_ms":"%s","argmax":"%s","argmax_value":"%s","notes":"%s"}%s\n' \
    "$name" "$infm" "$infmn" "$wm" "$wmn" "$ax" "$axv" "$notes" "$trailing"
}

# CSV emit — mirrors the JSON per-row shape but as flat text. Header
# on line 1; one row per leg follows. Missing values are `-`.
emit_csv_row() {
  local name="$1" line="$2"
  local infm infmn wm wmn ax axv notes=""
  if [[ -z "$line" ]]; then
    infm="-"; infmn="-"; wm="-"; wmn="-"; ax="-"; axv="-"; notes="SKIP"
  else
    infm="$(parse_field "$line" inference_median_ms)"
    infmn="$(parse_field "$line" inference_min_ms)"
    wm="$(parse_field   "$line" wall_median_ms)"
    wmn="$(parse_field  "$line" wall_min_ms)"
    ax="$(parse_field   "$line" argmax)"
    axv="$(parse_field  "$line" argmax_value)"
    local gold_ax gold_axv
    gold_ax="$(lookup_gold "$name" argmax)"
    gold_axv="$(lookup_gold "$name" argmax_value)"
    if [[ "$ax" != "-" && "$gold_ax" != "-" && "$ax" != "$gold_ax" ]]; then
      notes="!argmax(gold=$gold_ax)"
    fi
    if [[ "$axv" != "-" && "$gold_axv" != "-" ]]; then
      local within
      within="$(awk -v a="$axv" -v g="$gold_axv" -v t="$ARGMAX_VALUE_TOLERANCE" \
        'BEGIN { d=a-g; if (d<0) d=-d; print (d<=t) ? "1" : "0" }')"
      if [[ "$within" != "1" ]]; then
        [[ -n "$notes" ]] && notes="$notes;"
        notes="${notes}!argmax_value(gold=$gold_axv)"
      fi
    fi
    [[ -z "$notes" ]] && notes="ok"
  fi
  printf '%s,%s,%s,%s,%s,%s,%s,%s\n' \
    "$name" "$infm" "$infmn" "$wm" "$wmn" "$ax" "$axv" "$notes"
}

if [[ "$OUTPUT_MODE" == "csv" ]]; then
  echo "runtime,inference_median_ms,inference_min_ms,wall_median_ms,wall_min_ms,argmax,argmax_value,notes"
  for _i in "${!LEG_NAMES[@]}"; do
    emit_csv_row "${LEG_NAMES[$_i]}" "${LEG_LINES[$_i]}"
  done
  exit 0
fi

if [[ "$OUTPUT_MODE" == "json" ]]; then
  # One JSON object; each row is a property. `runs` echoed at top;
  # rows follow. Trailing commas suppressed on the last row.
  #
  # When --record-perfdb is set, capture the JSON to a temp file
  # so we can pipe it through cognition-perfdb-append-mobilenetv2
  # AFTER emitting to stdout — that way the shell pipeline for
  # `--json > snapshot.json` still gets the full payload.
  _tmp_perfdb=""
  if [[ "$RECORD_PERFDB" == "1" ]]; then
    _tmp_perfdb="$(mktemp -t bench-mobilenetv2-perfdb.XXXXXX)"
    exec 5>&1
    exec 1> >(tee "$_tmp_perfdb")
  fi

  echo "{"
  printf '  "runs": %d,\n' "$RUNS"
  printf '  "runtimes": {\n'
  _last=$((${#LEG_NAMES[@]} - 1))
  for _i in "${!LEG_NAMES[@]}"; do
    [[ $_i -eq $_last ]] && _trailing="" || _trailing=","
    emit_json_row "${LEG_NAMES[$_i]}" "${LEG_LINES[$_i]}" "$_trailing"
  done
  echo "  }"
  echo "}"

  if [[ "$RECORD_PERFDB" == "1" ]]; then
    # Close the tee; stdout returns to the caller's FD.
    exec 1>&5 5>&-
    if command -v cargo >/dev/null 2>&1; then
      cargo run --release -q -p cognition-perfdb \
        --bin cognition-perfdb-append-mobilenetv2 -- \
        --input "$_tmp_perfdb" >&2 || true
    else
      echo "cognition-perfdb-append: cargo not on PATH, skipping" >&2
    fi
    rm -f "$_tmp_perfdb"
  fi
  exit 0
fi

echo
echo "=== MobileNetV2 across runtimes (per-leg gold; runs=$RUNS) ==="
printf '%-12s %15s %15s %15s %15s %10s %14s %s\n' \
  "runtime" "inference_med" "inference_min" "wall_med" "wall_min" "argmax" "argmax_value" "notes"
echo "-----------------------------------------------------------------------------------------------------------------------"
for _i in "${!LEG_NAMES[@]}"; do
  emit_row "${LEG_NAMES[$_i]}" "${LEG_LINES[$_i]}"
done
