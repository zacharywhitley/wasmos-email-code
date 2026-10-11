// MobileNetV2 bench-matrix leg manifest — task #1167.
//
// Today's `bench-mobilenetv2-all-runtimes.sh` USED TO carry the
// LEG_NAMES + LEG_GOLD_ARGMAX + LEG_GOLD_ARGMAX_VALUE parallel arrays
// inline, plus a 31-line `if _leg_selected X && line=$(run_leg X ...)`
// block hard-coding each leg's runner script. This module + its CLI
// sibling (`scripts/lib/bench-legs-query.mjs`) is now the source of
// truth: the aggregator populates every LEG_* array from the manifest
// at startup.
//
// The manifest is the DATA half of the migration to the boring
// engine WIT (wit/spec/inference-engine.wit, task #1165). A single
// generic driver (task #1167 follow-on) reads a row and:
//   1. Resolves `composed` to a .wasm through the runtime pipeline
//      (or the native adapter, when composed is empty).
//   2. `load(model = modelTri, request = capabilityRequest)` against
//      the inference-engine interface the adapter exports.
//   3. Optionally diffs `executable.capabilities()` against
//      `capabilityExpected` (the silent-degradation guard, AD-2).
//   4. Runs the classify loop and emits the BENCH: line.
//
// Rows without `imageArgmax` are informational-only legs whose oracle
// is emitted per-run (matching today's `-` gold cells).
//
// ── Row schema ─────────────────────────────────────────────────
//
//   name                — short leg id (matches LEG_NAMES today)
//   engine              — adapter kind:
//                         "ort" | "tvm" | "litert" | "executorch"
//                         | "openvino" | "web-runtime"
//   composed            — path to the composed .wasm, or "" for
//                         native / non-wasm legs
//   modelTri            — TRI of the model to load
//   imageTri            — TRI of the classify input
//   imageArgmax         — expected argmax, or null when the leg
//                         emits its own per-run oracle
//   imageArgmaxValue    — expected raw output at the argmax
//                         position, or null. STRING when preserving
//                         a trailing zero matters for the aggregator's
//                         failure-message text (bash consumers coerce
//                         via awk numeric compare with a tolerance).
//   capabilityRequest   — record passed to load(request)
//   capabilityExpected  — record diffed against
//                         executable.capabilities() to catch silent
//                         degradation (null = skip diff)
//   runnerScript        — path (relative to repo root) of the bash
//                         wrapper this leg runs today; the aggregator
//                         invokes `bash <runnerScript> [runnerArgs]`.
//   runnerArgs          — extra args threaded through to the runner.
//                         Used by shared-runner legs (executorch cpu
//                         + gpu, litert-native cpu + xnnpack).
//
// ── Migration policy ───────────────────────────────────────────
//
//   * The 31 legs listed here match LEG_NAMES verbatim.
//   * `capabilityExpected` is populated ONLY for legs where a
//     specific delegate needs enforcing (WebGPU legs, XNNPACK
//     legs). Every other leg leaves it null and the driver skips
//     the diff.
//   * `composed` paths are placeholders — the plumbing that
//     resolves them to actual composed .wasm blobs (or `model://`
//     cache lookups) is the driver's job, not this manifest's.
//   * `runnerScript` is the CURRENT bash wrapper. Once
//     inference-engine adapters ship, a row becomes generic-driver
//     capable and `runnerScript` becomes optional.
//
// Related: docs/spec/cognition-tri.md, memory
// [[boring_engine_api_direction]] (2026-09-11).

const _mkLeg = ({
  name,
  engine,
  composed = '',
  modelTri,
  imageTri,
  imageArgmax = null,
  imageArgmaxValue = null,
  capabilityRequest = null,
  capabilityExpected = null,
  runnerScript,
  runnerArgs = [],
  // Free-text annotation the aggregator can surface in an extra
  // column so a reader sees WHY a row is slow without cross-
  // referencing bench-script headers. Use for baseline / no-delegate
  // rows so their 400-600ms medians read as "expected for the
  // baseline it measures" instead of "something's broken here".
  // Convention: leave null on primary/fast rows, populate on
  // baseline-comparison rows with a hint that names the fast
  // sibling to compare against.
  notes = null,
}) => ({
  name,
  engine,
  composed,
  modelTri,
  imageTri,
  imageArgmax,
  imageArgmaxValue,
  capabilityRequest,
  capabilityExpected,
  runnerScript,
  runnerArgs,
  notes,
});

