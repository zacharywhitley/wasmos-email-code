// TVM MobileNetV2 WebGPU adopt-mode driver — mirrors
// executorch-runtime-webgpu.headless.mjs but for the TVM WebGPU
// composed .wasm (tvm-mobilenet-webgpu.runtime.wasm, built by
// scripts/compose-tvm-mobilenet-webgpu-runtime.sh).
//
// Runs through wasmos-browser's `configureRuntimePipeline` +
// `bootRuntimePipeline` (from `web/src/runtime/speech.js`) with:
//   - fsProvider mounting the MobileNetV2 fixture dir at /models
//   - webgpuProvider via cognition's `createWebGpuHostImpl`
//   - primitivesVariant: 'v2' (composed uses V2 primitives)
//   - args passing the fixture dir path — the wasm's main() reads
//     mobilenetv2_sample.bin from argv[1] and prints TVM_OUT:
//     argmax=... argmax_value=... to wasi:cli/stdout
//
// # Warm-vs-cold discipline
//
// Passes `INFLECT_INNER_RUNS` through the env allowlist. The C
// runner reads it and loops the inference N times INSIDE main(),
// emitting one `TVM_OUT: … warm=0/1` line per iteration. Iteration
// 0 is cold (VM setup + WGSL compile + first forward), iterations
// 1..N are warm (same VM instance, just re-run). See the runner
// file header for why this is done inside main() rather than via
// multiple wasi:cli/run invocations.
//
// Emits one `RUN:` line per parsed `TVM_OUT` line, with wall_ms
// accumulated from wallT0. Shape matches the ORT/TVM wasi:nn
// family drivers so the harness (bench-runtime-tvm-mobilenet-webgpu.sh)
// can consume it uniformly.

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

// Variant seam — LITERT lane (TFLite → ONNX → TVM Relax → WebGPU
// per scripts/tvm-compile-litert-mobilenet-webgpu.py) reuses this
// driver with a different composed artifact name + argmax
// expectations.  Bench wrapper sets these via env:
//
//   TVM_ADOPT_COMPOSED_NAME=tvm-mobilenet-webgpu-litert.runtime.wasm
//   TVM_ADOPT_EXPECTED_ARGMAX=795
//   TVM_ADOPT_EXPECTED_ARGMAX_VALUE=skip      # unknown until first run
//
// Setting `TVM_ADOPT_EXPECTED_ARGMAX_VALUE=skip` disables the
// tolerance check so a first-time-through run captures the value
// which can then be baked back in.
const COMPOSED_NAME =
  process.env.TVM_ADOPT_COMPOSED_NAME || 'tvm-mobilenet-webgpu.runtime.wasm';
const EXPECTED_ARGMAX = process.env.TVM_ADOPT_EXPECTED_ARGMAX
  ? parseInt(process.env.TVM_ADOPT_EXPECTED_ARGMAX, 10)
  : 470;
const EXPECTED_ARGMAX_VALUE_RAW =
  process.env.TVM_ADOPT_EXPECTED_ARGMAX_VALUE || '15205.5078';
const CHECK_ARGMAX_VALUE = EXPECTED_ARGMAX_VALUE_RAW !== 'skip';
const EXPECTED_ARGMAX_VALUE = CHECK_ARGMAX_VALUE
  ? parseFloat(EXPECTED_ARGMAX_VALUE_RAW)
  : NaN;
const ARGMAX_VALUE_TOL = process.env.TVM_ADOPT_ARGMAX_VALUE_TOL
  ? parseFloat(process.env.TVM_ADOPT_ARGMAX_VALUE_TOL)
  : 5e-4;

const FIXTURE_DIR = process.env.MOBILENET_FIXTURE_DIR
  || resolve(process.env.HOME || '', 'git/onnxruntime-wasm/tests/fixtures');

async function exists(p) { try { await stat(p); return true; } catch { return false; } }

