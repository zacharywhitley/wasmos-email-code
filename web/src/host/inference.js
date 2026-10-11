// Browser host implementation of `tegmentum:ai/inference` (see
// wit/inference.wit). Line-by-line port target is the Rust reference at
// crates/inflect-component-host/src/host/{onnx.rs,mod.rs} — same session
// caching, same per-graph named-input handling, same coarse
// `inference-error` variants. Model resolution ("inflect-nano" ->
// bytes) is the browser-side equivalent of the Rust host's --model-dir,
// implemented as `fetch()` against `/models/{name}/{encoder,decoder}.onnx`
// plus `config.json` — the paths Agent A's Vite asset pipeline serves.
//
// # Milestone 11 extensions (nomic-embed-text-v1.5, browser embed panel)
//
// The Inflect path is unchanged. A second model shape — nomic's
// single-graph BERT encoder — is wired in by:
//   - accepting `nomic-embed-text-v1.5` in ACCEPTED_MODELS;
//   - a `provideModelBytes(name, { onnxBytes, tokenizerBytes })` API the
//     UI calls before triggering the first embed(); the browser can't
//     fetch a ~500 MB model on TTI, so the panel presents an explicit
//     "fetch from HuggingFace" / "upload local files" step;
//   - the existing LoadedModel gains a general-purpose `metadataFiles`
//     map so `model.metadata("tokenizer.json")` returns the bytes the
//     embed component asks for (same seam Inflect uses for
//     "config.json" / Detect uses for "labels.json").
// The tokenizer resource itself is `wac plug`ed into embed_component
// before jco transpile (see web/scripts/build-embed-component.mjs), so
// `hf:tokenizers/tokenizer-interface` never crosses the JS boundary
// here — the JS side only sees `tegmentum:ai/inference`.
//
// Deps (declared in ./package.json so Node smoke tests can import it
//       directly; Agent A's `web/package.json` picks them up at merge):
//   - onnxruntime-web ^1.27
//
// # onnxruntime-web entry-point selection
//
// onnxruntime-web ships several builds; the entry point picks which
// WebGPU implementation you get:
//   'onnxruntime-web'        -> JSEP WebGPU (kernels implemented in JS)
//   'onnxruntime-web/webgpu' -> native WebGPU EP (built to wasm)
//   'onnxruntime-web/wasm'   -> CPU only
// The JSEP kernels can't run Inflect's decoder: the flow layers abort
// with `[WebGPU] Kernel "[Concat] /flow/flows.4/Concat" failed`. The
// native EP runs the same graph fine (same code path onnxruntime-node's
// WebGPU EP uses). CPU-only clients import the plain wasm build so they
// don't pay for the larger asyncify-instrumented wasm the WebGPU build
// needs. Rationale in
// /Users/zacharywhitley/git/inflect-tts/frontend/src/inflect.worker.js:13-24.
//
// # Tensor variant coverage
//
// Wired: float32, int64 (Inflect's full input surface — tokens/lengths
// i64; length_scale, noise_scale_w, z_p, y_mask f32 — and every output
// we consume is f32). Returned as WIT-compatible `{ shape, data: { tag,
// val } }` shapes on invoke() and via `named-tensor.value.data` inputs.
//
// Not wired: float16, int32, uint8, int8. Attempting to use any of them
// returns the WIT `inference-error::unsupported(string)` — same policy
// as the Milestone 5 Rust host (see host/onnx.rs::generic_to_ort_value
// and ort_value_to_generic). Add here in lockstep with the Rust host if
// a future graph needs them.
//
// # Model resource shape
//
// jco represents WIT `resource model` as a JS class instance (or object)
// whose methods match the WIT member names (kebab-case → camelCase).
// `LoadedModel` below matches: `graphs()`, `inputNames(graph)`,
// `metadata(key)`. `load()` returns a `LoadedModel`; jco maps that into
// a resource handle on the guest side.

let _webgpuRejected = false;

/**
 * Feature-detect whether a WebGPU adapter is actually available (not
 * just the presence of `navigator.gpu`). Also honours a run-time
 * override once a session creation has failed on WebGPU so we don't
 * keep re-trying for subsequent loads.
 */