export const legs = [
  // ── LiteRT family ────────────────────────────────────────────
  _mkLeg({
    name: 'litert',
    engine: 'litert',
    composed: 'web/public/runtime/litert-mobilenet.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    runnerScript: 'scripts/bench-wasi-nn-litert-static-xnnpack.sh',
  }),
  _mkLeg({
    name: 'litert-native-cpu',
    engine: 'litert',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    capabilityRequest: { device: 'cpu' },
    capabilityExpected: { device: 'cpu' },
    runnerScript: 'scripts/bench-wasi-nn-litert-cpu.sh',
    runnerArgs: ['--legs=cpu'],
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR is set (setup-env.sh auto-discovers $HOME/git/LiteRT/cmake_build_c_api), else SKIP. Baseline: warm-median ~45.3 ms, warm-min ~43.4 ms',
  }),
  _mkLeg({
    name: 'litert-native-xnnpack',
    engine: 'litert',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    capabilityRequest: { device: 'cpu', delegate: 'xnnpack' },
    capabilityExpected: { delegate: 'xnnpack' },
    runnerScript: 'scripts/bench-wasi-nn-litert-cpu.sh',
    runnerArgs: ['--legs=xnnpack'],
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR is set (setup-env.sh auto-discovers), else SKIP. XNNPACK delegate provided by the LiteRT C API build itself. Baseline: warm-median ~46.2 ms, warm-min ~45.8 ms — within noise of the cpu leg, which suggests XNNPACK acceleration is already active at the cpu level via the C API bindings',
  }),
  _mkLeg({
    name: 'litert-static-cpu',
    engine: 'litert',
    composed: 'web/public/runtime/litert-static.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3837733,
    runnerScript: 'scripts/bench-wasi-nn-litert-static-cpu.sh',
  }),
  _mkLeg({
    name: 'litert-runtime',
    engine: 'litert',
    composed: 'web/public/runtime/litert-runtime.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    runnerScript: 'scripts/bench-runtime-wasi-nn-litert-cpu.sh',
    notes: 'CPU-baseline (no delegate) — compare vs litert-runtime-xnnpack for the 6.3x accelerated path',
  }),
  _mkLeg({
    name: 'litert-runtime-xnnpack',
    engine: 'litert',
    composed: 'web/public/runtime/litert-runtime-xnnpack.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    capabilityRequest: { delegate: 'xnnpack' },
    capabilityExpected: { delegate: 'xnnpack' },
    runnerScript: 'scripts/bench-runtime-wasi-nn-litert-xnnpack.sh',
  }),
  _mkLeg({
    name: 'litert-js',
    engine: 'web-runtime',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    runnerScript: 'scripts/bench-litert-js.sh',
  }),
  _mkLeg({
    name: 'litert-tvm-webgpu-runtime',
    engine: 'tvm',
    // The compose flow (`TVM_LOADER_VARIANT=litert bash
    // scripts/compose-tvm-mobilenet-webgpu-runtime.sh`) publishes
    // its output as `tvm-mobilenet-webgpu-litert.runtime.wasm` —
    // the manifest's earlier `litert-tvm-webgpu.runtime.wasm`
    // guess pre-dated that flow rename and silently mis-flagged
    // this leg as SKIP even when the actual artefact was on disk
    // (verified: `bash scripts/bench-runtime-litert-tvm-mobilenet-
    // webgpu.sh` runs standalone at warm p50 17.4 ms).
    composed: 'web/public/runtime/tvm-mobilenet-webgpu-litert.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm-webgpu@sha256:mobilenet-v2-tvm-webgpu',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 819,
    capabilityRequest: { device: 'webgpu' },
    capabilityExpected: { device: 'webgpu' },
    runnerScript: 'scripts/bench-runtime-litert-tvm-mobilenet-webgpu.sh',
  }),
  _mkLeg({
    name: 'litert-webgpu-plugin',
    engine: 'litert',
    composed: 'web/public/runtime/litert-webgpu-plugin.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 795,
    imageArgmaxValue: 0.3838,
    // AD-2 example — the classic silent-degradation guard. Without
    // the `delegate-nodes-nonzero` check, this row silently falls
    // back to CPU and looks green.
    capabilityRequest: { delegate: 'webgpu' },
    capabilityExpected: { delegate: 'webgpu', 'delegate-nodes-nonzero': 'true' },
    runnerScript: 'scripts/bench-wasi-nn-litert-webgpu-plugin.sh',
    notes: 'LIVE 2026-09-22 through real WebGPU dispatch via Rust wgpu bridge (roadmap §3 Phase E). Current: warm-median ~68.5 ms, warm-min ~60.7 ms, argmax=795 (matches CPU gold). Post E.b→E.f arc — Conv2D + DepthwiseConv2D + Pool2D + FullyConnected + Softmax + Reshape all claimed with fused activations + batched dispatch + Reshape aliasing. Cumulative from Conv-only baseline: 197→68.5 ms (~65% cut). Still ~1.5× slower than the ~44.7 ms native-litert-cpu baseline on Apple Silicon because our WGSL is naive one-thread-per-output vs the peer runtimes (tvm-mobilenet-webgpu-runtime ~18 ms, ort-web-webgpu ~8 ms) that ship hand-tuned tiled kernels with subgroup ops.',
  }),

  // ── ORT family ───────────────────────────────────────────────
  _mkLeg({
    name: 'ort',
    engine: 'ort',
    composed: 'web/public/runtime/ort-mobilenet.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    runnerScript: 'scripts/bench-ort-wasm-mobilenetv2-node.sh',
  }),
  _mkLeg({
    name: 'ort-wasi-nn',
    engine: 'ort',
    composed: 'web/public/runtime/wasi-nn-ort-mobilenet.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    runnerScript: 'scripts/bench-wasi-nn-ort-webgpu.sh',
    notes: 'SKIP blocked on wasmos-compose slice-2b bug (native_v2 pass-4 wrapper: "unknown type 24: type index out of bounds"). See memory [[compose-wasi-io-streams-026-skew]] for the 3-layer synthesized_unions outer-alias-index root cause + WIP patch',
  }),
  _mkLeg({
    name: 'ort-wasi-nn-xnnpack',
    engine: 'ort',
    composed: 'web/public/runtime/wasi-nn-ort-xnnpack.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    capabilityRequest: { delegate: 'xnnpack' },
    capabilityExpected: { delegate: 'xnnpack' },
    runnerScript: 'scripts/bench-wasi-nn-ort-xnnpack.sh',
    notes: 'SKIP blocked on the same wasmos-compose slice-2b bug as ort-wasi-nn',
  }),
  _mkLeg({
    name: 'ort-web',
    engine: 'web-runtime',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    runnerScript: 'scripts/bench-onnxruntime-web.sh',
  }),
  // ort-web at WebGPU EP via the `webgpu` npm package's dawn.node
  // backend. Direct WebGPU-vs-WebGPU JS comparison against the `ort`
  // row (our fork): both run onnxruntime's WebGPU EP, so their
  // difference isolates seam + fork-specific overhead from the EP
  // itself. See docs/perf-mitigation-plan.md § "ort vs ort-web".
  _mkLeg({
    name: 'ort-web-webgpu',
    engine: 'web-runtime',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    runnerScript: 'scripts/bench-onnxruntime-web-webgpu.sh',
    notes: 'Direct ort-web loader through node + Dawn. Current: warm-median ~8.1 ms, warm-min ~7.7 ms, argmax=470. Fastest WebGPU peer on the workstation-env row by a wide margin (~8× faster than the litert-webgpu-plugin naive kernels, ~2× faster than tvm-mobilenet-webgpu-runtime). Reference for what hand-tuned tiled WGSL + subgroup ops + graph-level fusion look like on Apple Silicon.',
  }),

  // ── Third-party in-browser reference ─────────────────────────
  _mkLeg({
    name: 'tfjs-mobilenet',
    engine: 'web-runtime',
    modelTri: 'tg:model/google/mobilenet-v2/tfjs@sha256:mobilenet-v2-tfjs',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 818,
    runnerScript: 'scripts/bench-tensorflowjs-mobilenet.sh',
  }),
  _mkLeg({
    name: 'sharp-ortweb',
    engine: 'web-runtime',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    runnerScript: 'scripts/bench-sharp-ortweb-mobilenet.sh',
  }),

  // ── image-classify {smoke,native} legs ───────────────────────
  _mkLeg({
    name: 'image-classify-litert',
    engine: 'litert',
    composed: 'web/public/runtime/wasi-nn-image-classify-litert.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    runnerScript: 'scripts/bench-runtime-wasi-nn-image-classify-litert.sh',
    notes: 'End-to-end image-classify (preproc + LiteRT CPU-baseline) — no delegate variant exists yet; the compute half is subject to the same wasm-CPU-interpreter tax as litert-runtime',
  }),
  _mkLeg({
    name: 'image-classify-litert-native',
    engine: 'litert',
    modelTri: 'tg:model/google/mobilenet-v2/tflite@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 819,
    imageArgmaxValue: 0.0777,
    runnerScript: 'scripts/bench-native-wasi-nn-image-classify-litert.sh',
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR + EXECUTORCH_RS_EXECUTORCH_LIB_DIR are set (setup-env.sh auto-discovers), else SKIP. Baseline: warm-median ~12.6 ms, warm-min ~12.2 ms on a workstation with the LiteRT C API build available',
  }),
  _mkLeg({
    name: 'image-classify-executorch-native',
    engine: 'executorch',
    modelTri: 'tg:model/google/mobilenet-v2/pte@sha256:mobilenet-v2-pte',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 818,
    // String, not number — preserves the trailing zero the bash
    // aggregator quotes on failure messages. Consumers doing
    // numeric-diff coerce via Number().
    imageArgmaxValue: '3.3580',
    runnerScript: 'scripts/bench-native-wasi-nn-image-classify-executorch.sh',
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR + EXECUTORCH_RS_EXECUTORCH_LIB_DIR are set (setup-env.sh auto-discovers), else SKIP. Baseline: warm-median ~10.0 ms, warm-min ~8.4 ms — fastest of the native image-classify family',
  }),
  _mkLeg({
    name: 'image-classify-ort-native',
    engine: 'ort',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 812,
    imageArgmaxValue: 7.5384,
    runnerScript: 'scripts/bench-native-wasi-nn-image-classify-ort.sh',
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR + EXECUTORCH_RS_EXECUTORCH_LIB_DIR are set (setup-env.sh auto-discovers), else SKIP. Baseline: warm-median ~17.9 ms, warm-min ~17.4 ms',
  }),
  _mkLeg({
    name: 'image-classify-ort-native-xnnpack',
    engine: 'ort',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 812,
    imageArgmaxValue: 7.5384,
    capabilityRequest: { delegate: 'xnnpack' },
    capabilityExpected: { delegate: 'xnnpack' },
    runnerScript: 'scripts/bench-native-wasi-nn-image-classify-ort-xnnpack.sh',
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR + EXECUTORCH_RS_EXECUTORCH_LIB_DIR are set (setup-env.sh auto-discovers), else SKIP. Baseline: warm-median ~18.0 ms, warm-min ~17.6 ms — within noise of the no-delegate ort-native leg (17.9 / 17.4), suggesting XNNPACK offers little on ONNX Runtime for MobileNetV2 vs its own default kernels',
  }),
  _mkLeg({
    name: 'image-classify-ort-native-coreml',
    engine: 'ort',
    modelTri: 'tg:model/google/mobilenet-v2/onnx@sha256:mobilenet-v2-1.0-224',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 812,
    imageArgmaxValue: 7.5384,
    capabilityRequest: { delegate: 'coreml' },
    capabilityExpected: { delegate: 'coreml' },
    runnerScript: 'scripts/bench-native-wasi-nn-image-classify-ort-coreml.sh',
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR + EXECUTORCH_RS_EXECUTORCH_LIB_DIR are set (setup-env.sh auto-discovers), else SKIP. Baseline: warm-median ~15.9 ms, warm-min ~15.5 ms — modest ~12% edge over the no-delegate ort-native leg (17.9 ms)',
  }),
  _mkLeg({
    name: 'image-classify-tvm-native',
    engine: 'tvm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm@sha256:mobilenet-v2-tvm',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    runnerScript: 'scripts/bench-native-wasi-nn-image-classify-tvm.sh',
    notes: 'Workstation-env-gated: LIVE when LITERT_LIB_DIR + EXECUTORCH_RS_EXECUTORCH_LIB_DIR are set (setup-env.sh auto-discovers), else SKIP. Baseline: warm-median ~566 ms, warm-min ~553 ms — CPU-only Relax VM through the wasi:nn seam (compare vs tvm-mobilenet-webgpu-runtime for the ~35x WebGPU-accelerated variant)',
  }),

  // ── TVM family ───────────────────────────────────────────────
  _mkLeg({
    name: 'tvm-mobilenet',
    engine: 'tvm',
    composed: 'web/public/runtime/tvm-mobilenet.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm@sha256:mobilenet-v2-tvm',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    imageArgmaxValue: 15205.5078,
    runnerScript: 'scripts/bench-tvm-mobilenet-native.sh',
  }),
  _mkLeg({
    name: 'tvm-mobilenet-metal',
    engine: 'tvm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm-metal@sha256:mobilenet-v2-tvm-metal',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    imageArgmaxValue: 15205.5078,
    capabilityRequest: { device: 'gpu', delegate: 'metal' },
    capabilityExpected: { device: 'gpu', delegate: 'metal' },
    runnerScript: 'scripts/bench-tvm-mobilenet-metal.sh',
    notes: 'SKIP requires python3 with `apache-tvm` package + a Metal device (native TVM Metal codegen through the Python API — see memory [[tvm-metal-codegen-fork]] for the apache/tvm#20157 upstream bug the fork works around)',
  }),
  _mkLeg({
    name: 'tvm-mobilenet-webgpu',
    engine: 'tvm',
    composed: 'web/public/runtime/tvm-mobilenet-webgpu.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm-webgpu@sha256:mobilenet-v2-tvm-webgpu',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    imageArgmaxValue: 15205.5078,
    capabilityRequest: { device: 'webgpu' },
    capabilityExpected: { device: 'webgpu' },
    runnerScript: 'scripts/bench-tvm-mobilenet-webgpu.sh',
    notes: 'Direct wasm loader — spawns a fresh Node subprocess per iteration, so each measurement includes cold WebGPU device init + shader compile (compare vs tvm-mobilenet-webgpu-runtime, which shares one warm process across iterations). Baseline: warm-median ~306 ms, warm-min ~257 ms',
  }),
  _mkLeg({
    name: 'tvm-mobilenet-webgpu-runtime',
    engine: 'tvm',
    composed: 'web/public/runtime/tvm-mobilenet-webgpu.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm-webgpu@sha256:mobilenet-v2-tvm-webgpu',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    imageArgmaxValue: 15205.5078,
    capabilityRequest: { device: 'webgpu' },
    capabilityExpected: { device: 'webgpu' },
    runnerScript: 'scripts/bench-runtime-tvm-mobilenet-webgpu.sh',
    notes: 'Warm-process wasi:nn TVM WebGPU runtime — reuses one Session across iterations so cold shader compile amortizes. Current: warm-median ~18.1 ms, warm-min ~15.1 ms, argmax=470. Fastest of the tvm-mobilenet-* family; ~30% faster than the naive litert-webgpu-plugin kernels for the same MobileNetV2 pass thanks to graph-level AOT + auto-tuned tiled Relax kernels.',
  }),
  _mkLeg({
    name: 'tvm-wasi-nn-mobilenet',
    engine: 'tvm',
    composed: 'web/public/runtime/tvm-wasi-nn-mobilenet.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/tvm@sha256:mobilenet-v2-tvm',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 470,
    imageArgmaxValue: '15205.4990',
    runnerScript: 'scripts/bench-wasi-nn-tvm-mobilenet.sh',
    notes: 'CPU-only Relax VM through wasi:nn seam — compare vs tvm-mobilenet-webgpu-runtime for the ~15x WebGPU path (skips the wasi:nn seam)',
  }),

  // ── ExecuTorch family ────────────────────────────────────────
  _mkLeg({
    name: 'executorch',
    engine: 'executorch',
    composed: 'web/public/runtime/executorch-mobilenet.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/pte@sha256:mobilenet-v2-pte',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 904,
    imageArgmaxValue: 3.7807,
    runnerScript: 'scripts/bench-wasi-nn-executorch-cpu.sh',
    runnerArgs: ['--legs=cpu'],
  }),
  _mkLeg({
    name: 'executorch-gpu',
    engine: 'executorch',
    modelTri: 'tg:model/google/mobilenet-v2/pte@sha256:mobilenet-v2-pte',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 904,
    imageArgmaxValue: 3.7754,
    capabilityRequest: { device: 'gpu' },
    capabilityExpected: { device: 'gpu' },
    runnerScript: 'scripts/bench-wasi-nn-executorch-cpu.sh',
    runnerArgs: ['--legs=gpu'],
  }),
  _mkLeg({
    name: 'executorch-runtime-xnnpack',
    engine: 'executorch',
    composed: 'web/public/runtime/executorch-runtime-xnnpack.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/pte@sha256:mobilenet-v2-pte',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 904,
    imageArgmaxValue: 3.7807,
    capabilityRequest: { delegate: 'xnnpack' },
    capabilityExpected: { delegate: 'xnnpack' },
    runnerScript: 'scripts/bench-runtime-executorch-xnnpack.sh',
  }),
  _mkLeg({
    name: 'executorch-runtime-webgpu',
    engine: 'executorch',
    composed: 'web/public/runtime/executorch-runtime-webgpu.runtime.wasm',
    modelTri: 'tg:model/google/mobilenet-v2/pte-webgpu@sha256:mobilenet-v2-pte-webgpu',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 904,
    imageArgmaxValue: 3.7807,
    capabilityRequest: { device: 'webgpu' },
    capabilityExpected: { device: 'webgpu', 'delegate-nodes-nonzero': 'true' },
    runnerScript: 'scripts/bench-runtime-executorch-mobilenet-webgpu.sh',
  }),

  // ── OpenVINO ─────────────────────────────────────────────────
  _mkLeg({
    name: 'openvino-native',
    engine: 'openvino',
    modelTri: 'tg:model/google/mobilenet-v2/openvino@sha256:mobilenet-v2-openvino',
    imageTri: 'tg:image/mobilenet-fixture/panda@sha256:panda-224',
    imageArgmax: 111,
    imageArgmaxValue: 3.6191,
    runnerScript: 'scripts/bench-openvino-mobilenet.sh',
  }),

  // ── LLM inference (ggml-webgpu-consumer composed) ────────────
  _mkLeg({
    name: 'ggml-webgpu-composed-llm',
    engine: 'ggml',
    composed: 'dist/text-generation.via-ggml-webgpu.composed.wasm',
    modelTri: 'tg:model/huggingfacetb/smollm2-135m-instruct/gguf@sha256:smollm2-135m-instruct-q8_0',
    imageTri: null,
    imageArgmax: null,
    capabilityRequest: { engine: 'ggml-webgpu-composed' },
    capabilityExpected: { engine: 'ggml-webgpu-composed' },
    runnerScript: 'scripts/bench-ggml-webgpu-composed-llm.sh',
    notes: 'LLM inference leg — routes through the composed ggml-webgpu-consumer via cognition-openai-server\'s ComposedGuestChatState. Real llama.cpp inference inside one composed wasm, no host:llama-runtime linker addition needed. Current: warm ~9 tokens/sec on SmolLM2-135M-Instruct via wasi-sdk-34 build (Apple M2 Max). Rev 6 Jinja rendering via minijinja 2.5 handles any chat_template Jinja source; Rev 4 KV persistence reuses cache across turns. Requires FIXTURE=smollm scripts/fetch-chat-model-fixture.sh + `cargo run -p text-generation-runner --bin compose-via-ggml-webgpu --release`. Different bench shape than the vision-classify legs above (tokens_per_second vs inference_median_ms).',
  }),
];

