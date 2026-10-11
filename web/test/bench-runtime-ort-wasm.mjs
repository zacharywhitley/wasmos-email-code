// M17 bench driver — MobileNetV2 through the M17 producer-side
// ORT-wasm component under Node + JSPI, driven by
// @tegmentum/wasmos-browser via the @tegmentum/onnxruntime-wasm-js
// package's InferenceSession.
//
// # Positioning
//
// Sibling to `web/test/bench-runtime-tvm-webgpu.mjs` (M14.10) and the
// M18 standalone bench at
// ~/git/onnxruntime-wasm/scripts/bench-mobilenetv2-m18.sh (which
// drives the same ORT-wasm component through wasmtime + wgpu-native
// natively). This one measures what happens when we route the same
// artifact through a Node+JSPI stack — quantifying the boundary cost
// pattern the M18.10 wasi-nn-tvm bench found (46x slowdown vs
// standalone).
//
// # jco DEPRECATED
//
// Previous versions of this bench used `jco transpile` + preview2-shim
// as the loader stack. Per the M19.9 migration (see
// ~/git/onnxruntime-wasm/js/PLAN.md §"Loader mechanism — jco
// DEPRECATED in favor of wasmos-browser") the ORT-wasm component now
// boots under wasmcm_runtime_guest.wasm — the same runtime cognition's
// adopt-mode pipeline uses. The whole load/run path lives in
// @tegmentum/onnxruntime-wasm-js's InferenceSession; this file just
// reads bytes, calls `session.run`, and emits the RUN: line the
// aggregator shell (`scripts/bench-ort-wasm-mobilenetv2-node.sh`) parses.
//
// # Output shape
//
//   RUN: inference_ms=<f> wall_ms=<f> argmax=<n> samples=<n>
//
// The wrapping shell aggregates N iterations into a `BENCH:` summary
// line in the same shape cognition's other bench aggregators emit.
//
// # Component path override
//
// The `@tegmentum/onnxruntime-wasm-js` loader defaults to reading
// the ORT-wasm component from
// `../../build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
// relative to js/dist/. Set `ORT_WASM_COMPONENT=/abs/path/to/comp.wasm`
// to point elsewhere.

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');

const ORT_WASM_ROOT = process.env.ORT_WASM_ROOT
  || resolve(REPO_ROOT, '..', 'onnxruntime-wasm');
const FIXTURES_DIR = resolve(ORT_WASM_ROOT, 'tests/fixtures');
const ORT_WASM_JS_DIST = resolve(ORT_WASM_ROOT, 'js/dist/index.js');
// Override with ORT_BENCH_MODEL=<filename> to compare fusion variants
// against the baseline (e.g. mobilenetv2-fused.ort). Fixture must
// live in the same FIXTURES_DIR as the default.
const MODEL_NAME = process.env.ORT_BENCH_MODEL || 'mobilenetv2.ort';
const INPUT_NAME = 'mobilenetv2_sample.bin';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function preflight() {
  const need = [
    ORT_WASM_JS_DIST,
    resolve(FIXTURES_DIR, MODEL_NAME),
    resolve(FIXTURES_DIR, INPUT_NAME),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

async function main() {
  const pre = await preflight();
  if (!pre.ok) {
    // eslint-disable-next-line no-console
    console.error(`SKIP bench-runtime-ort-wasm: missing prereq: ${pre.missing}`);
    process.exit(0);
  }

  // Import the JS parity package's InferenceSession directly from
  // its built dist output. This is the same loader path M19.9 landed
  // in ~/git/onnxruntime-wasm/js (wasmos-browser → wasmcm_runtime_guest
  // → ORT-wasm component → host:onnx-runtime/runtime).
  const wallT0 = performance.now();
  const { InferenceSession, Tensor } = await import(
    new URL(`file://${ORT_WASM_JS_DIST}`, import.meta.url).href
  );

  const modelBytes = new Uint8Array(await readFile(resolve(FIXTURES_DIR, MODEL_NAME)));
  const sampleBytes = await readFile(resolve(FIXTURES_DIR, INPUT_NAME));
  // Sample file layout: raw float32-LE, 1x3x224x224 = 150528 floats.
  const sampleF32 = new Float32Array(
    sampleBytes.buffer, sampleBytes.byteOffset, sampleBytes.byteLength / 4,
  );

  const session = await InferenceSession.create(modelBytes, {
    executionProviders: ['webgpu'],
  });

  const input = new Tensor('float32', sampleF32, [1, 3, 224, 224]);
  const feeds = { [session.inputNames[0]]: input };

  // Warm-run support. When INFLECT_INNER_RUNS>1 the driver loops the
  // inference N times in ONE subprocess so the wgpu-native device +
  // compiled shaders stay warm across iterations. The first RUN: line
  // is cold (device init + shader compile dominate); subsequent lines
  // carry a `warm=1` tag so the shell aggregator can separate
  // cold-first vs warm-median. INFLECT_INNER_RUNS=1 (or unset) keeps
  // the historical one-shot shape for callers that WANT cold-inclusive
  // per-subprocess numbers (matches wasmos-browser's per-subprocess
  // cold model — see the litert-adopt bench for that discipline).
  const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));

  let firstLogits = null;
  for (let i = 0; i < INNER_RUNS; i++) {
    const inferT0 = performance.now();
    const results = await session.run(feeds);
    const inferenceMs = performance.now() - inferT0;
    const wallMs = performance.now() - wallT0;

    const logits = results[session.outputNames[0]].data;
    if (i === 0) firstLogits = logits;
    let argmax = 0;
    for (let j = 1; j < logits.length; j++) {
      if (logits[j] > logits[argmax]) argmax = j;
    }
    const argmaxValue = logits[argmax];
    const samples = logits.length;

    // Field-order NOTE: `argmax_value` must precede `samples` so the awk
    // aggregator in scripts/bench-ort-wasm-mobilenetv2-node.sh (and the
    // cross-runtime aggregator scripts/bench-mobilenetv2-all-runtimes.sh)
    // can pick it up with the same split('=') loop used for every other key.
    // The `warm` tag is `0` for the first (cold) iteration and `1` for
    // subsequent warm iterations — the shell aggregator uses it to
    // decide which RUN: lines feed the median.
    const runLine =
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} samples=${samples} `
      + `warm=${i === 0 ? 0 : 1}\n`;
    process.stderr.write(runLine);
    process.stdout.write(runLine);
  }

  // wgpu-native keeps the event loop alive; force-exit so the shell
  // aggregator can move on. Same discipline as bench-runtime-tvm-webgpu.
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-ort-wasm: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
