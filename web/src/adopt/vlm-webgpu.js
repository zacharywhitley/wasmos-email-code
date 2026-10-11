// Adopt-lane driver for the VLM (image → text) surface of the
// ggml-webgpu composed component.  Sibling of llama-webgpu.js
// (text-only lane).  Same composed wasm, different verbs:
//
//   run-vlm-generate-start(prompt, image-rgb, w, h, max-tokens)
//                                              -> bool
//   run-llm-generate-poll()   -> option<string>   (reused)
//   run-llm-generate-cancel()                      (reused)
//
// The C shim hardcodes model paths at `/models/vlm-text.gguf`
// and `/models/vlm-mmproj.gguf`; this driver's FS provider serves
// both from caller-supplied bytes (see
// llama-webgpu.js::createMultiFileFsProvider).
//
// # Contract
//
// ```js
// const service = await getVlmWebgpuService({
//   modelId: 'smolvlm-256m',
//   textGgufBytes,       // Uint8Array — main VLM weights
//   mmprojGgufBytes,     // Uint8Array — vision projector
//   onProgress,
// });
// const output = await service.generate({
//   prompt: 'What is in this image? <__media__>',
//   imageRgb,            // Uint8Array — width * height * 3 bytes, RGB
//   imageWidth,
//   imageHeight,
//   maxTokens: 64,
// });
// ```

import * as wasmosBrowser from '@tegmentum/wasmos-browser';
import { WasmosBrowserInvoker } from '@tegmentum/cognition';
import {
  createWebGpuHostImpl,
  hostWebGpuImplsFrom,
} from '../runtime/webgpu-host-impl.js';
import { makeGgmlWebgpuRouter } from '../runtime/ggml-webgpu-lane.js';
import {
  makePrimitivesRouter,
  PRIMITIVES_NAMES_V2,
  WEBGPU_FEATURE_NAMES,
} from '../runtime/speech.js';
import { encodeFrame, decodeFrame, val } from '../runtime/codec.js';
import { createMultiFileFsProvider } from './llama-webgpu.js';

const COMPOSED_URL = '/runtime/ggml-webgpu.runtime.wasm';
const RUNTIME_GUEST_URL_JSPI = '/runtime/wasmcm_runtime_guest.wasm';
const RUNTIME_GUEST_URL_ASYNCIFY = '/runtime/wasmcm_runtime_guest.asyncify.wasm';

// Pick the runtime-guest variant matching the browser's capabilities.
// wasmos-browser's `bootRuntimeGuest({jspi:'auto'})` accepts either
// runtime-guest binary and negotiates the backend post-instantiation;
// but the asyncify variant is ~2× the size of the JSPI variant, so
// only fetch it when JSPI is actually missing.
function pickRuntimeGuestUrl() {
  return typeof WebAssembly.Suspending === 'function'
    ? RUNTIME_GUEST_URL_JSPI
    : RUNTIME_GUEST_URL_ASYNCIFY;
}

const PRIMITIVES_NAMES_GGML_WEBGPU = PRIMITIVES_NAMES_V2.slice(0, 21);
const PRIMITIVES_NUM_FUNCS = PRIMITIVES_NAMES_GGML_WEBGPU.length;
const WEBGPU_NUM_FUNCS = 21;

let _service = null;

/**
 * Get (or reuse) a VLM adopt-lane service.  Handles boot ceremony
 * + register.  On subsequent calls with the same `modelId`, the
 * cached service is returned.
 *
 * @param {object} opts
 * @param {string} opts.modelId — cache key
 * @param {Uint8Array} opts.textGgufBytes — main VLM text weights
 * @param {Uint8Array} opts.mmprojGgufBytes — vision projector
 * @param {(evt: {stage: string}) => void} [opts.onProgress]
 * @param {Uint8Array} [opts.composedBytesOverride] — Node test hook
 * @param {Uint8Array} [opts.runtimeGuestBytesOverride] — Node test hook
 * @param {object} [opts.wasmosBrowserOverride] — Node test hook
 */