// Convenience lookup — legName → row. Consumers reach for a specific
// leg by name (an aggregator running one row at a time, or a driver
// invoked with `--leg=<name>`).
export const legsByName = Object.fromEntries(legs.map((leg) => [leg.name, leg]));

// Diff `expected` against `resolved` per AD-2 semantics.
// Returns null when they agree, or a list of mismatched keys.
//
// Special key `delegate-nodes-nonzero`: when expected is `"true"`,
// the resolved side's `delegate-nodes` value must be present AND
// parse as a nonzero integer. This is the classic
// silent-degradation guard (WebGPU delegate claimed zero nodes,
// full CPU fallback).
export function diffCapabilities(expected, resolved) {
  if (!expected) return null;
  const mismatches = [];
  for (const [key, expectedValue] of Object.entries(expected)) {
    if (key === 'delegate-nodes-nonzero' && expectedValue === 'true') {
      const nodes = resolved?.['delegate-nodes'];
      if (!nodes || Number(nodes) === 0) {
        mismatches.push({ key, expected: 'nonzero', resolved: nodes ?? null });
      }
      continue;
    }
    const resolvedValue = resolved?.[key];
    if (resolvedValue !== expectedValue) {
      mismatches.push({ key, expected: expectedValue, resolved: resolvedValue ?? null });
    }
  }
  return mismatches.length ? mismatches : null;
}
