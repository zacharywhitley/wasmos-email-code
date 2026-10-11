# MobileNetV2 aggregator snapshot — 2026-09-22

A steady-state cross-runtime perf snapshot after the 2026-09-21 →
2026-09-22 arc.  Run via
`scripts/bench-mobilenetv2-all-runtimes.sh` at the new 10-warm
default (`9e607a9`); every LIVE row is reproducible in the current
tree.  This document is a citable "here's where we are" reference
for the next perf discussion.


## Session arc

Six commits landed on `cognition/main` (b4aad45 landed on
`wasmos/main` and `executorch-wasm/main` peers via 29939b22 +
acd792d respectively, all in the [[dispatch-configured-perf-lever-wip]]
arc):

- **5522a0b** `feat(webgpu-host): route compute-pass-encoder.dispatch-configured` —
  Client-side plumbing for the new browser:webgpu@0.9 additive verb
  that fuses `set-pipeline + set-bind-group(0, g, []) +
  dispatch-workgroups` into one host trap.  Companion to the outer
  `device.dispatch-compute-one` verb landed earlier for ORT/TVM.
- **9e607a9** `chore(bench): raise default warm iters 5 -> 10` —
  JIT-heavy paths (executorch WebGPU delegate especially) need ~7
  warms for V8 tier-up to stabilize; 5-warm default was
  V8-truncated on those legs and under-measured the fused-verb win.
- **b4aad45** `fix(litert-runtime-native): link litert-webgpu-delegate ffi symbols` —
  Six aggregator rows were SKIP-ing with a genuine linker error
  (`Undefined symbols: _litert_wgsl_compile_op`).  The C archive
  linked at LITERT_WEBGPU_DELEGATE_LIB_DIR referenced Rust FFI
  functions from the sibling delegate crate that rustc's DCE was
  stripping.  Added the missing dep + a `#[cfg(litert_linked,
  litert_webgpu_linked)]`-gated keep-alive `use`.
- **1b3bc17** `feat(bench-manifest): update image-classify-*-native notes with live baselines`
- **9279808** `feat(bench-manifest): update remaining native SKIP rows with live baselines`
- **d86a60f** `fix(bench/tvm-webgpu-direct): wire dispatch-compute-one in legacy shim` —
  The direct wasm-loader bench (`bench-tvm-mobilenet-webgpu.sh`)
  uses a legacy `makeBrowserWebGpuImports` factory in
  `web/test/_webgpu-shim.mjs` that never picked up the fused verb
  when it landed elsewhere.  Wired.

Two peer commits:

- **wasmos 29939b22** — `feat(browser-webgpu): add
  compute-pass-encoder.dispatch-configured verb` (source of truth
  for the WIT surface).
- **executorch-wasm acd792d** — `feat(wasi-dawn-shim): fuse per-pass
  dispatch triple via dispatch-configured` (state machine in
  `webgpu_impl.c` that buffers set-pipeline and set-bind-group
  calls, emits the fused verb on dispatch when the pattern matches,
  falls back per-verb otherwise).


## Ledger

Numbers are per-leg via `INFLECT_BENCH_RUNS=10` (aggregator
default).  For rows with wide subprocess-init variance the
warm-min tracks steady-state better than warm-median.

### Fastest paths (< 20 ms warm-median)

| Row | warm_median | warm_min | Notes |
|-----|------------:|---------:|-------|
| executorch-native-gpu | 0.88 | 0.58 | CoreML delegate; native ATen dispatch through the ExecuTorch runtime |
| executorch-native-cpu | 3.49 | 3.25 | Portable kernels, no delegate |
| openvino-native | 3.84 | 2.34 | Apple M2 CPU inference through brew OpenVINO 2026.3.1_1 |
| ort-web-webgpu | 4.30 | 4.30 | ONNX Runtime Web with WebGPU EP in Node |
| **image-classify-executorch-native** | **10.00** | **8.40** | Fastest native image-classify — beats ORT + LiteRT variants |
| **executorch-runtime-webgpu** | **9.50** | **9.30** | Component-model executorch WebGPU adopt lane via wasi-dawn-shim. **The dispatch-configured verb win visible here: 12.6 → 10.6 → 9.5 as warm iters go 5 → 10** |
| executorch-runtime-xnnpack | 13.0 | 13.0 | Component-model executorch XNNPACK adopt lane |
| image-classify-litert-native | 12.6 | 12.2 | LiteRT C API through wasi-nn seam |
| image-classify-ort-native-coreml | 15.9 | 15.5 | ORT + CoreML EP — ~12% edge over no-delegate |
| tvm-mobilenet-webgpu-runtime | 17.2 | 15.2 | Component-model TVM Relax VM through wasi-dawn-shim |
| image-classify-ort-native | 17.9 | 17.4 | No-delegate ORT baseline |
| image-classify-ort-native-xnnpack | 18.0 | 17.6 | ORT + XNNPACK — ~= no-delegate |
| litert-tvm-webgpu-runtime | 19.4 | 17.4 | LiteRT → TVM WebGPU pipeline |

