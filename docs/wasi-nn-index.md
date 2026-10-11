# wasi:nn native-lane docs index

Reading order for the docs generated during the wasi:nn trilateral+
work (2026-08-27 → 2026-08-29). Group by intent, not filename.

## Start here (tutorial)

- **[getting-started-image-classify.md](getting-started-image-classify.md)**
  Cold-start walkthrough — install prereqs, clone peer trees, build
  runtime libs, run each lane, try real ImageNet mode, try the
  batch API. Read this first if you've never run the trilateral+.

## Architecture (reference)

- **[wasi-nn-native-lanes.md](wasi-nn-native-lanes.md)**
  The four native lanes (LiteRT / ExecuTorch / ORT / TVM), how they
  compose, what shares vs what differs, cross-lane numbers.
- **[wasi-nn-native-host-cookbook.md](wasi-nn-native-host-cookbook.md)**
  How to add a fifth wasi:nn primitive — four moving parts (primitive
  crate, satisfier component, compose recipe, bench driver), the
  input-name-by-encoding dispatch table, the "why one binary" tradeoff.

## Perf

- **[adopt-vs-native-decomposition.md](adopt-vs-native-decomposition.md)**
  Per-phase STEP= timings decomposing the ~15× adopt-vs-native gap;
  attribution corrected 2026-08-28 (wasm-vs-native LiteRT substrate,
  not JS crossing).
- **[image-classify-cache-correction.md](image-classify-cache-correction.md)**
  Honest reset of the earlier "4-11× warm speedup" claim — the
  per-instance graph cache is a bulk-inference win only, not
  single-shot.
- **[adopt-runtime-guest-perf-triage.md](adopt-runtime-guest-perf-triage.md)**
  Wasm-cm runtime-guest HEAD vs cc152c0 pinned — HEAD is 99.7 ms
  faster on median-of-mins; earlier "regression" was load noise.
- **[adopt-runtime-guest-perf-triage-tag26.md](adopt-runtime-guest-perf-triage-tag26.md)**
  JS-side TAG_LIST_F32_VIEW encoder A/B (3 alternating rounds, 86.5
  ms median win); paired-comparison discipline captured for future
  perf claims.
- **[adopt-ort-native-cold-path-noop.md](adopt-ort-native-cold-path-noop.md)**
  ORT cold-path investigation ended as no-op — wasmtime code cache
  hurts this workload; the 782 ms earlier flag was measurement noise.

## Workload lanes

- **[wasi-nn-embed-lane.md](wasi-nn-embed-lane.md)**
  Text-embed sibling of the image-classify lanes — e5-small-v2
  through `wasi-nn-embed-smoke` + `wasi-nn-native-host` + ORT.
  Aggregator wires embed-ort-native live plus embed-litert-native /
  embed-executorch-native SKIP slots for cross-lane exports.

## Correctness / Validation

- **[wasi-nn-real-image-validation.md](wasi-nn-real-image-validation.md)**
  6 real ImageNet fixtures × 3 live native lanes = trilateral+
  agreement (LiteRT 6/6, ExecuTorch 6/6, ORT 5/6). Runtime-aware
  preprocessing dispatch table.
- **[wasmos-image-libvips-parity.md](wasmos-image-libvips-parity.md)**
  image-crate vs libvips backend sweep — 6/6 argmax agreement;
  <1% argmax_value divergence from Lanczos3 kernel differences.

## Reproducibility

- **[bench-reproducibility.md](bench-reproducibility.md)**
  Env var reference table + peer tree layout + fixture bootstrap
  order. Use this once `getting-started-image-classify.md` has been
  worked through once.

## Blocked / scoped follow-ons

- **[wasi-nn-tvm-native-block.md](wasi-nn-tvm-native-block.md)**
  Image-classify-tvm-native lane blocked at TVM C++ dlopen — three
  next-investigator hypotheses (lldb, TVMFuncListGlobalNames,
  Linux repro).
- **[wasi-nn-litert-webgpu-scoping.md](wasi-nn-litert-webgpu-scoping.md)**
  Three paths for a wasm-adoptable LiteRT WebGPU lane. Path (A)
  compile pipeline landed
  ([scripts/tvm-compile-litert-mobilenet-webgpu.py](../scripts/tvm-compile-litert-mobilenet-webgpu.py));
  row wiring blocked on `--skip-wit-component` loader-build issue.

## Related outside this doc cluster

- **`docs/host-executorch-runtime-plan.md`** — executorch-runtime-native
  design + backend link discipline (§7 item 4-6 landed the
  optimized_portable_kernels + XNNPACK + CoreML linkage).
- **`docs/tvm-tiered-vm-integration-plan.md`** — Tiered-VM (tvm-wasm,
  NOT Apache TVM) integration; `wasmos-host-primitives-w48::tvm::
  add_tvm_runtime_to_linker_with_tiered_vm` variant.

---

## The one-line story

The trilateral+ is: **one wasmtime host binary** (`wasi-nn-native-host`)
serving **four wasi:nn primitives** (LiteRT + ExecuTorch + ORT + TVM)
+ **one image seam** (`wasmos:image`) so a real image classifier
runs end-to-end natively without a Node/browser runtime — the same
composed artifact any adopt-mode row uses, minus the wasm-vs-native
substrate cost.