async function hasWebGpuAdapter() {
  if (_webgpuRejected) return false;
  if (typeof navigator === 'undefined' || !navigator.gpu) return false;
  try {
    const adapter = await navigator.gpu.requestAdapter();
    return adapter != null;
  } catch {
    return false;
  }
}

// iOS WebKit's native WebGPU path can terminate the WebContent process
// after repeated inference; keep WebGPU available elsewhere and allow
// explicit override via `?force-webgpu=1`. Same policy as the original
// frontend at inflect.worker.js:96-99.
function isAppleMobile() {
  if (typeof navigator === 'undefined') return false;
  return (
    /iPad|iPhone|iPod/.test(navigator.userAgent) ||
    (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1)
  );
}

function forceWebGpuOverride() {
  try {
    if (typeof location === 'undefined' || !location.search) return false;
    return new URLSearchParams(location.search).get('force-webgpu') === '1';
  } catch {
    return false;
  }
}

// Import the right onnxruntime-web entry point. Dynamic import so the
// selection happens at load time (browsers ship different bundles for
// each variant). The wasm entry point works in Node too, which lets
// this module import cleanly for smoke tests.
async function importOrt(device) {
  if (device === 'webgpu') return import('onnxruntime-web/webgpu');
  return import('onnxruntime-web/wasm');
}

/**
 * Load an ONNX Runtime session pair (encoder + decoder) for the picked
 * device, falling back to CPU if WebGPU session creation fails. Returns
 * `{ ort, sessions, device }`. `sessions` is a `Map<graph, InferenceSession>`
 * matching the M5 Rust host's `HashMap<String, Session>` shape.
 */
async function createSessions(encoderBytes, decoderBytes, requestedDevice) {
  let device = requestedDevice;
  let ort = await importOrt(device);
  const build = async () => {
    const executionProviders = [device];
    const encoder = await ort.InferenceSession.create(encoderBytes, { executionProviders });
    const decoder = await ort.InferenceSession.create(decoderBytes, { executionProviders });
    return { encoder, decoder };
  };
  let pair;
  try {
    pair = await build();
  } catch (error) {
    if (device === 'wasm') throw error;
    // eslint-disable-next-line no-console
    console.warn('WebGPU session creation failed, falling back to CPU:', error);
    _webgpuRejected = true;
    device = 'wasm';
    ort = await importOrt(device);
    pair = await build();
  }
  const sessions = new Map();
  sessions.set('encoder', pair.encoder);
  sessions.set('decoder', pair.decoder);
  return { ort, sessions, device };
}

// ── Model asset fetching + OPFS cache ────────────────────────────────
//
// Backed by @tegmentum/browser-file-system's WIT-shaped surface.  In
// the browser it's real OPFS via navigator.storage.getDirectory; in
// Node (or on hosts where OPFS is unavailable — Safari Private
// Browsing, workers on older browsers) the module's Node backend or
// error results transparently short-circuit the cache path.
//
// The old code called navigator.storage / FileSystemFileHandle
// APIs directly.  Routing through browser-file-system makes the
// cache portable — any host that satisfies the WIT (native
// wasmtime, JS test harness) uses the same cache logic.

import { createFileSystem } from '@tegmentum/browser-file-system';

let _fsPromise = null;
async function _getFs() {
  if (!_fsPromise) {
    _fsPromise = createFileSystem().catch((e) => {
      // eslint-disable-next-line no-console
      console.warn('browser-file-system unavailable, model caching disabled:', e);
      _fsPromise = null;
      return null;
    });
  }
  return _fsPromise;
}

let _rootPromise = null;
async function opfsRootOrNull() {
  if (_rootPromise) return _rootPromise;
  _rootPromise = (async () => {
    const fs = await _getFs();
    if (!fs) return null;
    const r = await fs.getOriginPrivateDirectory();
    if (r.tag !== 'ok') {
      // Safari Private Browsing + other environments without OPFS —
      // treat as "no cache" rather than fatal, matching the frontend
      // at inflect.utils.js:117-172.
      return null;
    }
    return { fs, root: r.val };
  })();
  return _rootPromise;
}

function cacheKey(url) {
  return url.replace(/^\/+/, '').replace(/[^a-z0-9._-]/gi, '_');
}

