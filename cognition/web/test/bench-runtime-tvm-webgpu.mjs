// M14.10 bench driver — one synthesize per subprocess invocation for
// the hybrid CPU-encoder + WebGPU-decoder variant.
//
// Sibling of `web/test/bench-runtime-tvm-wasm.mjs` (M13.8); the shell
// aggregator `scripts/bench-tvm-webgpu.sh` invokes this once per
// iteration and aggregates the RUN: lines into a `BENCH:` summary.
//
// # Why one-shot per subprocess
//
// The hybrid tvm-runtime-component (M14.8) is the same dual-model
// variant as tvm-wasm — accepts exactly two `session::load` calls
// (encoder=`enc_`, decoder=`dec_`). A second `synthesize()` inside the
// same instance would trigger a third load and fail with
// `invalid-model`. Same discipline as bench-runtime-tvm-wasm.mjs.
//
// # Timings
//
//   - `inference_ms`: around `boot.driver.callExport(...)` for the
//     `tegmentum:ai/speech#synthesize` call. Excludes boot pipeline,
//     WebGPU device request, module compile, session load.
//   - `wall_ms`: around the whole subprocess main — boot pipeline +
//     WebGPU adapter+device request + fetch+parse+register+instantiate
//     + callExport + decodeFrame. What a caller sees on cold start.
//
// # Output shape
//
//   RUN: inference_ms=<f> wall_ms=<f> md5=<hex> samples=<n>

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { createHash } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const REPO_ROOT = resolve(WEB_ROOT, '..');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');
const ESPEAK_DATA_DIR = resolve(
  REPO_ROOT,
  'crates/phonemizer-provider-piper/vendor/espeak-ng-data',
);
const COMPOSED_TVM_WEBGPU_NAME = 'inflect.runtime.tvm-webgpu.wasm';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'config.json'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, COMPOSED_TVM_WEBGPU_NAME),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      let rel = asString.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${COMPOSED_TVM_WEBGPU_NAME}`;
      }
      const path = `${PUBLIC_ROOT}${rel}`;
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

function nowMs() {
  return performance.now();
}

async function main() {
  const wallT0 = nowMs();

  const pre = await prereqsMet();
  if (!pre.ok) {
    // eslint-disable-next-line no-console
    console.error(`SKIP bench-runtime-tvm-webgpu: missing prereq: ${pre.missing}`);
    process.exit(0);
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { configureRuntimePipeline, bootRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { encodeFrame, decodeFrame, val } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));
  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));

  const webgpuProvider = await createWebGpuHostImpl();

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
    webgpuProvider,
  });

  const TEXT = 'A small voice can still have something meaningful to say.';
  const SEED = 7;

  const { boot, instanceHandle } = await bootRuntimePipeline();

  const optRec = [
    ['speed', val.none()],
    ['variation', val.none()],
    ['seed', val.some(val.u64(BigInt(SEED)))],
  ];
  const argFrame = encodeFrame([
    val.string(TEXT),
    val.some(val.record(optRec)),
  ]);

  const inferT0 = nowMs();
  const resultFrame = await boot.driver.callExport(
    instanceHandle, 'tegmentum:ai/speech#synthesize', argFrame,
  );
  const inferenceMs = nowMs() - inferT0;

  const decoded = decodeFrame(resultFrame);
  if (decoded.length !== 1 || decoded[0].tag !== 'result') {
    throw new Error(`bench: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 200)}`);
  }
  const outer = decoded[0].val;
  if (!outer.isOk) {
    const errVariant = outer.payload;
    const caseName = errVariant?.val?.case ?? 'unknown';
    const message = errVariant?.val?.payload?.val ?? '';
    throw new Error(`bench synth error ${caseName}: ${message}`);
  }
  const audioRec = outer.payload.val;
  const samplesWire = audioRec.find(([k]) => k === 'samples')[1].val;
  const samples = Float32Array.from(samplesWire.map((v) => v.val));

  const wallMs = nowMs() - wallT0;

  const sampleBytes = new Uint8Array(
    samples.buffer, samples.byteOffset, samples.byteLength,
  );
  const md5 = createHash('md5').update(sampleBytes).digest('hex');

  process.stdout.write(
    `RUN: inference_ms=${inferenceMs.toFixed(1)} `
    + `wall_ms=${wallMs.toFixed(1)} `
    + `md5=${md5} samples=${samples.length}\n`,
  );

  // wgpu-native's live GPUDevice keeps the event loop alive; force
  // exit so the wrapper shell script can move on to the next
  // iteration. Same discipline as runtime-tvm-webgpu.test.mjs.
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-tvm-webgpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
