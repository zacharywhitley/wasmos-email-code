// Headless Node driver for the ExecuTorch XNNPACK MobileNetV2 adopt
// smoke. Sibling of executorch-runtime-webgpu.headless.mjs but for the
// CPU-only XNNPACK lane — no browser:webgpu, so mobilenet_v2.pte's
// standard partitioning (which the WebGPU delegate can't fully cover)
// runs end-to-end.
//
// # What this proves
//
//   1. Peer's smoke-wasi-sdk-xnnpack build (~/git/executorch-wasm/
//      examples/smoke-wasi-sdk-xnnpack/build/smoke.wasm) — MobileNetV2
//      inference through ExecuTorch's XNNPACK backend, wasi-sdk-built.
//   2. Composed adopt-mode artifact wasi-shims @0.2.6 → @0.2.3 via
//      the wac-plugged wasi-rs stack.
//   3. wasi:filesystem preopen serves 13 MB mobilenet_v2.pte through
//      wasi-p2-filesystem-cm (post-fs-pread-fix) to ExecuTorch's
//      MmapDataLoader.
//   4. wasmos-browser runtime-guest under Node+JSPI dispatches
//      wasi:cli/run@0.2.0#run; the smoke's runner.cpp emits SMOKE OK
//      on argmax=904 (the deterministic-ramp fixed-input mode).
//
// # Success line to stdout
//
//   HEADLESS: SMOKE PASS argmax=904 elapsed_ms=<N>
//
// # Prereqs (SKIP-and-exit-0 on any absent)
//
//   * web/public/runtime/xnnpack-executorch.runtime.wasm — produced by
//     bash scripts/compose-executorch-xnnpack-smoke.sh
//   * web/public/executorch/mobilenet_v2_xnnpack.pte
//   * Node 22+ (Node 26 default has JSPI).

import { stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { readFile } from 'node:fs/promises';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const EXEC_FIXTURE_ROOT = resolve(WEB_ROOT, 'public/executorch');

const COMPOSED_NAME = 'xnnpack-executorch.runtime.wasm';
const PTE_NAME = 'mobilenet_v2_xnnpack.pte';
const EXPECTED_ARGMAX = 904;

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
    } else if (s.startsWith('/executorch')) {
      path = `${EXEC_FIXTURE_ROOT}${s.slice('/executorch'.length)}`;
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
  const composedPath = resolve(PUBLIC_ROOT, COMPOSED_NAME);
  if (!(await exists(composedPath))) {
    console.error(`SKIP: ${composedPath} missing — run scripts/compose-executorch-xnnpack-smoke.sh first`);
    process.exit(0);
  }
  const ptePath = resolve(EXEC_FIXTURE_ROOT, PTE_NAME);
  if (!(await exists(ptePath))) {
    console.error(`SKIP: ${ptePath} missing — run scripts/compose-executorch-xnnpack-smoke.sh first`);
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

  const fsProvider = await createFetchFsProvider([
    { virtualPath: '/models', baseUrl: '/executorch', files: [PTE_NAME] },
  ]);

  configureRuntimePipeline({
    composedUrl: `/runtime/${COMPOSED_NAME}`,
    fsProvider,
    // XNNPACK lane is CPU-only — no webgpuProvider needed. The composed
    // has no browser:webgpu import (confirmed via `wasm-tools component wit`).
    // Auto-derive wire slots from the composed .wasm — see
    // `src/runtime/derive-wire-slots.js`.
    primitivesNames: slotsFor(deriveWireSlots(composedPath), 'wasip2:host/primitives@0.1.0'),
    // argv: [progname, pte_path, --fixed-input, --expected-argmax, N].
    // --fixed-input triggers the runner's deterministic ramp path;
    // asserts argmax=904 which matches the executorch native-rust bench.
    args: [
      'smoke',
      `/models/${PTE_NAME}`,
      '--fixed-input',
      '--expected-argmax',
      String(EXPECTED_ARGMAX),
    ],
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
  process.stderr.write('[headless] booted; dispatching wasi:cli/run@0.2.0#run\n');

  const t0 = performance.now();
  const { encodeFrame, decodeFrame } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));
  const argFrame = encodeFrame([]);
  const resultFrame = await boot.driver.callExport(
    instanceHandle, 'wasi:cli/run@0.2.0#run', argFrame,
  );
  const elapsedMs = performance.now() - t0;
  const _ = decodeFrame(resultFrame);

  process.stderr.write('[headless] dispatch returned normally\n');

  // Guest emits per-iter `RUN:` lines when INFLECT_INNER_RUNS is set,
  // plus the legacy `SMOKE OK:` line at the end. Forward RUN: lines
  // to stdout once so bench harness sees each RUN exactly one time;
  // non-RUN stdout (SMOKE OK etc.) goes to stderr.
  const stdoutLines = guestStdout.split('\n');
  const runLines = stdoutLines.filter(l => l.startsWith('RUN:'));
  const otherLines = stdoutLines.filter(l => !l.startsWith('RUN:') && l.length > 0);
  process.stderr.write('[headless] non-RUN guest stdout:\n');
  for (const l of otherLines) process.stderr.write(l + '\n');
  for (const l of runLines) process.stdout.write(l + '\n');

  // Verify SMOKE OK line + argmax.
  const okLine = stdoutLines.find(l => l.startsWith('SMOKE OK'));
  const argmaxMatch = guestStdout.match(/argmax=(\d+)/);
  if (!okLine || !argmaxMatch) {
    console.error('FAIL: no SMOKE OK line + argmax in guest stdout');
    process.exit(1);
  }
  const argmax = parseInt(argmaxMatch[1], 10);
  if (argmax !== EXPECTED_ARGMAX) {
    console.error(`FAIL: argmax=${argmax}, expected ${EXPECTED_ARGMAX}`);
    process.exit(1);
  }

  console.log(`HEADLESS: SMOKE PASS argmax=${argmax} elapsed_ms=${elapsedMs.toFixed(1)}`);
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`executorch-runtime-xnnpack: FAIL: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
