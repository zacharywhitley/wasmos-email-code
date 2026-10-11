// Adopt-mode pipeline for opencv-wasm.
//
// Fetches the raw runtime-guest + the composed opencv.runtime.wasm,
// registers wasi providers via @tegmentum/wasmos-browser's driver,
// and exposes typed wrappers for the ops defined in wit/world.wit.
//
// The frame builders here write the canonical-ABI wire format
// directly, using Writer/Reader + writeByteList/readByteList from
// codec.js. That bypasses the ComponentValue ADT (`{tag, val}`
// objects) for our hot data — `list<u8>` for image pixels/PNG
// bytes/decode input. A single 1024×1024 RGBA call moves 4M bytes
// with one Uint8Array allocation per direction instead of 4M
// intermediate JS objects. The small non-byte args (u32, f32, enum)
// still go through the codec's Writer, just without the ADT layer.

// Router registration goes through `driver.registerRouter(...)` — the
// per-boot registry introduced in wit-js-bindgen a1e63f3. The old
// module-level `registerRouter` still exists for back-compat but writes
// to a DIFFERENT map from the one the driver's dispatch reads, tripping
// "no ProviderRouter registered for providerHandle=N" on the first
// WASI import. Reach for `driver.registerRouter` — never the module
// export.
import * as wasmosBrowser from '@tegmentum/wasmos-browser';
import { WasmosBrowserInvoker } from '@tegmentum/cognition';

// Cognition's `./codec.js` already covers the ADT / TAG_* / decodeValue
// surface. The Writer / Reader / writeByteList / readByteList fast-
// path helpers live in a sibling extension file (opencv-codec-ext.js)
// so cognition's shared codec.js stays untouched. Wire format matches.
import {
  decodeValue,
  TAG_ENUM, TAG_F32, TAG_RECORD, TAG_RESULT,
  TAG_STRING, TAG_U32, TAG_VARIANT,
} from './codec.js';
import {
  Writer, Reader,
  writeByteList, readByteList,
} from './opencv-codec-ext.js';
// wasi-routers namespaced to opencv-* — cognition may add other
// adopt-mode workloads with their own provider tables. Sibling
// namespacing keeps them from colliding.
import { getWasiProviderSpecs, ensureOpencvPolyfill } from './opencv-wasi-routers.js';

// Both artifacts are published under web/public/runtime/ by
// scripts/copy-runtime-assets.sh — Vite serves /runtime/* verbatim.
const RUNTIME_GUEST_URL = '/runtime/wasmcm_runtime_guest.wasm';
// See speech.js — the `.adopt.wasm → .runtime.wasm` rename (7f7cbe20)
// swept URLs but not the compose-script outputs, so on-disk is
// still `opencv.adopt.wasm`.
const OPENCV_URL        = '/runtime/opencv.adopt.wasm';

// Opencv imports 17 wasi:*@0.2.6 interfaces. Rather than list every
// (iface, funcCount, router) tuple here, `registerAllWasiProviders`
// in wasi-routers.js owns the table (funcCount + order come from
// `wasm-tools component wit build/opencv.component.wasm`) and
// returns the imports array in the shape
// `driver.instantiateWithImports` wants.

// Fully-qualified export names — the runtime-guest routes exports by
// their world-qualified WIT name (`{pkg:iface@ver}#func`).
const EXPORT_DECODE       = 'local:opencv/ops@0.1.0#decode';
const EXPORT_ENCODE_PNG   = 'local:opencv/ops@0.1.0#encode-png';
const EXPORT_RESIZE       = 'local:opencv/ops@0.1.0#resize';
const EXPORT_TO_GRAYSCALE = 'local:opencv/ops@0.1.0#to-grayscale';
const EXPORT_CANNY        = 'local:opencv/ops@0.1.0#canny';

const PIXEL_FORMATS = ['gray8', 'rgb8', 'rgba8'];

// ── Session lifecycle ─────────────────────────────────────────────

let sessionPromise = null;

async function fetchBytes(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`fetch ${url}: ${r.status} ${r.statusText}`);
  return new Uint8Array(await r.arrayBuffer());
}

/**
 * Boot the runtime-guest, parse opencv.runtime.wasm, register the wasi
 * providers, and instantiate. Memoized — the second caller awaits
 * the same instance.
 */
export function opencvSession() {
  if (!sessionPromise) sessionPromise = createSession().catch((e) => {
    sessionPromise = null; // let callers retry after a boot failure
    throw e;
  });
  return sessionPromise;
}

