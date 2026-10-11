// wasmos:image/image@0.1.0 host provider for the wasmos-browser
// runtime-guest driver.
//
// # Migration to upstream @tegmentum/wasmos-image
//
// This file used to inline ~500 LoC of sharp-backed image logic
// (decode / resize / convert / raw-bytes / to-tensor).  All of that
// now lives in the upstream `@tegmentum/wasmos-image` package
// (wasmos/packages/wasmos-image, backed by sharp on Node, browser
// impl stubbed pending libvips.js integration).  Cognition's file
// is now a thin ABI adapter that:
//
//   1. Owns the u32 resource-handle table (imported-resource ownership
//      is cognition's concern — wasmos-image's NodeImage instances
//      get registered here).
//   2. Decodes the byte-frame arg payload per WIT slot into typed
//      calls on the upstream Impls object.
//   3. Encodes the typed return back into a byte-frame result.
//
// The ~300 LoC of sharp/pipeline glue is gone.
//
// # Function slot order (matches wit-js-bindgen implementer emission)
//
//   0: decode(bytes, format) -> result<own<image>, error>
//   1: [method]image.width() -> u32
//   2: [method]image.height() -> u32
//   3: [method]image.channels() -> u32
//   4: [method]image.layout() -> pixel-layout
//   5: [method]image.dtype() -> pixel-dtype
//   6: [method]image.resize(w, h, filter) -> result<own<image>, error>
//   7: [method]image.convert(target) -> result<own<image>, error>
//   8: [method]image.raw-bytes() -> result<list<u8>, error>
//   9: [method]image.to-tensor(spec) -> result<tensor-payload, error>
//  10: [resource-drop]image
//
// # Slot ordering nuance
//
// cargo-component's LTO strips unused imports at compose time, so
// the actual slot count in a composed .wasm reflects only what the
// Rust code CALLS. For `wasi-nn-image-classify-smoke` (commit
// 52901c6), lib.rs uses only `wimg::decode()` and `image.to_tensor()`,
// so the composed artifact carries just:
//
//   0: [method]image.to-tensor
//   1: decode
//   2: [resource-drop]image
//
// Callers with different import subsets should pass a `names: [...]`
// override at makeRouter time.  WASMOS_IMAGE_NAMES_FULL_V1 documents
// the declared WIT order for completeness; WASMOS_IMAGE_NAMES_CLASSIFY
// is what the wasi-nn-image-classify smoke actually uses.

import { encodeFrame, decodeFrame, val } from './codec.js';

export const WASMOS_IMAGE_NAMES_FULL_V1 = [
  'decode',
  '[method]image.width',
  '[method]image.height',
  '[method]image.channels',
  '[method]image.layout',
  '[method]image.dtype',
  '[method]image.resize',
  '[method]image.convert',
  '[method]image.raw-bytes',
  '[method]image.to-tensor',
  '[resource-drop]image',
];

export const WASMOS_IMAGE_NAMES_CLASSIFY = [
  '[method]image.to-tensor',
  'decode',
  '[resource-drop]image',
];

export const WASMOS_IMAGE_NAMES_V1 = WASMOS_IMAGE_NAMES_CLASSIFY;
export const WASMOS_IMAGE_NUM_FUNCS = WASMOS_IMAGE_NAMES_V1.length;

// The upstream Impls object exposes:
//   impls['wasmos:image/image@0.1.0'].Image  — NodeImage class
//   impls['wasmos:image/image@0.1.0'].decode — async decode(bytes, format)
// NodeImage instance methods: width/height/channels/layout/dtype (sync),
// resize/convert/rawBytes/toTensor (async, return {tag:'ok'|'err', val}).
const IMAGE_IFACE = 'wasmos:image/image@0.1.0';

// Materialized lazily on first router invocation so a workload that
// never touches wasmos:image doesn't pay the sharp-load cost.
//
// Browser context: upstream `@tegmentum/wasmos-image.createImpls()`
// routes to a stub that throws for every method, so we substitute
// a focused in-cognition browser impl (`wasmos-image-browser-impl.js`)
// that implements the two slots the classify artifact actually
// calls: `decode` + `[method]image.to-tensor` + `[resource-drop]image`.
// Node context: still delegates to the upstream sharp-backed impl.
const _isBrowser = typeof window !== 'undefined'
  && typeof OffscreenCanvas !== 'undefined';

let _implsPromise = null;
function _getImageImpls(codecPromise) {
  if (!_implsPromise) {
    if (_isBrowser) {
      _implsPromise = import('./wasmos-image-browser-impl.js')
        .then((m) => m.createBrowserImpls())
        .then((impls) => impls[IMAGE_IFACE]);
    } else {
      _implsPromise = import('@tegmentum/wasmos-image')
        .then((m) => m.createImpls())
        .then((impls) => impls[IMAGE_IFACE]);
    }
  }
  return _implsPromise;
}