async function readCached(ctx, url) {
  if (!ctx) return null;
  const { fs, root } = ctx;
  const handleR = await fs.getFileHandle(root, cacheKey(url), false);
  if (handleR.tag !== 'ok') return null;
  const readR = await fs.read(handleR.val);
  fs.releaseFile(handleR.val);
  if (readR.tag !== 'ok' || readR.val.length === 0) return null;
  return readR.val;
}

async function writeCached(ctx, url, bytes) {
  if (!ctx) return;
  const { fs, root } = ctx;
  const handleR = await fs.getFileHandle(root, cacheKey(url), true);
  if (handleR.tag !== 'ok') return;
  const writerR = await fs.openWriter(handleR.val, false);
  if (writerR.tag !== 'ok') {
    fs.releaseFile(handleR.val);
    return;
  }
  await fs.writeChunk(writerR.val, bytes);
  await fs.closeWriter(writerR.val);
  fs.releaseFile(handleR.val);
}

async function fetchBytes(url) {
  const ctx = await opfsRootOrNull();
  const cached = await readCached(ctx, url);
  if (cached) return cached;
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`fetch ${url} failed: ${response.status} ${response.statusText}`);
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  await writeCached(ctx, url, bytes);
  return bytes;
}

// ── Model resource ───────────────────────────────────────────────────
// jco represents WIT `resource model` as a JS class instance. Method
// names match the WIT (kebab-case → camelCase): `graphs`, `inputNames`,
// `metadata`. Held state:
//   - `sessions` — Map<graph, InferenceSession>, same shape as the Rust
//                  host's `HashMap<String, Session>`.
//   - `configBytes` — Uint8Array of the raw config.json served through
//                     `metadata("config.json")`. Kept for Inflect
//                     backwards compatibility; Milestone 11's nomic
//                     bundle uses `metadataFiles` instead.
//   - `metadataFiles` — general-purpose Map<string, Uint8Array> for
//                     model.metadata(key). Introduced in M11 so the
//                     nomic bundle can serve `tokenizer.json` the same
//                     way Inflect serves `config.json`. When present,
//                     `metadata()` prefers this map.
//   - `name` — the requested model key, kept for error messages.
//   - `device` — 'webgpu' or 'wasm', kept for logging by callers that
//                want to display which backend was picked.

class LoadedModel {
  constructor({ name, sessions, configBytes, metadataFiles, device, ort }) {
    this.name = name;
    this.sessions = sessions;
    this.configBytes = configBytes;
    this.metadataFiles = metadataFiles || null;
    this.device = device;
    // `ort` is the resolved onnxruntime-web module for this model.
    // Held on the resource so `invoke()` can construct `ort.Tensor`
    // values with the same runtime instance the session was built on.
    this.ort = ort;
  }

  // WIT: `graphs: func() -> list<string>`.
  graphs() {
    return Array.from(this.sessions.keys());
  }

  // WIT: `input-names: func(graph: string) -> list<string>`.
  // Empty vec for unknown graphs — matches the Rust host, which drops
  // the error in this path because the interface signature has no
  // fallible form. A caller asking about an unknown graph gets [], and
  // any subsequent invoke() on the same graph fails cleanly with
  // `unknown-graph`.
  inputNames(graph) {
    const session = this.sessions.get(graph);
    if (!session) return [];
    return Array.from(session.inputNames);
  }

  // WIT: `metadata: func(key: string) -> option<list<u8>>`.
  // Inflect bundle: only `"config.json"` — matches the Rust host.
  // Nomic bundle (M11): any key present in `metadataFiles`, typically
  // `"tokenizer.json"`.
  metadata(key) {
    if (this.metadataFiles && this.metadataFiles.has(key)) {
      return this.metadataFiles.get(key);
    }
    if (key === 'config.json') return this.configBytes;
    return undefined;
  }
}

// ── Load-side serialization ──────────────────────────────────────────
// The native WebGPU EP rejects overlapping session creation:
//   "another WebGPU EP inference session is being created"
// The frontend documents at inflect.worker.js:68-71 that React
// StrictMode's double-mount effect and model-switch-during-load both
// trigger this. Model loads therefore chain onto `_loading` rather than
// racing. In-memory session cache keyed by `name` avoids re-hitting
// this path on repeat loads at all.

let _loading = Promise.resolve();
const _modelCache = new Map(); // name -> LoadedModel

