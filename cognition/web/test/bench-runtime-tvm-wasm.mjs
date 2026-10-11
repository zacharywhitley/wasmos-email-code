// M13.8 bench driver — one synthesize per subprocess invocation.
// Emits a `RUN:` line consumed by `scripts/bench-tvm-wasm.sh`, which
// invokes this driver N times (once per bench iteration) and
// aggregates the medians into a `BENCH:` summary.
//
// # Why one-shot per subprocess
//
// The tvm-runtime-component ships a dual-model variant that accepts
// exactly two `session::load` calls (encoder=`enc_`, decoder=`dec_`),
// routed by load order. A second `synthesize()` inside the same
// component instance would trigger a third `session::load` and fail
// with `invalid-model`. Cheapest way to get repeatable timings is to
// fresh-boot per iteration; the wrapper shell script handles the
// iteration loop.
//
// # Timings
//
//   - `inference_ms`: around `boot.driver.callExport(...)` for the
//     `tegmentum:ai/speech#synthesize` call. Mirrors bench_tvm.rs's
//     `inference_seconds` (which brackets `call_synthesize` inside
//     `run_synthesize`).
//   - `wall_ms`: around the whole subprocess main — boot pipeline
//     (fetch+parse+register+instantiate) + warmup-ort-noop +
//     callExport + decodeFrame. Mirrors bench_tvm.rs's outer `wall_ms`
//     (which brackets the full `run_synthesize` including component
//     load + linker + instantiate).
//
// # Output shape
//
//   RUN: inference_ms=<f> wall_ms=<f> md5=<hex> samples=<n>
//
// The shell aggregator computes medians and emits the standard
// `BENCH:` line for `perf-ort-vs-tvm.md`'s third row.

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
const COMPOSED_TVM_WASM_NAME = 'inflect.runtime.tvm-wasm.wasm';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'config.json'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, COMPOSED_TVM_WASM_NAME),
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
        rel = `/${COMPOSED_TVM_WASM_NAME}`;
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
    console.error(`SKIP bench-runtime-tvm-wasm: missing prereq: ${pre.missing}`);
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

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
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
}

main().catch((e) => {
  console.error(`bench-runtime-tvm-wasm: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