// Module-scoped invoker — takes over the boot ceremony
// (bootRuntimeGuest → parseComponent → registerHostProvider +
// registerRouter → instantiateWithImports).  opencv's WASI provider
// table lives in `opencv-wasi-routers.js`; `getWasiProviderSpecs()`
// hands it to the invoker in the `{interfaceName, numFuncs,
// makeRouter}` shape `buildImportRouters` consumes.
//
// bootOptions is `{ jspi: true }` — a hard requirement for opencv,
// not the default `'auto'`.  See the block comment on the retired
// `createSession` for why.
const _invoker = new WasmosBrowserInvoker({
  wasmosBrowser,
  runtimeGuestUrl: RUNTIME_GUEST_URL,
  buildImportRouters: () => getWasiProviderSpecs(),
  encodeArgs: (frame) => frame,
  decodeResult: (frame) => frame,
  bootOptions: { jspi: true },
});

async function createSession() {
  // Materialize the wasi-plugins polyfill before the invoker's
  // synchronous `buildImportRouters` callback fires — the env
  // router in getWasiProviderSpecs reads from the polyfill's
  // pre-built impls.
  await ensureOpencvPolyfill();
  const componentBytes = await fetchBytes(OPENCV_URL);
  const boot = await _invoker.warmup(componentBytes);
  return {
    driver: boot.driver,
    instanceHandle: boot.instanceHandle,
    composedBytes: componentBytes,
  };
}

// ── Frame primitives ──────────────────────────────────────────────

const ENC = new TextEncoder();

/** Reserve the 8-byte frame header (`u32 total_bytes | u32 count`). */
function preamble(w, valueCount) {
  w.u32(0);              // total_bytes — filled in by seal()
  w.u32(valueCount);
}

/** Patch the total_bytes header and hand back the finished frame. */
function seal(w) {
  const out = w.finish();
  new DataView(out.buffer, out.byteOffset, out.byteLength).setUint32(0, out.length, true);
  return out;
}

function writeEnum(w, caseName, cases) {
  const idx = cases.indexOf(caseName);
  if (idx < 0) throw new Error(`enum: unknown case '${caseName}'`);
  w.u32(TAG_ENUM);
  w.u32(idx);
  w.bytes(ENC.encode(caseName));
}

/**
 * Write an `image` record: `{ width: u32, height: u32,
 * format: pixel-format, pixels: list<u8> }`.
 * Pixel-list emission goes through the byte-list fast path.
 */
function writeImageRecord(w, img) {
  w.u32(TAG_RECORD);
  w.u32(4);
  w.bytes(ENC.encode('width'));  w.u32(TAG_U32); w.u32(img.width);
  w.bytes(ENC.encode('height')); w.u32(TAG_U32); w.u32(img.height);
  w.bytes(ENC.encode('format')); writeEnum(w, img.format, PIXEL_FORMATS);
  w.bytes(ENC.encode('pixels')); writeByteList(w, img.pixels);
}

/**
 * Write an `encoded-image` record: `{ format: pixel-format,
 * bytes: list<u8> }`. Field order matters — it must match the
 * declaration in `wit/world.wit` (format first, then bytes).
 * decode takes this instead of two top-level params so the
 * bytes ride through the wall-11 sidecar path.
 */
function writeEncodedImageRecord(w, bytes, format) {
  w.u32(TAG_RECORD);
  w.u32(2);
  w.bytes(ENC.encode('format')); writeEnum(w, format, PIXEL_FORMATS);
  w.bytes(ENC.encode('bytes'));  writeByteList(w, bytes);
}

// ── Result-frame readers ──────────────────────────────────────────

/** Every op returns exactly one `result<T, error>` value. */
function readResultFrame(frameBytes, readOkPayload) {
  const src = frameBytes instanceof Uint8Array
    ? frameBytes
    : new Uint8Array(frameBytes ?? 0);
  const r = new Reader(src);
  r.u32();                     // total_bytes
  const count = r.u32();
  if (count !== 1) throw new Error(`expected 1 value in frame, got ${count}`);

  const tag = r.u32();
  if (tag !== TAG_RESULT) throw new Error(`expected result, got tag ${tag}`);
  const isOk = r.u8() !== 0;
  const has = r.u8();
  if (has === 0) throw new Error('result had no payload');
  if (!isOk) throwOpencvError(readErrorVariant(r));
  return readOkPayload(r);
}

/**
 * Read the `error` variant. Every case in our WIT carries a single
 * `string` payload, so we can decode without going through the
 * generic ADT path.
 */
function readErrorVariant(r) {
  const t = r.u32();
  if (t !== TAG_VARIANT) throw new Error(`expected variant in error, got ${t}`);
  const caseIndex = r.u32();
  const caseName = r.string();
  const has = r.u8();
  let message = '';
  if (has !== 0) {
    const st = r.u32();
    if (st !== TAG_STRING) throw new Error(`error payload not string (got ${st})`);
    message = r.string();
  }
  return { case: caseName, caseIndex, message };
}

function throwOpencvError({ case: name, message }) {
  const err = new Error(`opencv ${name}: ${message}`);
  err.kind = name;
  err.message_text = message;
  throw err;
}