/** Public for tests: clear the in-memory session cache. */
export function _clearCache() {
  _modelCache.clear();
}

// ── inference-error factory ──────────────────────────────────────────
// The WIT variant `inference-error` has tags `model-not-found`,
// `unknown-graph`, `invalid-input`, `execution-failed`, `unsupported`.
// jco decodes a thrown value into the `Err(inference-error)` case; we
// throw an object shaped `{ tag, val }` so whatever adapter Agent A
// puts on top can match it directly (either the raw shape or by
// unpacking `.tag` / `.val`).
function inferenceError(tag, val) {
  const err = new Error(`inference-error::${tag}: ${val}`);
  err.tag = tag;
  err.val = val;
  err.payload = { tag, val };
  return err;
}

// ── load() ───────────────────────────────────────────────────────────
// WIT: `load: func(name: string) -> result<model, inference-error>`.
//
// Milestone 5 host recognized "inflect-nano" and "inflect-micro"; keep
// the same allow-list so misconfigured callers surface loudly rather
// than silently fetching a 404. Every Inflect name resolves to
// `/models/{name}/{encoder,decoder,config}.{onnx,onnx,json}` — the paths
// Agent A's asset pipeline serves.
//
// Milestone 11 adds `nomic-embed-text-v1.5`. Bytes for this model are
// too large to bundle with the demo (~500 MB fp32 ONNX + ~500 KB
// tokenizer.json), so the UI must call `provideModelBytes(...)`
// before triggering the first `embed()`. `loadNow` uses those bytes
// instead of an implicit `/models/nomic-embed-text-v1.5/*` fetch —
// the UI owns the download/upload progress reporting.
//
// Milestone 12 adds `e5-small-v2` (intfloat/e5-small-v2 — the M12
// second implementation of the same `tegmentum:ai/embed` seam). Same
// bytes-provisioning shape as nomic — model.onnx (~133 MB fp32) +
// tokenizer.json go through `provideModelBytes(...)` — but session
// creation uses the shared `loadBertBundle()` path below since e5's
// ONNX I/O contract is BERT-shaped and identical to nomic's (three
// int64 inputs, one float32 output; only the hidden-size dim differs:
// 384 vs 768). The tokenizer is baked into the wasm via `wac plug`
// (same as nomic — see web/src/host/tokenizer.js docstring).

const NOMIC_MODEL_NAME = 'nomic-embed-text-v1.5';
const E5_MODEL_NAME = 'e5-small-v2';
const BERT_BUNDLE_MODELS = new Set([NOMIC_MODEL_NAME, E5_MODEL_NAME]);
const ACCEPTED_MODELS = new Set([
  'inflect-nano',
  'inflect-micro',
  NOMIC_MODEL_NAME,
  E5_MODEL_NAME,
]);

// Registry populated by the UI (see web/src/EmbedPanel.jsx) before
// the first `embed()` invocation. Keyed by model name. Value shape:
//   { onnxBytes: Uint8Array, tokenizerBytes: Uint8Array }
const _providedBytes = new Map();

/**
 * Register raw model bytes for a model name so `load(name)` picks
 * them up instead of trying to fetch(). Used by the M11 embed panel
 * for `nomic-embed-text-v1.5`, whose ~500 MB ONNX is fetched or
 * file-uploaded by the UI with explicit progress reporting.
 *
 * Repeated calls replace the previous registration and invalidate the
 * in-memory session cache so the next `load()` rebuilds against the
 * new bytes.
 */
export function provideModelBytes(name, payload) {
  if (!payload || !(payload.onnxBytes instanceof Uint8Array)) {
    throw new Error(`provideModelBytes(${name}): payload.onnxBytes must be a Uint8Array`);
  }
  _providedBytes.set(name, payload);
  _modelCache.delete(name);
}

async function loadNow(name) {
  if (!ACCEPTED_MODELS.has(name)) {
    throw inferenceError(
      'model-not-found',
      `unknown model '${name}'; this host recognizes ${[...ACCEPTED_MODELS].map((n) => `'${n}'`).join(', ')}`,
    );
  }
  const cached = _modelCache.get(name);
  if (cached) return cached;

  if (BERT_BUNDLE_MODELS.has(name)) {
    return loadBertBundle(name);
  }
  return loadInflectNow(name);
}

