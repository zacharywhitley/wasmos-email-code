// Headless Node runner for the ExecuTorch WebGPU adopt smoke.
//
// This is the Node-side twin of web/test/executorch-runtime-webgpu.html.
// Same composed artifact, same wire, same expected torch reference
// output — but drives it via Node's `webgpu` npm package (Dawn-backed)
// instead of a real browser tab. Gives us a headless verification path
// for CI + agent contexts that lack an interactive tab, while the .html
// page is the load-bearing proof of Row 3 (Browser + WebGPU) in the
// deployment matrix.
//
// Provenance for the scope:
// docs/executorch-browser-deployment-fanout-2026-08-14.md Item 2.
//
// Prereqs:
//   * scripts/compose-executorch-webgpu-smoke.sh has been run (produces
//     web/public/runtime/smoke-executorch.runtime.wasm + the .pte fixture).
//   * `webgpu` npm package installed under web/node_modules (declared
//     as a devDependency in web/package.json).
//   * JSPI: Node 22 with --experimental-wasm-jspi, or Node 24+ where
//     JSPI is on by default.
//
// Run: node web/test/executorch-runtime-webgpu.headless.mjs
//   (Node 24+ has JSPI on by default; Node 22 needs
//    --experimental-wasm-jspi.)
//
// Success line to stdout:
//   HEADLESS: SMOKE PASS output=[21, 64, 129, 216] elapsed_ms=<N>
//
// Known blocker as of 2026-08-16: the guest reads the .pte for 1200
// bytes then returns executorch::Error 0x23 (InvalidProgram). Root
// cause is that wasi-rs's wasi-p2-filesystem-cm shim (~/git/wasi-rs/
// crates/wasi-p2-filesystem-cm/src/lib.rs line 312-326) only supports
// `read-via-stream(offset=0)` — non-zero offsets return
// `ErrorCode::Invalid`, and the shim's `read(length, offset)` panics
// (`unimplemented!`) on offset != 0. ExecuTorch's MmapDataLoader
// needs positional file reads to load a flatbuffer .pte in full; the
// loader gives up after 1200 bytes when the flatbuffer schema points
// past the loaded range. The fix is to (a) grow `wasip2:host/
// primitives` with an `fs-pread(fd, offset, max-len)` primitive
// (already declared in wasi-rs/wit/host-primitives.wit line 149), (b)
// wire wasi-p2-filesystem-cm's `read` to route non-zero offsets
// through it, (c) rebuild the wasi-rs shims + revendor. That work is
// wasi-rs-side — see docs/executorch-browser-tab-proof.md § "The
// wasi-p2-filesystem-cm positional-read gap".

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const EXEC_FIXTURE_ROOT = resolve(WEB_ROOT, 'public/executorch');

const COMPOSED_NAME = 'smoke-executorch.runtime.wasm';
const EXPECTED = [21, 64, 129, 216];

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
    console.error(`SKIP: ${composedPath} missing — run scripts/compose-executorch-webgpu-smoke.sh first`);
    process.exit(0);
  }
  const fixturePath = resolve(EXEC_FIXTURE_ROOT, 'webgpu_smoke.pte');
  if (!(await exists(fixturePath))) {
    console.error(`SKIP: ${fixturePath} missing — run scripts/compose-executorch-webgpu-smoke.sh first`);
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

  // Capture stdout emitted from the guest via the primitives router's
  // stream-stdout-write handler (which console.log's `[adopt stdout]`).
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

  let webgpuProvider;
  try {
    webgpuProvider = await createWebGpuHostImpl();
  } catch (e) {
    console.error(`FAIL: createWebGpuHostImpl: ${e && e.message ? e.message : e}`);
    console.error('     Node WebGPU requires the `webgpu` npm package. Install with `cd web && npm install`.');
    process.exit(1);
  }

  // Custom fs provider — ExecuTorch's MmapDataLoader wants the whole
  // .pte in a single (or chunked) fd_read/fd_pread. wasi-p2-filesystem-cm
  // only wires offset=0 sequential reads via `fs-read` (positional reads
  // at non-zero offset panic — see wasi-rs/crates/wasi-p2-filesystem-cm/
  // src/lib.rs line 402). Return the ENTIRE file on the first fs-read
  // regardless of maxLen so the loader gets a complete flatbuffer image;
  // wasi-libc will only use as many bytes as it asked for and the
  // remaining reads produce EOF. Works for read-once loaders (any
  // MmapDataLoader-style consumer); consumers that seek/re-read would
  // need real fs-pread support in wasip2:host/primitives.
  const fsProvider = await createFetchFsProvider([
    { virtualPath: '/models', baseUrl: '/executorch', files: ['webgpu_smoke.pte'] },
  ]);

  configureRuntimePipeline({
    composedUrl: '/runtime/smoke-executorch.runtime.wasm',
    fsProvider,
    webgpuProvider,
    webgpuVariant: 'executorch',
    // wasi-rs `0b84d72` (feat/fs-pread-positional-read) grew
    // wasip2:host/primitives with fs-pread + fs-pwrite; the composed
    // Auto-derive wire slots from the composed .wasm's own instance-
    // type export table — see `src/runtime/derive-wire-slots.js`.
    primitivesNames: slotsFor(deriveWireSlots(composedPath), 'wasip2:host/primitives@0.1.0'),
    args: ['smoke', '/models/webgpu_smoke.pte'],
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
  let dispatchErr = null;
  try {
    await boot.driver.callExport(instanceHandle, 'wasi:cli/run@0.2.0#run', new Uint8Array(0));
  } catch (e) {
    dispatchErr = e;
  }
  const elapsedMs = performance.now() - t0;
  const emsg = dispatchErr ? (dispatchErr.message || String(dispatchErr)) : null;
  const cleanExit = !!emsg && /proc-exit called with status 0/.test(emsg);
  if (dispatchErr && !cleanExit) {
    process.stderr.write(`[headless] dispatch threw (non-clean): ${emsg}\n`);
  } else if (cleanExit) {
    process.stderr.write(`[headless] dispatch trapped on proc-exit(0) — clean shutdown\n`);
  } else {
    process.stderr.write(`[headless] dispatch returned normally\n`);
  }
  process.stderr.write(`[headless] guest stdout captured:\n${guestStdout}`);

  const m = guestStdout.match(/SMOKE OK: webgpu forward output = ([-.\d ]+)/);
  if (!m) {
    console.error(`FAIL: no SMOKE OK line in guest stdout. Full stdout above.`);
    if (dispatchErr) console.error(`      dispatch error was: ${emsg}`);
    process.exit(1);
  }
  const got = m[1].trim().split(/\s+/).map(Number);
  const match = got.length === EXPECTED.length && got.every((v, i) => v === EXPECTED[i]);
  if (!match) {
    console.error(`FAIL: output=[${got.join(', ')}] does not match expected=[${EXPECTED.join(', ')}]`);
    process.exit(1);
  }
  process.stdout.write(
    `HEADLESS: SMOKE PASS output=[${got.join(', ')}] elapsed_ms=${elapsedMs.toFixed(1)}\n`,
  );
  // The wasmos runtime may hold pending timers / GPU handles; force exit.
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`FAIL: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