function installFetchShim() {
  globalThis.fetch = async (url) => {
    const s = typeof url === 'string' ? url : String(url);
    let path;
    if (s.startsWith('/runtime')) {
      let rel = s.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${COMPOSED_NAME}`;
      }
      path = `${PUBLIC_ROOT}${rel}`;
    } else if (s.startsWith('file://')) {
      path = fileURLToPath(s);
    } else {
      throw new Error(`headless fetch shim: unsupported URL '${s}'`);
    }
    const bytes = await readFile(path);
    return {
      ok: true, status: 200, statusText: 'OK',
      arrayBuffer: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
      text: async () => bytes.toString('utf-8'),
      blob: async () => new Blob([bytes]),
    };
  };
}

async function main() {
  const wallT0 = performance.now();
  const composedPath = resolve(PUBLIC_ROOT, COMPOSED_NAME);
  if (!(await exists(composedPath))) {
    console.error(`SKIP: ${composedPath} missing — run scripts/compose-tvm-mobilenet-webgpu-runtime.sh first`);
    process.exit(0);
  }
  if (!(await exists(resolve(FIXTURE_DIR, 'mobilenetv2_sample.bin')))) {
    console.error(`SKIP: fixture missing at ${FIXTURE_DIR}/mobilenetv2_sample.bin`);
    process.exit(0);
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { bootRuntimePipeline, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createFetchFsProvider } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));

  // Capture guest stdout — one TVM_OUT: line per iteration.
  let guestStdout = '';
  const origLog = console.log;
  const origWarn = console.warn;
  console.log = (...args) => {
    if (args[0] === '[adopt stdout]' && typeof args[1] === 'string') {
      guestStdout += args[1];
      if (!args[1].endsWith('\n')) guestStdout += '\n';
    } else {
      origLog.apply(console, args);
    }
  };
  console.warn = (...args) => {
    if (args[0] === '[adopt stderr]' && typeof args[1] === 'string') {
      process.stderr.write(`[guest stderr] ${args[1]}${args[1].endsWith('\n') ? '' : '\n'}`);
    } else {
      origWarn.apply(console, args);
    }
  };

  const webgpuProvider = await createWebGpuHostImpl();

  const fsProvider = await createFetchFsProvider([
    { virtualPath: '/models', baseUrl: 'file://' + FIXTURE_DIR, files: ['mobilenetv2_sample.bin'] },
  ]);

  // Auto-derive the wire-slot NAMES from the composed .wasm's own
  // instance-type export tables. See `src/runtime/derive-wire-slots.js`
  // — every recompose can reshuffle slot order, and this side-steps
  // the ExecuTorch-Layer-3 / TVM-primitives class of drift-and-debug
  // bugs. `slotsFor` throws with an interface-list hint if the
  // composed artefact doesn't import the requested interface.
  const wireSlots = deriveWireSlots(composedPath);
  configureRuntimePipeline({
    composedUrl: `/runtime/${COMPOSED_NAME}`,
    fsProvider,
    webgpuProvider,
    primitivesNames: slotsFor(wireSlots, 'wasip2:host/primitives@0.1.0'),
    webgpuNames: slotsFor(wireSlots, 'browser:webgpu/gpu@0.9.0'),
    args: ['tvm', '/models'],
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
      'wasi:cli/terminal-input@0.2.0',
      'wasi:cli/terminal-output@0.2.0',
      'wasi:cli/terminal-stdin@0.2.0',
      'wasi:cli/terminal-stdout@0.2.0',
      'wasi:cli/terminal-stderr@0.2.0',
    ],
  });

  process.stderr.write('[headless] boot pipeline...\n');
  const { boot, instanceHandle } = await bootRuntimePipeline((label) => {
    process.stderr.write(`[headless]   ${label}\n`);
  });

  const { encodeFrame, decodeFrame } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));

  // ONE wasi:cli/run call — the C runner's main() loops the inference
  // INFLECT_INNER_RUNS times internally (env passthrough via the
  // 'INFLECT_' allowlist prefix in speech.js). Re-calling wasi:cli/run
  // traps at wasi-libc's atexit; looping inside main is the clean path.
  const invokeT0 = performance.now();
  const resultFrame = await boot.driver.callExport(
    instanceHandle, 'wasi:cli/run@0.2.0#run', encodeFrame([]),
  );
  const invokeMs = performance.now() - invokeT0;
  decodeFrame(resultFrame);

  process.stderr.write('[headless] dispatch returned; guest stdout:\n');
  process.stderr.write(guestStdout);

  const tvmLines = guestStdout.split('\n').filter(l => l.startsWith('TVM_OUT:'));
  if (tvmLines.length === 0) {
    console.error('FAIL: no TVM_OUT line in guest stdout');
    process.exit(1);
  }

  // Prefer per-iter `inference_ms` from the runner's TVM_OUT line
  // (measured via clock_gettime(CLOCK_MONOTONIC) inside main()); fall
  // back to amortizing invokeMs when older runner binaries emit lines
  // without the inference_ms field.
  let sawExpectedArgmax = false;
  const invokeMsAmortized = invokeMs / tvmLines.length;
  for (let i = 0; i < tvmLines.length; i++) {
    const line = tvmLines[i];
    const argmax = parseInt((line.match(/argmax=(\d+)/) || ['', '-1'])[1], 10);
    const argmaxValue = parseFloat((line.match(/argmax_value=([0-9.-]+)/) || ['', 'NaN'])[1]);
    const samples = parseInt((line.match(/samples=(\d+)/) || ['', '-1'])[1], 10);
    const warm = parseInt((line.match(/warm=(\d+)/) || ['', '0'])[1], 10);
    const guestInfMatch = line.match(/inference_ms=([0-9.]+)/);
    const iterMs = guestInfMatch ? parseFloat(guestInfMatch[1]) : invokeMsAmortized;

    if (argmax !== EXPECTED_ARGMAX) {
      console.error(`FAIL: iter ${i}: argmax=${argmax}, expected ${EXPECTED_ARGMAX}`);
      process.exit(1);
    }
    if (CHECK_ARGMAX_VALUE
        && Math.abs(argmaxValue - EXPECTED_ARGMAX_VALUE) > ARGMAX_VALUE_TOL) {
      console.error(`FAIL: iter ${i}: argmax_value=${argmaxValue}, expected ~${EXPECTED_ARGMAX_VALUE}`);
      process.exit(1);
    }
    if (argmax === EXPECTED_ARGMAX) sawExpectedArgmax = true;

    // wall_ms from subprocess start (matches ORT/TVM wasi:nn drivers).
    const cumWallMs = performance.now() - wallT0;
    process.stdout.write(
      `RUN: inference_ms=${iterMs.toFixed(1)} `
      + `wall_ms=${cumWallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} `
      + `samples=${samples} warm=${warm}\n`,
    );
  }

  // Legacy SMOKE PASS line preserved for callers that grep this shape.
  // Uses the LAST iter's values (warm-steady).
  const lastLine = tvmLines[tvmLines.length - 1];
  const lastArgmax = parseInt((lastLine.match(/argmax=(\d+)/) || ['', '-1'])[1], 10);
  const lastAxv = parseFloat((lastLine.match(/argmax_value=([0-9.-]+)/) || ['', 'NaN'])[1]);
  const lastInfMatch = lastLine.match(/inference_ms=([0-9.]+)/);
  const lastIterMs = lastInfMatch ? parseFloat(lastInfMatch[1]) : invokeMsAmortized;
  const wallMs = performance.now() - wallT0;
  process.stdout.write(
    `HEADLESS: SMOKE PASS argmax=${lastArgmax} argmax_value=${lastAxv.toFixed(4)} `
    + `inference_ms=${lastIterMs.toFixed(1)} elapsed_ms=${wallMs.toFixed(1)}\n`,
  );

  if (!sawExpectedArgmax) {
    console.error(`FAIL: no iteration produced argmax=${EXPECTED_ARGMAX}`);
    process.exit(1);
  }
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`tvm-mobilenet-webgpu-runtime: FAIL: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
