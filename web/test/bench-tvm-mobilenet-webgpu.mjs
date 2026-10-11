// TVM MobileNetV2 WebGPU bench driver — direct wasm instantiation
// through node:wasi + JSPI + cognition's WebGpuHost. Sibling of
// encoder-webgpu.test.mjs but for MobileNet + one-shot bench shape.
//
// Loads mobilenet_webgpu_test.wasm (built by
// scripts/tvm-mobilenet-webgpu-loader/build.sh from a TVM-compiled
// mobilenet_v2.tar), runs one MobileNetV2 inference, and prints
//   RUN: inference_ms=<f> wall_ms=<f> argmax=<n> argmax_value=<f> samples=1000
// so the wrapping shell can aggregate.
//
// # Prereqs
//   - scripts/tvm-mobilenet-webgpu-loader/build/mobilenet_webgpu_test.wasm
//     (built via scripts/tvm-mobilenet-webgpu-loader/build.sh)
//   - ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_sample.bin
//   - Node 22+ for JSPI

import { stat, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { WASI } from 'node:wasi';

import { Scratch, makeBrowserWebGpuImports } from './_webgpu-shim.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');

const WASM_PATH = resolve(REPO_ROOT, 'scripts/tvm-mobilenet-webgpu-loader/build/mobilenet_webgpu_test.wasm');
const FIXTURE_DIR = process.env.MOBILENET_FIXTURE_DIR
  || resolve(process.env.HOME || '', 'git/onnxruntime-wasm/tests/fixtures');
const SCRATCH_PAGES = 64;

async function exists(p) { try { await stat(p); return true; } catch { return false; } }

async function main() {
  const wallT0 = performance.now();

  if (!(await exists(WASM_PATH))) {
    console.error(`SKIP tvm-mobilenet-webgpu: wasm missing at ${WASM_PATH}`);
    console.error('  build via: bash scripts/tvm-mobilenet-webgpu-loader/build.sh');
    process.exit(0);
  }
  if (!(await exists(resolve(FIXTURE_DIR, 'mobilenetv2_sample.bin')))) {
    console.error(`SKIP tvm-mobilenet-webgpu: sample missing at ${FIXTURE_DIR}/mobilenetv2_sample.bin`);
    process.exit(0);
  }

  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const host = await createWebGpuHostImpl();

  // Capture stdout to parse TVM_OUT line. Node WASI writes wasi stdout
  // via a raw fd; we redirect by using our own writable stream (WASI's
  // stdout option). Simpler: let it go to process.stdout as normal;
  // we'll parse from a subprocess boundary (the wrapping shell captures
  // stdout for parsing). BUT — this bench IS the subprocess, so we
  // need TVM_OUT to end up on stdout, which it does by default (WASI
  // preview1 fd_write goes to Node's process.stdout).
  const wasi = new WASI({
    version: 'preview1',
    args: ['mobilenet_webgpu_test', '/data'],
    env: {},
    preopens: { '/data': FIXTURE_DIR },
    returnOnExit: true,
  });

  const wasmBytes = await readFile(WASM_PATH);
  const module = await WebAssembly.compile(wasmBytes);

  let memoryRef = null;
  const getMemory = () => {
    if (!memoryRef) throw new Error('memory not yet available');
    return memoryRef;
  };
  const scratch = new Scratch();
  const { imports: webgpuImports } =
    makeBrowserWebGpuImports(getMemory, host, scratch);

  const instance = await WebAssembly.instantiate(module, {
    wasi_snapshot_preview1: wasi.wasiImport,
    // The vendored tvm-rt-wasm at
    // `crates/tvm-runtime-component/vendor/tvm-rt-wasm/src/accelerators/webgpu/`
    // hardcodes `browser:webgpu/gpu@0.8.0`.  Aliased here so the
    // stale wasm loads against the current @0.9.0 shim (wire shape
    // hasn't drifted at the byte level).  The proper fix is a peer-
    // side rebuild after bumping WGPU_WIT_MOD in webgpu_js_impl.c.
    'browser:webgpu/gpu@0.9.0': webgpuImports,
    'browser:webgpu/gpu@0.8.0': webgpuImports,
  });
  memoryRef = instance.exports.memory;
  scratch.init(memoryRef, SCRATCH_PAGES);

  const promisingStart = typeof WebAssembly.promising === 'function'
    ? WebAssembly.promising(instance.exports._start)
    : instance.exports._start;

  wasi.initialize({
    exports: {
      memory: instance.exports.memory,
      _initialize: () => {},
    },
  });

  const inferT0 = performance.now();
  try {
    await promisingStart();
  } catch (e) {
    if (!(e && (e.code === 'WASI_EXIT' || String(e).includes('WASI_EXIT'))
              && (e.status === 0 || e.exitCode === 0))) {
      throw e;
    }
  }
  const inferenceMs = performance.now() - inferT0;
  const wallMs = performance.now() - wallT0;

  // Note: the wasm printed TVM_OUT to Node's stdout already. We emit
  // an additional RUN: line the wrapper parses. Both go to stdout,
  // and the wrapper greps for ^RUN: — TVM_OUT lines are ignored.
  process.stdout.write(
    `RUN: inference_ms=${inferenceMs.toFixed(1)} `
    + `wall_ms=${wallMs.toFixed(1)} `
    + `provider=tvm-mobilenet-webgpu\n`,
  );

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`bench-tvm-mobilenet-webgpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
