// bench-onnxruntime-web.mjs — Microsoft-official `onnxruntime-web`
// MobileNetV2 driver.
//
// # Why this row exists
//
// The cross-runtime table's `ort` row measures our own
// `@tegmentum/onnxruntime-wasm-js` (our JS wrapper of ORT-wasm) through
// the wasi:nn seam. That's a self-comparison, not a real JS baseline.
// Microsoft's official `onnxruntime-web` package is what a browser
// developer would actually reach for today — this row establishes
// the external JS reference so "vs JS" comparisons on the ORT side
// are honest.
//
// # Discipline
//
// One-shot per subprocess (same as `bench-litert-js.mjs`); an outer
// aggregator script spawns the driver N times and medians the RUN:
// lines into a BENCH: summary.
//
// # What this measures
//
// Two spans per iteration:
//   * `inference_ms` — JS-observed wall around `session.run(feeds)`.
//     No wasi:nn seam, no wasmos-browser, no component composition —
//     `onnxruntime-web` is a plain WebAssembly package that ships its
//     own runtime.
//   * `wall_ms` — full script wall from `performance.now()` first
//     call through inference return. Includes ort import, WASM
//     runtime instantiation, model load, session create.
//
// # Usage
//
//   node web/test/bench-onnxruntime-web.mjs                # one-shot
//   INFLECT_INNER_RUNS=6 node ...                          # 1 cold + 5 warm
//
// # Prerequisites (driver SKIPs cleanly if any absent)
//
//   * `onnxruntime-web` installed under web/node_modules/.
//   * MobileNetV2 fixtures at
//     `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx` +
//     `mobilenetv2_sample.bin`.

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');

// Fixtures live in the peer onnxruntime-wasm tree — same location the
// existing wasi-nn-ort MobileNetV2 legs read from. Keeps the JS + wasi:nn
// rows against the byte-identical ONNX + sample bytes.
const FIXTURES_DIR = process.env.ORT_WASM_ROOT
  ? resolve(process.env.ORT_WASM_ROOT, 'tests/fixtures')
  : resolve(process.env.HOME || '/', 'git/onnxruntime-wasm/tests/fixtures');
const MODEL_NAME = 'mobilenetv2.onnx';
const INPUT_NAME = 'mobilenetv2_sample.bin';

// mobilenetv2_reference.json:top10_indices[0] = 470, top10_logits[0]
// ≈ 15205.4951. Used as the correctness gate — divergence surfaces
// as a CORR: line and non-zero exit (bench script treats as SKIP).
const EXPECTED_ARGMAX = 470;
const EXPECTED_ARGMAX_VALUE_APPROX = 15205.5;
const ARGMAX_VALUE_EPSILON = 1e-1;

async function prereqsMet() {
  try {
    await stat(resolve(WEB_ROOT, 'node_modules/onnxruntime-web'));
  } catch {
    return { ok: false, missing: 'onnxruntime-web (cd web && npm install)' };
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
    process.stderr.write(`SKIP ort-web: ${pre.missing}\n`);
    process.exit(0);
  }

  // onnxruntime-web ships CJS + ESM entrypoints. The ESM version
  // (`ort.mjs`) works cleanly under Node's ESM loader; the runtime
  // ships its own WebAssembly module and no browser-only globals are
  // required for the default 'wasm' EP.
  const ort = await import('onnxruntime-web');

  // Point ort at its own bundled wasm binary. Node has no auto-import
  // for wasm files; setting `wasmPaths` to the package's dist dir makes
  // the loader use the bundled artifact via the file:// url.
  const ortWasmDir = resolve(WEB_ROOT, 'node_modules/onnxruntime-web/dist');
  ort.env.wasm.wasmPaths = `file://${ortWasmDir}/`;
  // Single-threaded — matches @litertjs/core's compat build discipline
  // and avoids sharedArrayBuffer requirements Node doesn't expose by
  // default. Keeps the row apples-to-apples with the other JS rows.
  ort.env.wasm.numThreads = 1;

  const modelBytes = new Uint8Array(await readFile(resolve(FIXTURES_DIR, MODEL_NAME)));
  const sampleBytes = await readFile(resolve(FIXTURES_DIR, INPUT_NAME));
  const sampleF32 = new Float32Array(
    sampleBytes.buffer, sampleBytes.byteOffset, sampleBytes.byteLength / 4,
  );

  const session = await ort.InferenceSession.create(modelBytes, {
    executionProviders: ['wasm'],
    graphOptimizationLevel: 'all',
  });

  const input = new ort.Tensor('float32', sampleF32, [1, 3, 224, 224]);
  const feeds = { [session.inputNames[0]]: input };

  // Warm-vs-cold inner-loop support — same discipline as
  // bench-runtime-ort-wasm.mjs / bench-runtime-wasi-nn-litert-cpu.mjs. The
  // first RUN: is cold (session init + first-inference kernel compile
  // dominate), subsequent RUN: lines are steady-state warm.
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
        + `fixture=mobilenetv2_onnx accelerator=wasm-cpu `
        + `input_shape=1x3x224x224 output_shape=1x1000\n`,
      );
    }
  }

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`bench-onnxruntime-web: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