### Mid-band paths (20-100 ms)

| Row | warm_median | warm_min | Notes |
|-----|------------:|---------:|-------|
| tfjs-mobilenet-node | 21.1 | 19.9 | TensorFlow.js WebGL |
| litert-js-node | 26.1 | 25.5 | LiteRT.js browser lane |
| ort-web-node | 40.8 | 39.5 | ONNX Runtime Web WASM EP (no WebGPU) |
| sharp-ortweb-node | 44.7 | 42.9 | sharp preproc + ort-web |
| litert-native-cpu | 45.25 | 43.40 | LiteRT C API build (cpu delegate) |
| litert-native-xnnpack | 46.20 | 45.80 | ~= cpu leg — XNNPACK likely already active via C API defaults |
| litert (static wasm) | 54.10 | 53.80 | wasmtime static-composed |
| litert-runtime-xnnpack | 82.3 | 80.6 | XNNPACK delegate; **~5.5× faster than the no-delegate wasm interpretation lane** |
| **litert-webgpu-plugin** | **~69.5** | **~64** | Cognition-authored WebGPU delegate — E.b→E.k arc landed 197 → ~70 ms warm-median (~65% cut), warm-min 61-67 ms; **beats the ~81 ms CPU baseline**.  Numbers from commit `ac8f01b` (E.i cache static weights) 3-run bench; E.j shared-device (`54e3dfa`) + E.k Add-into-Conv fusion (`5fe88f0`) preserve argmax=795, warm-median gains within the run-to-run variance floor (see `docs/perf/ort-fork-jspi-variance-floor.md`).  Session-cold: 24.9 ms → 0 ms after E.j |

### Slow paths (> 100 ms — annotated in manifest)

| Row | warm_median | warm_min | Reason |
|-----|------------:|---------:|--------|
| ort (native fork) | 158.0 | 148.5 | ORT-wasm fork's per-kernel WebGPU EP through JSPI |
| ort-wasm-mobilenetv2-node-jspi | 158.0 | 148.5 | Same fork, direct wasm-side driver |
| tvm-mobilenet-native | 271.03 | 267.92 | CPU-only TVM Relax VM native — no GPU |
| tvm-wasi-nn-mobilenet | 288.0 | 282.5 | CPU-only Relax VM through wasi:nn seam |
| tvm-mobilenet-webgpu (direct) | 306.3 | 256.6 | Direct wasm loader — spawns Node subprocess per iter, cold WebGPU init every iter |
| litert-static-cpu | 432.10 | 429.30 | LiteRT wasm-CPU-interpretation, no delegate |
| litert-runtime | 451.4 | 444.2 | Same shape as static-cpu but through the runtime component |
| litert-runtime-cpu-node | 451.4 | 444.2 | CPU-baseline no-delegate — compare vs litert-runtime-xnnpack for the 5.5× accelerated path |
| image-classify-tvm-native | 566.2 | 552.6 | CPU-only Relax VM — 35× slower than tvm-mobilenet-webgpu-runtime (which uses the WebGPU codegen path) |
| image-classify-litert (wasm) | 572.8 | 569.8 | End-to-end image-classify (preproc + LiteRT CPU-baseline in wasm) |
| wasi-nn-image-classify-litert-node | 572.8 | 569.8 | Same shape |

### Remaining SKIPs (structural / upstream)

