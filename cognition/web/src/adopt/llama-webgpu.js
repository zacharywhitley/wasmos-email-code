// Adopt-lane driver for the ggml-webgpu.runtime.transpiled.wasm
// composed artifact.  Sibling of src/runtime/embed.js (nomic-embed
// adopt lane).  Same boot ceremony (WasmosBrowserInvoker →
// registerRouter → instantiate → callExport); different import
// spec (browser:webgpu instead of host:onnx-runtime) and different
// export contract (run-llm-generate: func(prompt: string) -> string).
//
// # Contract
//
// ```js
// const service = await getLlamaWebgpuService({ modelId, onProgress });
// const output = await service.generate('The capital of France is', {
//   maxTokens: 32,
// });
// ```
//
// # Wiring status
//
// Boot ceremony wired end-to-end through WasmosBrowserInvoker.
// Ready to run once the browser has:
//   * /runtime/ggml-webgpu.runtime.transpiled.wasm produced by
//     scripts/compose-ggml-webgpu-runtime.sh
//   * /runtime/wasmcm_runtime_guest.wasm (shared with every adopt lane)
//   * A WebGPU-capable device (Chrome M113+; JSPI requires M123+)
//
// # Model provisioning
//
// GGUF bytes come from src/runtime/xet-model-fetch.js (HF → OPFS cache),
// then get exposed as a wasi:filesystem preopen at `/models/<id>.gguf`
// via the FS provider (same pattern src/runtime/embed-common.js uses
// for ONNX weights).

import * as wasmosBrowser from '@tegmentum/wasmos-browser';
import { WasmosBrowserInvoker } from '@tegmentum/cognition';
import { createWebGpuHostImpl, hostWebGpuImplsFrom } from '../runtime/webgpu-host-impl.js';
import { makeGgmlWebgpuRouter } from '../runtime/ggml-webgpu-lane.js';
import { makePrimitivesRouter, PRIMITIVES_NAMES_V2, WEBGPU_FEATURE_NAMES } from '../runtime/speech.js';
import { encodeFrame, decodeFrame, val } from '../runtime/codec.js';

// The composed ggml-webgpu artifact declares 21 primitives slots
// (V2 minus the trailing fs-stat-at that wasi-rs added later).
// Slice PRIMITIVES_NAMES_V2 to match numFuncs the wasm actually
// imports — the wasmcm-runtime rejects any mismatch.
const PRIMITIVES_NAMES_GGML_WEBGPU = PRIMITIVES_NAMES_V2.slice(0, 21);

// Consume the wac-composed .runtime.wasm (component-shaped),
// NOT the wasmcm-transpiled variant (core-shaped).  The invoker's
// parseComponent expects the component preamble; the transpiled
// artifact is what wasmos-browser executes internally once
// bootRuntimeGuest hands the component to the runtime-guest.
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

// Slot counts read from the composed artifact via
//   wasm-tools component wit web/public/runtime/ggml-webgpu.runtime.wasm
// Our artifact imports:
//   wasip2:host/primitives@0.1.0                        (21 funcs, V2 minus fs-stat-at)
//   browser:webgpu/types@0.9.0                          (0 funcs, typedefs only)
//   browser:webgpu/gpu@0.9.0                            (21 funcs incl. request-adapter at slot 20)
//   browser:webgpu-ext/timestamp-queries@0.10.0         (1 func)
//   browser:webgpu-ext/compute-pipeline-reflection@0.10.0 (1 func)
//   browser:webgpu-ext/adapter-has-feature@0.10.0       (1 func)
//   browser:webgpu-ext/buffer-mapped-range@0.10.0       (2 funcs)
//   browser:webgpu-ext/adapter-info-decomposed@0.10.0   (2 funcs)
//   wasi:random/insecure-seed@0.2.4                     (1 func)
const WEBGPU_NUM_FUNCS = 21;
const PRIMITIVES_NUM_FUNCS = PRIMITIVES_NAMES_GGML_WEBGPU.length;

// Memoised singleton — one boot per browser session unless the model
// bytes change or the caller explicitly resets.
let _service = null;

