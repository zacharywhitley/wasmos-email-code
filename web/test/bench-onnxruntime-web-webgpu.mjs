// bench-onnxruntime-web-webgpu.mjs — Microsoft-official `onnxruntime-web`
// MobileNetV2 driver, WebGPU EP variant.
//
// # Why this row exists
//
// The `ort-web` row (`bench-onnxruntime-web.mjs`) measures
// `onnxruntime-web` at `executionProviders: ['wasm']` — the wasm CPU
// EP. That's honest against the `ort` fork row only when we care
// about wall-of-JS-inference, but it isn't apples-to-apples with our
// fork's `ort` row (which runs `['webgpu']`).
//
// This driver runs onnxruntime-web at `['webgpu']` in Node via the
// `webgpu` npm package's dawn.node backend — the same navigator.gpu
// shim `web/src/runtime/webgpu-host-impl.js` uses. That produces the
// direct WebGPU-vs-WebGPU JS comparison so "the 486 ms `ort` row is
// mostly seam+cache-bug tax, not EP choice" can be measured, not
// asserted.
//
// # Discipline
//
// One-shot per subprocess. Outer aggregator spawns the driver N times
// and medians the RUN: lines.
//
// # What this measures
//
// Two spans per iteration:
//   * `inference_ms` — JS wall around `session.run(feeds)` on the
//     WebGPU EP. Includes ort-web's own kernel dispatch + wgpu-native
//     compute-pass encoder work.
//   * `wall_ms` — full script wall from `performance.now()` first
//     call through inference return.
//
// # Prerequisites (driver SKIPs cleanly if any absent)
//
//   * `onnxruntime-web` installed under web/node_modules/.
//   * `webgpu` npm package installed under web/node_modules/ (dawn
//     backend for Node WebGPU).
//   * MobileNetV2 fixtures at
//     `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx` +
//     `mobilenetv2_sample.bin`.

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');

const FIXTURES_DIR = process.env.ORT_WASM_ROOT
  ? resolve(process.env.ORT_WASM_ROOT, 'tests/fixtures')
  : resolve(process.env.HOME || '/', 'git/onnxruntime-wasm/tests/fixtures');
const MODEL_NAME = 'mobilenetv2.onnx';
const INPUT_NAME = 'mobilenetv2_sample.bin';

const EXPECTED_ARGMAX = 470;
const EXPECTED_ARGMAX_VALUE_APPROX = 15205.5;
const ARGMAX_VALUE_EPSILON = 1e-1;

async function prereqsMet() {
  try {
    await stat(resolve(WEB_ROOT, 'node_modules/onnxruntime-web'));
  } catch {
    return { ok: false, missing: 'onnxruntime-web (cd web && npm install)' };
  }
  try {
    await stat(resolve(WEB_ROOT, 'node_modules/webgpu'));
  } catch {
    return { ok: false, missing: 'webgpu (Node dawn backend; cd web && npm install)' };
  }
  for (const f of [MODEL_NAME, INPUT_NAME]) {
    try {
      await stat(resolve(FIXTURES_DIR, f));
    } catch {
      return { ok: false, missing: `fixture ${resolve(FIXTURES_DIR, f)}` };
    }
  }
  return { ok: true };
}