| Row | Reason |
|-----|--------|
| ort-wasi-nn | slice-2b bug in wasmos-compose synthesized_unions ([[compose_wasi_io_streams_026_skew]]) |
| ort-wasi-nn-xnnpack | same slice-2b bug |
| tvm-mobilenet-metal | needs apache-tvm python + Metal device |


## Observations from the ledger

1. **Executorch's native ATen dispatch is quietly winning at the
   native image-classify tier.**  `image-classify-executorch-native`
   at **8.4 ms warm-min** beats `image-classify-ort-native` (17.4)
   and `image-classify-litert-native` (12.2) with the same panda
   fixture through the same shared wasi-nn-native-host binary.  The
   gap is portable-kernels-vs-C-API-invocation, not GPU tricks —
   this is a CPU MobileNetV2 through the ExecuTorch runtime's
   AOT-inlined kernel dispatch.

2. **The `-runtime` component-model adopt lanes are within striking
   distance of native.**  `executorch-runtime-webgpu` at 9.5 /
   9.3 ms sits within 15% of the native leg (8.4 min).  For a
   wasm-encapsulated WebGPU pipeline that pays every JSPI crossing
   through wit-js-bindgen, that's a real win for the fused-verb
   arc.

3. **XNNPACK is a no-op on stack-optimized native runtimes for
   MobileNetV2.**  `image-classify-ort-native-xnnpack` (18.0 med)
   vs `image-classify-ort-native` (17.9) — noise.
   `litert-native-xnnpack` (46.2) vs `litert-native-cpu` (45.3) —
   also noise.  The XNNPACK edge only shows on the wasm
   interpretation lane: `litert-runtime-xnnpack` (82.3) vs
   `litert-runtime` (451.4) is **5.5×**, because there XNNPACK's
   hand-tuned kernels are competing against interpreted portable
   kernels, not the runtime's native default.

4. **CoreML gives a modest ORT edge.**  `image-classify-ort-native-
   coreml` (15.9 median) vs no-delegate ORT (17.9) is ~12%.  Real
   but not the delegate story people expect from Apple silicon —
   MobileNetV2 is small enough that Metal roundtrip dominates.

5. **The CPU-only Relax VM tax is real and consistent.**
   `image-classify-tvm-native` at 566 ms and `tvm-wasi-nn-mobilenet`
   at 288 ms confirm what the WebGPU-runtime variants (17.2 ms)
   already showed: **TVM's CPU codegen for MobileNetV2 is 20-35×
   slower than its WebGPU codegen** on this hardware.  The right
   lane for any TVM path is WebGPU whenever the target supports it.

6. **`ort-web-webgpu` at 4.3 ms** is the fastest browser lane in
   the entire ledger.  ONNX Runtime Web's WebGPU EP running through
   direct JS bindings (no WIT crossings) is the reference target
   the fork lane is chasing; the fork's `-runtime-webgpu` variant
   is now within 2.2× at 9.5 ms after this session's landings.


## Reproducing

Two-node warmup is enough for the fastest paths but hides
JIT tier-up on JS-heavy legs.  For steady-state numbers:

```
cd ~/git/cognition
scripts/bench-mobilenetv2-all-runtimes.sh
```

`INFLECT_BENCH_RUNS` (per-leg) or `MOBILENET_BENCH_RUNS`
(aggregator) both take integers.  For a quick sweep pass
`MOBILENET_BENCH_RUNS=3`; for a low-noise measurement pass
`MOBILENET_BENCH_RUNS=20`.

Workstation-env-gated legs need `LITERT_LIB_DIR` and
`EXECUTORCH_RS_EXECUTORCH_LIB_DIR` set — `scripts/setup-env.sh`
auto-discovers them from `~/git/LiteRT/cmake_build_c_api` and
`~/git/executorch/pip-out/…` respectively.


## Related memory

- [[dispatch_configured_perf_lever_wip]] — the fused-inner-triple
  verb arc, with same-backend A/B measurements.
- [[ort_fork_fused_dispatch_verb]] — the outer-fuse verb arc
  (device.dispatch-compute-one) that this arc complements.
- [[batched_dispatch_stage_a_stage_b_attempt]] — the retired
  batched-dispatch lever; fusion, not batching, is the pattern.
