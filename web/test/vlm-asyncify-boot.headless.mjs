// JSPI-free boot smoke — instantiate the composed ggml-webgpu wasm
// through the ASYNCIFY-instrumented runtime-guest (`wasmcm_runtime_
// guest.asyncify.wasm`) instead of the JSPI-only default.  Covers the
// Safari / Firefox / older-Chrome fallback path.
//
// The smoke verifies that:
//   * the asyncify runtime-guest instantiates,
//   * `wasmcm_parse_v2` accepts the composed component bytes,
//   * `wasmcm_instantiate_with_imports_v2` wires the import routers.
//
// It stops there — running `register` (or any other export) would
// dispatch to WebGPU + wasi:filesystem, and this smoke uses trap
// routers to avoid a Dawn dependency.  The full asyncify-driven
// VLM inference is a browser-only path (Safari / Firefox / older
// Chrome).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED = resolve(PUBLIC_ROOT, 'ggml-webgpu.runtime.wasm');
const RUNTIME_GUEST_ASYNCIFY = resolve(
  PUBLIC_ROOT, 'wasmcm_runtime_guest.asyncify.wasm',
);

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('vlm-webgpu: asyncify runtime-guest boot smoke', {
  concurrency: false,
  timeout: 60_000,
}, async (t) => {
  if (!(await exists(COMPOSED))) {
    t.skip(`composed wasm missing at ${COMPOSED}`);
    return;
  }
  if (!(await exists(RUNTIME_GUEST_ASYNCIFY))) {
    t.skip(`asyncify runtime-guest missing at ${RUNTIME_GUEST_ASYNCIFY}`);
    return;
  }

  const runtimeGuestBytes = new Uint8Array(await readFile(RUNTIME_GUEST_ASYNCIFY));
  const composedBytes = new Uint8Array(await readFile(COMPOSED));

  // Force the asyncify backend by passing the asyncify runtime-guest
  // bytes; wasmos-browser's `{jspi:'auto'}` prefers JSPI where
  // available, but that requires the guest to have the asyncify_*
  // exports — the JSPI variant of the guest doesn't, so this
  // artifact selection alone drives the backend.
  const wasmosBrowser = await import('@tegmentum/wasmos-browser');
  const { WasmosBrowserInvoker } = await import('@tegmentum/cognition');
  const { encodeFrame, decodeFrame } = await import('../src/runtime/codec.js');

  // Minimal import routers — asyncify boot doesn't dispatch any
  // WebGPU or FS work; register + probe-registry only touch the
  // guest's static tables.  Every other slot traps loudly.
  const {
    makePrimitivesRouter, PRIMITIVES_NAMES_V2,
  } = await import('../src/runtime/speech.js');
  const primitivesNames = PRIMITIVES_NAMES_V2.slice(0, 21);
  const nullFs = {
    preopenCount() { return 0; },
    preopenName() { return ''; },
    fsOpen() { throw Object.assign(new Error('no fs'), { tag: 0 }); },
    fsRead() { throw Object.assign(new Error('no fs'), { tag: 0 }); },
    fsPread() { throw Object.assign(new Error('no fs'), { tag: 0 }); },
    fsPwrite() { throw Object.assign(new Error('no fs'), { tag: 0 }); },
    fsStat() { throw Object.assign(new Error('no fs'), { tag: 0 }); },
    fsClose() { throw Object.assign(new Error('no fs'), { tag: 0 }); },
  };
  const nullRouter = () => new Uint8Array(0);
  const trapRouter = (label) => () => {
    throw new Error(`${label}: unexpected dispatch during asyncify boot smoke`);
  };

  const buildImportSpec = () => [
    {
      interfaceName: 'wasip2:host/primitives@0.1.0',
      numFuncs: primitivesNames.length,
      makeRouter: () => makePrimitivesRouter(nullFs, null, primitivesNames),
    },
    { interfaceName: 'browser:webgpu/types@0.9.0', numFuncs: 0, makeRouter: () => nullRouter },
    { interfaceName: 'browser:webgpu/gpu@0.9.0', numFuncs: 21, makeRouter: () => trapRouter('browser:webgpu/gpu') },
    { interfaceName: 'browser:webgpu-ext/timestamp-queries@0.10.0', numFuncs: 1, makeRouter: () => trapRouter('ext:timestamp-queries') },
    { interfaceName: 'browser:webgpu-ext/compute-pipeline-reflection@0.10.0', numFuncs: 1, makeRouter: () => trapRouter('ext:compute-pipeline-reflection') },
    { interfaceName: 'browser:webgpu-ext/adapter-has-feature@0.10.0', numFuncs: 1, makeRouter: () => trapRouter('ext:adapter-has-feature') },
    { interfaceName: 'browser:webgpu-ext/buffer-mapped-range@0.10.0', numFuncs: 2, makeRouter: () => trapRouter('ext:buffer-mapped-range') },
    { interfaceName: 'wasi:random/insecure-seed@0.2.4', numFuncs: 1, makeRouter: () => trapRouter('wasi:random/insecure-seed') },
  ];

  const invoker = new WasmosBrowserInvoker({
    wasmosBrowser,
    runtimeGuestBytes,
    buildImportRouters: buildImportSpec,
    encodeArgs: (frame) => frame,
    decodeResult: (frame) => frame,
    // 'auto' picks asyncify since the JSPI guest is not what we
    // handed in; explicit `false` would force sync, which the
    // composed component's WebGPU init can't drive.
    bootOptions: { jspi: 'auto' },
  });

  const boot = await invoker.warmup(composedBytes);
  assert.ok(boot, 'warmup should return a truthy boot handle');
  console.error('[vlm-asyncify-boot] warmup OK — asyncify guest parsed + instantiated composed component');

  // Encode/decode kept as an unused-import guard: proves the codec
  // module loads before this smoke's own dependencies drift.
  void encodeFrame;
  void decodeFrame;

  process.exit(0);
});
