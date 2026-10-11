// Regenerate golden f32 baselines consumed by the tolerance-band
// asserts in `web/test/adopt-tvm-webgpu.test.mjs` (and future siblings).
//
// The baseline is the raw f32 sample bytes of the tvm-wasm variant's
// synthesize() output — the M13 CPU-only pipeline. tvm-webgpu is
// tolerance-band-checked against it because both variants dispatch the
// same Relax bytecode from the same seed; divergence comes from the
// decoder running on WebGPU kernels vs its CPU kernels (per M14.7/14.6e).
//
// Usage:
//   INFLECT_TTS_ROOT=/path/to/inflect-tts node web/scripts/regen-baselines.mjs
//
// Writes into `web/public/baselines/` (gitignored — derived data;
// regenerate whenever the CPU-decoder pipeline shifts).

import * as fs from 'node:fs';
import * as fsProm from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { createHash } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const BASELINE_DIR = resolve(WEB_ROOT, 'public/baselines');
const REPO_ROOT = resolve(WEB_ROOT, '..');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');
const ESPEAK_DATA_DIR = resolve(
  REPO_ROOT,
  'crates/phonemizer-provider-piper/vendor/espeak-ng-data',
);

const COMPOSED_TVM_WASM_NAME = 'inflect.runtime.tvm-wasm.wasm';

function installFetchShim() {
  globalThis.fetch = async (url) => {
    const s = typeof url === 'string' ? url : url.href;
    if (s.startsWith('/runtime')) {
      let rel = s.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${COMPOSED_TVM_WASM_NAME}`;
      }
      const bytes = await fsProm.readFile(`${PUBLIC_ROOT}${rel}`);
      return {
        ok: true,
        status: 200,
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
      };
    }
    if (s.startsWith('file://')) {
      const bytes = await fsProm.readFile(fileURLToPath(s));
      return {
        ok: true,
        status: 200,
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
      };
    }
    throw new Error(`regen-baselines fetch shim: refusing unsupported URL '${s}'`);
  };
}

async function main() {
  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }
  const { synthesize, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
  });
  const out = await synthesize(
    'A small voice can still have something meaningful to say.',
    { seed: 7 },
  );
  const bytes = new Uint8Array(
    out.samples.buffer, out.samples.byteOffset, out.samples.byteLength,
  );
  const md5 = createHash('md5').update(bytes).digest('hex');
  await fsProm.mkdir(BASELINE_DIR, { recursive: true });
  const outPath = resolve(BASELINE_DIR, 'tvm-wasm-seed7.f32.bin');
  await fsProm.writeFile(outPath, bytes);
  // eslint-disable-next-line no-console
  console.log(
    `wrote ${outPath} (${bytes.byteLength} bytes, ${out.samples.length} f32 samples, md5=${md5})`,
  );
  process.exit(0);
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`regen-baselines: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
