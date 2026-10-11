// Browser-lane implementation of `host:onnx-runtime/runtime@0.1.0`
// (the ADR-0004 Layer-1 primitive Inflect's composed component imports
// via `inference-provider-ort`).
//
// # Shape
//
// Matches the WIT resource surface in
// `wit-packages/host-onnx-runtime/wit/onnx-runtime.wit`:
//
//   session::load(model-bytes)          -> result<session, runtime-error>
//   session.input-names()               -> list<string>
//   session.output-names()              -> list<string>
//   session.run(inputs: list<named-tensor>) -> result<list<named-tensor>, runtime-error>
//
// The wit-js-bindgen `--role=implementer` output at
// `web/src/runtime/generated/inflect-composed.impl.mjs` expects an
// `impls["host:onnx-runtime/runtime@0.1.0"]` shape with a
// `Session` static class + instance methods that mirror the WIT
// exactly, wrapped in `{ tag: "ok" | "err", val }` results.
//
// # ORT-web selection
//
// Uses `onnxruntime-web/wasm` (CPU only) unconditionally in this
// initial cut. The jco-based inference.js flips to WebGPU when
// available; we do the same here as a later optimisation once the
// pipeline is proven end-to-end. Getting a session running at all
// is the M6 gate — WebGPU comes after.
//
// # Wall-19 (2026-07-31) — pre-warm cache for `session.load`
//
// `ort.InferenceSession.create()` is inherently async, but the wasm-cm
// runtime-guest's `host-call` binding
// (`web/src/runtime/runtime-guest.js::writeResultListU8OrString`) is
// synchronous — it treats the router's return value as a `Uint8Array`
// and cannot await a Promise. Handing a Promise across that boundary
// yields `new Uint8Array(Promise)` → length 0 and the memfull
// canon-lower trampoline traps with "interface declared one result but
// dispatcher returned 0 values".
//
// The fix keeps ORT session-creation async where it needs to be but
// moves it OUTSIDE the wasm call chain: callers pre-warm each model
// via `warmupSession(bytes)` before invoking `synthesize`, populating
// a content-addressed cache; the sync `Session.load(bytes)` then
// resolves by fingerprint lookup and returns the already-constructed
// InferenceSession. `speech.js::synthesize` drives the warm-up loop
// from the FS provider's `listOnnxModels()` list.

let _ortPromise = null;
async function importOrt() {
  if (!_ortPromise) {
    _ortPromise = import('onnxruntime-web/wasm');
  }
  return _ortPromise;
}

// Content-addressed session cache. Key: `contentFingerprint(bytes)`.
// Populated by `warmupSession(bytes)` (async) and consumed by
// `Session.load(bytes)` (sync).
const sessionCache = new Map();

/**
 * Synchronous content fingerprint over the model bytes.
 *
 * FNV-1a 32-bit concatenated with the byte length. Sync in both Node
 * and browser (Web Crypto's `subtle.digest` is async, so we can't use
 * it in the sync `session.load` lookup path). Fingerprint quality is
 * more than enough for an in-process cache — the two Inflect models
 * differ in both size and content, and process-lifetime uniqueness is
 * all we require.
 */
