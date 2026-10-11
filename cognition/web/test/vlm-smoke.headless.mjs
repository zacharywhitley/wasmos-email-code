// Phase B.1 smoke — proves libmtmd is linked into the composed
// ggml-webgpu.runtime.wasm and its `mtmd_default_marker()` C API
// is reachable through the WIT export surface.
//
// This is the smallest useful VLM assertion: if run-vlm-smoke
// returns "<__media__>", every layer of the stack (wasi-sdk
// build, WIT canonical-ABI export, JS-side invoke, string
// return via cabi_realloc) is wired for the coming Phase B.2
// `run-vlm-generate-start` verb.
//
// No model files or image bytes needed — this only verifies
// linkage + export surface.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED = resolve(PUBLIC_ROOT, 'ggml-webgpu.runtime.wasm');
const RUNTIME_GUEST = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');

// The smoke path doesn't read the GGUF, but the driver requires
// `ggufBytes` to build its FS provider.  Use whichever fixture is
// staged; a 1-byte placeholder works too but Node's readFile
// requires a real file, so wire the same GGUF the other tests
// use.
const GGUF_PATH = process.env.GGML_WEBGPU_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf');

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('vlm-smoke: libmtmd default-marker returns "<__media__>"', {
  concurrency: false,
  timeout: 120_000,
}, async (t) => {
  if (!(await exists(COMPOSED))) {
    t.skip(`composed wasm missing at ${COMPOSED}`);
    return;
  }
  if (!(await exists(RUNTIME_GUEST))) {
    t.skip(`runtime-guest missing at ${RUNTIME_GUEST}`);
    return;
  }
  if (!(await exists(GGUF_PATH))) {
    t.skip(`GGUF fixture missing at ${GGUF_PATH}`);
    return;
  }

  const composedBytesOverride = new Uint8Array(await readFile(COMPOSED));
  const runtimeGuestBytesOverride = new Uint8Array(await readFile(RUNTIME_GUEST));
  const ggufBytes = new Uint8Array(await readFile(GGUF_PATH));

  const { getLlamaWebgpuService, resetLlamaWebgpuService } =
    await import('../src/adopt/llama-webgpu.js');
  const { encodeFrame, decodeFrame } = await import('../src/runtime/codec.js');
  resetLlamaWebgpuService();

  // Drive the same boot ceremony as the text-generate tests use.
  // The service handle bundles the invoker so we hoist the
  // internal invoke via a small extension: fetch the service,
  // then invoke through the driver's boot cache directly.  The
  // driver doesn't expose the invoker publicly, so re-import via
  // the raw shim path.
  await getLlamaWebgpuService({
    modelId: 'vlm-smoke',
    ggufBytes,
    composedBytesOverride,
    runtimeGuestBytesOverride,
  });

  // The driver exports `getLlamaWebgpuService` returning
  // `{ generate, generateStream, cancelStream }` — no raw invoke.
  // Grab the invoker via the module's internal `_service` (which
  // llama-webgpu.js memoises).  Since that's implementation
  // detail, use a smaller path: import the invoker + set up the
  // buildImportSpec inline.  Follow the driver's own boot
  // sequence with the smoke verb.
  //
  // Simpler: rebuild the invoker here — same shape as the
  // driver's — and call run-vlm-smoke.  Runs faster than the
  // full generate path.

  const wasmosBrowser = await import('@tegmentum/wasmos-browser');
  const { WasmosBrowserInvoker } = await import('@tegmentum/cognition');
  const { createWebGpuHostImpl, hostWebGpuImplsFrom } = await import('../src/runtime/webgpu-host-impl.js');
  const { makeGgmlWebgpuRouter } = await import('../src/runtime/ggml-webgpu-lane.js');
  const {
    makePrimitivesRouter,
    PRIMITIVES_NAMES_V2,
    WEBGPU_FEATURE_NAMES,
  } = await import('../src/runtime/speech.js');
  const { val } = await import('../src/runtime/codec.js');

  const host = await createWebGpuHostImpl({});
  const impls = hostWebGpuImplsFrom(host);
  const sharedHandles = new Map();

  // Null FS + inline ext routers copy the shape from the driver
  // at web/src/adopt/llama-webgpu.js so wire matches the composed
  // wasm's imports.  Each `makeRouter` MUST return a function.
  const nullFs = {
    preopenCount() { return 0; },
    preopenName() { return ''; },
    fsOpen()  { throw new Error('vlm-smoke: fs not wired'); },
    fsRead()  { throw new Error('vlm-smoke: fs not wired'); },
    fsPread() { throw new Error('vlm-smoke: fs not wired'); },
    fsPwrite(){ throw new Error('vlm-smoke: fs not wired'); },
    fsStat()  { throw new Error('vlm-smoke: fs not wired'); },
    fsClose() { throw new Error('vlm-smoke: fs not wired'); },
  };
  const nullRouter = () => new Uint8Array(0);
  const trapRouter = (label) => (fnIdx) => {
    throw new Error(`${label}: slot ${fnIdx} dispatched but no impl`);
  };
  const hasFeatureRouter = () => (fnIdx, argsFrame) => {
    if (fnIdx !== 0) throw new Error(`adapter-has-feature: slot ${fnIdx}`);
    const args = decodeFrame(argsFrame);
    const adapter = sharedHandles.get((args[0]?.val >>> 0));
    const enumVal = args[1]?.val;
    let name = null;
    if (enumVal && typeof enumVal === 'object') {
      name = enumVal.case ?? WEBGPU_FEATURE_NAMES[enumVal.caseIndex] ?? null;
    }
    if (!adapter || !name) return encodeFrame([val.bool(false)]);
    return encodeFrame([val.bool(!!impls.Adapter.hasFeature(adapter, name))]);
  };
  const insecureSeed = () => (fnIdx) => {
    if (fnIdx !== 0) throw new Error(`insecure-seed: slot ${fnIdx}`);
    return encodeFrame([val.tuple([val.u64(0n), val.u64(0n)])]);
  };

  const buildImportSpec = () => [
    { interfaceName: 'wasip2:host/primitives@0.1.0',            numFuncs: 21, makeRouter: () => makePrimitivesRouter(nullFs, null, PRIMITIVES_NAMES_V2.slice(0, 21)) },
    { interfaceName: 'browser:webgpu/types@0.9.0',              numFuncs: 0,  makeRouter: () => nullRouter },
    { interfaceName: 'browser:webgpu/gpu@0.9.0',                numFuncs: 21, makeRouter: () => makeGgmlWebgpuRouter(host, { handles: sharedHandles }) },
    { interfaceName: 'browser:webgpu-ext/timestamp-queries@0.10.0',         numFuncs: 1, makeRouter: () => trapRouter('timestamp-queries') },
    { interfaceName: 'browser:webgpu-ext/compute-pipeline-reflection@0.10.0', numFuncs: 1, makeRouter: () => trapRouter('cpu-pipe-reflect') },
    { interfaceName: 'browser:webgpu-ext/adapter-has-feature@0.10.0',       numFuncs: 1, makeRouter: hasFeatureRouter },
    { interfaceName: 'browser:webgpu-ext/buffer-mapped-range@0.10.0',       numFuncs: 2, makeRouter: () => trapRouter('buffer-mapped-range') },
    { interfaceName: 'wasi:random/insecure-seed@0.2.4',                     numFuncs: 1, makeRouter: insecureSeed },
  ];

  const invoker = new WasmosBrowserInvoker({
    wasmosBrowser,
    runtimeGuestBytes: runtimeGuestBytesOverride,
    buildImportRouters: buildImportSpec,
    encodeArgs: (frame) => frame,
    decodeResult: (frame) => frame,
  });

  await invoker.warmup(composedBytesOverride);
  // Register first — ensures the shim's ctors run (populates
  // libllama's static maps etc.) before the smoke verb reads
  // libmtmd's default-marker string.
  await invoker.invoke('register', encodeFrame([]), {
    composedWasm: composedBytesOverride,
    interface: 'cognition:webgpu-shim/backend@0.1.0',
  });
  const ret = await invoker.invoke('run-vlm-smoke', encodeFrame([]), {
    composedWasm: composedBytesOverride,
    interface: 'cognition:webgpu-shim/backend@0.1.0',
  });
  const decoded = decodeFrame(ret);
  assert.ok(decoded && decoded.length > 0, 'run-vlm-smoke must return a value');
  const marker = decoded[0]?.val ?? '';
  console.error(`[vlm-smoke] mtmd_default_marker() = ${JSON.stringify(marker)}`);
  assert.ok(marker.length > 0, `expected non-empty marker; got ${JSON.stringify(marker)}`);
  assert.equal(marker, '<__media__>', 'expected the current mtmd default marker');

  process.exit(0);
});
