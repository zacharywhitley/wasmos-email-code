// Bench driver for Google's official LiteRT.js runtime (@litertjs/core)
// on the SAME MobileNetV2 fixture cognition's native wasm-static LiteRT
// smoke uses (`bench-runtime-wasi-nn-litert-cpu.mjs`, gold argmax=795
// argmax_value=0.3838).
//
// # Purpose
//
// Cross-runtime comparison point: our port of the C/C++ LiteRT runtime
// into wasm-static (running under wasmos-browser via the wasi:nn adopt
// pipeline) vs. Google's officially-published web runtime running the
// same `.tflite` and the same raw f32 sample bytes. Same shape as the
// other adopt-mode benches — one iteration per subprocess invocation;
// the wrapping shell (`scripts/bench-litert-js.sh`) aggregates
// RUN: lines into a `BENCH:` summary.
//
// # Node compat shim
//
// `@litertjs/core` targets browsers: its loader (`createWasmLib` in
// `@litertjs/wasm-utils`) calls `importScripts()` (worker) or
// `document.createElement("script")` (DOM) to fetch the Emscripten
// factory, then expects `self.ModuleFactory` to be set as a side
// effect. The underlying Emscripten `.wasm` loader has full Node
// support (`ENVIRONMENT_IS_NODE` branch, `require("node:fs")`, etc.),
// but the wrapping UMD sits in a package with `"type":"module"`, so
// Node treats the `.js` file as ESM and the CJS `if (typeof
// exports === "object")` branch is dead.
//
// The workaround (self-contained here — no upstream patches):
//
//   1. Copy `wasm/litert_wasm_compat_internal.js` -> `.cjs` once (lazy,
//      idempotent) so `createRequire()` interprets it as CommonJS and
//      the UMD export branch fires.
//   2. `require()` the .cjs to get the Emscripten `ModuleFactory` and
//      preload it as `globalThis.self.ModuleFactory`.
//   3. Stub `globalThis.importScripts` as a no-op — the URL is stale
//      by the time `createWasmLib` calls it (ModuleFactory is already
//      set) so we just need it to exist.
//   4. Pass `webGpuDevice: null` explicitly to `loadLiteRt` so
//      `Environment.create` skips the `navigator.gpu.requestAdapter`
//      path entirely (Node has `globalThis.navigator` but no `.gpu`;
//      the internal try/catch handles it either way, this just avoids
//      the log line).
//
// # Fixture compatibility
//
// The reference README shows a `torchvision_mobilenet_v2.tflite` with
// input `[1, 3, 224, 224]` (NCHW — PyTorch convention). Our fixture is
// the standard TF/Kaggle `mobilenet_v2_1.0_224.tflite` which is NHWC
// `[1, 224, 224, 3]`. Same 150528 f32 values either way; the sample
// bytes match the model's declared input shape (verified against
// `model.getInputDetails()` at runtime).
//
// # Output shape
//
//   RUN: inference_ms=<f> wall_ms=<f> argmax=<n> argmax_value=<f> samples=<n>
//
// Fields in the same order every other bench in
// `scripts/bench-mobilenetv2-all-runtimes.sh` emits — the awk
// aggregator in the wrapping shell uses the same split('=') loop
// across providers.