function contentFingerprint(bytes) {
  let h = 0x811c9dc5;
  for (let i = 0; i < bytes.length; i++) {
    h ^= bytes[i];
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return `${bytes.length}:${h.toString(16)}`;
}

/**
 * Async pre-warm entry: creates an `InferenceSession` for the given
 * model bytes and caches it under the content fingerprint. Idempotent
 * — repeat calls with the same bytes short-circuit. Callers (see
 * `speech.js::synthesize`) MUST invoke this for every model file
 * Inflect might load BEFORE the synchronous wasm call chain begins.
 */
export async function warmupSession(bytes) {
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const key = contentFingerprint(src);
  if (sessionCache.has(key)) return key;
  const ort = await importOrt();
  SessionInstance._ort = ort;
  // Node has no worker `import(blob://...)` support (ERR_UNSUPPORTED_ESM_URL_SCHEME)
  // so pin to single-threaded, plain (no-SIMD, no-threaded) wasm.
  // Browsers keep the default (multi-threaded / SIMD) picker via the
  // wasm bundle that already handled worker loading correctly.
  if (typeof process !== 'undefined' && process.versions && process.versions.node) {
    try {
      ort.env.wasm.numThreads = 1;
      ort.env.wasm.simd = false;
      ort.env.wasm.proxy = false;
    } catch {
      // Best-effort — if ort surface changes, fall back to defaults.
    }
  }
  // EP preference: WebGPU first for conv-heavy / large models
  // (SegFormer / YOLO / DETR / embed-text — all win on WebGPU over
  // wasm-SIMD by 3-10×), with wasm as the fallback.  ort.InferenceSession
  // picks the first supported one; browsers without WebGPU land on wasm
  // automatically.  Node always falls through to wasm (no WebGPU).
  const providers = (typeof process !== 'undefined' && process.versions?.node)
      ? ['wasm']
      : [{ name: 'webgpu' }, 'wasm'];
  const session = await ort.InferenceSession.create(src, {
    executionProviders: providers,
  });
  sessionCache.set(key, session);
  return key;
}

/** Test-only: clear the pre-warm cache. */
export function _clearSessionCache() {
  sessionCache.clear();
}

/**
 * Small opaque marker the FS provider can serve INSTEAD of the real
 * model bytes so the guest→JS `session.load(bytes)` marshal stays
 * small. Browsers cap wasm-cm's memfull lift substantially tighter
 * than Node's wasmtime does (Wall-6 in
 * `docs/gliner-wall-1-runtime-block.md`): a 495 MB Q4 model traps
 * where 500-byte reads work. The sentinel bypasses that cap while
 * keeping the sync `session::load(bytes)` WIT contract untouched.
 *
 * Format: `\0WASMCM-ADOPT\0<name>\0` — deterministic in `name`, so
 * `makeAdoptSentinel(name)` roundtrips through
 * `contentFingerprint()` to the same key at cache-write and cache-
 * lookup time.
 */
export function makeAdoptSentinel(name) {
  if (typeof name !== 'string' || !name) {
    throw new Error('makeAdoptSentinel: name must be a non-empty string');
  }
  return new TextEncoder().encode(`\0WASMCM-ADOPT\0${name}\0`);
}

/**
 * Async pre-warm entry that ALSO registers the resulting session
 * under an aliased "adopt sentinel" fingerprint so a caller can
 * serve the sentinel through the WASI FS provider instead of the
 * real model bytes and have the guest→JS `session.load(sentinel)`
 * still hit the cache. Returns the sentinel bytes the caller must
 * mount as `model.onnx` (or equivalent) — see
 * `gliner-common.js::configure()` for the wiring.
 *
 * Idempotent: repeat calls with the same (name, bytes) are cheap.
 */
export async function warmupSessionWithAdoptAlias(name, bytes) {
  const realKey = await warmupSession(bytes);
  const session = sessionCache.get(realKey);
  if (!session) {
    throw new Error(
      `warmupSessionWithAdoptAlias: warmup succeeded but cache lookup failed (key=${realKey})`,
    );
  }
  const sentinel = makeAdoptSentinel(name);
  const sentinelKey = contentFingerprint(sentinel);
  sessionCache.set(sentinelKey, session);
  return sentinel;
}

function runtimeError(tag, message) {
  return { tag, val: String(message) };
}

/** Adapt an ORT-web Tensor to the WIT `named-tensor.value.data` shape. */
function ortTensorToWitTensor(name, ortTensor) {
  const shape = Array.from(ortTensor.dims).map((n) => n >>> 0);
  let data;
  switch (ortTensor.type) {
    case 'float32':
      data = { tag: 'float32', val: Array.from(ortTensor.data) };
      break;
    case 'int64':
      data = { tag: 'int64', val: Array.from(ortTensor.data, (v) => BigInt(v)) };
      break;
    case 'int32':
      data = { tag: 'int32', val: Array.from(ortTensor.data) };
      break;
    case 'uint8':
      data = { tag: 'uint8', val: Array.from(ortTensor.data) };
      break;
    case 'int8':
      data = { tag: 'int8', val: Array.from(ortTensor.data) };
      break;
    case 'bool':
      // `tegmentum:ai/inference.tensor-data` has no Bool variant.
      // ORT bool tensors backing onnxruntime-web are Uint8Arrays with
      // 0/1 values, so surface them as uint8 to the guest — decoders
      // that care about a specific bool output can treat non-zero as
      // true. `model_q4.onnx` from onnx-community exposes several
      // debug outputs (`onnx::Cast_5857`, etc.) that surface as bool
      // even though the guest only reads `logits`; without this arm
      // the whole run fails.
      data = { tag: 'uint8', val: Array.from(ortTensor.data) };
      break;
    default:
      throw runtimeError('unsupported', `ORT output dtype ${ortTensor.type} not wired`);
  }
  return { name, value: { shape, data } };
}

/** Adapt a WIT `named-tensor.value.data` to an ORT-web Tensor. */
function witTensorToOrtTensor(ort, name, witTensor) {
  const { shape, data } = witTensor;
  const shapeArr = Array.from(shape).map((n) => n >>> 0);
  switch (data.tag) {
    case 'float32':
      return new ort.Tensor(
        'float32',
        data.val instanceof Float32Array ? data.val : Float32Array.from(data.val),
        shapeArr,
      );
    case 'int64': {
      // `span_mask` for GLiNER span-classifier models is a bool tensor
      // on the ORT side. Guests send it as int64 (0/1) because the
      // wasm-cm marshal path for `list<u8>` corrupts to all zeros;
      // int64 marshals correctly. Coerce to a real bool tensor here.
      if (name === 'span_mask') {
        const arrIn = data.val;
        const len = arrIn && arrIn.length !== undefined ? arrIn.length : 0;
        const bytes = new Uint8Array(len);
        for (let i = 0; i < len; i++) {
          const v = arrIn[i];
          bytes[i] = (typeof v === 'bigint' ? v !== 0n : Number(v) !== 0) ? 1 : 0;
        }
        return new ort.Tensor('bool', bytes, shapeArr);
      }
      const arr = data.val instanceof BigInt64Array
        ? data.val
        : BigInt64Array.from(data.val, (v) => (typeof v === 'bigint' ? v : BigInt(v)));
      return new ort.Tensor('int64', arr, shapeArr);
    }
    case 'int32':
      return new ort.Tensor(
        'int32',
        data.val instanceof Int32Array ? data.val : Int32Array.from(data.val),
        shapeArr,
      );
    case 'uint8':
      {
        // Note: `list<u8>` payloads currently corrupt in the wasm-cm
        // marshal path (arrive here as all-zeros regardless of guest
        // value). GLiNER's span_mask works around this by sending
        // int64 instead (see the int64 arm above). If you're adding
        // a new uint8 tensor and see zeros here even though the guest
        // sent non-zero values, that's the wall — mirror the span_mask
        // workaround.
        const bytes = data.val instanceof Uint8Array ? data.val : Uint8Array.from(data.val);
        return new ort.Tensor('uint8', bytes, shapeArr);
      }
    case 'int8':
      return new ort.Tensor(
        'int8',
        data.val instanceof Int8Array ? data.val : Int8Array.from(data.val),
        shapeArr,
      );
    case 'float16':
      throw runtimeError('unsupported', `input '${name}': float16 tensor not wired`);
    default:
      throw runtimeError('invalid-input', `input '${name}': unknown data tag '${data.tag}'`);
  }
}

// Map onnxruntime-common's `Tensor.Type` strings to the WIT
// `element-type` enum cases from host:onnx-runtime.  Any type
// the WIT enum doesn't cover (bool, complex64, string, etc.)
// yields null so the router can surface a typed error.
const ORT_TYPE_TO_WIT_ELEMENT_TYPE = new Map([
  ['float32', 'float32'],
  ['float16', 'float16'],
  ['int32',   'int32'],
  ['int64',   'int64'],
  ['uint8',   'uint8'],
  ['int8',    'int8'],
]);

// Map a single ORT ValueMetadata to the WIT `tensor-schema` shape.
// Returns { ok, val } | { err, val } so the router can encode either
// arm.  A non-tensor value or an unsupported dtype produces `err`.
function ortValueMetadataToWitSchema(meta) {
  if (!meta || meta.isTensor !== true) {
    return {
      err: true,
      val: runtimeError(
        'unsupported',
        `schema for value '${meta?.name ?? '?'}' is non-tensor; only tensor values map to tensor-schema`,
      ),
    };
  }
  const dtype = ORT_TYPE_TO_WIT_ELEMENT_TYPE.get(meta.type);
  if (!dtype) {
    return {
      err: true,
      val: runtimeError(
        'unsupported',
        `schema for '${meta.name}': tensor type '${meta.type}' has no WIT element-type mapping`,
      ),
    };
  }
  const shape = Array.from(meta.shape ?? []).map((d) => {
    if (typeof d === 'number' && Number.isFinite(d) && d >= 0) {
      return { tag: 'dim', case: 'fixed', caseIndex: 0, payload: d >>> 0 };
    }
    // Symbolic dim — ORT surfaces the name string, but the WIT
    // enum `dim.symbolic` carries no payload.  Preserve
    // asymmetry cleanly: emit `symbolic` regardless of the
    // ORT-side dimension name.
    return { tag: 'dim', case: 'symbolic', caseIndex: 1, payload: null };
  });
  return { ok: true, val: { name: meta.name, dtype, shape } };
}

class SessionInstance {
  constructor(session) {
    this.session = session;
  }
  inputNames() {
    return Array.from(this.session.inputNames);
  }
  outputNames() {
    return Array.from(this.session.outputNames);
  }
  /**
   * Map ORT's `inputMetadata` to the WIT `list<tensor-schema>`
   * shape declared by `host:onnx-runtime/runtime@0.1.0#session`.
   * Returns `{ok:[...schemas]}` on success or `{err, val}` for
   * the first non-tensor / unmapped-dtype input the caller can
   * surface as a typed error.
   */
  inputSchemas() {
    const out = [];
    for (const meta of this.session.inputMetadata ?? []) {
      const mapped = ortValueMetadataToWitSchema(meta);
      if (mapped.err) return { tag: 'err', val: mapped.val };
      out.push(mapped.val);
    }
    return { tag: 'ok', val: out };
  }
  /**
   * Mirror of `inputSchemas` for output tensors.
   */
  outputSchemas() {
    const out = [];
    for (const meta of this.session.outputMetadata ?? []) {
      const mapped = ortValueMetadataToWitSchema(meta);
      if (mapped.err) return { tag: 'err', val: mapped.val };
      out.push(mapped.val);
    }
    return { tag: 'ok', val: out };
  }
  run(inputs) {
    // NOTE: onnxruntime-web's `session.run` is inherently async
    // (Promise<...>). The wit-js-bindgen createImportBag() generates
    // synchronous glue by default — see `_wasmImports[...][method]session.run`
    // in generated/inflect-composed.impl.mjs. The JSPI wrap in the
    // panel loader converts this to a suspending call at the wasm
    // boundary; here we return a Promise that JSPI will unwrap.
    const feeds = {};
    try {
      const [ortModule, _] = [SessionInstance._ort, null];
      if (!ortModule) throw new Error('SessionInstance.run: ORT module not attached');
      for (const named of inputs) {
        feeds[named.name] = witTensorToOrtTensor(ortModule, named.name, named.value);
      }
    } catch (e) {
      if (e && e.tag) return { tag: 'err', val: e };
      return { tag: 'err', val: runtimeError('invalid-input', e && e.message ? e.message : String(e)) };
    }
    return this.session.run(feeds).then(
      (outputs) => {
        const out = [];
        try {
          for (const [name, value] of Object.entries(outputs)) {
            out.push(ortTensorToWitTensor(name, value));
          }
        } catch (e) {
          return { tag: 'err', val: e && e.tag ? e : runtimeError('unsupported', String(e)) };
        }
        return { tag: 'ok', val: out };
      },
      (e) => ({
        tag: 'err',
        val: runtimeError('execution-failed', e && e.message ? e.message : String(e)),
      }),
    );
  }
  drop() { /* GC handles ORT session */ }
}
SessionInstance._ort = null;

const SessionConstructor = {
  /**
   * SYNCHRONOUS by design — see the wall-19 note at the top of this
   * file. The router in `hosts.js::makeOnnxRuntimeRouter` is invoked
   * by the runtime-guest's sync `host-call` binding and cannot await,
   * so we resolve by content-fingerprint lookup into the pre-warmed
   * cache. `warmupSession(bytes)` must have been called for every
   * model file that will be loaded during synthesis.
   */
  load(modelBytes) {
    try {
      const bytes = modelBytes instanceof Uint8Array
        ? modelBytes
        : new Uint8Array(modelBytes);
      const key = contentFingerprint(bytes);
      const session = sessionCache.get(key);
      if (!session) {
        return {
          tag: 'err',
          val: runtimeError(
            'invalid-model',
            `session.load: no pre-warmed ORT session for model bytes `
              + `(fingerprint=${key}, bytes=${bytes.length}); `
              + `caller must invoke warmupSession(bytes) before entering the wasm call chain`,
          ),
        };
      }
      return { tag: 'ok', val: new SessionInstance(session) };
    } catch (e) {
      return {
        tag: 'err',
        val: runtimeError('invalid-model', e && e.message ? e.message : String(e)),
      };
    }
  },
  /**
   * WIT: `session.load-with-options(bytes, session-options)`.  The
   * `options` record carries execution-provider hints and an
   * ep-options-json string.  The pre-warm cache already picked
   * execution providers when the session was created (see
   * `warmupSession`), so callers that pass options at inference
   * time hit the same cache; the hints are recorded for
   * diagnostic purposes and otherwise ignored.  Falls through to
   * `load` for the actual lookup.
   */
  loadWithOptions(modelBytes, options) {
    void options; // hints applied at warmup; recorded for future
    return SessionConstructor.load(modelBytes);
  },
};

/** The impls shape wit-js-bindgen expects for the WIT interface. */
export const hostOnnxRuntimeImpls = {
  Session: SessionConstructor,
};
