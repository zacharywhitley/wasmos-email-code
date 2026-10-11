// M16.10 bench driver — one wasi:nn smoke run per subprocess
// invocation for the full-WebGPU variant of cognition's wasi:nn-tvm
// satisfier stack (encoder + decoder both dispatch through WebGPU).
//
// Sibling of `bench-runtime-wasi-nn-tvm-webgpu.mjs` (the hybrid driver);
// differs only in which composed artifact it loads. The shell
// aggregator `scripts/bench-wasi-nn-tvm-webgpu-full.sh` invokes this
// once per iteration and aggregates the RUN: lines into a `BENCH:`
// summary.
//
// # What this benches — Path A per M16.10 plan
//
// Same workload as the hybrid driver — the wasi:nn smoke consumer
// with synthetic decoder-only inputs. This is NOT the same workload as
// the M14/M15 full-pipeline bench harnesses; see the hybrid driver's
// header for the full caveat. What differs from the hybrid driver:
//
//   - Composed artifact: `wasi-nn-smoke-full.runtime.wasm` (built by
//     `scripts/compose-wasi-nn-smoke.sh --variant=full`), which links
//     `inflect.runtime.wasi-nn-tvm-webgpu-full.wasm` instead of the
//     hybrid variant.
//   - Under the hood the tvm-runtime-component this satisfier
//     transitively imports was built with `TVM_ENABLE_WEBGPU_FULL=1`
//     so both `enc_` and `dec_` sessions get a `[webgpu, cpu]` device
//     list. The eager enc+dec load per M16.9.2 pays both the WebGPU
//     encoder and decoder init cost inside the smoke's single
//     `graph::load` call.
//
// The smoke's compute() only runs the decoder, so the encoder-webgpu
// path is exercised at load time but not at compute time. Full-pipeline
// perf isolation between hybrid and full requires Path B (deferred).
//
// # Output shape (same as hybrid)
//
//   RUN: inference_ms=<f> wall_ms=<f> md5=<hex> samples=<n>

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');
const COMPOSED_NAME = 'wasi-nn-smoke-full.runtime.wasm';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, COMPOSED_NAME),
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
        rel = `/${COMPOSED_NAME}`;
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
    console.error(`SKIP bench-runtime-wasi-nn-tvm-webgpu-full: missing prereq: ${pre.missing}`);
    process.exit(0);
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { bootRuntimePipeline, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const { encodeFrame, decodeFrame, val } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));

  const webgpuProvider = await createWebGpuHostImpl();

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: MODEL_DIR },
    ]),
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
    webgpuProvider,
  });

  const { boot, instanceHandle } = await bootRuntimePipeline();

  const argFrame = encodeFrame([val.string('/models')]);

  const inferT0 = nowMs();
  const resultFrame = await boot.driver.callExport(
    instanceHandle,
    'tegmentum:wasi-nn-vits-smoke/tester#run',
    argFrame,
  );
  const inferenceMs = nowMs() - inferT0;

  const decoded = decodeFrame(resultFrame);
  if (decoded.length !== 1 || decoded[0].tag !== 'result') {
    throw new Error(`bench: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 200)}`);
  }
  const outer = decoded[0].val;
  if (!outer.isOk) {
    const message = outer.payload?.val ?? '<no message>';
    throw new Error(`bench smoke error: ${message}`);
  }
  const rec = outer.payload.val;
  const sampleCount = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
  const md5 = rec.find(([k]) => k === 'md5')[1].val;

  const wallMs = nowMs() - wallT0;

  process.stdout.write(
    `RUN: inference_ms=${inferenceMs.toFixed(1)} `
    + `wall_ms=${wallMs.toFixed(1)} `
    + `md5=${md5} samples=${sampleCount}\n`,
  );

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-wasi-nn-tvm-webgpu-full: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