/**
 * Read an `image` record starting at the reader's current position.
 * Iterates by wire-order field name so we stay forward-compatible if
 * a future WIT revision reorders or adds fields — unknown fields fall
 * through to `decodeValue` (the generic ADT reader) to advance the
 * cursor without our knowing the shape.
 */
function readImageRecord(r) {
  const t = r.u32();
  if (t !== TAG_RECORD) throw new Error(`expected record, got tag ${t}`);
  const n = r.u32();
  let width = 0, height = 0, format = 'gray8';
  let pixels = new Uint8Array(0);
  for (let i = 0; i < n; i++) {
    const name = r.string();
    switch (name) {
      case 'width': {
        const t2 = r.u32();
        if (t2 !== TAG_U32) throw new Error('width: expected u32');
        width = r.u32();
        break;
      }
      case 'height': {
        const t2 = r.u32();
        if (t2 !== TAG_U32) throw new Error('height: expected u32');
        height = r.u32();
        break;
      }
      case 'format': {
        const t2 = r.u32();
        if (t2 !== TAG_ENUM) throw new Error('format: expected enum');
        r.u32();                 // caseIndex — we prefer the name
        format = r.string();
        break;
      }
      case 'pixels':
        pixels = readByteList(r);
        break;
      default:
        decodeValue(r);          // forward-compat: skip unknown fields
    }
  }
  return { width, height, format, pixels };
}

// ── Invoke helper ─────────────────────────────────────────────────

async function invoke(exportName, argFrame, readOk) {
  const { driver, instanceHandle } = await opencvSession();
  const raw = driver.callExport(instanceHandle, exportName, argFrame);
  const bytes = raw instanceof Promise ? await raw : raw;
  return readResultFrame(bytes, readOk);
}

// ── Public ops ────────────────────────────────────────────────────

export async function decode(bytes, format) {
  // decode takes a single `encoded-image` record — see
  // writeEncodedImageRecord + the record's docstring in wit/world.wit
  // for why the two args ride together.
  const w = new Writer(); preamble(w, 1);
  writeEncodedImageRecord(w, bytes, format);
  return invoke(EXPORT_DECODE, seal(w), readImageRecord);
}

export async function encodePng(image) {
  const w = new Writer(); preamble(w, 1);
  writeImageRecord(w, image);
  return invoke(EXPORT_ENCODE_PNG, seal(w), readByteList);
}

export async function resize(image, width, height) {
  const w = new Writer(); preamble(w, 3);
  writeImageRecord(w, image);
  w.u32(TAG_U32); w.u32(width);
  w.u32(TAG_U32); w.u32(height);
  return invoke(EXPORT_RESIZE, seal(w), readImageRecord);
}

export async function toGrayscale(image) {
  const w = new Writer(); preamble(w, 1);
  writeImageRecord(w, image);
  return invoke(EXPORT_TO_GRAYSCALE, seal(w), readImageRecord);
}

export async function canny(image, low, high) {
  const w = new Writer(); preamble(w, 3);
  writeImageRecord(w, image);
  w.u32(TAG_F32); w.f32(low);
  w.u32(TAG_F32); w.f32(high);
  return invoke(EXPORT_CANNY, seal(w), readImageRecord);
}

// ── Boot diagnostic (used by the panel's "Boot check" button) ────

export async function bootDiagnostic() {
  const stages = [];
  try {
    await ensureOpencvPolyfill();
    stages.push({ name: 'wasi-plugins polyfill materialized', ok: true });
    const bytes = await fetchBytes(OPENCV_URL);
    stages.push({ name: 'fetch opencv.runtime.wasm', ok: true, detail: `${bytes.length} bytes` });

    // Full boot through WasmosBrowserInvoker — the ceremony
    // (bootRuntimeGuest → parseComponent → registerHostProvider +
    // registerRouter × N → instantiateWithImports) happens in one
    // call.  Per-stage detail was useful when the boot ceremony was
    // inlined here; now the invoker owns it and the diagnostic
    // reports at the compressed grain the panel actually surfaces.
    const boot = await _invoker.warmup(bytes);
    stages.push({
      name: 'boot + instantiate through WasmosBrowserInvoker',
      ok: true,
      detail: `componentHandle=${boot.componentHandle} instanceHandle=${boot.instanceHandle}`,
    });

    // Enumerate the WASI provider specs so the panel can still see
    // which interfaces were registered — the invoker registered
    // them, this loop just reports names.
    for (const { interfaceName } of getWasiProviderSpecs()) {
      stages.push({
        name: `registerHostProvider ${interfaceName}`,
        ok: true,
      });
    }
    return { ok: true, stages };
  } catch (e) {
    stages.push({ name: 'error', ok: false, detail: e?.message ?? String(e) });
    return { ok: false, stages };
  }
}
