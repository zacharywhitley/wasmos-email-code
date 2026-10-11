// bench-tensorflowjs-mobilenet.mjs — TensorFlow.js MobileNetV2 driver.
//
// # Why this row exists
//
// Second JS baseline in the cross-runtime shootout. Where `litert-js`
// gives us Google's LiteRT-JS reference and `ort-web` gives us
// Microsoft's ONNX-Runtime-Web reference, this row establishes the
// GENERAL JS-inference floor via `@tensorflow-models/mobilenet` on
// the `@tensorflow/tfjs` runtime with the WASM backend. Unlike
// litert-js and ort-web (which each represent a single vendor's
// wasm runtime), TF.js is stack-agnostic — an independent point on
// the "what's a JS baseline for browser ML today?" axis.
//
// # Discipline
//
// One-shot per subprocess (same as `bench-litert-js.mjs` and
// `bench-onnxruntime-web.mjs`); an outer aggregator script spawns
// the driver N times and medians the RUN: lines into a BENCH:
// summary.
//
// # What this measures
//
// Two spans per iteration:
//   * `inference_ms` — JS-observed wall around `model.infer(tensor)`.
//     WASM backend registered explicitly; no CPU or WebGL fallback.
//     Input is a pre-materialised f32 tensor — no per-call
//     preprocessing / decoding cost is charged to inference_ms.
//   * `wall_ms` — full script wall from `performance.now()` first
//     call through inference return. Includes tfjs + tfjs-backend-wasm
//     imports, wasm runtime instantiation, backend switch to 'wasm',
//     model download-and-load, weight materialisation.
//
// # Model
//
// `@tensorflow-models/mobilenet` v2 (`load({version: 2, alpha: 1.0})`
// → MobileNetV2 1.0/224). Different fixture from the ONNX / TFLite /
// PTE lanes — this is Google's own TF.js port of MobileNetV2 hosted
// on the TFHub storage bucket. The `.infer(tensor, false)` call
// returns raw ImageNet logits (1001-way; index 0 is "background").
//
// # Input
//
// `tf.zeros([1, 224, 224, 3])` — deterministic all-zeros input.
// Produces a stable argmax across runs (property of the trained
// weights; no need to hardcode a gold — any run-to-run divergence
// on `argmax` would signal a fundamental correctness break).
//
// # Usage
//
//   node web/test/bench-tensorflowjs-mobilenet.mjs             # one-shot
//   INFLECT_INNER_RUNS=6 node ...                              # 1 cold + 5 warm
//
// # Prerequisites (driver SKIPs cleanly if any absent)
//
//   * `@tensorflow/tfjs`, `@tensorflow/tfjs-backend-wasm`,
//     `@tensorflow-models/mobilenet` installed under web/node_modules/.

import { stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');

async function prereqsMet() {
  for (const p of [
    'node_modules/@tensorflow/tfjs',
    'node_modules/@tensorflow/tfjs-backend-wasm',
    'node_modules/@tensorflow-models/mobilenet',
  ]) {
    try {
      await stat(resolve(WEB_ROOT, p));
    } catch {
      return { ok: false, missing: p };
    }
  }
  return { ok: true };
}

async function main() {
  const wallT0 = performance.now();

  const pre = await prereqsMet();
  if (!pre.ok) {
    process.stderr.write(`SKIP tfjs-mobilenet: missing ${pre.missing} (cd web && npm install)\n`);
    process.exit(0);
  }

  // TF.js's WASM backend needs a wasmPaths override in Node — the
  // default fetch()-based resolution points at a CDN URL that Node
  // can't reach without polyfills. Pointing at the bundled dist dir
  // via file:// keeps the driver self-contained.
  const tf = await import('@tensorflow/tfjs');
  const wasmBackend = await import('@tensorflow/tfjs-backend-wasm');
  const wasmBinDir = resolve(WEB_ROOT, 'node_modules/@tensorflow/tfjs-backend-wasm/dist');
  wasmBackend.setWasmPaths(`file://${wasmBinDir}/`);
  await tf.setBackend('wasm');
  await tf.ready();

  const mobilenet = await import('@tensorflow-models/mobilenet');

  // MobileNetV2 1.0/224 — the closest apples-to-apples with the .tflite
  // / .onnx / .pte fixtures the other rows use (all are the same
  // MobileNetV2 1.0/224 architecture).
  const model = await mobilenet.load({ version: 2, alpha: 1.0 });

  // Pre-materialise the input tensor OUTSIDE the timed span. All-zero
  // 1x224x224x3 f32 — deterministic; argmax is a property of the
  // trained weights. NHWC layout (channels-last) — TF.js MobileNetV2
  // expects that.
  const inputTensor = tf.zeros([1, 224, 224, 3]);

  // Warm-vs-cold inner-loop support — same discipline as
  // `bench-onnxruntime-web.mjs`. First RUN: is cold (initial WASM
  // kernel compile dominates); subsequent RUN: lines are warm.
  const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));

  let firstArgmax = null;
  for (let i = 0; i < INNER_RUNS; i++) {
    const inferT0 = performance.now();
    // `infer(tensor, false)` returns raw logits (1001-way ImageNet
    // + background). `embedding=false` — we want the classification
    // head, not the penultimate feature vector.
    const logitsTensor = model.infer(inputTensor, false);
    // `.data()` is async and copies from wasm memory into a
    // Float32Array. Include it in inference_ms since the sibling
    // rows also include their data-copy step in the timed span
    // (@litertjs uses `await output.data()`, ort-web uses
    // `.data` synchronous but produces the array eagerly).
    const logits = await logitsTensor.data();
    const inferenceMs = performance.now() - inferT0;
    const wallMs = performance.now() - wallT0;

    let argmax = 0;
    for (let j = 1; j < logits.length; j++) {
      if (logits[j] > logits[argmax]) argmax = j;
    }
    const argmaxValue = logits[argmax];
    const samples = logits.length;
    if (i === 0) firstArgmax = argmax;

    logitsTensor.dispose();

    const runLine =
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} samples=${samples} `
      + `warm=${i === 0 ? 0 : 1}\n`;
    process.stdout.write(runLine);

    if (i === 0) {
      process.stdout.write(
        `CORR: argmax=${argmax} argmax_expected=stable-across-runs `
        + `argmax_value=${argmaxValue.toFixed(4)} `
        + `fixture=tfjs_mobilenet_v2_1.0_224 accelerator=wasm `
        + `input_shape=1x224x224x3 output_shape=1x${samples}\n`,
      );
    } else if (argmax !== firstArgmax) {
      throw new Error(
        `bench: warm iter ${i} argmax=${argmax} diverged from cold argmax=${firstArgmax} — `
        + 'model / backend non-determinism, not a valid comparison',
      );
    }
  }

  inputTensor.dispose();
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`bench-tensorflowjs-mobilenet: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