import { readFile, stat, copyFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const LITERT_CORE_DIR = resolve(WEB_ROOT, 'node_modules/@litertjs/core');
const LITERT_WASM_DIR = resolve(LITERT_CORE_DIR, 'wasm');

// Fixture — same LITERT_MOBILENET_ROOT contract as the native LiteRT
// benches (`bench-runtime-wasi-nn-litert-cpu.mjs`).
const LITERT_MOBILENET_ROOT = process.env.LITERT_MOBILENET_ROOT
  || `${process.env.HOME}/git/cognition-models/mobilenet-v2-litert`;
const MODEL_TFLITE = 'mobilenet_v2_1.0_224.tflite';
const INPUT_BIN = 'mobilenet_v2_1.0_224_sample.bin';

// Gold — see PHASE_2_5B_FINDINGS.md and every LiteRT native bench
// (Phase 2.5b through 5.1 XNNPACK / static-cpu-aot). Byte-identical
// across native lanes; we accept float32 ULP drift on the value.
const EXPECTED_ARGMAX = 795;
const EXPECTED_ARGMAX_VALUE_APPROX = 0.3838;
const ARGMAX_VALUE_EPSILON = 5e-3;

const req = createRequire(import.meta.url);

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(LITERT_WASM_DIR, 'litert_wasm_compat_internal.js'),
    resolve(LITERT_CORE_DIR, 'dist/index.js'),
    resolve(LITERT_MOBILENET_ROOT, MODEL_TFLITE),
    resolve(LITERT_MOBILENET_ROOT, INPUT_BIN),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

// See header — @litertjs/core's package.json declares "type":"module",
// so the wasm .js loader (CJS/UMD wrapper) is treated as ESM by Node
// and its `module.exports = ModuleFactory` branch never fires. We
// mirror it to a .cjs sibling once (idempotent) and require that.
async function ensureCjsFactoryMirror(wasmDir, jsBasename) {
  const jsPath = resolve(wasmDir, jsBasename);
  const cjsPath = resolve(wasmDir, jsBasename.replace(/\.js$/, '.cjs'));
  if (!(await exists(cjsPath))) {
    await copyFile(jsPath, cjsPath);
  }
  return cjsPath;
}

function installNodeShim(factory, wasmDir) {
  // createWasmLib calls `self.ModuleFactory(self.Module || fileLocator)`.
  // Preload the factory so the browser-only importScripts/DOM path can
  // no-op cleanly.
  globalThis.self = globalThis;
  globalThis.self.ModuleFactory = factory;
  globalThis.importScripts = function importScripts(_url) {
    // No-op — factory already installed. The `_url` still points at the
    // real .js file, but `self.ModuleFactory` is already set so
    // createWasmLib skips reloading.
  };
  // Emscripten locateFile — the wasm `.js` loader resolves `.wasm`
  // sibling paths through this hook. Absolute path keeps it working
  // regardless of cwd (Node inference runs from wherever the shell
  // aggregator spawns us).
  globalThis.Module = {
    locateFile: (path) => resolve(wasmDir, path),
  };
}

function nowMs() {
  return performance.now();
}

async function main() {
  const wallT0 = nowMs();

  const pre = await prereqsMet();
  if (!pre.ok) {
    process.stderr.write(`SKIP litert-js: missing prereq: ${pre.missing}\n`);
    process.stderr.write('    Install:   cd web && npm install --save-dev @litertjs/core\n');
    process.stderr.write('    Fixture:   $HOME/git/cognition-models/mobilenet-v2-litert/\n');
    process.exit(0);
  }

  // Bootstrapping — the compat build (no relaxed SIMD, no threads, no
  // JSPI) is the closest apples-to-apples with our wasm-static CPU
  // smoke, which also ships without any of those. Switch to
  // `litert_wasm_internal.js` for the relaxed-SIMD build if you want
  // to profile that separately.
  const cjsPath = await ensureCjsFactoryMirror(
    LITERT_WASM_DIR, 'litert_wasm_compat_internal.js',
  );
  const factory = req(cjsPath);
  installNodeShim(factory, LITERT_WASM_DIR);

  const litert = await import('@litertjs/core');
  const jsPath = resolve(LITERT_WASM_DIR, 'litert_wasm_compat_internal.js');
  // `webGpuDevice: null` — no navigator.gpu in Node. The CPU/XNNPACK
  // path is what actually runs; matches our native wasm-static CPU
  // lane's accelerator.
  await litert.loadLiteRt(pathToFileURL(jsPath).href, { webGpuDevice: null });

  const modelBytes = new Uint8Array(
    await readFile(resolve(LITERT_MOBILENET_ROOT, MODEL_TFLITE)),
  );
  const sampleBytes = await readFile(resolve(LITERT_MOBILENET_ROOT, INPUT_BIN));
  const sampleF32 = new Float32Array(
    sampleBytes.buffer,
    sampleBytes.byteOffset,
    sampleBytes.byteLength / 4,
  );

  const model = await litert.loadAndCompile(modelBytes, { accelerator: 'wasm' });
  const inputDetails = model.getInputDetails();
  const outputDetails = model.getOutputDetails();
  // TensorDetails.shape is an Int32Array (see @litertjs/core
  // signature_runner.ts). The `layout.dimensions` shape lives on
  // Tensor, not on the model's declared TensorDetails.
  const inputShape = Array.from(inputDetails[0].shape);
  const outputShape = Array.from(outputDetails[0].shape);
  const expectedSize = inputShape.reduce((a, b) => a * b, 1);
  if (expectedSize !== sampleF32.length) {
    throw new Error(
      `bench-litert-js: sample size ${sampleF32.length} does not match `
      + `model input shape [${inputShape.join(',')}] = ${expectedSize} floats`,
    );
  }

  const inputTensor = new litert.Tensor(sampleF32, inputShape);

  const inferT0 = nowMs();
  const results = await model.run(inputTensor);
  const inferenceMs = nowMs() - inferT0;

  const outArr = Array.isArray(results) ? results : Object.values(results);
  const output = outArr[0];
  const logits = await output.data();
  let argmax = 0;
  for (let i = 1; i < logits.length; i++) {
    if (logits[i] > logits[argmax]) argmax = i;
  }
  const argmaxValue = logits[argmax];
  const samples = logits.length;

  inputTensor.delete();
  for (const t of outArr) t.delete();
  model.delete();

  const wallMs = nowMs() - wallT0;

  const runLine =
    `RUN: inference_ms=${inferenceMs.toFixed(1)} `
    + `wall_ms=${wallMs.toFixed(1)} `
    + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} samples=${samples}\n`;
  process.stdout.write(runLine);

  const argmaxMatches = argmax === EXPECTED_ARGMAX;
  const valueDelta = Math.abs(argmaxValue - EXPECTED_ARGMAX_VALUE_APPROX);
  const valueMatches = valueDelta <= ARGMAX_VALUE_EPSILON;
  process.stdout.write(
    `CORR: argmax=${argmax} argmax_expected=${EXPECTED_ARGMAX} `
    + `argmax_value=${argmaxValue.toFixed(4)} argmax_value_expected=${EXPECTED_ARGMAX_VALUE_APPROX} `
    + `argmax_pass=${argmaxMatches} value_pass=${valueMatches} `
    + `fixture=mobilenetv2_litert accelerator=wasm-xnnpack `
    + `input_shape=${inputShape.join('x')} `
    + `output_shape=${outputShape.join('x')}\n`,
  );

  // Match sibling bench discipline — force-exit so the aggregator
  // shell can move on without waiting on any lingering async work.
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  process.stderr.write(
    `bench-litert-js: failed: ${e && e.stack ? e.stack : e}\n`,
  );
  process.exit(1);
});