async function loadInflectNow(name) {
  const base = `/models/${name}`;
  let configBytes;
  let encoderBytes;
  let decoderBytes;
  try {
    [configBytes, encoderBytes, decoderBytes] = await Promise.all([
      fetchBytes(`${base}/config.json`),
      fetchBytes(`${base}/encoder.onnx`),
      fetchBytes(`${base}/decoder.onnx`),
    ]);
  } catch (e) {
    throw inferenceError(
      'model-not-found',
      `loading model '${name}' from ${base}: ${e.message}`,
    );
  }

  const shouldTryWebGpu = forceWebGpuOverride() || !isAppleMobile();
  const requestedDevice = shouldTryWebGpu && (await hasWebGpuAdapter()) ? 'webgpu' : 'wasm';

  let sessions;
  let device;
  let ort;
  try {
    ({ sessions, device, ort } = await createSessions(encoderBytes, decoderBytes, requestedDevice));
  } catch (e) {
    throw inferenceError(
      'execution-failed',
      `session creation for '${name}' failed: ${e && e.message ? e.message : String(e)}`,
    );
  }

  const model = new LoadedModel({ name, sessions, configBytes, device, ort });
  _modelCache.set(name, model);
  return model;
}

async function loadBertBundle(name) {
  const provided = _providedBytes.get(name);
  if (!provided) {
    throw inferenceError(
      'model-not-found',
      `no bytes registered for '${name}'. The embed panel must call `
        + `provideModelBytes('${name}', { onnxBytes, tokenizerBytes }) before the `
        + `first embed() invocation. Fetch from HuggingFace or upload local files first.`,
    );
  }
  const { onnxBytes, tokenizerBytes } = provided;
  if (!(tokenizerBytes instanceof Uint8Array)) {
    throw inferenceError(
      'model-not-found',
      `'${name}' bytes missing tokenizer.json — provideModelBytes(...) must include both onnxBytes and tokenizerBytes.`,
    );
  }

  // Nomic + e5 are both single-graph BERT encoders. WebGPU cannot yet
  // run the fp32 BERT graph reliably in all browsers (matmul kernels
  // for large hidden sizes), so both models pin to the wasm EP. The
  // BERT graph is small-batch CPU-friendly and completes in ~1 s
  // single-threaded for nomic; e5-small-v2 is faster (~0.15 s per
  // embed on Apple Silicon) since it's ~4x smaller (33M vs 137M
  // params). Same session/metadata shape either way — only the
  // hidden-size dim differs (384 vs 768).
  const requestedDevice = 'wasm';
  const ort = await importOrt(requestedDevice);
  let session;
  try {
    session = await ort.InferenceSession.create(onnxBytes, { executionProviders: [requestedDevice] });
  } catch (e) {
    throw inferenceError(
      'execution-failed',
      `session creation for '${name}' failed: ${e && e.message ? e.message : String(e)}`,
    );
  }
  const sessions = new Map();
  sessions.set('default', session);

  const metadataFiles = new Map();
  metadataFiles.set('tokenizer.json', tokenizerBytes);

  const model = new LoadedModel({
    name,
    sessions,
    configBytes: undefined,
    metadataFiles,
    device: requestedDevice,
    ort,
  });
  _modelCache.set(name, model);
  return model;
}

/**
 * WIT: `load(name)` -> `LoadedModel` (mapped to a `resource model`
 * handle by jco). Rejects with an object carrying `{ tag, val }` that
 * jco maps into the `inference-error` variant.
 */
export function load(name) {
  const result = _loading.catch(() => {}).then(() => loadNow(name));
  _loading = result.catch(() => {});
  return result;
}

// ── Tensor conversion ────────────────────────────────────────────────
// WIT tensor-data → onnxruntime-web dtype string + typed array.

function tensorDataToOrt(name, tensorData) {
  const { tag, val } = tensorData;
  switch (tag) {
    case 'float32':
      return { type: 'float32', data: val instanceof Float32Array ? val : Float32Array.from(val) };
    case 'int64': {
      if (val instanceof BigInt64Array) return { type: 'int64', data: val };
      // Accept plain arrays / typed integers by coercing to BigInt.
      const arr = new BigInt64Array(val.length);
      for (let i = 0; i < val.length; i++) arr[i] = BigInt(val[i]);
      return { type: 'int64', data: arr };
    }
    case 'float16':
    case 'int32':
    case 'uint8':
    case 'int8':
      throw inferenceError(
        'unsupported',
        `input '${name}': tensor-data variant '${tag}' not wired in the Milestone 6 host`,
      );
    default:
      throw inferenceError(
        'invalid-input',
        `input '${name}': unknown tensor-data tag '${tag}'`,
      );
  }
}

