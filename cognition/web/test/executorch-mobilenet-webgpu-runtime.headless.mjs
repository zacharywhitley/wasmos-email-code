// ExecuTorch MobileNetV2 WebGPU adopt-mode driver — sibling of
// web/test/tvm-mobilenet-webgpu-runtime.headless.mjs but with
// ExecuTorch's WebGPU backend (VulkanBackend/wasi-dawn-shim) instead
// of TVM's Relax VM. Consumes the composed .wasm produced by
// scripts/compose-executorch-mobilenet-webgpu-runtime.sh.
//
// Uses `configureRuntimePipeline` + `bootRuntimePipeline` (from
// `web/src/runtime/speech.js`) with:
//   - fsProvider mounting the MobileNetV2 ExecuTorch fixture dir at /models
//     (the runner reads mobilenet_v2_webgpu.pte + mobilenet_v2_sample.bin
//      from that mount point).
//   - webgpuProvider via cognition's `createWebGpuHostImpl`, variant
//     'executorch' (matches existing web/test/executorch-runtime-webgpu.headless.mjs).
//   - primitivesVariant: 'v2' (composed uses V2 primitives).
//   - args passing the /models dir so the guest's main(argc, argv)
//     resolves .pte + input.bin under that WASI preopen.
//
// Emits `HEADLESS: SMOKE PASS argmax=<i> ...` on gold match. Gold is
// discovered empirically the first run and pinned in bench harness +
// aggregator once observed — the WebGPU .pte's argmax may differ from
// the CPU .pte's 904 depending on export pipeline (partitioner picks
// different ops for the WebGPU delegate).

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED_NAME = 'executorch-mobilenet-webgpu.runtime.wasm';
// Gold values are optional at driver level — the bench harness gates
// on them via env. When unset, we accept whatever argmax the guest
// emits and just gate on "produced an EXECUTORCH_OUT line".
const EXPECTED_ARGMAX = process.env.EXECUTORCH_EXPECTED_ARGMAX
  ? parseInt(process.env.EXECUTORCH_EXPECTED_ARGMAX, 10) : null;
const EXPECTED_ARGMAX_VALUE = process.env.EXECUTORCH_EXPECTED_ARGMAX_VALUE
  ? parseFloat(process.env.EXECUTORCH_EXPECTED_ARGMAX_VALUE) : null;
const ARGMAX_VALUE_TOL = 5e-3;

const FIXTURE_DIR = process.env.EXECUTORCH_MOBILENET_FIXTURE_DIR
  || resolve(process.env.HOME || '', 'git/cognition-models/mobilenet-v2-executorch');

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
    console.error(`SKIP: ${composedPath} missing — run scripts/compose-executorch-mobilenet-webgpu-runtime.sh first`);
    process.exit(0);
  }
  if (!(await exists(resolve(FIXTURE_DIR, 'mobilenet_v2_webgpu.pte')))) {
    console.error(`SKIP: .pte missing at ${FIXTURE_DIR}/mobilenet_v2_webgpu.pte`);
    process.exit(0);
  }
  if (!(await exists(resolve(FIXTURE_DIR, 'mobilenet_v2_sample.bin')))) {
    console.error(`SKIP: input fixture missing at ${FIXTURE_DIR}/mobilenet_v2_sample.bin`);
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
    { virtualPath: '/models', baseUrl: 'file://' + FIXTURE_DIR,
      files: ['mobilenet_v2_webgpu.pte', 'mobilenet_v2_sample.bin'] },
  ]);

  // Auto-derive the wire-slot NAMES from the composed .wasm's own
  // instance-type export tables. See `src/runtime/derive-wire-slots.js`
  // — every recompose can reshuffle slot order (see the debug arcs at
  // ExecuTorch Layer-3 fix `cognition/d0bf2ee` and TVM primitives fix
  // `cognition/edf3d7a` for how painful hand-maintained tables get),
  // and this side-steps the whole class.
  const wireSlots = deriveWireSlots(composedPath);
  configureRuntimePipeline({
    composedUrl: `/runtime/${COMPOSED_NAME}`,
    fsProvider,
    webgpuProvider,
    webgpuVariant: 'executorch',
    primitivesNames: slotsFor(wireSlots, 'wasip2:host/primitives@0.1.0'),
    webgpuNames: slotsFor(wireSlots, 'browser:webgpu/gpu@0.9.0'),
    args: ['executorch', '/models'],
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
    ],
  });

  process.stderr.write('[headless] boot pipeline...\n');
  const { boot, instanceHandle } = await bootRuntimePipeline((label) => {
    process.stderr.write(`[headless]   ${label}\n`);
  });

  const inferT0 = performance.now();
  const { encodeFrame, decodeFrame } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));
  const argFrame = encodeFrame([]);
  const resultFrame = await boot.driver.callExport(
    instanceHandle, 'wasi:cli/run@0.2.0#run', argFrame,
  );
  const inferenceMs = performance.now() - inferT0;
  const wallMs = performance.now() - wallT0;
  decodeFrame(resultFrame);

  // Guest emits per-iter `RUN:` lines when INFLECT_INNER_RUNS is set,
  // plus a final `EXECUTORCH_OUT:` line. Forward RUN: lines to our
  // stdout so the bench harness sees them once; EXECUTORCH_OUT: gates
  // the gold check. Non-RUN stdout lines (e.g., EXECUTORCH_OUT: and
  // any inline eprintlns that ended up in stdout) go to stderr so the
  // bench harness's grep '^RUN:' finds each RUN line exactly once.
  const stdoutLines = guestStdout.split('\n');
  const runLines = stdoutLines.filter(l => l.startsWith('RUN:'));
  const otherLines = stdoutLines.filter(l => !l.startsWith('RUN:') && l.length > 0);
  process.stderr.write('[headless] dispatch returned; non-RUN guest stdout:\n');
  for (const l of otherLines) process.stderr.write(l + '\n');
  for (const l of runLines) process.stdout.write(l + '\n');

  const outLine = stdoutLines.find(l => l.startsWith('EXECUTORCH_OUT:'));
  if (!outLine) {
    console.error('FAIL: no EXECUTORCH_OUT line in guest stdout');
    process.exit(1);
  }
  const argmax = parseInt((outLine.match(/argmax=(\d+)/) || ['', '-1'])[1], 10);
  const argmaxValue = parseFloat((outLine.match(/argmax_value=([0-9.-]+)/) || ['', 'NaN'])[1]);

  if (EXPECTED_ARGMAX !== null && argmax !== EXPECTED_ARGMAX) {
    console.error(`FAIL: argmax=${argmax}, expected ${EXPECTED_ARGMAX}`);
    process.exit(1);
  }
  if (EXPECTED_ARGMAX_VALUE !== null
      && Math.abs(argmaxValue - EXPECTED_ARGMAX_VALUE) > ARGMAX_VALUE_TOL) {
    console.error(`FAIL: argmax_value=${argmaxValue}, expected ~${EXPECTED_ARGMAX_VALUE}`);
    process.exit(1);
  }

  process.stdout.write(
    `HEADLESS: SMOKE PASS argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} `
    + `inference_ms=${inferenceMs.toFixed(1)} elapsed_ms=${wallMs.toFixed(1)}\n`,
  );
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`executorch-mobilenet-webgpu-runtime: FAIL: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