export async function getVlmWebgpuService(opts = {}) {
  const {
    modelId,
    textGgufBytes,
    mmprojGgufBytes,
    onProgress = () => {},
    composedBytesOverride = null,
    runtimeGuestBytesOverride = null,
    wasmosBrowserOverride = null,
  } = opts;
  if (!modelId) throw new Error('getVlmWebgpuService: modelId is required');
  if (!textGgufBytes) throw new Error('getVlmWebgpuService: textGgufBytes required');
  if (!mmprojGgufBytes) throw new Error('getVlmWebgpuService: mmprojGgufBytes required');

  if (_service && _service.modelId === modelId) return _service.handle;

  onProgress({ stage: 'creating WebGPU host' });
  const host = await createWebGpuHostImpl({});

  onProgress({ stage: 'building import spec' });
  const sharedHandles = new Map();
  const impls = hostWebGpuImplsFrom(host);
  const fsProvider = createMultiFileFsProvider({
    preopenPath: '/models',
    files: {
      'vlm-text.gguf':   textGgufBytes,
      'vlm-mmproj.gguf': mmprojGgufBytes,
    },
  });

  const nullRouter = () => new Uint8Array(0);
  const trapRouter = (label) => (fnIdx) => {
    throw new Error(`${label}: slot ${fnIdx} dispatched but no impl`);
  };
  const insecureSeedRouter = () => (fnIdx) => {
    if (fnIdx !== 0) throw new Error(`insecure-seed: slot ${fnIdx}`);
    const lo = BigInt.asUintN(64, BigInt(Math.floor(Math.random() * 2 ** 32)));
    const hi = BigInt.asUintN(64, BigInt(Math.floor(Math.random() * 2 ** 32)));
    return encodeFrame([val.tuple([val.u64(lo), val.u64(hi)])]);
  };
  const hasFeatureRouter = () => (fnIdx, argsFrame) => {
    if (fnIdx !== 0) throw new Error(`adapter-has-feature: slot ${fnIdx}`);
    const args = decodeFrame(argsFrame);
    const adapter = sharedHandles.get((args[0]?.val >>> 0));
    const enumVal = args[1]?.val;
    let name = null;
    if (enumVal && typeof enumVal === 'object') {
      name = enumVal.case ?? WEBGPU_FEATURE_NAMES[enumVal.caseIndex] ?? null;
    } else if (typeof enumVal === 'number') {
      name = WEBGPU_FEATURE_NAMES[enumVal] ?? null;
    } else if (typeof enumVal === 'string') {
      name = enumVal;
    }
    if (!adapter || !name) return encodeFrame([val.bool(false)]);
    return encodeFrame([val.bool(!!impls.Adapter.hasFeature(adapter, name))]);
  };
  // compute-pipeline-reflection.get-bind-group-layout —
  // ggml-webgpu's create_webgpu_device calls this to derive an
  // explicit bind-group layout from the auto-layout of every
  // compute pipeline it compiles.  Real impl (mirrors the Llama
  // lane): resolve pipeline, call pipeline.getBindGroupLayout(idx),
  // mint a fresh handle on sharedHandles.
  const cprRouter = () => (fnIdx, argsFrame) => {
    if (fnIdx !== 0) {
      throw new Error(`compute-pipeline-reflection: slot ${fnIdx}`);
    }
    const args = decodeFrame(argsFrame);
    const pipeline = sharedHandles.get((args[0]?.val >>> 0));
    const index = Number(args[1]?.val ?? 0) >>> 0;
    if (!pipeline || typeof pipeline.getBindGroupLayout !== 'function') {
      return encodeFrame([val.err(val.variant('internal', 2, val.string('no such pipeline')))]);
    }
    try {
      const layout = pipeline.getBindGroupLayout(index);
      const h = (sharedHandles._seq = (sharedHandles._seq ?? 1) + 1) - 1;
      sharedHandles.set(h, layout);
      return encodeFrame([val.ok(val.own(h))]);
    } catch (e) {
      return encodeFrame([val.err(val.variant('internal', 2, val.string(e.message ?? String(e))))]);
    }
  };
  // buffer-mapped-range read/write — same real impls as the
  // Llama lane; ggml-webgpu hits these for MAP_READ staging
  // buffers during get_tensor.
  const bmrRouter = () => (fnIdx, argsFrame) => {
    const args = decodeFrame(argsFrame);
    const buffer = sharedHandles.get((args[0]?.val >>> 0));
    if (!buffer) throw new Error(`buffer-mapped-range: unresolved buffer at slot ${fnIdx}`);
    const rangeVal = args[1]?.val;
    const range = {};
    if (Array.isArray(rangeVal)) {
      for (const [k, v2] of rangeVal) range[k] = v2?.val ?? v2;
    } else if (rangeVal && typeof rangeVal === 'object') {
      for (const [k, v2] of Object.entries(rangeVal)) range[k] = v2?.val ?? v2;
    }
    const offset = typeof range.offset === 'bigint' ? Number(range.offset) : Number(range.offset ?? 0);
    const len    = typeof range.len === 'bigint'    ? Number(range.len)    : Number(range.len ?? 0);
    if (fnIdx === 0) {
      const bytes = args[2]?.val instanceof Uint8Array
        ? args[2].val
        : new Uint8Array(args[2]?.val ?? []);
      const arr = new Uint8Array(buffer.getMappedRange(offset, len));
      arr.set(bytes.subarray(0, Math.min(bytes.length, len)));
      return encodeFrame([]);
    }
    if (fnIdx === 1) {
      const src = new Uint8Array(buffer.getMappedRange(offset, len));
      const out = new Uint8Array(src.length);
      out.set(src);
      return encodeFrame([val.listU8(out)]);
    }
    throw new Error(`buffer-mapped-range: slot ${fnIdx}`);
  };

  const buildImportSpec = () => [
    {
      interfaceName: 'wasip2:host/primitives@0.1.0',
      numFuncs: PRIMITIVES_NUM_FUNCS,
      makeRouter: () => makePrimitivesRouter(fsProvider, null, PRIMITIVES_NAMES_GGML_WEBGPU),
    },
    { interfaceName: 'browser:webgpu/types@0.9.0', numFuncs: 0, makeRouter: () => nullRouter },
    {
      interfaceName: 'browser:webgpu/gpu@0.9.0',
      numFuncs: WEBGPU_NUM_FUNCS,
      makeRouter: () => makeGgmlWebgpuRouter(host, {
        log: (msg) => onProgress({ stage: msg }),
        handles: sharedHandles,
      }),
    },
    { interfaceName: 'browser:webgpu-ext/timestamp-queries@0.10.0',           numFuncs: 1, makeRouter: () => trapRouter('timestamp-queries') },
    { interfaceName: 'browser:webgpu-ext/compute-pipeline-reflection@0.10.0', numFuncs: 1, makeRouter: cprRouter },
    { interfaceName: 'browser:webgpu-ext/adapter-has-feature@0.10.0',         numFuncs: 1, makeRouter: hasFeatureRouter },
    { interfaceName: 'browser:webgpu-ext/buffer-mapped-range@0.10.0',         numFuncs: 2, makeRouter: bmrRouter },
    { interfaceName: 'wasi:random/insecure-seed@0.2.4',                       numFuncs: 1, makeRouter: insecureSeedRouter },
  ];

  const invoker = new WasmosBrowserInvoker({
    wasmosBrowser: wasmosBrowserOverride ?? wasmosBrowser,
    runtimeGuestUrl: runtimeGuestBytesOverride ? undefined : pickRuntimeGuestUrl(),
    runtimeGuestBytes: runtimeGuestBytesOverride ?? undefined,
    buildImportRouters: buildImportSpec,
    encodeArgs: (frame) => frame,
    decodeResult: (frame) => frame,
  });

  const composedBytes = composedBytesOverride
    ?? (onProgress({ stage: 'fetching composed wasm' }), await fetchBytes(COMPOSED_URL));

  onProgress({ stage: 'boot + instantiate' });
  await invoker.warmup(composedBytes);

  onProgress({ stage: 'register backend' });
  await invoker.invoke('register', encodeFrame([]), {
    composedWasm: composedBytes,
    interface: 'cognition:webgpu-shim/backend@0.1.0',
  });

  onProgress({ stage: 'ready' });

  const handle = {
    /**
     * Batched VLM generate — loads image + prompt into the KV
     * cache, then runs the greedy-decode loop for `maxTokens`
     * tokens and returns the concatenated pieces.
     */
    async generate(spec) {
      const {
        prompt,
        imageRgb,
        imageWidth,
        imageHeight,
        maxTokens = 64,
      } = spec ?? {};
      if (!prompt) throw new Error('generate: prompt required');
      if (!(imageRgb instanceof Uint8Array)) {
        throw new Error('generate: imageRgb must be Uint8Array of length w*h*3');
      }
      const expected = imageWidth * imageHeight * 3;
      if (imageRgb.length !== expected) {
        throw new Error(
          `generate: imageRgb length ${imageRgb.length} != w*h*3 = ${expected}`,
        );
      }

      const startFrame = encodeFrame([
        val.string(prompt),
        val.listU8(imageRgb),
        val.u32(imageWidth),
        val.u32(imageHeight),
        val.u32(maxTokens),
      ]);
      const startRet = await invoker.invoke('run-vlm-generate-start', startFrame, {
        composedWasm: composedBytes,
        interface: 'cognition:webgpu-shim/backend@0.1.0',
      });
      const startDecoded = decodeFrame(startRet);
      if (!(startDecoded && startDecoded[0]?.val === true)) {
        throw new Error('run-vlm-generate-start returned false (see stderr for reason)');
      }

      // Poll loop — reuse the text-only lane's poll verb.
      const pieces = [];
      const pollFrame = encodeFrame([]);
      for (let i = 0; i < maxTokens + 2; i++) {
        const pollRet = await invoker.invoke('run-llm-generate-poll', pollFrame, {
          composedWasm: composedBytes,
          interface: 'cognition:webgpu-shim/backend@0.1.0',
        });
        const pollDecoded = decodeFrame(pollRet);
        const optVal = pollDecoded && pollDecoded[0];
        if (!optVal || optVal.val == null) break;
        const inner = optVal.val;
        const piece = typeof inner === 'string' ? inner : inner?.val ?? '';
        if (!piece) break;
        pieces.push(piece);
      }
      return pieces.join('');
    },

    /**
     * Streaming variant — yields one piece per WIT crossing.
     *
     * @param {object} spec — same shape as `generate`, plus
     *   optional `signal: AbortSignal` for cancellation.
     */
    async *generateStream(spec) {
      const {
        prompt,
        imageRgb,
        imageWidth,
        imageHeight,
        maxTokens = 64,
        signal,
      } = spec ?? {};
      if (!prompt) throw new Error('generateStream: prompt required');
      if (!(imageRgb instanceof Uint8Array)) {
        throw new Error('generateStream: imageRgb must be Uint8Array of length w*h*3');
      }

      const startFrame = encodeFrame([
        val.string(prompt),
        val.listU8(imageRgb),
        val.u32(imageWidth),
        val.u32(imageHeight),
        val.u32(maxTokens),
      ]);
      const startRet = await invoker.invoke('run-vlm-generate-start', startFrame, {
        composedWasm: composedBytes,
        interface: 'cognition:webgpu-shim/backend@0.1.0',
      });
      const startDecoded = decodeFrame(startRet);
      if (!(startDecoded && startDecoded[0]?.val === true)) {
        throw new Error('run-vlm-generate-start returned false (see stderr for reason)');
      }

      const cancelSession = async () => {
        try {
          await invoker.invoke('run-llm-generate-cancel', encodeFrame([]), {
            composedWasm: composedBytes,
            interface: 'cognition:webgpu-shim/backend@0.1.0',
          });
        } catch (e) {
          // eslint-disable-next-line no-console
          console.debug('run-llm-generate-cancel failed:', e);
        }
      };

      if (signal?.aborted) {
        await cancelSession();
        return;
      }

      const pollFrame = encodeFrame([]);
      for (let i = 0; i < maxTokens + 2; i++) {
        if (signal?.aborted) {
          await cancelSession();
          return;
        }
        const pollRet = await invoker.invoke('run-llm-generate-poll', pollFrame, {
          composedWasm: composedBytes,
          interface: 'cognition:webgpu-shim/backend@0.1.0',
        });
        const pollDecoded = decodeFrame(pollRet);
        const optVal = pollDecoded && pollDecoded[0];
        if (!optVal || optVal.val == null) return;
        const inner = optVal.val;
        const piece = typeof inner === 'string' ? inner : inner?.val ?? '';
        if (!piece) return;
        yield piece;
      }
    },

    async cancelStream() {
      try {
        await invoker.invoke('run-llm-generate-cancel', encodeFrame([]), {
          composedWasm: composedBytes,
          interface: 'cognition:webgpu-shim/backend@0.1.0',
        });
      } catch (e) {
        // eslint-disable-next-line no-console
        console.debug('cancelStream failed:', e);
      }
    },
  };

  _service = { modelId, handle };
  return handle;
}

export function resetVlmWebgpuService() {
  _service = null;
}

async function fetchBytes(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`fetch ${url}: ${r.status} ${r.statusText}`);
  return new Uint8Array(await r.arrayBuffer());
}