/**
 * Build a wasmcm-runtime router for `wasmos:image/image@0.1.0` that
 * routes each imported slot to the corresponding upstream Impls
 * method.
 *
 * @param {{ names?: readonly string[] }} [opts]
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => Promise<Uint8Array>}
 */
export function makeWasmosImageRouter(opts = {}) {
  const NAMES = opts.names ?? WASMOS_IMAGE_NAMES_V1;

  // Handle table — u32 handle → NodeImage instance.
  const handles = new Map();
  let nextHandle = 1;
  function mint(inst) {
    const h = nextHandle++;
    handles.set(h, inst);
    return h;
  }
  function resolve(h) {
    const inst = handles.get(h >>> 0);
    if (!inst) {
      throw new Error(`wasmos:image: unknown image handle ${h}`);
    }
    return inst;
  }
  function release(h) {
    handles.delete(h >>> 0);
  }

  // `process` is undefined in browsers; `typeof` guards without
  // triggering a ReferenceError.
  const trace = typeof process !== 'undefined'
    && process?.env?.WASI_FS_TRACE === '1';
  return (funcIdx, argsFrame) =>
    (async () => {
      const imageImpls = await _getImageImpls();
      const args = decodeFrame(argsFrame);
      const name = NAMES[funcIdx];
      if (trace) {
        // eslint-disable-next-line no-console
        console.error(`[wasmos-image] ${name}(${JSON.stringify(args, (k, v) => typeof v === 'bigint' ? String(v) + 'n' : v).slice(0, 200)})`);
      }

      switch (name) {
        case 'decode': {
          const bytesArr = args[0]?.val ?? new Uint8Array();
          const bytes = bytesArr instanceof Uint8Array ? bytesArr : new Uint8Array(bytesArr);
          const format = _enumCase(args[1], 'auto');
          const r = await imageImpls.decode(bytes, format);
          if (r.tag === 'err') return encodeFrame([val.err(_encodeImageError(r.val))]);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        case '[method]image.width':
          return encodeFrame([val.u32(resolve(args[0]?.val).width())]);
        case '[method]image.height':
          return encodeFrame([val.u32(resolve(args[0]?.val).height())]);
        case '[method]image.channels':
          return encodeFrame([val.u32(resolve(args[0]?.val).channels())]);
        case '[method]image.layout':
          return encodeFrame([_encodePixelLayout(resolve(args[0]?.val).layout())]);
        case '[method]image.dtype':
          return encodeFrame([_encodePixelDtype(resolve(args[0]?.val).dtype())]);

        case '[method]image.resize': {
          const inst = resolve(args[0]?.val);
          const w = args[1]?.val | 0;
          const h = args[2]?.val | 0;
          const filter = _enumCase(args[3], 'linear');
          const r = await inst.resize(w, h, filter);
          if (r.tag === 'err') return encodeFrame([val.err(_encodeImageError(r.val))]);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        case '[method]image.convert': {
          const inst = resolve(args[0]?.val);
          const target = _enumCase(args[1], 'rgb');
          const r = await inst.convert(target);
          if (r.tag === 'err') return encodeFrame([val.err(_encodeImageError(r.val))]);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        case '[method]image.raw-bytes': {
          const inst = resolve(args[0]?.val);
          const r = await inst.rawBytes();
          if (r.tag === 'err') return encodeFrame([val.err(_encodeImageError(r.val))]);
          const bytes = r.val instanceof Uint8Array ? r.val : new Uint8Array(r.val);
          return encodeFrame([val.ok(val.listU8(bytes))]);
        }

        case '[method]image.to-tensor': {
          const inst = resolve(args[0]?.val);
          const specRec = _recordToObj(args[1]?.val);
          const normRec = _recordToObj(specRec['normalization']?.val);
          // Translate the WIT record shape (kebab-case fields,
          // codec-tagged values) into the camelCase JS shape
          // NodeImage.toTensor expects.
          const spec = {
            targetLayout: _enumCase(specRec['target-layout'], 'rgb'),
            tensorLayout: _enumCase(specRec['tensor-layout'], 'nchw'),
            resize: _decodeResizeOpt(specRec['resize']),
            normalization: {
              mean: (normRec['mean']?.val || []).map((v) => Number(v.val ?? v)),
              std: (normRec['std']?.val || []).map((v) => Number(v.val ?? v)),
              applyUint8Scale: Boolean(normRec['apply-uint8-scale']?.val),
            },
            outputDtype: _enumCase(specRec['output-dtype'], 'float32'),
          };
          const r = await inst.toTensor(spec);
          if (r.tag === 'err') return encodeFrame([val.err(_encodeImageError(r.val))]);
          return encodeFrame([val.ok(_encodeTensorPayload(r.val))]);
        }

        case '[resource-drop]image': {
          release(args[0]?.val);
          return encodeFrame([]);
        }

        default:
          throw new Error(
            `wasmos:image/image@0.1.0: no function at slot ${funcIdx} ` +
            `(names table has ${NAMES.length} entries)`,
          );
      }
    })();
}

// ── Helpers ───────────────────────────────────────────────────────────

const _PIXEL_LAYOUT_TAGS = ['rgb', 'rgba', 'bgr', 'bgra', 'gray'];
const _PIXEL_DTYPE_TAGS = ['uint8', 'uint16', 'float32'];
const _IMAGE_ERROR_TAGS = [
  'decode-failed',
  'invalid-image',
  'invalid-spec',
  'unsupported',
  'backend-error',
];

// codec.js has no `val.enum` factory (it recognises `{tag:'enum'}`
// on the wire but never adds a builder helper — see codec.js:503).
// Construct the shape inline to match what `decodeValue` produces.
function _encodeEnum(tag, idx) {
  return { tag: 'enum', val: { case: tag, caseIndex: idx } };
}

function _encodePixelLayout(tag) {
  const idx = _PIXEL_LAYOUT_TAGS.indexOf(tag);
  if (idx < 0) throw new Error(`unknown pixel-layout tag: ${tag}`);
  return _encodeEnum(tag, idx);
}

function _encodePixelDtype(tag) {
  const idx = _PIXEL_DTYPE_TAGS.indexOf(tag);
  if (idx < 0) throw new Error(`unknown pixel-dtype tag: ${tag}`);
  return _encodeEnum(tag, idx);
}

/** Encode an ImageError variant returned by wasmos-image's methods. */
function _encodeImageError(err) {
  const tag = err?.tag ?? 'backend-error';
  const idx = _IMAGE_ERROR_TAGS.indexOf(tag);
  const message = String(err?.val ?? '');
  return val.variant(tag, idx < 0 ? 4 : idx, val.string(message));
}

/** Encode a `tensor-payload` record — passthrough for now, wasmos-image
 *  returns the same shape cognition's WIT expects. */
function _encodeTensorPayload(payload) {
  // The composed .wasm's outer-world wasmos:image/types.tensor-payload
  // is a VARIANT of typed data lists (no shape field wrapping):
  //   variant tensor-payload {
  //     float32(list<f32>), float16(list<u16>), int32(list<s32>),
  //     int64(list<s64>), uint8(list<u8>), int8(list<s8>),
  //   }
  // wasmos-image's convertDtype returns the payload ALREADY in
  // variant-shape: `{ tag: 'float32', val: [...] }` (no
  // record{shape,data} wrapper). Pass through to
  // `_encodeTensorData` which converts { tag, val } → val.variant().
  return _encodeTensorData(payload);
}

const _TENSOR_DATA_TAGS = ['float32', 'float16', 'int32', 'int64', 'uint8', 'int8'];

function _encodeTensorData(data) {
  const tag = data?.tag ?? 'float32';
  const idx = _TENSOR_DATA_TAGS.indexOf(tag);
  const arr = data?.val ?? [];
  let inner;
  switch (tag) {
    case 'float32': inner = val.list(Array.from(arr, (v) => val.f32(Number(v)))); break;
    case 'uint8':   inner = val.listU8(arr instanceof Uint8Array ? arr : new Uint8Array(arr)); break;
    case 'int32':   inner = val.list(Array.from(arr, (v) => val.s32(v | 0))); break;
    case 'int64':   inner = val.list(Array.from(arr, (v) => val.s64(typeof v === 'bigint' ? v : BigInt(v)))); break;
    default:        inner = val.list(Array.from(arr, (v) => val.u16(v & 0xffff)));
  }
  return val.variant(tag, idx < 0 ? 0 : idx, inner);
}

function _decodeResizeOpt(opt) {
  if (!opt || opt.tag !== 'option' || opt.val === null) return undefined;
  const tup = opt.val.val ?? opt.val;
  const w = Number(tup[0]?.val ?? tup[0]) | 0;
  const h = Number(tup[1]?.val ?? tup[1]) | 0;
  const filter = _enumCase(tup[2], 'linear');
  return [w, h, filter];
}

function _enumCase(enumVal, fallback) {
  const v = enumVal?.val;
  if (v && typeof v.case === 'string') return v.case;
  if (typeof v === 'string') return v;
  return fallback;
}

function _recordToObj(recordVal) {
  if (!recordVal) return {};
  const pairs = recordVal.val ?? recordVal;
  if (!Array.isArray(pairs)) return {};
  const out = {};
  for (const [name, v] of pairs) {
    out[name] = v;
  }
  return out;
}
