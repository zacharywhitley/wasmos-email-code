// Bench driver — `wasi-nn-image-classify-litert-composed.wasm` through
// wasmos-browser + wasmos-image + LiteRT satisfier + LiteRT runtime.
//
// # Contract
//
// Same discipline as `bench-runtime-wasi-nn-litert-cpu.mjs`:
// per-subprocess boot; INFLECT_INNER_RUNS loop for warm-median
// separation from cold; RUN: / CORR: line format for the outer
// aggregator shell to consume.
//
// The classify entrypoint is:
//   tester.classify(image-path, model-path[?encoding=<enc>])
//
// The wasm side then reads image bytes → wasmos:image decode + preprocess
// → wasi:nn compute → argmax.

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import * as fs from 'node:fs';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const ROOT = resolve(WEB_ROOT, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public');

const COMPOSED_NAME = 'wasi-nn-image-classify-litert.runtime.wasm';

function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      let rel = asString.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${COMPOSED_NAME}`;
      }
      const path = `${PUBLIC_ROOT}/adopt${rel}`;
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    if (asString.startsWith('file://')) {
      const path = fileURLToPath(asString);
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    throw new Error(`bench fetch shim: refusing unsupported URL '${asString}'`);
  };
}

const FIXTURE_DIR =
  process.env.LITERT_MOBILENET_ROOT
  || resolve(process.env.HOME || '/', 'git/cognition-models/mobilenet-v2-litert');

const MODEL_TFLITE = 'mobilenet_v2_1.0_224.tflite';
// The image fixture is generated on the fly — a synthetic 300x300
// gradient PNG that we drop into /tmp so the composed wasm can read
// it through wasi:filesystem preopens.
const IMAGE_TMP = resolve(process.env.TMPDIR || '/tmp', 'wasi-nn-image-classify-bench-input.png');

function nowMs() {
  return performance.now();
}

async function ensurePresent(p) {
  try {
    await stat(p);
    return true;
  } catch {
    return false;
  }
}

async function main() {
  const wallT0 = nowMs();

  const composed = resolve(WEB_ROOT, 'public/runtime/wasi-nn-image-classify-litert.runtime.wasm');
  if (!(await ensurePresent(composed))) {
    process.stderr.write(
      `SKIP wasi-nn-image-classify-litert: composed wasm missing at ${composed}\n`,
    );
    process.stderr.write(
      `    build: bash scripts/compose-wasi-nn-image-classify-litert.sh\n`
      + `    publish: cp target/wasm32-wasip1/release/wasi-nn-image-classify-litert-composed.wasm ${composed}\n`,
    );
    process.exit(0);
  }
  const modelPath = resolve(FIXTURE_DIR, MODEL_TFLITE);
  if (!(await ensurePresent(modelPath))) {
    process.stderr.write(`SKIP wasi-nn-image-classify-litert: model fixture missing at ${modelPath}\n`);
    process.exit(0);
  }

  // Build the synthetic gradient PNG once per subprocess.
  const sharp = (await import('sharp')).default;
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
  fs.writeFileSync(IMAGE_TMP, pngBytes);

  installFetchShim();
  if (typeof globalThis.crypto === 'undefined') {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { bootRuntimePipeline, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { encodeFrame, decodeFrame, val } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));

  configureRuntimePipeline({
    // This composed artefact imports standard WASI (wasi:cli / wasi:io /
    // wasi:filesystem @0.2.3) directly rather than cognition's
    // `wasip2:host/primitives@0.1.0` shim — no primitivesNames needed.
    // The stale `primitivesVariant: 'v2'` that lived here was a no-op
    // the pipeline silently ignored; caught by the auto-derive helper's
    // interface-not-imported check.
    composedUrl: `file://${composed}`,
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: FIXTURE_DIR },
      { virtualPath: '/inputs', hostPath: dirname(IMAGE_TMP) },
    ]),
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
      // Plan-v1 composition skips the wasi_stack plug for this row
      // (task #1169 — wac-graph rejects the wasi:io/streams
      // ResourceId divergence between wasi_stack and
      // cognition-model-component). wasi_stack was the sole
      // consumer of `wasip2:host/primitives@0.1.0`, so the composed
      // .wasm no longer declares that import. Suppressing the
      // registration here matches the composed .wasm's actual
      // shape; wasmcm rejects an unsatisfied import.
      'wasip2:host/primitives@0.1.0',
    ],
    // The load-bearing new setting: enables the sharp-backed
    // wasmos:image router.
    wasmosImageEnabled: true,
    // Plan-v1 composition (via cognitionc/wasmos-compose) can't
    // safely plug wasi_stack into `cognition-model-component`
    // because model-store's WIT imports `wasi:http/types` whose
    // embedded `wasi:io/streams.input-stream` ResourceId diverges
    // from wasi_stack's — see task #1169 for the wac-graph
    // validation trap. Instead, leave model-store's wasi:*@0.2.3
    // imports on the outer world and satisfy them here via
    // wasi:io + wasi:http host routers.
    wasiHttpEnabled: true,
    // Trap-routers for cognition-model-component's un-plugged
    // wasi:*@0.2.3 imports (task #1169). These aren't called on
    // the fixture-preopen bench path.
    wasiTrapUnpluggedImports: true,
    // Wire real wasi:filesystem/{types,preopens}@0.2.3 routers
    // against the configured fsProvider. LiteRT's model-load
    // path calls into wasi:filesystem to open + read the
    // .tflite; a trap-router breaks classify() on the first
    // preopens.get-directories call.
    wasiFilesystemEnabled: true,
  });

  const { boot, instanceHandle } = await bootRuntimePipeline();

  const imageArg = `/inputs/${IMAGE_TMP.split('/').pop()}`;
  const modelArg = `/models/${MODEL_TFLITE}?encoding=tensorflowlite`;

  const argFrame = encodeFrame([
    val.string(imageArg),
    val.string(modelArg),
  ]);

  // If INFLECT_BATCH_IMAGES is set, call classify-batch once with
  // N image paths (colon-separated) instead of the classify() loop.
  // Emits one RUN: line per image + a SUMMARY line with batch_total_ms.
  const BATCH_LIST = (process.env.INFLECT_BATCH_IMAGES || '').split(':').filter(Boolean);
  if (BATCH_LIST.length > 0) {
    const batchArgFrame = encodeFrame([
      val.list(BATCH_LIST.map((p) => val.string(p))),
      val.string(modelArg),
    ]);
    const batchT0 = nowMs();
    const batchFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-image-classify-smoke/tester#classify-batch',
      batchArgFrame,
    );
    const batchMs = nowMs() - batchT0;
    const dec = decodeFrame(batchFrame);
    const outer = dec[0].val;
    if (!outer.isOk) {
      throw new Error(`batch smoke error: ${outer.payload?.val ?? '<no message>'}`);
    }
    const results = outer.payload.val;  // list of smoke-result records
    const per = batchMs / results.length;
    for (let i = 0; i < results.length; i++) {
      const rec = results[i].val;
      const argmax = rec.find(([k]) => k === 'argmax')[1].val >>> 0;
      const argmaxValue = rec.find(([k]) => k === 'argmax-value')?.[1].val ?? NaN;
      const samples = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
      process.stdout.write(
        `RUN: iter=${i + 1} inference_ms=${per.toFixed(2)} argmax=${argmax} `
        + `argmax_value=${Number(argmaxValue).toFixed(4)} samples=${samples} `
        + `warm=${i === 0 ? 0 : 1} mode=batch batch_total_ms=${batchMs.toFixed(1)}\n`,
      );
    }
    process.stdout.write(
      `SUMMARY: mode=batch n=${results.length} total_ms=${batchMs.toFixed(1)} per_image_ms=${per.toFixed(2)}\n`,
    );
    return;
  }

  const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));

  let firstArgmax = null;

  for (let i = 0; i < INNER_RUNS; i++) {
    const iterT0 = nowMs();
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-image-classify-smoke/tester#classify',
      argFrame,
    );
    const inferenceMs = nowMs() - iterT0;

    const decoded = decodeFrame(resultFrame);
    if (decoded.length !== 1 || decoded[0].tag !== 'result') {
      throw new Error(`bench: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 200)}`);
    }
    const outer = decoded[0].val;
    if (!outer.isOk) {
      throw new Error(`bench smoke error: ${outer.payload?.val ?? '<no message>'}`);
    }
    const rec = outer.payload.val;
    const sampleCount = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
    const argmax = rec.find(([k]) => k === 'argmax')[1].val >>> 0;
    const argmaxValue = rec.find(([k]) => k === 'argmax-value')?.[1].val ?? NaN;

    const wallMs = i === 0 ? nowMs() - wallT0 : inferenceMs;
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${Number(argmaxValue).toFixed(4)} samples=${sampleCount} `
      + `warm=${i === 0 ? 0 : 1}\n`,
    );

    if (i === 0) {
      firstArgmax = argmax;
      process.stdout.write(
        `CORR: argmax=${argmax} argmax_expected=stable-across-runs `
        + `argmax_value=${Number(argmaxValue).toFixed(4)} `
        + `fixture=synthetic_gradient_300x300_via_sharp_to_pngbytes `
        + `accelerator=wasi-nn-litert-with-wasmos-image-preprocessing `
        + `input_shape=1x3x224x224 output_shape=1x${sampleCount}\n`,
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
  console.error(`bench-runtime-wasi-nn-image-classify-litert: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