/**
 * Return a memoised service handle for the ggml-webgpu adopt lane.
 *
 * @param {object} opts
 * @param {string} opts.modelId - one of the canonical models from
 *   LlamaWebGpuRuntimePanel.jsx (or a caller-registered custom id).
 * @param {Uint8Array} [opts.ggufBytes] - GGUF bytes.  If omitted,
 *   the driver fetches from xet cache using modelId (see
 *   web/src/runtime/xet-model-fetch.js).
 * @param {(evt: {stage: string}) => void} [opts.onProgress]
 * @returns {Promise<{generate: (prompt: string, opts: {maxTokens: number}) => Promise<string>}>}
 */
export async function getLlamaWebgpuService(opts = {}) {
  const {
    modelId,
    ggufBytes,
    onProgress = () => {},
    // Bypass fetch(COMPOSED_URL) — useful for Node-based headless
    // tests where there's no dev-server hosting /runtime/*.
    composedBytesOverride = null,
    wasmosBrowserOverride = null,
    runtimeGuestBytesOverride = null,
  } = opts;
  if (!modelId) throw new Error('getLlamaWebgpuService: modelId is required');

  if (_service && _service.modelId === modelId) return _service.handle;

  onProgress({ stage: 'creating WebGPU host' });
  const host = await createWebGpuHostImpl({});

  // FS provider — will serve the GGUF at /models/<modelId>.gguf.
  // For now a null provider until Phase C's xet-fetch integration.
  let _fsProvider = null;

  // Handles Map shared between the ggml-webgpu router and every
  // browser:webgpu-ext/* sibling — the shim's ext calls (e.g.
  // adapter-has-feature.has-feature) pass the same adapter handle
  // the mainline router minted, so all satisfiers must resolve
  // through one table.
  const sharedHandles = new Map();

  onProgress({ stage: 'building import spec' });
  const buildImportSpec = () => [
    {
      interfaceName: 'wasip2:host/primitives@0.1.0',
      numFuncs: PRIMITIVES_NUM_FUNCS,
      makeRouter: () => makePrimitivesRouter(
        _fsProvider ?? createNullFsProvider(),
        null,
        PRIMITIVES_NAMES_GGML_WEBGPU,
      ),
    },
    // types package — pure WIT typedefs, no funcs; wasmcm-runtime
    // still requires the import to be satisfied (same pattern as
    // wasi:cli/terminal-input in the TVM lane).
    {
      interfaceName: 'browser:webgpu/types@0.9.0',
      numFuncs: 0,
      makeRouter: () => makeNullRouter('browser:webgpu/types@0.9.0'),
    },
    {
      interfaceName: 'browser:webgpu/gpu@0.9.0',
      numFuncs: WEBGPU_NUM_FUNCS,
      makeRouter: () => makeGgmlWebgpuRouter(host, {
        log: (msg) => onProgress({ stage: msg }),
        handles: sharedHandles,
      }),
    },
    // browser:webgpu-ext/* — additive extension packages the shim
    // imports for feature-probing + reflection.  adapter-has-feature
    // is load-bearing: ggml_backend_webgpu_reg() gates device_count=1
    // on adapter.HasFeature(ShaderF16); a wrong-false answer keeps
    // the backend at zero devices and every layer routes to CPU.
    { interfaceName: 'browser:webgpu-ext/timestamp-queries@0.10.0',         numFuncs: 1, makeRouter: () => makeExtTrapRouter('timestamp-queries') },
    { interfaceName: 'browser:webgpu-ext/compute-pipeline-reflection@0.10.0', numFuncs: 1, makeRouter: () => makeComputePipelineReflectionRouter(sharedHandles) },
    { interfaceName: 'browser:webgpu-ext/adapter-has-feature@0.10.0',       numFuncs: 1, makeRouter: () => makeAdapterHasFeatureRouter(host, sharedHandles) },
    { interfaceName: 'browser:webgpu-ext/buffer-mapped-range@0.10.0',       numFuncs: 2, makeRouter: () => makeBufferMappedRangeRouter(host, sharedHandles) },
    // adapter-info-decomposed was stripped by LTO once the shim's
    // wgpuAdapterGetInfo call path was removed under __wasi__ (the
    // patched ggml-webgpu.cpp no longer calls adapter.GetInfo).
    // Do NOT register a router for it — the runtime-guest rejects
    // caller-supplied instances that don't match a declared import.
    {
      interfaceName: 'wasi:random/insecure-seed@0.2.4',
      numFuncs: 1,
      makeRouter: () => makeInsecureSeedRouter(),
    },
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

  onProgress({ stage: 'GGUF bytes → in-memory FS' });
  _fsProvider = await createGgufFsProvider(modelId, ggufBytes);

  onProgress({ stage: 'boot + instantiate' });
  const boot = await invoker.warmup(composedBytes);

  onProgress({ stage: 'register backend' });
  // The `register` export returns bool (i32 in the flat ABI).  No
  // arguments.  Encoded arg frame is empty; return frame carries the
  // single-slot boolean-as-i32.
  const registerFrame = encodeFrame([]);
  await invoker.invoke('register', registerFrame, {
    composedWasm: composedBytes,
    interface: 'cognition:webgpu-shim/backend@0.1.0',
  });

  // Diagnostic — probe the registry post-register to confirm the
  // WebGPU backend is installed with device_count > 0.  The upper
  // 32 bits of the returned u64 hold the total reg count; the
  // lower 32 bits hold the WebGPU device count.
  onProgress({ stage: 'probe backend registry' });
  const probeRet = await invoker.invoke('probe-registry', encodeFrame([]), {
    composedWasm: composedBytes,
    interface: 'cognition:webgpu-shim/backend@0.1.0',
  });
  const probeDecoded = decodeFrame(probeRet);
  const packed = probeDecoded && probeDecoded[0]?.val;
  if (packed !== undefined && packed !== null) {
    const packedBig = typeof packed === 'bigint' ? packed : BigInt(packed);
    const regCount = Number(packedBig >> 32n);
    const webgpuDevs = Number(packedBig & 0xffffffffn);
    // Also console.error so headless / Playwright tests can grep
    // for the probe result without wiring a UI channel.
    // eslint-disable-next-line no-console
    console.error(`[ggml-webgpu-lane] registry: ${regCount} backends, WebGPU devs=${webgpuDevs}`);
    onProgress({ stage: `registry: ${regCount} backends, WebGPU devs=${webgpuDevs}` });
  }

  onProgress({ stage: 'ready' });

  const handle = {
    /**
     * Run one greedy-decode generate through the composed wasm.
     * Backed by cognition:webgpu-shim/backend#run-llm-generate.
     */
    async generate(prompt, generateOpts = {}) {
      const maxTokens = generateOpts.maxTokens ?? 32;
      // WIT: run-llm-generate(prompt: string) -> string.
      // The C++ wrapper hardcodes /models/tinyllama.gguf today; when
      // the wrapper accepts a model-id parameter it'll wire through
      // this signature.  maxTokens is currently a hardcoded 32 in
      // the wrapper's Rust side.
      void maxTokens; // future signature extension
      const argFrame = encodeFrame([val.string(prompt)]);
      const resultFrame = await invoker.invoke('run-llm-generate', argFrame, {
        composedWasm: composedBytes,
        interface: 'cognition:webgpu-shim/backend@0.1.0',
      });
      const decoded = decodeFrame(resultFrame);
      // Result: string.
      if (!decoded || decoded.length === 0) return '';
      return decoded[0]?.val ?? '';
    },

    /**
     * Score `ln P(candidate | prompt)` through the composed shim's
     * candidate-logits primitive. Used by the Decision panel's
     * real-backend lane to compute per-candidate logprobs before
     * softmax'ing to a distribution.
     *
     * WIT: run-candidate-logprob(prompt, candidate) -> f64.
     * Non-finite return (NaN/±inf) signals internal failure — the
     * caller must throw or treat it as an error.
     */
    async candidateLogprob(prompt, candidate) {
      const argFrame = encodeFrame([val.string(prompt), val.string(candidate)]);
      const resultFrame = await invoker.invoke('run-candidate-logprob', argFrame, {
        composedWasm: composedBytes,
        interface: 'cognition:webgpu-shim/backend@0.1.0',
      });
      const decoded = decodeFrame(resultFrame);
      if (!decoded || decoded.length === 0) return NaN;
      const raw = decoded[0]?.val;
      return typeof raw === 'number' ? raw : NaN;
    },

    /**
     * Streaming variant of `generate`.  Returns an async iterable
     * yielding one string per decoded token.  Consumer:
     *
     *   for await (const piece of service.generateStream(prompt)) {
     *     ui.append(piece);
     *   }
     *
     * Backed by three WIT verbs:
     *   run-llm-generate-start(prompt, max-tokens) -> bool
     *   run-llm-generate-poll() -> option<string>
     *   run-llm-generate-cancel()
     *
     * Only one stream is active at a time — a fresh `generateStream`
     * cancels any previous session inside the shim (see
     * llama_wrapper.cpp::session_cleanup).
     *
     * @param {object} [generateOpts]
     * @param {number} [generateOpts.maxTokens=32]
     * @param {AbortSignal} [generateOpts.signal] - abort the stream
     *   mid-flight.  Calls `run-llm-generate-cancel` on the guest
     *   and terminates the iteration.
     */
    async *generateStream(prompt, generateOpts = {}) {
      const maxTokens = generateOpts.maxTokens ?? 32;
      const signal = generateOpts.signal;
      const startFrame = encodeFrame([
        val.string(prompt),
        val.u32(maxTokens),
      ]);
      const startRet = await invoker.invoke('run-llm-generate-start', startFrame, {
        composedWasm: composedBytes,
        interface: 'cognition:webgpu-shim/backend@0.1.0',
      });
      const startDecoded = decodeFrame(startRet);
      const ok = startDecoded && startDecoded[0]?.val === true;
      if (!ok) {
        throw new Error('run-llm-generate-start returned false (see stderr for reason)');
      }

      const cancelSession = async () => {
        try {
          await invoker.invoke('run-llm-generate-cancel', encodeFrame([]), {
            composedWasm: composedBytes,
            interface: 'cognition:webgpu-shim/backend@0.1.0',
          });
        } catch (e) {
          // Cancel is best-effort — the session may already be
          // finished.  Log at debug level.
          // eslint-disable-next-line no-console
          console.debug('run-llm-generate-cancel failed:', e);
        }
      };

      // If the signal is already aborted (caller bailed before
      // start returned), cancel the session immediately.
      if (signal?.aborted) {
        await cancelSession();
        return;
      }

      // Poll loop — one token per invocation until the guest
      // returns `none` (session finished) or the caller aborts.
      const pollFrame = encodeFrame([]);
      // Safety cap: never poll more than maxTokens+2 times, even
      // if the guest fails to emit `none` for some pathological
      // reason.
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
        // option<string> decodes as { tag: 'option', val: null|string }
        // or { tag: 'option', val: { tag: 'string', val: '...' } }
        // depending on codec version.  Handle both shapes.
        if (!optVal || optVal.val == null) return;
        const inner = optVal.val;
        const piece = typeof inner === 'string' ? inner : inner?.val ?? '';
        if (!piece) return;
        yield piece;
      }
    },

    /**
     * Cancel any active stream out-of-band.  The stream's next
     * `poll` iteration will see the session as done and terminate
     * the async iterator.  Idempotent — safe to call when no
     * stream is active.
     */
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

/**
 * Reset the memoised service so a subsequent getLlamaWebgpuService
 * call rebuilds the pipeline (e.g. when the caller swaps models).
 */
export function resetLlamaWebgpuService() {
  _service = null;
}

// ── Helpers ────────────────────────────────────────────────────

async function fetchBytes(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`fetch ${url}: ${r.status} ${r.statusText}`);
  return new Uint8Array(await r.arrayBuffer());
}

// FS_KIND enum from wasip2:host/primitives fs-stat-result — the
// wire order is: 0 regular-file, 1 directory, 2 symlink, 3 other.
const FS_KIND_REGULAR_FILE = 0;
const FS_KIND_DIRECTORY = 1;

class GgufFsHostError extends Error {
  constructor(tag, message) { super(message); this.tag = tag; }
  static notFound(msg) { return new GgufFsHostError(0, msg); }
  static permissionDenied(msg) { return new GgufFsHostError(1, msg); }
  static invalidArgument(msg) { return new GgufFsHostError(2, msg); }
}

/**
 * Build a wasi:filesystem provider that serves N in-memory files
 * from one preopen root.
 *
 * @param {object} spec
 * @param {string} [spec.preopenPath='/models']
 * @param {Record<string, Uint8Array>} spec.files — map of
 *   relative path (no leading '/') to file bytes.  For example:
 *   `{ 'tinyllama.gguf': gguf_bytes }` for the text-only lane,
 *   or `{ 'vlm-text.gguf': text_bytes, 'vlm-mmproj.gguf':
 *   mmproj_bytes }` for the VLM lane.
 * @returns FsProvider matching web/src/runtime/wasi-fs-impl.js's
 *   contract so makePrimitivesRouter from speech.js dispatches
 *   uniformly.
 */
export function createMultiFileFsProvider(spec) {
  const preopenVirtualPath = spec.preopenPath ?? '/models';
  const files = new Map();
  for (const [rel, bytes] of Object.entries(spec.files ?? {})) {
    const relClean = rel.replace(/^\/+/, '');
    if (!(bytes instanceof Uint8Array)) {
      throw new Error(`createMultiFileFsProvider: bytes for '${relClean}' must be Uint8Array`);
    }
    files.set(relClean, bytes);
  }
  const openTable = new Map();
  let nextFd = 1000;
  const knownList = () => [...files.keys()].slice(0, 8).join(', ') || '(none)';

  return {
    preopenCount() { return 1; },
    preopenName(index) {
      if (index !== 0) return '';
      return preopenVirtualPath;
    },
    fsOpen(dir, path, _flags) {
      const dirId = typeof dir === 'bigint' ? Number(dir) : dir;
      if (dirId !== 0) {
        throw GgufFsHostError.invalidArgument(
          `fs-open: dir handle ${dirId} is not the ${preopenVirtualPath} preopen`,
        );
      }
      const rel = String(path).replace(/^\/+/, '');
      if (rel === '' || rel === '.') {
        const fd = nextFd++;
        openTable.set(fd, { isDir: true });
        return fd;
      }
      const bytes = files.get(rel);
      if (!bytes) {
        throw GgufFsHostError.notFound(
          `fs-open: no cached file '${rel}' under ${preopenVirtualPath} (known: ${knownList()})`,
        );
      }
      const fd = nextFd++;
      openTable.set(fd, { isDir: false, bytes, offset: 0 });
      return fd;
    },
    fsRead(fd, maxLen) {
      const entry = openTable.get(fd);
      if (!entry) throw GgufFsHostError.invalidArgument(`fs-read: unknown fd ${fd}`);
      if (entry.isDir) {
        throw GgufFsHostError.invalidArgument(`fs-read: fd ${fd} is a directory`);
      }
      const remaining = entry.bytes.length - entry.offset;
      const take = Math.min(remaining, Number(maxLen) >>> 0);
      const out = new Uint8Array(entry.bytes.subarray(entry.offset, entry.offset + take));
      entry.offset += take;
      return out;
    },
    fsPread(fd, offset, maxLen) {
      const entry = openTable.get(fd);
      if (!entry) throw GgufFsHostError.invalidArgument(`fs-pread: unknown fd ${fd}`);
      if (entry.isDir) {
        throw GgufFsHostError.invalidArgument(`fs-pread: fd ${fd} is a directory`);
      }
      const off = typeof offset === 'bigint' ? Number(offset) : Number(offset) >>> 0;
      const cap = Number(maxLen) >>> 0;
      if (off >= entry.bytes.length) return new Uint8Array(0);
      const take = Math.min(entry.bytes.length - off, cap);
      return new Uint8Array(entry.bytes.subarray(off, off + take));
    },
    fsPwrite(_fd, _offset, _bytes) {
      throw GgufFsHostError.permissionDenied(`fs-pwrite: ${preopenVirtualPath} is read-only`);
    },
    fsStat(fd) {
      const entry = openTable.get(fd);
      if (!entry) throw GgufFsHostError.invalidArgument(`fs-stat: unknown fd ${fd}`);
      if (entry.isDir) {
        return { kind: FS_KIND_DIRECTORY, sizeBytes: 0n, mtimeNs: 0n };
      }
      return {
        kind: FS_KIND_REGULAR_FILE,
        sizeBytes: BigInt(entry.bytes.length),
        mtimeNs: 0n,
      };
    },
    fsClose(fd) {
      if (!openTable.delete(fd)) {
        throw GgufFsHostError.invalidArgument(`fs-close: unknown fd ${fd}`);
      }
    },
  };
}

/**
 * Legacy single-file wrapper preserved for the shipping
 * llama-webgpu callers.  The C shim's text-generate lane
 * hardcodes `/models/tinyllama.gguf`; its candidate-logprob
 * lane hardcodes `/models/llm/model.gguf` (matching the
 * decision-composed-host CLI convention).  Both paths point
 * at the caller's bytes so either lane can drive the shim.
 */
async function createGgufFsProvider(modelId, bytes) {
  if (!bytes) {
    throw new Error(
      `createGgufFsProvider: bytes required for '${modelId}';`
      + ` xet-fetch integration is the follow-on (see web/src/runtime/xet-model-fetch.js).`,
    );
  }
  return createMultiFileFsProvider({
    preopenPath: '/models',
    files: {
      'tinyllama.gguf': bytes,
      'llm/model.gguf': bytes,
    },
  });
}

function createNullFsProvider() {
  return {
    preopenCount() { return 0; },
    preopenName() { return ''; },
    fsOpen() { throw GgufFsHostError.notFound('fs-open: no fs provider configured'); },
    fsRead() { throw GgufFsHostError.notFound('fs-read: no fs provider configured'); },
    fsPread() { throw GgufFsHostError.notFound('fs-pread: no fs provider configured'); },
    fsPwrite() { throw GgufFsHostError.notFound('fs-pwrite: no fs provider configured'); },
    fsStat() { throw GgufFsHostError.notFound('fs-stat: no fs provider configured'); },
    fsClose() { throw GgufFsHostError.notFound('fs-close: no fs provider configured'); },
  };
}

function makeNullRouter(label = 'null-router') {
  // Null shim — every dispatch returns an empty frame.  Used for
  // interfaces that carry no funcs (types packages) or where the
  // compute path never dispatches (mirrors embed-common.js's
  // makeTerminalNullRouter shape).
  return function nullRouter(funcIdx) {
    void label; void funcIdx;
    return new Uint8Array(0);
  };
}

function makeExtTrapRouter(label) {
  // For ext interfaces we don't fully satisfy yet, trap loudly if
  // the composed wasm actually dispatches — hides no defects.
  return function trapRouter(funcIdx) {
    throw new Error(
      `browser:webgpu-ext/${label}: slot ${funcIdx} dispatched but has no host-side implementation yet`,
    );
  };
}

function makeAdapterHasFeatureRouter(host, sharedHandles) {
  // has-feature: func(adapter: borrow<adapter>, feature: feature-name) -> bool
  //
  // Load-bearing: ggml_backend_webgpu_reg()'s static ctor checks
  // ShaderF16 support before setting device_count = 1.  A blanket
  // `false` here (the old placeholder) keeps every layer on CPU.
  const impls = hostWebGpuImplsFrom(host);
  return function router(funcIdx, argsFrame) {
    if (funcIdx !== 0) throw new Error(`adapter-has-feature: slot ${funcIdx} out of range`);
    const args = decodeFrame(argsFrame);
    const adapter = sharedHandles.get((args[0]?.val >>> 0));
    // args[1] is a `feature-name` enum: `{tag:'enum', val:{case, caseIndex}}`.
    // Resolve the spec-string via WEBGPU_FEATURE_NAMES (index-based
    // in case the codec decodes only the case-index).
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
    const has = !!impls.Adapter.hasFeature(adapter, name);
    return encodeFrame([val.bool(has)]);
  };
}

function makeBufferMappedRangeRouter(host, sharedHandles) {
  // 0: write-mapped-range(buf: borrow<buffer>, range: {offset,len}, bytes: list<u8>) -> ()
  // 1: read-mapped-range(buf: borrow<buffer>, range: {offset,len}) -> list<u8>
  return function router(funcIdx, argsFrame) {
    const args = decodeFrame(argsFrame);
    const buffer = sharedHandles.get((args[0]?.val >>> 0));
    if (!buffer) {
      throw new Error(`buffer-mapped-range: unresolved buffer handle at slot ${funcIdx}`);
    }
    // `range` is a record{offset: u64, len: u64}.  Decoded as either
    // {tag:'record', val:[[k,v],…]} or {tag:'record', val:{k:v}}.
    const rangeVal = args[1]?.val;
    const range = {};
    if (Array.isArray(rangeVal)) {
      for (const [k, v] of rangeVal) range[k] = v?.val ?? v;
    } else if (rangeVal && typeof rangeVal === 'object') {
      for (const [k, v] of Object.entries(rangeVal)) range[k] = v?.val ?? v;
    }
    const offset = typeof range.offset === 'bigint' ? Number(range.offset) : Number(range.offset ?? 0);
    const len    = typeof range.len === 'bigint'    ? Number(range.len)    : Number(range.len ?? 0);
    void host;
    if (funcIdx === 0) {
      // write-mapped-range
      const bytes = args[2]?.val instanceof Uint8Array
        ? args[2].val
        : new Uint8Array(args[2]?.val ?? []);
      const arr = new Uint8Array(buffer.getMappedRange(offset, len));
      arr.set(bytes.subarray(0, Math.min(bytes.length, len)));
      return encodeFrame([]);
    }
    if (funcIdx === 1) {
      // read-mapped-range → list<u8>
      const src = new Uint8Array(buffer.getMappedRange(offset, len));
      const out = new Uint8Array(src.length);
      out.set(src);
      return encodeFrame([val.listU8(out)]);
    }
    throw new Error(`buffer-mapped-range: slot ${funcIdx} out of range`);
  };
}

function makeComputePipelineReflectionRouter(sharedHandles) {
  // 0: get-bind-group-layout(pipeline: borrow<compute-pipeline>, index: u32)
  //    -> result<own<bind-group-layout>, gpu-error>
  //
  // Wraps the JS-side GPUComputePipeline.getBindGroupLayout(index).
  // Handles are shared with the mainline ggml-webgpu-lane router so
  // the returned bind-group-layout can subsequently be referenced by
  // the wasm through its shared handle table.
  return function router(funcIdx, argsFrame) {
    if (funcIdx !== 0) throw new Error(`compute-pipeline-reflection: slot ${funcIdx} out of range`);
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
}

function makeAdapterInfoDecomposedRouter(host) {
  // 0: has-info(adapter, vendor-buf, vendor-len-out, ..., adapter-type-out, vendor-id-out, device-id-out)
  // 1: get-subgroup-sizes(adapter) -> u64
  return function router(funcIdx, argsFrame) {
    void host; void argsFrame;
    if (funcIdx === 1) {
      // get-subgroup-sizes → u64.  Return 0 (no subgroup support
      // advertised) — matches the conservative default the shim
      // uses when adapters can't report subgroup sizes.
      return encodeFrame([val.u64(0n)]);
    }
    // has-info decodes into out-pointers on the guest's linear
    // memory; that's a canonical-ABI dance the wasmcm-runtime
    // arbitrates.  Not exercised by the compute path today.
    throw new Error(
      `browser:webgpu-ext/adapter-info-decomposed: slot ${funcIdx} not implemented; compute path should not dispatch here`,
    );
  };
}

function makeInsecureSeedRouter() {
  // insecure-seed: func() -> tuple<u64, u64>
  return function router(funcIdx) {
    if (funcIdx !== 0) throw new Error(`insecure-seed: slot ${funcIdx} out of range`);
    // The tuple<u64, u64> shape is emitted as two flat u64 slots.
    const lo = BigInt.asUintN(64, BigInt(Math.floor(Math.random() * 2 ** 32)) << 32n
      | BigInt(Math.floor(Math.random() * 2 ** 32)));
    const hi = BigInt.asUintN(64, BigInt(Math.floor(Math.random() * 2 ** 32)) << 32n
      | BigInt(Math.floor(Math.random() * 2 ** 32)));
    return encodeFrame([val.tuple([val.u64(lo), val.u64(hi)])]);
  };
}

/**
 * Direct byte-injection variant — the caller provides GGUF bytes
 * from an existing OPFS entry / IndexedDB / File handle.
 */
export async function provideModelBytes(modelId, bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new Error('provideModelBytes: bytes must be a Uint8Array');
  }
  // Snap the memoised service so the next getLlamaWebgpuService call
  // uses the fresh bytes.
  resetLlamaWebgpuService();
  return getLlamaWebgpuService({ modelId, ggufBytes: bytes });
}