async function main() {
  const wallT0 = performance.now();

  const pre = await prereqsMet();
  if (!pre.ok) {
    process.stderr.write(`SKIP ort-web-webgpu: ${pre.missing}\n`);
    process.exit(0);
  }

  // Plant Node WebGPU under `navigator.gpu` + expose the GPU*Usage /
  // GPUMapMode / GPUShaderStage constant classes globally. ort-web's
  // WebGPU EP looks these up by global name during its module init,
  // so this MUST happen before `import('onnxruntime-web')`.
  const wgpu = await import('webgpu');
  if (!globalThis.navigator) globalThis.navigator = {};
  if (!globalThis.navigator.gpu) {
    globalThis.navigator.gpu = wgpu.create([]);
  }
  const CONSTANT_CLASSES = [
    'GPUBufferUsage', 'GPUMapMode', 'GPUShaderStage', 'GPUTextureUsage',
    'GPUColorWrite', 'GPUSupportedFeatures', 'GPUSupportedLimits',
  ];
  for (const k of CONSTANT_CLASSES) {
    if (wgpu.globals?.[k] && !globalThis[k]) globalThis[k] = wgpu.globals[k];
  }

  // Import onnxruntime-web's `./webgpu` subpath explicitly. The
  // default `onnxruntime-web` import resolves the `"node"` conditional
  // export to `ort.node.min.mjs` (a native-addon backend that has NO
  // WebGPU registrar), so `executionProviders: ['webgpu']` errors with
  // "backend not found". The `./webgpu` subpath bypasses the node
  // condition and gives us the browser bundle whose module init
  // registers the WebGPU backend against `navigator.gpu` (planted
  // above).
  const ort = await import('onnxruntime-web/webgpu');

  const ortWasmDir = resolve(WEB_ROOT, 'node_modules/onnxruntime-web/dist');
  ort.env.wasm.wasmPaths = `file://${ortWasmDir}/`;
  ort.env.wasm.numThreads = 1;

  const modelBytes = new Uint8Array(await readFile(resolve(FIXTURES_DIR, MODEL_NAME)));
  const sampleBytes = await readFile(resolve(FIXTURES_DIR, INPUT_NAME));
  const sampleF32 = new Float32Array(
    sampleBytes.buffer, sampleBytes.byteOffset, sampleBytes.byteLength / 4,
  );

  let session;
  try {
    session = await ort.InferenceSession.create(modelBytes, {
      executionProviders: ['webgpu'],
      graphOptimizationLevel: 'all',
    });
  } catch (e) {
    // Node dawn backend does not support every WebGPU feature the
    // browser has; surface unsupported-EP errors as SKIP so the
    // aggregator doesn't hard-fail a row that depends on a
    // node-side capability. See CORR: below for the recognized
    // signal string.
    const msg = (e && e.message) || String(e);
    if (/webgpu|GPUAdapter|navigator\.gpu|WGPU/i.test(msg)) {
      process.stderr.write(`SKIP ort-web-webgpu: session create failed: ${msg}\n`);
      process.exit(0);
    }
    throw e;
  }

  const input = new ort.Tensor('float32', sampleF32, [1, 3, 224, 224]);
  const feeds = { [session.inputNames[0]]: input };

  const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));

  for (let i = 0; i < INNER_RUNS; i++) {
    const inferT0 = performance.now();
    const results = await session.run(feeds);
    const inferenceMs = performance.now() - inferT0;
    const wallMs = performance.now() - wallT0;

    const logits = results[session.outputNames[0]].data;
    let argmax = 0;
    for (let j = 1; j < logits.length; j++) {
      if (logits[j] > logits[argmax]) argmax = j;
    }
    const argmaxValue = logits[argmax];
    const samples = logits.length;

    const runLine =
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} samples=${samples} `
      + `warm=${i === 0 ? 0 : 1}\n`;
    process.stdout.write(runLine);

    if (i === 0) {
      const argmaxMatches = argmax === EXPECTED_ARGMAX;
      const valueDelta = Math.abs(argmaxValue - EXPECTED_ARGMAX_VALUE_APPROX);
      const valueMatches = valueDelta <= ARGMAX_VALUE_EPSILON;
      process.stdout.write(
        `CORR: argmax=${argmax} argmax_expected=${EXPECTED_ARGMAX} `
        + `argmax_value=${argmaxValue.toFixed(4)} argmax_value_expected=${EXPECTED_ARGMAX_VALUE_APPROX} `
        + `argmax_pass=${argmaxMatches} value_pass=${valueMatches} `
        + `fixture=mobilenetv2_onnx accelerator=webgpu-node-dawn `
        + `input_shape=1x3x224x224 output_shape=1x1000\n`,
      );
    }
  }

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`bench-onnxruntime-web-webgpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