function ortValueToTensorData(name, value) {
  // onnxruntime-web returns Tensor objects with `.data` typed arrays
  // and `.type` strings. Map the ones we care about back to the WIT
  // variant shape; anything else falls through to `unsupported`.
  switch (value.type) {
    case 'float32': {
      const data = value.data instanceof Float32Array ? value.data : Float32Array.from(value.data);
      return { tag: 'float32', val: data };
    }
    case 'int64': {
      const data = value.data instanceof BigInt64Array ? value.data : BigInt64Array.from(value.data, BigInt);
      return { tag: 'int64', val: data };
    }
    default:
      throw inferenceError(
        'unsupported',
        `output '${name}': tensor-data variant '${value.type}' not wired in the Milestone 6 host`,
      );
  }
}

/**
 * WIT: `invoke(model, graph, inputs)` -> `list<named-tensor>`.
 *
 * `model` is a `LoadedModel` (jco `borrow<model>` reference), `graph`
 * one of "encoder"/"decoder", `inputs` an array of
 * `{ name, value: { shape, data: { tag, val } } }` records.
 *
 * Rejects with an inference-error-shaped object on any failure —
 * unknown graph, unwired dtype, ORT execution error, etc. — matching
 * the WIT `result<list<named-tensor>, inference-error>` contract.
 */
export async function invoke(model, graph, inputs) {
  if (!(model instanceof LoadedModel)) {
    // Guard against callers passing the wrong shape while the merge is
    // still in flux. `LoadedModel` is the only resource type this host
    // vends, so anything else is an integration bug worth surfacing.
    throw inferenceError('invalid-input', `invoke: expected a LoadedModel, got ${typeof model}`);
  }
  const session = model.sessions.get(graph);
  if (!session) {
    throw inferenceError('unknown-graph', `graph '${graph}' not present on model '${model.name}'`);
  }

  // Validate every named input actually appears on the session before
  // converting — matches host/onnx.rs::invoke, gives clearer errors than
  // ORT's own message.
  const declared = new Set(session.inputNames);
  for (const named of inputs) {
    if (!declared.has(named.name)) {
      throw inferenceError(
        'invalid-input',
        `graph '${graph}' has no input '${named.name}' (declared: ${JSON.stringify([...declared])})`,
      );
    }
  }

  const feeds = {};
  for (const named of inputs) {
    const { name, value } = named;
    const { shape, data } = value;
    const { type, data: ortData } = tensorDataToOrt(name, data);
    // ort.Tensor accepts number[] shape; convert from possibly-u32 typed
    // arrays or plain arrays.
    const shapeArr = Array.isArray(shape) ? shape.slice() : Array.from(shape);
    feeds[name] = new model.ort.Tensor(type, ortData, shapeArr);
  }

  let outputs;
  try {
    outputs = await session.run(feeds);
  } catch (e) {
    throw inferenceError(
      'execution-failed',
      `graph '${graph}' on model '${model.name}': ${e && e.message ? e.message : String(e)}`,
    );
  }

  const out = [];
  for (const [name, value] of Object.entries(outputs)) {
    const shape = Array.from(value.dims);
    const data = ortValueToTensorData(name, value);
    out.push({ name, value: { shape, data } });
  }
  return out;
}

// Object export mirrors the WIT interface shape — Agent A's jco glue
// can pass this straight into the import table with
// `{ 'tegmentum:ai/inference': hostInference }` (or destructure named
// exports, whichever the generated bindings expect).
export default { load, invoke };

// Re-export the resource class so tests (and any adapter Agent A adds)
// can type-check against it. jco itself doesn't need the export — it
// just needs `load()` to return objects with the right methods.
// The jco transpile imports the resource type as `Model` (its WIT name).
// Keep `LoadedModel` for readable module-internal use; alias for jco.
export { LoadedModel, LoadedModel as Model };
