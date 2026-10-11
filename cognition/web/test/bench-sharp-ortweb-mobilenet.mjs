// bench-sharp-ortweb-mobilenet.mjs — libvips (via sharp) + Microsoft
// onnxruntime-web driver.
//
// # Why this row exists
//
// Third-tier JS baseline: "what a Node developer would actually build
// today with libvips + a JS inference runtime." Complements the raw
// ort-web row (which hand-feeds pre-normalized f32 bytes) with a
// real image-decode + preprocessing pipeline. That's what
// production code looks like — the raw-bin baseline was
// artificially advantaged.
//
// Also: validates the wasmos-image WIT + sharp backend end-to-end
// as a preprocessing pipeline. Same discipline that the wasm-side
// image classifier will use once the wit-tree fanout lands.
//
// # Discipline
//
// One-shot per subprocess; outer aggregator medians into a BENCH:
// line. Same shape as bench-onnxruntime-web.mjs.
//
// # What this measures
//
// Two spans per iteration:
//   * `inference_ms` — JS-observed wall around a synthetic-image
//     decode + resize + normalize + session.run() call. Sharp's
//     pipeline runs first; ORT wasm session.run() runs second.
//     Both are inside the timed span so the "libvips + inference"
//     end-to-end cost is what the row reports.
//   * `wall_ms` — full script wall from `performance.now()` first
//     call through inference return. Includes sharp import, ORT
//     import, wasm runtime instantiation, session create, first
//     encode of the synthetic test image.
//
// # Fixture
//
// Uses a SYNTHETIC 224×224 gradient image built on each subprocess
// via sharp — deterministic across runs, no external fixture. The
// argmax stability across runs is the correctness gate; the
// specific argmax value depends on ORT + the .onnx file at
// `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`.
//
// # Prerequisites (driver SKIPs cleanly if any absent)
//
//   * sharp installed under web/node_modules/.
//   * onnxruntime-web installed under web/node_modules/.
//   * mobilenetv2.onnx at
//     `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`.

import { stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { readFile } from 'node:fs/promises';
import { performance } from 'node:perf_hooks';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');

const FIXTURES_DIR = process.env.ORT_WASM_ROOT
  ? resolve(process.env.ORT_WASM_ROOT, 'tests/fixtures')
  : resolve(process.env.HOME || '/', 'git/onnxruntime-wasm/tests/fixtures');
const MODEL_NAME = 'mobilenetv2.onnx';

const EXPECTED_ARGMAX_STABLE = true; // any argmax is fine; stability check only

async function prereqsMet() {
  for (const p of ['node_modules/sharp', 'node_modules/onnxruntime-web']) {
    try {
      await stat(resolve(WEB_ROOT, p));
    } catch {
      return { ok: false, missing: p };
    }
  }
  try {
    await stat(resolve(FIXTURES_DIR, MODEL_NAME));
  } catch {
    return { ok: false, missing: `fixture ${resolve(FIXTURES_DIR, MODEL_NAME)}` };
  }
  return { ok: true };
}

async function main() {
  const wallT0 = performance.now();

  const pre = await prereqsMet();
  if (!pre.ok) {
    process.stderr.write(`SKIP sharp-ortweb: ${pre.missing}\n`);
    process.exit(0);
  }

  const sharpMod = await import('sharp');
  const sharp = sharpMod.default;

  // Build a synthetic 300×300 gradient RGB image. sharp is fed the
  // raw buffer + { raw: { width, height, channels } } shape, then
  // encoded to a PNG in memory. This models "a real Node caller has
  // a JPEG/PNG on disk and wants to classify it".
  const srcSize = 300;
  const rawRgb = Buffer.alloc(srcSize * srcSize * 3);
  for (let y = 0; y < srcSize; y++) {
    for (let x = 0; x < srcSize; x++) {
      const i = (y * srcSize + x) * 3;
      rawRgb[i] = (x * 255) / srcSize;
      rawRgb[i + 1] = (y * 255) / srcSize;
      rawRgb[i + 2] = ((x + y) * 255) / (srcSize * 2);
    }
  }
  const pngBytes = await sharp(rawRgb, {
    raw: { width: srcSize, height: srcSize, channels: 3 },
  })
    .png()
    .toBuffer();

  const ort = await import('onnxruntime-web');
  const ortWasmDir = resolve(WEB_ROOT, 'node_modules/onnxruntime-web/dist');
  ort.env.wasm.wasmPaths = `file://${ortWasmDir}/`;
  ort.env.wasm.numThreads = 1;

  const modelBytes = new Uint8Array(await readFile(resolve(FIXTURES_DIR, MODEL_NAME)));
  const session = await ort.InferenceSession.create(modelBytes, {
    executionProviders: ['wasm'],
    graphOptimizationLevel: 'all',
  });

  const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));

  let firstArgmax = null;
  for (let i = 0; i < INNER_RUNS; i++) {
    const inferT0 = performance.now();

    // libvips preprocessing: decode PNG → resize to 224×224 with
    // Lanczos → strip alpha → raw rgb bytes.
    const resized = await sharp(pngBytes)
      .resize(224, 224, { kernel: 'lanczos3', fit: 'fill' })
      .removeAlpha()
      .raw()
      .toBuffer();

    // ImageNet normalization + NCHW reshape.
    // mean = [0.485, 0.456, 0.406], std = [0.229, 0.224, 0.225]
    const means = [0.485, 0.456, 0.406];
    const stds = [0.229, 0.224, 0.225];
    const nPix = 224 * 224;
    const tensorData = new Float32Array(3 * nPix);
    for (let px = 0; px < nPix; px++) {
      for (let ch = 0; ch < 3; ch++) {
        const srcIdx = px * 3 + ch;
        const dstIdx = ch * nPix + px;
        tensorData[dstIdx] = (resized[srcIdx] / 255 - means[ch]) / stds[ch];
      }
    }

    // ORT inference.
    const input = new ort.Tensor('float32', tensorData, [1, 3, 224, 224]);
    const feeds = { [session.inputNames[0]]: input };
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
    if (i === 0) firstArgmax = argmax;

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
        + `fixture=synthetic_gradient_300x300_via_sharp_to_pngbytes `
        + `accelerator=wasm-cpu-with-libvips-preprocessing `
        + `input_shape=1x3x224x224 output_shape=1x${samples}\n`,
      );
    } else if (argmax !== firstArgmax) {
      throw new Error(
        `bench: warm iter ${i} argmax=${argmax} diverged from cold argmax=${firstArgmax}`,
      );
    }
  }

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`bench-sharp-ortweb-mobilenet: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
