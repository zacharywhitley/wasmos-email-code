// Adopt-mode speech service — the runtime-guest-mediated equivalent of
// web/src/speech.js.
//
// # Pipeline shape
//
//   1. `bootRuntimeGuestFromUrl` from `@tegmentum/wasmos-browser` fetches
//      the raw `wasmcm_runtime_guest.wasm` core module and wires the
//      `wasmos:host/transport@0.1.0` + `wasmos:host/embedder-callbacks@0.1.0`
//      imports for us.
//   2. `fetch()` the composed `inflect.runtime.wasm` component bytes
//      (produced by `scripts/compose-runtime.sh`).
//   3. `driver.parseComponent()` — hand them to the runtime-guest.
//   4. Register a host provider for each imported WIT interface with the
//      correct function count (see the router builders below) and bind a
//      router closure via `boot.driver.registerRouter`.
//   5. `driver.instantiateWithImports(...)` — resolve all imports.
//   6. `driver.callExport("tegmentum:ai/speech#synthesize", argFrame)`
//      and decode the result frame back to `{ sampleRate, channels,
//      samples }`.
//
// The composed `inflect.runtime.wasm` artifact this fetches is the M7
// composed Inflect wasm with the wasi-rs shim stack plugged in (see
// `scripts/compose-runtime.sh`). Its remaining external imports:
//
//   - `wasip2:host/primitives@0.1.0`     (19 funcs)
//   - `wasi:cli/terminal-input@0.2.3`    (0 funcs — resource-only marker)
//   - `wasi:cli/terminal-output@0.2.3`   (0 funcs — resource-only marker)
//   - `wasi:cli/terminal-stdin@0.2.3`    (1 func)
//   - `wasi:cli/terminal-stdout@0.2.3`   (1 func)
//   - `wasi:cli/terminal-stderr@0.2.3`   (1 func)
//   - `host:onnx-runtime/runtime@0.1.0`  (3 funcs)
//
// # `registerRouter` — always through `boot.driver`, never the module export
//
// wit-js-bindgen commit a1e63f3 (per-boot router registry) moved each
// `bootRuntimeGuest` to its own `createRouterRegistry()` map. The
// module-level `registerRouter` re-export still exists for back-compat
// but writes to `_defaultRegistry` — a DIFFERENT map from the one the
// driver's `hostCall` reads. Using it now trips
// "no ProviderRouter registered for providerHandle=N" on the first
// host-call. Reach for `boot.driver.registerRouter(handle, router)`
// so the closure lands in the per-boot registry the dispatch actually
// consults. (Vite's dual-instance footgun is now moot in both
// directions; the fix is per-boot, not per-import-path.)

import * as wasmosBrowser from '@tegmentum/wasmos-browser';
import { WasmosBrowserInvoker } from '@tegmentum/cognition';
import { decodeFrame, encodeFrame, val } from './codec.js';
import { warmupSession, hostOnnxRuntimeImpls } from './onnx-runtime-impl.js';
import { createNullFsProvider } from './wasi-fs-impl.js';
import {
  makeWasiFilesystemPreopensRouter,
  makeWasiFilesystemTypesRouter,
} from './wasi-fs-impl-p23.js';
import {
  ARTIFACT_SERVICE_NUM_FUNCS,
  createArtifactServiceImpl,
  makeArtifactServiceRouter,
} from './artifact-service-impl.js';
import {
  WASMOS_IMAGE_NUM_FUNCS,
  makeWasmosImageRouter,
} from './wasmos-image-impl.js';
import {
  HTTP_TYPES_NUM_FUNCS as WASI_HTTP_TYPES_NUM_FUNCS,
  HTTP_OUTGOING_HANDLER_NUM_FUNCS as WASI_HTTP_OUTGOING_HANDLER_NUM_FUNCS,
  HTTP_TYPES_INTERFACE as WASI_HTTP_TYPES_INTERFACE,
  HTTP_OUTGOING_HANDLER_INTERFACE as WASI_HTTP_OUTGOING_HANDLER_INTERFACE,
  makeHttpTypesRouter,
  makeHttpOutgoingHandlerRouter,
} from './wasi-http-impl.js';
import {
  WASI_IO_POLL_INTERFACE,
  WASI_IO_POLL_NUM_FUNCS,
  WASI_IO_ERROR_INTERFACE,
  WASI_IO_ERROR_NUM_FUNCS,
  WASI_IO_STREAMS_INTERFACE,
  WASI_IO_STREAMS_NUM_FUNCS,
  makeWasiIoPollRouter,
  makeWasiIoErrorRouter,
  makeWasiIoStreamsRouter,
  STREAMS_NAMES_OUTPUT_FIRST,
} from './wasi-io-impl.js';
import {
  createWebGpuHostImpl,
  hostWebGpuImplsFrom,
  WIT_LIMITS_FIELDS,
} from './webgpu-host-impl.js';

const RUNTIME_GUEST_URL = '/runtime/wasmcm_runtime_guest.wasm';
const COMPOSED_URL = '/runtime/inflect.runtime.wasm';

// ── wasip2:host/primitives@0.1.0 router ─────────────────────────────
//
// Two live wire orderings today (depends on which wasi-rs shim stack
// the composed component was linked against):
//
//   * v1 (19 slots) — wasi-rs pre-fs-pread. Every adopt-mode artefact
//     composed BEFORE wasi-rs `0b84d72` (`feat/fs-pread-positional-read`)
//     imports 19 primitives in the WIT declaration order at the time.
//     Every `inflect.runtime.*.wasm` and `wasi-nn-*.runtime.wasm` currently
//     on disk under `web/public/runtime/` was composed against v1.
//
//   * v2 (21 slots) — wasi-rs `0b84d72` and later. Adds `fs-pread` +
//     `fs-pwrite` at slots 5-6 (per the WIT declaration order picked
//     up by `wac plug`), shifting `args-count` from slot 5 → 7 and
//     every subsequent slot by +2. Used by
//     `web/public/runtime/smoke-executorch.runtime.wasm` (Item 2 landing);
//     other adopt artefacts will move to v2 as they are recomposed.
//
// The wire ordering is DETERMINED BY the composed artefact's outer
// `wasip2:host/primitives@0.1.0` instance-type declaration — inspect
// via `wasm-tools print <composed.wasm>` and read the
// `(export (;N;) "<name>" (func ...))` order. NEVER guess.
//
// The dispatch below routes on the NAMES-table slot so a single
// switch-body covers both orderings; the caller picks the wire NAMES
// table for the composed artefact under test via the
// `primitivesVariant` config option in `configureRuntimePipeline`.
export const PRIMITIVES_NAMES_V1 = [
  'stream-stdin-read', 'stream-stdout-write', 'stream-stderr-write',
  'fs-read', 'fs-write',
  'args-count', 'args-get', 'env-count', 'env-get-at', 'proc-exit',
  'clock-monotonic-now-ns', 'clock-wall-now-ns', 'clock-monotonic-resolution-ns',
  'random-get-bytes',
  'fs-open', 'fs-close', 'fs-stat', 'fs-preopen-count', 'fs-preopen-name',
];
export const PRIMITIVES_NAMES_V2 = [
  'stream-stdin-read', 'stream-stdout-write', 'stream-stderr-write',
  'fs-read', 'fs-write',
  'fs-pread', 'fs-pwrite',
  'args-count', 'args-get', 'env-count', 'env-get-at', 'proc-exit',
  'clock-monotonic-now-ns', 'clock-wall-now-ns', 'clock-monotonic-resolution-ns',
  'random-get-bytes',
  'fs-open', 'fs-close', 'fs-stat', 'fs-preopen-count', 'fs-preopen-name',
  // Slot 21 appended when wasi-rs step-3 primitives landed
  // (`fs-stat-at`) and cognition's wasi-p2-filesystem-cm dist rebuild
  // wired stat_at → host::fs_stat_at. Composed adopt.wasms built
  // against that dist declare wasip2:host/primitives with 22 funcs;
  // the 22nd (index 21) is fs-stat-at. Older composed artifacts
  // that don't call stat_at simply never dispatch to slot 21, so
  // appending here is backwards-compat.
  'fs-stat-at',
];
export const PRIMITIVES_NUM_FUNCS_V1 = PRIMITIVES_NAMES_V1.length; // 19
export const PRIMITIVES_NUM_FUNCS_V2 = PRIMITIVES_NAMES_V2.length; // 22
// Back-compat alias — historical name preserved for any importers.
const PRIMITIVES_NUM_FUNCS = PRIMITIVES_NUM_FUNCS_V1;
const TERMINAL_NULL_NUM_FUNCS = 0;
const TERMINAL_STDIO_NUM_FUNCS = 1;
// host:onnx-runtime/runtime@0.1.0 wire order — 6 funcs.  See
// `ORT_ROUTER_NAMES` below the router definition for the
// declaration-order table.  Resource-drop is a wasmcm-runtime
// synthesized trampoline and takes no slot here.
const ORT_NUM_FUNCS = 6;
// M15.7c — WIT-declared wire order for browser:webgpu/gpu@0.9.0.
// wasmcm-runtime's `extract_iface_func_names` enumerates
// `ComponentTypeExtern::Func` exports of the imported instance type in
// wire order; `[resource-drop]X` trampolines are synthesized entirely
// inside `synthesize_resource_drop_trampoline` (never routed through
// `hostCall`). Order + count read directly from the composed artifact
// type via `wasm-tools print <artifact>`. See the ordering table above
// `makeWebGpuRuntimeRouter` below.
//
// The `browser:webgpu/gpu@0.9.0` surface adds device.submit,
// device.queue-write-buffer, device.create-pipeline-layout, and
// mapped-range.read while collapsing the queue resource onto device.
// Compared to the retired 22-slot M14.9 router this drops
// [method]device.queue and inserts the three device.* funcs +
// mapped-range.read.
//
// ── Two live variants (both use browser:webgpu/gpu@0.9.0) ────────────
//
// The composed guest's live wire ordering depends on which methods
// wit-bindgen slotted in the imported instance — LTO strips unused
// method imports, so a guest that never calls the single-item
// `create-compute-pipeline` (having moved to the batched
// `create-compute-pipelines-async`) drops one slot and shifts the
// remaining wire order. Similarly, a guest that never awaits
// `on-submitted-work-done` drops that slot.
//
// The two live orderings today:
//
//   * TVM-batched (23 slots): the tvm-rt-wasm C runtime moved
//     TVM_RT_WASM_WebGPUModuleCreate onto WGPU_FunctionCreateBatch;
//     LTO stripped the single-item WIT import and the batched slot
//     replaces it at index 9. `on-submitted-work-done` is unused →
//     stripped. See docs/guest-wasm-bottleneck-investigation.md
//     § GUEST-VMCREATE-DECODER-PIPELINE-BATCH. Used by the
//     `inflect.runtime.tvm-webgpu*` composed variants.
//   * ORT (24 slots): the upstream ORT-wasm producer uses the
//     single-item `create-compute-pipeline` AND
//     `on-submitted-work-done`. Both imports are live; wire order
//     matches the WIT declaration order. Used by the
//     `wasi-nn-ort-smoke.runtime.wasm` composed variant.
//
// The dispatch below routes on the interface method NAME so a single
// switch-body covers both orderings; the caller picks the wire NAMES
// table for the composed artefact under test.
// Post-browser:webgpu@0.9 migration (2026-09-10): the peer
// tvm-rt-wasm bridge (~/git/tegmentum/tvm-rt-wasm/src/accelerators/
// webgpu/c_api/webgpu_js_impl.c) rewrote WGPU_FunctionCreateBatch as
// N synchronous `create-compute-pipeline` calls in a loop (the 0.9
// WIT dropped `create-compute-pipelines-async`). Slot 9 therefore
// dispatches the SINGLE-item variant now — same as WEBGPU_NAMES_ORT
// / WEBGPU_NAMES_EXECUTORCH.
const WEBGPU_NAMES_TVM_BATCHED = [
  '[method]adapter.request-device',                    // 0
  '[method]device.create-shader-module',               // 1
  '[method]device.create-command-encoder',             // 2
  '[method]device.submit',                             // 3
  '[method]device.dispatch-compute-one',               // 4  v0.9 fused-crossing shortcut
  '[method]device.create-buffer',                      // 5
  '[method]device.queue-write-buffer',                 // 6
  '[method]device.create-bind-group-layout',           // 7
  '[method]device.create-bind-group',                  // 8
  '[method]device.create-pipeline-layout',             // 9
  '[method]device.create-compute-pipeline',            // 10 (single-item post 0.9 bump)
  '[method]command-encoder.finish',                    // 11
  '[method]command-encoder.copy-buffer-to-buffer',     // 12
  '[method]command-encoder.begin-compute-pass',        // 13
  '[method]buffer.map-async',                          // 14
  '[method]buffer.get-mapped-range',                   // 15
  '[method]buffer.unmap',                              // 16
  '[method]buffer.destroy',                            // 17
  '[method]mapped-range.read',                         // 18
  '[method]compute-pass-encoder.set-pipeline',         // 19
  '[method]compute-pass-encoder.set-bind-group',       // 20
  '[method]compute-pass-encoder.dispatch-workgroups',  // 21
  '[method]compute-pass-encoder.end',                  // 22
  'request-adapter',                                   // 23
];

// Wire order read from
//   wasm-tools print web/public/runtime/smoke-executorch.runtime.wasm
// on the `type $ty-browser:webgpu/gpu@0.9.0` block (2026-08-16).
// The peer's executorch-wasm Lane-C smoke (~/git/executorch-wasm/
// examples/smoke-wasi-sdk-webgpu/) drives the WebGPU delegate through
// wasi-dawn-shim's hand-authored canonical-ABI externs. This yields a
// THIRD live wire ordering — 26 slots including the v0.8 additive
// introspection surface (adapter.get-limits, adapter.has-feature,
// device.get-limits — consumed by WebGPUUtils::clamp_workgroup_size)
// AND `mapped-range.write` (used to seed input tensors into a mapped
// GPU buffer). LTO retains `create-compute-pipeline` (single-item —
// TVM's batched variant is not linked in) but drops
// `on-submitted-work-done` and the query-set resource (bench mode).
export const WEBGPU_NAMES_EXECUTORCH = [
  '[method]adapter.request-device',                    // 0
  '[method]adapter.get-limits',                        // 1  (v0.8)
  '[method]adapter.has-feature',                       // 2  (v0.8)
  '[method]device.create-shader-module',               // 3
  '[method]device.create-command-encoder',             // 4
  '[method]device.submit',                             // 5
  '[method]device.get-limits',                         // 6  (v0.8)
  '[method]device.create-buffer',                      // 7
  '[method]device.queue-write-buffer',                 // 8
  '[method]device.create-bind-group-layout',           // 9
  '[method]device.create-bind-group',                  // 10
  '[method]device.create-pipeline-layout',             // 11
  '[method]device.create-compute-pipeline',            // 12 (single-item)
  '[method]command-encoder.finish',                    // 13
  '[method]command-encoder.copy-buffer-to-buffer',     // 14
  '[method]command-encoder.begin-compute-pass',        // 15
  '[method]buffer.map-async',                          // 16
  '[method]buffer.get-mapped-range',                   // 17
  '[method]buffer.unmap',                              // 18
  '[method]mapped-range.read',                         // 19
  '[method]mapped-range.write',                        // 20 (ExecuTorch)
  '[method]compute-pass-encoder.set-pipeline',         // 21
  '[method]compute-pass-encoder.set-bind-group',       // 22
  '[method]compute-pass-encoder.dispatch-workgroups',  // 23
  '[method]compute-pass-encoder.end',                  // 24
  'request-adapter',                                   // 25
];

const WEBGPU_NAMES_ORT = [
  '[method]adapter.request-device',                    // 0
  '[method]device.create-shader-module',               // 1
  '[method]device.create-command-encoder',             // 2
  '[method]device.submit',                             // 3
  '[method]device.on-submitted-work-done',             // 4  (ORT-only)
  '[method]device.create-buffer',                      // 5
  '[method]device.queue-write-buffer',                 // 6
  '[method]device.create-bind-group-layout',           // 7
  '[method]device.create-bind-group',                  // 8
  '[method]device.create-pipeline-layout',             // 9
  '[method]device.create-compute-pipeline',            // 10 (single-item, ORT)
  '[method]command-encoder.finish',                    // 11
  '[method]command-encoder.copy-buffer-to-buffer',     // 12
  '[method]command-encoder.begin-compute-pass',        // 13
  '[method]buffer.map-async',                          // 14
  '[method]buffer.get-mapped-range',                   // 15
  '[method]buffer.unmap',                              // 16
  '[method]buffer.destroy',                            // 17
  '[method]mapped-range.read',                         // 18
  '[method]compute-pass-encoder.set-pipeline',         // 19
  '[method]compute-pass-encoder.set-bind-group',       // 20
  '[method]compute-pass-encoder.dispatch-workgroups',  // 21
  '[method]compute-pass-encoder.end',                  // 22
  'request-adapter',                                   // 23
];

// Canonical index per method NAME — invariant across variants. The
// router's inner switch uses this so the case-body layout doesn't
// depend on wire ordering. Cases 23/24 are ORT-only additions;
// cases 25-33 are v0.8 additive follow-ups (browser-wit `589b777` +
// `3d05984`) — adapter/device introspection + query-set resource.
// None of today's cognition consumers (TVM-batched, ORT) import the
// v0.8 additive methods, so their NAMES tables stay 23 / 24. The
// entries below let a future guest (e.g. ExecuTorch's
// wasi-dawn-shim in adopt-mode) route without a router rewrite.
const WEBGPU_CANONICAL_INDEX = {
  '[method]adapter.request-device': 0,
  '[method]device.create-shader-module': 1,
  '[method]device.create-command-encoder': 2,
  '[method]device.submit': 3,
  '[method]device.create-buffer': 4,
  '[method]device.queue-write-buffer': 5,
  '[method]device.create-bind-group-layout': 6,
  '[method]device.create-bind-group': 7,
  '[method]device.create-pipeline-layout': 8,
  '[method]device.create-compute-pipelines-async': 9,
  '[method]command-encoder.finish': 10,
  '[method]command-encoder.copy-buffer-to-buffer': 11,
  '[method]command-encoder.begin-compute-pass': 12,
  '[method]buffer.map-async': 13,
  '[method]buffer.get-mapped-range': 14,
  '[method]buffer.unmap': 15,
  '[method]buffer.destroy': 16,
  '[method]mapped-range.read': 17,
  '[method]compute-pass-encoder.set-pipeline': 18,
  '[method]compute-pass-encoder.set-bind-group': 19,
  '[method]compute-pass-encoder.dispatch-workgroups': 20,
  '[method]compute-pass-encoder.end': 21,
  'request-adapter': 22,
  // ORT-only additions:
  '[method]device.on-submitted-work-done': 23,
  '[method]device.create-compute-pipeline': 24,
  // v0.8 additive — adapter/device runtime introspection
  // (browser-wit `589b777`, motivated by ExecuTorch WebGPUDevice/
  // WebGPUUtils fp16 + TimestampQuery negotiation paths):
  '[method]adapter.get-limits': 25,
  '[method]adapter.get-features': 26,
  '[method]adapter.has-feature': 27,
  '[method]device.get-limits': 28,
  // v0.8 additive — query-set resource + methods (browser-wit
  // `589b777`, motivated by ExecuTorch WebGPUQueryPool bench mode
  // for per-dispatch GPU timestamps). `%type` is the WIT
  // reserved-keyword-escaped form of `type`.
  '[method]device.create-query-set': 29,
  '[method]command-encoder.resolve-query-set': 30,
  '[method]query-set.%type': 31,
  '[method]query-set.count': 32,
  '[method]query-set.destroy': 33,
  // ExecuTorch-only addition — the wasi-dawn-shim uses `mapped-range.write`
  // to seed input tensors into a mapped GPU buffer before dispatch. Not
  // referenced by TVM (which stages inputs via `queue-write-buffer`) or
  // by the current ORT-wasm producer.
  '[method]mapped-range.write': 34,
  // v0.9 additive — adapter-info via `adapter.info()` (v0.8-shape name)
  // + `adapter.get-info()` (v0.9 getter-form alias).  Both dispatch to
  // the same impl; the getter form is added for callers that prefer
  // the naming convention of the v0.9 introspection methods
  // (get-features, get-limits).
  '[method]adapter.info': 35,
  '[method]adapter.get-info': 36,
  // v0.9 additive — fused-crossing shortcut. One WIT trap fuses the
  // eight-verb record-and-submit sequence (create-encoder + begin-pass
  // + set-pipeline + set-bind-group + dispatch + end-pass + finish +
  // submit) into one host call. Adopted by the ORT-wasm fork at
  // 779a161 (5× native speedup) and TVM's tvm-rt-wasm accelerator at
  // its unbatched dispatch path. See browser-wit webgpu.wit for the
  // exact semantics.
  '[method]device.dispatch-compute-one': 37,
  // v0.9 additive — per-pass fused-crossing shortcut. One WIT trap
  // fuses the inner set-pipeline + set-bind-group(0, group, []) +
  // dispatch-workgroups triple. Targets runtimes (ExecuTorch, LiteRT)
  // that already amortize encoder+pass+submit across many dispatches
  // per warm inference, where the per-dispatch triple dominates wire
  // overhead. See browser-webgpu/webgpu.wit compute-pass-encoder.
  '[method]compute-pass-encoder.dispatch-configured': 38,
};

const HOST_ERR_CASE_NAMES = ['not-found', 'permission-denied', 'invalid-argument', 'io', 'internal'];
const HOST_ERR_CASE_HAS_PAYLOAD = [false, false, false, true, true];

function hostErrInternal(message) {
  return val.variant('internal', 4, val.string(message));
}

function hostErrFromFsError(e) {
  if (e && typeof e.hostErrorCase === 'number') {
    const idx = e.hostErrorCase >>> 0;
    const name = HOST_ERR_CASE_NAMES[idx] ?? 'internal';
    const payload = HOST_ERR_CASE_HAS_PAYLOAD[idx] ? val.string(e.hostErrorMessage ?? '') : null;
    return val.variant(name, idx, payload);
  }
  return hostErrInternal(e && e.message ? String(e.message) : String(e));
}

function nowMonotonicNs() {
  if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
    return BigInt(Math.round(performance.now() * 1_000_000));
  }
  return BigInt(Date.now()) * 1_000_000n;
}

function nowWallNs() {
  return BigInt(Date.now()) * 1_000_000n;
}

/**
 * Coerce a codec-decoded `list<u8>` payload (the `.val` of a
 * `{tag:'list', val: ...}` value) into a `Uint8Array`.
 *
 * Post-TAG_LIST_U8_VIEW, `decodeValue` always yields a `Uint8Array`
 * for `list<u8>` — both the fast-path (TAG_LIST_U8_VIEW, inline
 * bytes) and the legacy TAG_LIST + TAG_U8 slurp arm produce that
 * shape (see the two `case`s in `web/src/runtime/codec.js#decodeValue`).
 * The `items.map((v) => v.val & 0xff)` idiom this replaces silently
 * corrupted every byte to 0x00 because `Number.val` is `undefined`
 * and `undefined & 0xff === 0` — regressing every guest-side
 * `list<u8>` argument to all NULs. Kept as a shared helper so all
 * `list<u8>`-consuming handlers below funnel through the same
 * defensive coercion (still tolerates a boxed `[{tag:'u8',val:N}]`
 * shape in case a future decoder path is added).
 */
function coerceListU8(payload) {
  if (payload == null) return new Uint8Array(0);
  if (payload instanceof Uint8Array) return payload;
  if (Array.isArray(payload)) {
    const out = new Uint8Array(payload.length);
    for (let i = 0; i < payload.length; i++) {
      const item = payload[i];
      // Accept either a raw number (heterogeneous list<u8> shim) or a
      // boxed `{tag:'u8', val:N}` value from a hypothetical future
      // codec path — coerce to a byte in both cases.
      const n = typeof item === 'number' ? item : (item?.val ?? 0);
      out[i] = n & 0xff;
    }
    return out;
  }
  // Unknown shape: fall back to an empty view rather than throw — the
  // caller (stdio write, model load) has no meaningful recovery.
  return new Uint8Array(0);
}

function readRandom(len) {
  const buf = new Uint8Array(len >>> 0);
  if (buf.length > 0 && typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(buf);
  }
  return buf;
}

// Env-var passthrough helper for the wasip2:host/primitives
// `env-count` / `env-get-at` handlers. Filters `process.env` down to a
// small allowlist of bench-time levers so an accidental host env like
// PATH doesn't spill into the guest. Rebuilt each router call
// (subprocess-per-iteration bench discipline — the extra Object.keys
// scan is negligible next to a 2-second inference).
const _ENV_ALLOWLIST_PREFIXES = ['TVM_', 'BATCH_TVM', 'RUST_LOG', 'BULK_UPLOAD_', 'LITERT_', 'ORT_', 'INFLECT_'];
function _envList() {
  if (typeof process === 'undefined' || !process.env) return [];
  const out = [];
  for (const k of Object.keys(process.env)) {
    if (!_ENV_ALLOWLIST_PREFIXES.some((p) => k === p || k.startsWith(p))) continue;
    const v = process.env[k];
    if (v == null) continue;
    out.push([k, String(v)]);
  }
  return out;
}

export function makePrimitivesRouter(fsProvider = createNullFsProvider(), argsArray = null, names = PRIMITIVES_NAMES_V1) {
  const TRACE = typeof process !== 'undefined' && process.env && process.env.RUNTIME_TRACE === '1';
  const NAMES = names;
  const handlers = {
    'stream-stdin-read': () => encodeFrame([val.ok(val.list([]))]),
    'stream-stdout-write': (args) => {
      const bytes = coerceListU8(args[0]?.val);
      try {
        const s = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
        // eslint-disable-next-line no-console
        if (s.length > 0) console.log('[adopt stdout]', s);
      } catch { /* noop */ }
      return encodeFrame([val.ok(val.u32(bytes.length))]);
    },
    'stream-stderr-write': (args) => {
      const bytes = coerceListU8(args[0]?.val);
      try {
        const s = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
        // Filter libllama's per-layer graph-reserve tensor-name
        // dumps — the shim's candidate-logprob path builds a fresh
        // context per candidate, and each context init emits one
        // `llama_graph_n_input_tensors: …` line per model layer.
        // For Qwen2.5-0.5B (24 layers, 3 candidates) that's ~72
        // console.warn frames per Decision run; useless noise for
        // the panel's happy-path.  Callers that want the raw
        // stream set `window.__COGNITION_STDERR_VERBOSE = true`.
        if (s.length > 0) {
          const verbose = typeof window !== 'undefined'
            && window.__COGNITION_STDERR_VERBOSE === true;
          // Per-LINE filter — previously used /^…/m.test(s) on
          // the whole blob, which suppressed multi-line stderr
          // dumps (e.g. VLM boot errors interleaved with the
          // llama_graph_n_input_tensors: noise) entirely.  Now
          // we keep every line that isn't the specific noise
          // and log the survivors — the real error surfaces.
          const kept = verbose
            ? s
            : s.split('\n')
                .filter((line) => !line.startsWith('llama_graph_n_input_tensors:'))
                .join('\n')
                .trim();
          if (kept.length > 0) {
            // eslint-disable-next-line no-console
            console.warn('[adopt stderr]', kept);
          }
        }
      } catch { /* noop */ }
      return encodeFrame([val.ok(val.u32(bytes.length))]);
    },
    // argv passthrough. Callers set argsArray via configureRuntimePipeline
    // ({ args: [...] }) when the composed component exports
    // wasi:cli/run and the guest's main() reads argv (e.g. peer's
    // ExecuTorch smoke uses argv[1] to locate the .pte file).
    'args-count': () => encodeFrame([val.u32(argsArray ? argsArray.length : 0)]),
    'args-get': (args) => {
      const idx = Number(args[0]?.val ?? 0) >>> 0;
      if (!argsArray || idx >= argsArray.length) return encodeFrame([val.string('')]);
      return encodeFrame([val.string(String(argsArray[idx]))]);
    },
    // Forward a small allowlist of env vars from the host process into
    // the guest. Kept narrow to avoid leaking large / arbitrary env
    // strings across the wasi:cli/environment seam. Bench-time levers
    // (TVM_*, BATCH_*) and RUST_LOG for guest debug are the only
    // ones plumbed today; extend the allowlist here if a new gate
    // needs a shell-side toggle. See
    // docs/tvm-vmcreate-parse-investigation.md §GUEST-CONSTANTS-BULK-
    // UPLOAD high-load verification for the shape.
    'env-count': () => encodeFrame([val.u32(_envList().length)]),
    'env-get-at': (args) => {
      const idx = Number(args[0]?.val ?? 0) >>> 0;
      const list = _envList();
      if (idx >= list.length) {
        return encodeFrame([val.tuple([val.string(''), val.string('')])]);
      }
      const [k, v] = list[idx];
      return encodeFrame([val.tuple([val.string(k), val.string(v)])]);
    },
    'proc-exit': (args) => {
      throw new Error(`wasip2:host/primitives.proc-exit called with status ${args[0]?.val}`);
    },
    'clock-monotonic-now-ns': () => encodeFrame([val.u64(nowMonotonicNs())]),
    'clock-wall-now-ns': () => encodeFrame([val.u64(nowWallNs())]),
    'clock-monotonic-resolution-ns': () => encodeFrame([val.u64(1_000_000n)]),
    'random-get-bytes': (args) => {
      // Length may arrive as u32 (Number) or u64 (BigInt) depending
      // on the wasip2:host/primitives WIT signature the composed
      // component was built against. Coerce either to Number for
      // readRandom; asks over ~2GB aren't a realistic case here.
      const raw = args[0]?.val ?? 0;
      const len = typeof raw === 'bigint' ? Number(raw) : raw;
      const bytes = readRandom(len);
      // readRandom returns a Uint8Array; routes through TAG_LIST_U8_VIEW
      // (see codec.js `list` arm) instead of boxing each byte 5×.
      return encodeFrame([val.listU8(bytes)]);
    },
    'fs-open': (args) => {
      try {
        const dir = args[0]?.val >>> 0;
        const path = args[1]?.val ?? '';
        const flags = args[2]?.val >>> 0;
        const fd = fsProvider.fsOpen(dir, path, flags);
        return encodeFrame([val.ok(val.u32(fd))]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    'fs-read': (args) => {
      try {
        const fd = args[0]?.val >>> 0;
        const maxLen = args[1]?.val >>> 0;
        const bytes = fsProvider.fsRead(fd, maxLen);
        // Fast path: pass the Uint8Array straight through to
        // `val.listU8`, which routes through TAG_LIST_U8_VIEW so the
        // codec writes `[u32 tag][u32 len][bytes]` inline instead of
        // boxing each byte as a `{tag:'u8',val:number}` object. The
        // status-quo `Array.from(bytes, val.u8)` path dominated
        // wall-clock on the ORT model load (2112 × 40 KB frames took
        // ~38.7 s at 412 MB of wire; fast path: ~30 ms / 82 MB —
        // measured, 1290× speedup). See docs/perf-mitigation-plan.md.
        return encodeFrame([val.ok(val.listU8(bytes))]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    'fs-write': (args) => {
      // Sequential write(fd, bytes). Provider opt-in — falls back to
      // permission-denied so read-only providers (createNullFsProvider
      // and the default createNodeFsProviderFromModule mount) behave
      // as they did before the readWrite opt-in landed.
      if (typeof fsProvider.fsWrite !== 'function') {
        return encodeFrame([val.err(val.variant('permission-denied', 1, null))]);
      }
      try {
        const fd = args[0]?.val >>> 0;
        const bytes = coerceListU8(args[1]?.val);
        const written = fsProvider.fsWrite(fd, bytes);
        return encodeFrame([val.ok(val.u32(written >>> 0))]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    // wasi-rs `0b84d72` (feat/fs-pread-positional-read) added
    // `fs-pread(fd, offset, max-len)` to wasip2:host/primitives@0.1.0.
    // POSIX-pread semantics: read `max-len` bytes at ABSOLUTE `offset`
    // without advancing the fd's stream position (so a subsequent
    // sequential `fs-read` on the same fd returns the byte AFTER the
    // sequential offset it was at before this pread). ExecuTorch's
    // MmapDataLoader relies on this to load a flatbuffer .pte whose
    // tensor payloads are at offsets past the header block.
    'fs-pread': (args) => {
      try {
        const fd = args[0]?.val >>> 0;
        const rawOffset = args[1]?.val ?? 0n;
        const offset = typeof rawOffset === 'bigint' ? rawOffset : BigInt(rawOffset);
        const maxLen = args[2]?.val >>> 0;
        const bytes = fsProvider.fsPread(fd, offset, maxLen);
        return encodeFrame([val.ok(val.listU8(bytes))]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    // Companion to `fs-pread` — POSIX-pwrite. Read-only mount today,
    // so every consumer returns `permission-denied`. Kept in the
    // router so a future write-capable fs provider can wire it in
    // without another router-layout change.
    'fs-pwrite': (args) => {
      // Positional pwrite(fd, offset, bytes). Same provider opt-in as
      // fs-write — providers that don't expose fsPwrite keep the
      // legacy permission-denied behaviour.
      if (typeof fsProvider.fsPwrite !== 'function') {
        return encodeFrame([val.err(val.variant('permission-denied', 1, null))]);
      }
      try {
        const fd = args[0]?.val >>> 0;
        const rawOffset = args[1]?.val ?? 0n;
        const offset = typeof rawOffset === 'bigint' ? rawOffset : BigInt(rawOffset);
        const bytes = coerceListU8(args[2]?.val);
        const written = fsProvider.fsPwrite(fd, offset, bytes);
        return encodeFrame([val.ok(val.u32(written >>> 0))]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    'fs-close': (args) => {
      try {
        const fd = args[0]?.val >>> 0;
        fsProvider.fsClose(fd);
        return encodeFrame([val.ok(null)]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    'fs-stat': (args) => {
      try {
        const fd = args[0]?.val >>> 0;
        const stat = fsProvider.fsStat(fd);
        const kindName = ['regular-file', 'directory', 'symlink', 'other'][stat.kind & 3];
        return encodeFrame([val.ok(val.record([
          ['kind', val.variant(kindName, stat.kind & 3, null)],
          ['size-bytes', val.u64(stat.sizeBytes)],
          ['mtime-ns', val.u64(stat.mtimeNs)],
        ]))]);
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
    'fs-preopen-count': () => encodeFrame([val.u32(fsProvider.preopenCount())]),
    'fs-preopen-name': (args) => {
      const idx = args[0]?.val >>> 0;
      return encodeFrame([val.string(fsProvider.preopenName(idx))]);
    },
    // fs-stat-at (slot 21, V2 tail): open-at + stat + close, matching
    // wasi-p2-filesystem-cm's `stat_at` implementation shape at wasi-rs
    // commit c10b4ac + the stat-at wire-up. `follow-symlinks` arg is
    // accepted but not routed — fsProvider currently always follows.
    'fs-stat-at': (args) => {
      try {
        const dir = args[0]?.val >>> 0;
        const path = args[1]?.val;
        const _follow = !!args[2]?.val;
        const fd = fsProvider.fsOpen(dir, path, 0);
        try {
          const stat = fsProvider.fsStat(fd);
          const kindName = ['regular-file', 'directory', 'symlink', 'other'][stat.kind & 3];
          return encodeFrame([val.ok(val.record([
            ['kind', val.variant(kindName, stat.kind & 3, null)],
            ['size-bytes', val.u64(stat.sizeBytes)],
            ['mtime-ns', val.u64(stat.mtimeNs)],
          ]))]);
        } finally {
          try { fsProvider.fsClose(fd); } catch {}
        }
      } catch (e) {
        return encodeFrame([val.err(hostErrFromFsError(e))]);
      }
    },
  };
  return (funcIdx, argsFrame) => {
    const args = decodeFrame(argsFrame);
    const name = NAMES[funcIdx];
    if (TRACE) {
      // eslint-disable-next-line no-console
      console.error(`[primitives] ${funcIdx} ${name ?? '?'} args=${JSON.stringify(args).slice(0, 120)}`);
    }
    const fn = name != null ? handlers[name] : undefined;
    if (fn == null) {
      throw new Error(`wasip2:host/primitives@0.1.0: no function at slot ${funcIdx}`);
    }
    return fn(args);
  };
}

// ── wasi:random/random@0.2.3 router ─────────────────────────────
//
// Declared order in the composed component (wall-27c diagnostic — the
// wasi_p2_random polyfill was removed from the wac stack; wasi:random
// is now an EXTERNAL import satisfied here directly):
//
//   0  get-random-bytes(len: u64) -> list<u8>
//   1  get-random-u64() -> u64
//
// See docs/wall-27-investigation.md (2026-08-03 update) for why
// bypassing the polyfill matters — the wit-component wasi_snapshot_preview1
// adapter's `with_one_import_alloc` hook only fires when a HOST directly
// satisfies wasi:random (not when a polyfill component sits in between).
const WASI_RANDOM_NUM_FUNCS = 2;
function makeWasiRandomRouter() {
  return (funcIdx, argsFrame) => {
    const args = decodeFrame(argsFrame);
    if (funcIdx === 0) {
      const raw = args[0]?.val ?? 0;
      const len = typeof raw === 'bigint' ? Number(raw) : raw;
      const bytes = readRandom(len);
      // readRandom returns a Uint8Array; routes through TAG_LIST_U8_VIEW
      // (see codec.js `list` arm) instead of boxing each byte 5×.
      return encodeFrame([val.listU8(bytes)]);
    }
    if (funcIdx === 1) {
      const buf = new Uint8Array(8);
      if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
        crypto.getRandomValues(buf);
      }
      const dv = new DataView(buf.buffer);
      return encodeFrame([val.u64(dv.getBigUint64(0, true))]);
    }
    throw new Error(`wasi:random/random@0.2.3: no function at slot ${funcIdx}`);
  };
}

function makeTerminalNullRouter(interfaceName) {
  return (funcIdx) => {
    throw new Error(`${interfaceName}: no function at slot ${funcIdx} (marker interface)`);
  };
}

// Minimal "process has no env / no args / no cwd" router for
// wasi:cli/environment@0.2.3. Slots:
//   0 get-environment: list<tuple<string, string>>
//   1 get-arguments:   list<string>
//   2 initial-cwd:     option<string>
// Used on the plan-v1 image-classify-litert row where wasi_stack
// was skipped (task #1169 workaround); cognition-model-component
// touches get-environment during its model-load path even for
// preopen-served fixtures, so a trap-router breaks the row.
function makeWasiCliEnvironmentEmptyRouter() {
  return (funcIdx) => {
    if (funcIdx === 0) return encodeFrame([val.list([])]);
    if (funcIdx === 1) return encodeFrame([val.list([])]);
    if (funcIdx === 2) return encodeFrame([val.none()]);
    throw new Error(`wasi:cli/environment@0.2.3: no function at slot ${funcIdx}`);
  };
}

// Real wasi:clocks/monotonic-clock@0.2.3 router (slots
//   0 now, 1 resolution, 2 subscribe-instant, 3 subscribe-duration).
// LiteRT inference paths through cognition-model-component call
// `now` on model load; a trap-router breaks classify(). Only slots
// 0 and 1 are wired — subscribe-* isn't reached on the bench path.
function makeWasiMonotonicClockRouter() {
  return (funcIdx) => {
    if (funcIdx === 0) {
      const ns = BigInt(Math.round(performance.now() * 1e6));
      return encodeFrame([val.u64(ns)]);
    }
    if (funcIdx === 1) {
      return encodeFrame([val.u64(1n)]);
    }
    throw new Error(`wasi:clocks/monotonic-clock@0.2.3: no function at slot ${funcIdx} (unwired)`);
  };
}

// Real wasi:clocks/wall-clock@0.2.3 router (slots 0 now, 1 resolution).
// datetime is a record { seconds: u64, nanoseconds: u32 }.
function makeWasiWallClockRouter() {
  return (funcIdx) => {
    const nowMs = Date.now();
    const seconds = BigInt(Math.floor(nowMs / 1000));
    const nanoseconds = (nowMs % 1000) * 1e6;
    const dt = val.record([
      ['seconds', val.u64(seconds)],
      ['nanoseconds', val.u32(nanoseconds)],
    ]);
    if (funcIdx === 0) return encodeFrame([dt]);
    if (funcIdx === 1) return encodeFrame([val.record([
      ['seconds', val.u64(0n)],
      ['nanoseconds', val.u32(1)],
    ])]);
    throw new Error(`wasi:clocks/wall-clock@0.2.3: no function at slot ${funcIdx}`);
  };
}

function makeTerminalStdioRouter() {
  return () => encodeFrame([val.none()]);
}

// ── host:onnx-runtime/runtime@0.1.0 router ──────────────────────────
//
// Declared imports in `inflect.runtime.wasm`:
//   0  [static]session.load
//   1  [method]session.input-names
//   2  [method]session.run
//
// runtime-error variant order (matches wit source):
//   0 invalid-model / 1 invalid-input / 2 execution-failed
//   3 unsupported  / 4 internal-error

function runtimeErrVariant(caseName, caseIndex, message) {
  return val.variant(caseName, caseIndex, val.string(message));
}

const _sessionInstances = new Map();
let _sessionSeq = 1;

function _mintSessionHandle(instance) {
  const h = _sessionSeq++;
  _sessionInstances.set(h, instance);
  return h;
}

function _resolveSession(handle) {
  const inst = _sessionInstances.get(handle >>> 0);
  if (!inst) {
    throw new Error(`host:onnx-runtime: unknown session handle ${handle}`);
  }
  return inst;
}

// Coerce a decoded `list<T>` payload into a plain Array of scalar
// values.  Post-TAG_LIST_*_VIEW the codec returns typed arrays
// (Uint8Array, Uint32Array, Float32Array, BigInt64Array) directly;
// pre-VIEW paths returned `[{tag,val},...]` objects.  Handle both.
function unboxListVal(list) {
  if (list instanceof Uint8Array || list instanceof Uint32Array
    || list instanceof Int32Array || list instanceof Float32Array
    || list instanceof BigInt64Array || list instanceof Int8Array) {
    return list;
  }
  return list.map((it) => it.val);
}

function decodeNamedTensor(v) {
  const record = v.val;
  const name = record.find(([k]) => k === 'name')[1].val;
  const value = record.find(([k]) => k === 'value')[1].val;
  // shape: list<u32> — may arrive as a Uint32Array view (fast path
  // post-tag-28) or a boxed `[{tag:'u32',val:number},...]` (slow path).
  const rawShape = value.find(([k]) => k === 'shape')[1].val;
  const shape = rawShape instanceof Uint32Array
    ? Array.from(rawShape, (n) => n >>> 0)
    : rawShape.map((it) => it.val >>> 0);
  const dataVariant = value.find(([k]) => k === 'data')[1].val;
  const tag = dataVariant.case;
  const payload = dataVariant.payload.val;
  const raw = unboxListVal(payload);
  let data;
  switch (tag) {
    case 'float32':
      data = { tag: 'float32', val: raw instanceof Float32Array ? raw : Float32Array.from(raw) };
      break;
    case 'int64':
      data = { tag: 'int64', val: raw instanceof BigInt64Array ? raw : BigInt64Array.from(raw) };
      break;
    case 'int32':
      data = { tag: 'int32', val: raw instanceof Int32Array ? raw : Int32Array.from(raw) };
      break;
    case 'uint8':
      data = { tag: 'uint8', val: raw instanceof Uint8Array ? raw : Uint8Array.from(raw) };
      break;
    case 'int8':
      data = { tag: 'int8', val: raw instanceof Int8Array ? raw : Int8Array.from(raw) };
      break;
    default:
      throw new Error(`host:onnx-runtime: unsupported input tensor-data tag '${tag}'`);
  }
  return { name, value: { shape, data } };
}

function encodeNamedTensor(t) {
  const { name, value } = t;
  const { shape, data } = value;
  let dataCase = { case: 'float32', caseIndex: 0, list: [] };
  switch (data.tag) {
    case 'float32':
      dataCase = { case: 'float32', caseIndex: 0, list: Array.from(data.val, (n) => val.f32(n)) };
      break;
    case 'float16':
      dataCase = { case: 'float16', caseIndex: 1, list: Array.from(data.val, (n) => ({ tag: 'u16', val: n })) };
      break;
    case 'int32':
      dataCase = { case: 'int32', caseIndex: 2, list: Array.from(data.val, (n) => val.s32(n)) };
      break;
    case 'int64':
      dataCase = { case: 'int64', caseIndex: 3, list: Array.from(data.val, (n) => val.s64(n)) };
      break;
    case 'uint8':
      // Fast path: hand the raw byte view straight to `val.list`, whose
      // encoder arm detects `Uint8Array` and emits TAG_LIST_U8_VIEW
      // instead of boxing each byte 5×. `ortTensorToWitTensor` currently
      // yields a plain `Array<number>` (`Array.from(ortTensor.data)`), so
      // wrap it in `Uint8Array` when it isn't already one.
      dataCase = {
        case: 'uint8',
        caseIndex: 4,
        list: data.val instanceof Uint8Array ? data.val : new Uint8Array(data.val),
      };
      break;
    case 'int8':
      dataCase = { case: 'int8', caseIndex: 5, list: Array.from(data.val, (n) => ({ tag: 's8', val: n & 0xff })) };
      break;
    default:
      throw new Error(`host:onnx-runtime: unsupported output tensor-data tag '${data.tag}'`);
  }
  return val.record([
    ['name', val.string(name)],
    ['value', val.record([
      ['shape', val.list(Array.from(shape, (n) => val.u32(n)))],
      ['data', val.variant(dataCase.case, dataCase.caseIndex, val.list(dataCase.list))],
    ])],
  ]);
}

// Encode a WIT `tensor-schema` record from the shape our impl
// returns (`{name, dtype, shape:[{case,payload}]}`).
function encodeTensorSchema(schema) {
  const ELEMENT_TYPE_INDEX = new Map([
    ['float32', 0], ['float16', 1], ['int32', 2],
    ['int64',   3], ['uint8',   4], ['int8',  5],
  ]);
  const dtypeIndex = ELEMENT_TYPE_INDEX.get(schema.dtype);
  if (dtypeIndex === undefined) {
    throw new Error(`encodeTensorSchema: unknown dtype '${schema.dtype}'`);
  }
  const shapeItems = schema.shape.map((d) => {
    if (d.case === 'fixed') {
      return val.variant('fixed', 0, val.u32((d.payload >>> 0)));
    }
    // `symbolic` carries no payload — pass `null` through the
    // codec's variant arm.
    return val.variant('symbolic', 1, null);
  });
  return val.record([
    ['name',  val.string(schema.name)],
    ['dtype', val.enum(schema.dtype, dtypeIndex)],
    ['shape', val.list(shapeItems)],
  ]);
}

// Wire order for host:onnx-runtime/runtime@0.1.0 as declared by
// the freshly-composed inflect.runtime.wasm — verified via
//   wasm-tools print <artifact> | grep "\[method\]session\|\[static\]session"
// which prints the imports in declaration order.  Resource-drop
// is handled by wasmcm-runtime's own trampoline (never dispatched
// here) so it takes no slot.
const ORT_ROUTER_NAMES = [
  'session.load',               // 0
  'session.load-with-options',  // 1
  'session.input-names',        // 2
  'session.input-schemas',      // 3
  'session.output-schemas',     // 4
  'session.run',                // 5
];

function makeOnnxRuntimeRouter() {
  const TRACE = typeof process !== 'undefined' && process.env && process.env.RUNTIME_TRACE === '1';
  return (funcIdx, argsFrame) => {
    const args = decodeFrame(argsFrame);
    if (TRACE) {
      // eslint-disable-next-line no-console
      console.error(`[ort] ${funcIdx} ${ORT_ROUTER_NAMES[funcIdx] ?? '?'} (arg-frame ${argsFrame.length} B)`);
    }
    switch (funcIdx) {
      case 0: {
        // session.load(model-bytes) -> result<own<session>, runtime-error>
        // Post-TAG_LIST_U8_VIEW the decoded `list<u8>` payload is a
        // `Uint8Array`, not a boxed `[{tag:'u8',val}]` array; funnel
        // through the same shared coercion the stdio writers use.
        const modelBytes = coerceListU8(args[0]?.val);
        try {
          const res = hostOnnxRuntimeImpls.Session.load(modelBytes);
          if (res.tag === 'ok') {
            const handle = _mintSessionHandle(res.val);
            return encodeFrame([val.ok(val.own(handle))]);
          }
          return encodeFrame([val.err(runtimeErrVariant(res.val.tag, 0, res.val.val ?? ''))]);
        } catch (e) {
          return encodeFrame([val.err(runtimeErrVariant('invalid-model', 0, e && e.message ? e.message : String(e)))]);
        }
      }
      case 1: {
        // session.load-with-options(model-bytes, options)
        //   -> result<own<session>, runtime-error>
        // Options are recorded but not applied — the pre-warm cache
        // picked EPs at `warmupSession` time.  Impl forwards to
        // `load` after argument decode.
        const modelBytes = coerceListU8(args[0]?.val);
        // args[1] is the session-options record; consumed by the
        // impl only for future EP dispatch, so we can pass it
        // opaquely.
        const opts = args[1]?.val ?? null;
        try {
          const res = hostOnnxRuntimeImpls.Session.loadWithOptions(modelBytes, opts);
          if (res.tag === 'ok') {
            const handle = _mintSessionHandle(res.val);
            return encodeFrame([val.ok(val.own(handle))]);
          }
          return encodeFrame([val.err(runtimeErrVariant(res.val.tag, 0, res.val.val ?? ''))]);
        } catch (e) {
          return encodeFrame([val.err(runtimeErrVariant('invalid-model', 1, e && e.message ? e.message : String(e)))]);
        }
      }
      case 2: {
        // session.input-names(self) -> list<string>
        const self = args[0]?.val;
        const inst = _resolveSession(self);
        const names = inst.inputNames();
        return encodeFrame([val.list(names.map((n) => val.string(n)))]);
      }
      case 3: {
        // session.input-schemas(self) -> list<tensor-schema>
        //
        // NOTE: WIT declares this as bare `list<tensor-schema>`,
        // not `result<list<tensor-schema>, runtime-error>` — so
        // on an unsupported dtype we throw a wasm-visible trap
        // rather than a typed error.  If a caller needs a typed
        // error the WIT return must change to `result<...>`.
        const self = args[0]?.val;
        const inst = _resolveSession(self);
        const res = inst.inputSchemas();
        if (res.tag === 'err') {
          throw new Error(`session.input-schemas: ${res.val.val ?? res.val.tag}`);
        }
        return encodeFrame([val.list(res.val.map(encodeTensorSchema))]);
      }
      case 4: {
        // session.output-schemas(self) -> list<tensor-schema>
        const self = args[0]?.val;
        const inst = _resolveSession(self);
        const res = inst.outputSchemas();
        if (res.tag === 'err') {
          throw new Error(`session.output-schemas: ${res.val.val ?? res.val.tag}`);
        }
        return encodeFrame([val.list(res.val.map(encodeTensorSchema))]);
      }
      case 5: {
        // session.run(self, list<named-tensor>)
        //   -> result<list<named-tensor>, runtime-error>
        const self = args[0]?.val;
        const inst = _resolveSession(self);
        const inputWireItems = args[1]?.val ?? [];
        const inputs = inputWireItems.map(decodeNamedTensor);
        // Router may return a Promise — wasmos-browser's JSPI host-call
        // wrapper awaits it before writing back to guest memory. In sync
        // boot mode we fall through to a typed error via the catch since
        // the caller can't handle a Promise return.
        return (async () => {
          try {
            const out = await inst.run(inputs);
            if (out && out.tag === 'err') {
              return encodeFrame([val.err(runtimeErrVariant(out.val.tag, 0, out.val.val ?? ''))]);
            }
            const outArray = Array.isArray(out) ? out : (out && out.val) || [];
            return encodeFrame([val.ok(val.list(outArray.map(encodeNamedTensor)))]);
          } catch (e) {
            return encodeFrame([val.err(runtimeErrVariant('execution-failed', 5, e && e.message ? e.message : String(e)))]);
          }
        })();
      }
      default:
        throw new Error(`host:onnx-runtime/runtime@0.1.0: no function at slot ${funcIdx}`);
    }
  };
}

// ── browser:webgpu/gpu@0.9.0 router ─────────────────────────────────
//
// M15.7c — retrofit of the M14.9 router. Wires the JS `WebGpuHost`
// (see `webgpu-host-impl.js`) up as the satisfier for the composed
// tvm-webgpu variant's `browser:webgpu` import. Analog of
// `makeOnnxRuntimeRouter` at ~10× the surface.
//
// Declared function ordering in `inflect.runtime.tvm-webgpu.wasm` (type
// 11 of the composed artifact — `wasmcm-runtime`'s
// `extract_iface_func_names` enumerates `ComponentTypeExtern::Func`
// exports in wire order):
//
//   0  [method]adapter.request-device               → result<own<device>, gpu-error>
//   1  [method]device.create-shader-module          → result<own<shader-module>, gpu-error>
//   2  [method]device.create-command-encoder        → own<command-encoder>          (no result wrap)
//   3  [method]device.submit                        → ()                            (no result wrap)
//   4  [method]device.create-buffer                 → result<own<buffer>, gpu-error>
//   5  [method]device.queue-write-buffer            → ()                            (no result wrap)
//   6  [method]device.create-bind-group-layout      → result<own<bind-group-layout>, gpu-error>
//   7  [method]device.create-bind-group             → result<own<bind-group>, gpu-error>
//   8  [method]device.create-pipeline-layout        → result<own<pipeline-layout>, gpu-error>
//   9  [method]device.create-compute-pipelines-async → list<result<own<compute-pipeline>, gpu-error>>
//   10 [method]command-encoder.finish               → own<command-buffer>           (no result wrap)
//   11 [method]command-encoder.copy-buffer-to-buffer → ()                           (no result wrap)
//   12 [method]command-encoder.begin-compute-pass   → own<compute-pass-encoder>     (no result wrap)
//   13 [method]buffer.map-async                     → result<_, gpu-error>
//   14 [method]buffer.get-mapped-range              → result<own<mapped-range>, gpu-error>
//   15 [method]buffer.unmap                         → ()
//   16 [method]buffer.destroy                       → ()
//   17 [method]mapped-range.read                    → list<u8>                      (no result wrap)
//   18 [method]compute-pass-encoder.set-pipeline    → ()
//   19 [method]compute-pass-encoder.set-bind-group  → ()  (dynamic-offsets: list<u32>)
//   20 [method]compute-pass-encoder.dispatch-workgroups → ()
//   21 [method]compute-pass-encoder.end             → ()
//   22 request-adapter                              → option<own<adapter>>          (no result wrap)
//
// GUEST-VMCREATE-DECODER-PIPELINE-BATCH note: Slot 9 changed from
// `create-compute-pipeline` (single-item) to `create-compute-pipelines-
// async` (batched). The tvm-rt-wasm C runtime moved
// TVM_RT_WASM_WebGPUModuleCreate onto the batched call and stopped
// referencing WGPU_FunctionCreate; LTO stripped the single-item WIT
// import; wit-bindgen slotted the batched method in its place. The
// slot count stays 23, and no other slot's wire order moved. See
// `cognition/docs/guest-wasm-bottleneck-investigation.md` §
// "GUEST-VMCREATE-DECODER-PIPELINE-BATCH" for the motivation.
//
// Async surfaces (0, 9, 13, 22) return a Promise; wasmos-browser's
// JSPI host-call wrapper awaits them inside the guest stack. Mirrors
// the pattern `makeOnnxRuntimeRouter`'s case 2 (`session.run`) uses.
//
// Handle-table lives in closure state below; a JS-side `Map<u32, T>`
// with per-resource-kind sequences. wasmcm-runtime's resource-drop
// trampoline (see `synthesize_resource_drop_trampoline` in
// `crates/wasmcm-runtime/src/lib.rs`) does NOT route back to the host
// — resource-drops are handled entirely inside the shared registry.
// The JS handle table therefore only grows over a single pipeline
// boot; per-instance leakage is bounded by the pipeline scope (same
// discipline as `_sessionInstances` for host:onnx-runtime).

function webgpuErrVariant(tag, message) {
  // Order MUST match `browser:webgpu/gpu.webgpu-error` in wit:
  //   0 not-supported / 1 validation / 2 out-of-memory /
  //   3 device-lost / 4 internal-error.
  const CASE_INDEX = {
    'not-supported': 0,
    validation: 1,
    'out-of-memory': 2,
    'device-lost': 3,
    'internal-error': 4,
  };
  const idx = tag in CASE_INDEX ? CASE_INDEX[tag] : 4;
  const name = tag in CASE_INDEX ? tag : 'internal-error';
  return val.variant(name, idx, val.string(String(message ?? '')));
}

function toWebGpuErrPayload(errVal) {
  // `WebGpuHost` methods return `{ tag: 'ok' | 'err', val: ... }`. On
  // 'err' the payload is `{ tag: 'not-supported' | 'validation' | ...,
  // val: string }`. Convert to the WIT variant shape.
  const inner = errVal ?? {};
  const t = typeof inner.tag === 'string' ? inner.tag : 'internal-error';
  const m = typeof inner.val === 'string' ? inner.val : String(inner);
  return webgpuErrVariant(t, m);
}

/**
 * Decode a `flags` argument (produced by `decodeValue` as
 * `{ tag: 'flags', val: string[] }`) into an object with camelCase
 * keys the `webgpu-host-impl.js` accessors match against
 * (`decodeBufferUsage` / `decodeMapMode` read both kebab-case and
 * camelCase — either shape works).
 */
function flagsSet(v) {
  const out = {};
  const labels = Array.isArray(v?.val) ? v.val : [];
  for (const label of labels) out[label] = true;
  return out;
}

function recordField(record, name) {
  const entries = Array.isArray(record?.val) ? record.val : [];
  const hit = entries.find(([k]) => k === name);
  return hit ? hit[1] : undefined;
}

export function decodeBufferDescriptor(v) {
  const size = recordField(v, 'size')?.val ?? 0n;
  const usage = flagsSet(recordField(v, 'usage'));
  const mapped = recordField(v, 'mapped-at-creation')?.val ?? false;
  return { size, usage, mappedAtCreation: !!mapped };
}

/**
 * Unwrap codec-decoded `{tag:'variant', val:{case,caseIndex,payload}}`
 * into `{tag:<case>, val:<payload>}` — the shape `variantTag` in
 * `webgpu-host-impl.js` accepts. Also handles enum-decoded values so
 * `variantTag('read-only-storage')` shape works upstream.
 */
function unwrapVariant(v) {
  if (v?.tag === 'variant') {
    const c = v.val ?? {};
    return { tag: c.case, val: c.payload };
  }
  if (v?.tag === 'enum') {
    const c = v.val ?? {};
    return { tag: c.case, val: undefined };
  }
  return { tag: v?.tag, val: v?.val };
}

/** Convert a codec-decoded `option<T>` into either null or the raw
 *  inner value (already stripped of its codec wrapper). */
function unwrapOption(v) {
  if (v?.tag === 'option') return v.val ?? null;
  return v ?? null;
}

/**
 * Decode `bind-group-layout-entry` records into the JS shape the impl
 * expects: `{binding, visibility, ty: {tag, val}}`. Handles the four
 * `binding-type` arms (buffer / sampler / texture / storage-texture).
 */
export function decodeBindGroupLayoutEntries(listV) {
  const items = Array.isArray(listV?.val) ? listV.val : [];
  return items.map((entry) => {
    const binding = recordField(entry, 'binding')?.val >>> 0;
    const visibility = flagsSet(recordField(entry, 'visibility'));
    const tyVar = recordField(entry, 'ty');
    const tyCase = tyVar?.val?.case;
    const tyPayload = tyVar?.val?.payload;
    let ty;
    switch (tyCase) {
      case 'buffer': {
        const bbl = {};
        for (const [name, value] of (tyPayload?.val || [])) {
          if (name === 'type') {
            const enumCase = value?.val?.case ?? value?.val;
            bbl.type = enumCase;
          } else if (name === 'has-dynamic-offset') {
            bbl['has-dynamic-offset'] = !!value?.val;
          } else if (name === 'min-binding-size') {
            const inner = unwrapOption(value);
            if (inner != null) bbl['min-binding-size'] = Number(inner?.val ?? inner);
          }
        }
        ty = { tag: 'buffer', val: bbl };
        break;
      }
      case 'sampler': {
        const sbl = {};
        for (const [name, value] of (tyPayload?.val || [])) {
          if (name === 'type') {
            sbl.type = value?.val?.case ?? value?.val;
          }
        }
        ty = { tag: 'sampler', val: sbl };
        break;
      }
      case 'texture': {
        const tbl = {};
        for (const [name, value] of (tyPayload?.val || [])) {
          if (name === 'sample-type') tbl['sample-type'] = value?.val?.case ?? value?.val;
          else if (name === 'view-dimension') tbl['view-dimension'] = value?.val?.case ?? value?.val;
          else if (name === 'multisampled') tbl.multisampled = !!value?.val;
        }
        ty = { tag: 'texture', val: tbl };
        break;
      }
      case 'storage-texture': {
        const stbl = {};
        for (const [name, value] of (tyPayload?.val || [])) {
          if (name === 'access') stbl.access = value?.val?.case ?? value?.val;
          else if (name === 'format') stbl.format = value?.val?.case ?? value?.val;
          else if (name === 'view-dimension') stbl['view-dimension'] = value?.val?.case ?? value?.val;
        }
        ty = { tag: 'storage-texture', val: stbl };
        break;
      }
      default:
        ty = { tag: tyCase, val: null };
    }
    return { binding, visibility, ty };
  });
}

/**
 * Decode `bind-group-entry` records into the JS shape the impl
 * expects: `{binding, resource: {tag, val}}`. Buffer arm resolves the
 * buffer handle; sampler / texture-view arms resolve their respective
 * handles.
 */
function decodeBindGroupEntries(listV, handles) {
  const items = Array.isArray(listV?.val) ? listV.val : [];
  return items.map((entry) => {
    const binding = recordField(entry, 'binding')?.val >>> 0;
    const resVar = recordField(entry, 'resource');
    const rCase = resVar?.val?.case;
    const rPayload = resVar?.val?.payload;
    let resource;
    switch (rCase) {
      case 'buffer': {
        const bb = {};
        for (const [name, value] of (rPayload?.val || [])) {
          if (name === 'buffer') bb.buffer = handles.get(value?.val >>> 0);
          else if (name === 'offset') bb.offset = value?.val ?? 0n;
          else if (name === 'size') {
            const inner = unwrapOption(value);
            if (inner != null) bb.size = Number(inner?.val ?? inner);
          }
        }
        resource = { tag: 'buffer', val: bb };
        break;
      }
      case 'sampler':
        resource = { tag: 'sampler', val: handles.get(rPayload?.val >>> 0) };
        break;
      case 'texture-view':
        resource = { tag: 'texture-view', val: handles.get(rPayload?.val >>> 0) };
        break;
      default:
        resource = { tag: rCase, val: null };
    }
    return { binding, resource };
  });
}

export function decodeBindGroupDescriptor(v, handles) {
  const layoutH = recordField(v, 'layout')?.val >>> 0;
  return {
    layout: handles.get(layoutH),
    entries: decodeBindGroupEntries(recordField(v, 'entries'), handles),
  };
}

/**
 * Decode `compute-pipeline-descriptor` into the shape the impl
 * expects: `{compute: {module, entry-point}, layout: {tag, val}}`.
 * `layout` is a variant `pipeline-layout-option` — `auto` carries no
 * payload; `explicit` carries a `borrow<pipeline-layout>` handle.
 */
export function decodeComputePipelineDescriptor(v, handles) {
  const computeRec = recordField(v, 'compute');
  const moduleH = recordField(computeRec, 'module')?.val >>> 0;
  const entryPoint = recordField(computeRec, 'entry-point')?.val ?? 'main';
  // Decode `constants: list<constant-entry>` where each entry is
  // `{key: string, value: f64}`.  Load-bearing for ggml-webgpu's
  // memset/memcpy/reduce kernels which declare pipeline-
  // overridable `bytes_per_thread`, `wg_size`, etc.  Skipping this
  // silently creates an invalid pipeline (`There are uninitialized
  // pipeline overridable constants`) — the guest sees no error
  // at pipeline-create time, then command-buffer submits later
  // fail with "Invalid ComputePipeline is invalid due to a
  // previous error".
  const constantsList = recordField(computeRec, 'constants')?.val;
  const constants = [];
  if (Array.isArray(constantsList)) {
    for (const entry of constantsList) {
      const rec = entry?.val;
      let key = null;
      let value = 0;
      if (Array.isArray(rec)) {
        for (const [k, v2] of rec) {
          if (k === 'key') key = v2?.val ?? '';
          else if (k === 'value') value = Number(v2?.val ?? 0);
        }
      } else if (rec && typeof rec === 'object') {
        key = rec.key?.val ?? rec.key ?? null;
        value = Number(rec.value?.val ?? rec.value ?? 0);
      }
      if (key != null) constants.push({ key: String(key), value });
    }
  }
  const layoutVar = recordField(v, 'layout');
  const layoutCase = layoutVar?.val?.case;
  const layoutPayload = layoutVar?.val?.payload;
  let layout;
  if (layoutCase === 'explicit') {
    layout = { tag: 'explicit', val: handles.get(layoutPayload?.val >>> 0) };
  } else {
    layout = { tag: 'auto', val: null };
  }
  return {
    compute: {
      module: handles.get(moduleH),
      'entry-point': entryPoint,
      constants,
    },
    layout,
  };
}

/**
 * Decode `device-descriptor` into the shape the impl expects:
 * `{requiredFeatures: string[], requiredLimits: null | record}`. The
 * `required-limits` field is `option<limits>` — codec-decoded as
 * `{tag: 'option', val: null | record}`.
 */
export function decodeDeviceDescriptor(v) {
  const reqFeaturesList = recordField(v, 'required-features');
  const featItems = Array.isArray(reqFeaturesList?.val) ? reqFeaturesList.val : [];
  const requiredFeatures = featItems.map((it) => String(it?.val ?? ''));
  const rlOpt = recordField(v, 'required-limits');
  const rlInner = unwrapOption(rlOpt);
  let requiredLimits = null;
  if (rlInner && rlInner.tag === 'record') {
    const lim = {};
    for (const [name, value] of (rlInner.val || [])) {
      const raw = value?.val;
      lim[name] = typeof raw === 'bigint' ? Number(raw) : raw;
    }
    requiredLimits = lim;
  }
  return { requiredFeatures, requiredLimits };
}

/**
 * Encode a WIT `limits` record (31 fields per browser-wit `3d05984`)
 * from a `{witName: number}` map produced by
 * `webgpu-host-impl.js::limitsRecordFromJs`. Field order MUST match
 * the WIT declaration order — the router driver uses that order
 * when lowering the record into the canonical ABI.
 * {@link WIT_LIMITS_FIELDS} carries the ordered `[witName, kind,
 * jsKey, default]` tuples so this stays a single source of truth
 * with the JS-side extractor. u64 fields (buffer-size limits) lift
 * to BigInt at the record boundary; u32 fields stay as Numbers.
 */
export function encodeLimitsRecord(witLimits) {
  const fields = new Array(WIT_LIMITS_FIELDS.length);
  for (let i = 0; i < WIT_LIMITS_FIELDS.length; i++) {
    const [witName, kind, _jsKey, def] = WIT_LIMITS_FIELDS[i];
    const raw = witLimits?.[witName];
    const n = raw ?? def;
    const encoded = kind === 'u64' ? val.u64(n) : val.u32(n);
    fields[i] = [witName, encoded];
  }
  return val.record(fields);
}

// browser:webgpu@0.9.0 `record adapter-info`:
//   { vendor: string, architecture: string, device: string,
//     description: string, backend-type: backend-type,
//     adapter-type: adapter-type, vendor-id: u32, device-id: u32 }
// backend-type + adapter-type are enums; encode as WIT enum values.
const _BACKEND_TYPE_CASES = ['unknown', 'null', 'webgpu', 'd3d11', 'd3d12', 'metal', 'vulkan', 'opengl', 'opengles'];
const _ADAPTER_TYPE_CASES = ['unknown', 'discrete-gpu', 'integrated-gpu', 'cpu'];

// browser:webgpu@0.9.0 `enum feature-name` case ordering — MUST
// match the composed guest's WIT declaration.  Used to encode
// `adapter.get-features()` returns as `val.enum(name, ordinal)`
// rather than as `val.string(name)` (the pre-0.9 draft's shape).
// Additions to this list must go at the END or downstream ordinals
// shift.
export const WEBGPU_FEATURE_NAMES = [
  'core-features-and-limits',
  'depth-clip-control',
  'depth32-float-stencil8',
  'texture-compression-bc',
  'texture-compression-bc-sliced3d',
  'texture-compression-etc2',
  'texture-compression-astc',
  'texture-compression-astc-sliced3d',
  'timestamp-query',
  'indirect-first-instance',
  'shader-f16',
  'rg11b10-ufloat-renderable',
  'bgra8-unorm-storage',
  'float32-filterable',
  'float32-blendable',
  'clip-distances',
  'dual-source-blending',
  'subgroups',
  'texture-formats-tier1',
  'texture-formats-tier2',
  'primitive-index',
  'texture-component-swizzle',
  'subgroup-size-control',
];

function _encodeEnumValue(caseName, cases) {
  const idx = cases.indexOf(caseName);
  return { tag: 'enum', val: { case: idx < 0 ? cases[0] : caseName, caseIndex: idx < 0 ? 0 : idx } };
}

function encodeAdapterInfo(witInfo) {
  const info = witInfo ?? {};
  return val.record([
    ['vendor', val.string(String(info.vendor ?? ''))],
    ['architecture', val.string(String(info.architecture ?? ''))],
    ['device', val.string(String(info.device ?? ''))],
    ['description', val.string(String(info.description ?? ''))],
    ['backend-type', _encodeEnumValue(String(info['backend-type'] ?? 'unknown'), _BACKEND_TYPE_CASES)],
    ['adapter-type', _encodeEnumValue(String(info['adapter-type'] ?? 'unknown'), _ADAPTER_TYPE_CASES)],
    ['vendor-id', val.u32(info['vendor-id'] ?? 0)],
    ['device-id', val.u32(info['device-id'] ?? 0)],
  ]);
}

/**
 * Decode `adapter-options` into the shape the impl expects.
 * `power-preference` is `option<power-preference (enum)>` —
 * codec-decoded as `{tag:'option', val: null | {tag:'enum', val:{case,caseIndex}}}`.
 */
function decodeAdapterOptions(v) {
  const ppOpt = recordField(v, 'power-preference');
  const ppInner = unwrapOption(ppOpt);
  const powerPreference = ppInner?.val?.case ?? null;
  const force = recordField(v, 'force-fallback-adapter')?.val ?? false;
  const out = { forceFallbackAdapter: !!force };
  if (powerPreference != null) out.powerPreference = powerPreference;
  return out;
}

/**
 * Build a router closure that satisfies the browser:webgpu/gpu@0.9.0
 * import against a `WebGpuHost` instance.
 *
 * `host` — a `WebGpuHost` (from `createWebGpuHostImpl()` in
 * `webgpu-host-impl.js`). Every declared slot dispatches into
 * `hostWebGpuImplsFrom(host)`, which mirrors the WIT resource surface
 * (`Gpu.requestAdapter`, `Adapter.requestDevice`, `Device.createBuffer`,
 * ...). No behaviour is authored here — the router only decodes
 * argsFrames, resolves handles, and encodes result frames.
 *
 * `opts.names` — the wire-order NAMES table for the composed artefact
 * under test (either `WEBGPU_NAMES_TVM_BATCHED` (23 slots) or
 * `WEBGPU_NAMES_ORT` (24 slots)). Defaults to
 * `WEBGPU_NAMES_TVM_BATCHED` for backward compatibility with pre-M17.11
 * callers. The router remaps each incoming `funcIdx` through
 * `WEBGPU_CANONICAL_INDEX` so the switch-body layout below stays
 * variant-agnostic.
 */
export function makeWebGpuRuntimeRouter(host, opts = {}) {
  const TRACE = typeof process !== 'undefined' && process.env && process.env.RUNTIME_TRACE === '1';
  const impls = hostWebGpuImplsFrom(host);
  // Per-router-instance handle table. u32 index → underlying JS
  // object (GPUAdapter / GPUDevice / GPUBuffer / ...). Cleared when
  // the pipeline reboots (the closure is re-created).
  const handles = new Map();
  let seq = 1;
  const mint = (obj) => { const h = seq++; handles.set(h, obj); return h; };
  const NAMES = opts.names || WEBGPU_NAMES_TVM_BATCHED;

  const trace = (idx, extra) => {
    if (!TRACE) return;
    // eslint-disable-next-line no-console
    console.error(`[webgpu] ${idx} ${NAMES[idx] ?? '?'}${extra ? ` ${extra}` : ''}`);
  };
  if (globalThis.process?.env?.WEBGPU_DUMP_NAMES) {
    // eslint-disable-next-line no-console
    console.error('[webgpu names]', JSON.stringify(NAMES));
  }
  let _dispatchCount = 0;
  const _dumpDispatch = (funcIdx, methodName) => {
    if (!globalThis.process?.env?.WEBGPU_DUMP_DISPATCH) return;
    _dispatchCount++;
    // eslint-disable-next-line no-console
    console.error(`[webgpu dispatch] #${_dispatchCount} slot=${funcIdx} name=${methodName}`);
  };
  const errFrame = (e) =>
    encodeFrame([val.err(webgpuErrVariant('internal-error',
      e && e.message ? e.message : String(e)))]);
  // Fast path: `MappedRange.read` (see webgpu-host-impl.js) always
  // returns a fresh `Uint8Array`, which the codec routes through
  // TAG_LIST_U8_VIEW (inline `[u32 tag][u32 len][bytes]`) instead of
  // boxing each byte as `{tag:'u8',val}`. Coerce to `Uint8Array` just
  // in case a future readback source hands us an ArrayBuffer or a
  // typed-array of a different element size.
  const bytesToU8List = (bytes) => val.listU8(bytes);

  return (funcIdx, argsFrame) => {
    let args;
    try {
      args = decodeFrame(argsFrame);
    } catch (e) {
      return errFrame(new Error(`argsFrame decode failed: ${e && e.message ? e.message : e}`));
    }
    trace(funcIdx, `argFrame=${argsFrame.length}B`);
    // Remap wire-order slot → canonical case index so the switch below
    // is variant-agnostic. Unknown method names either indicate a
    // NAMES-table drift (the composed artefact grew a method the router
    // doesn't know) or a new WIT surface — either way, fail loudly.
    const methodName = NAMES[funcIdx];
    _dumpDispatch(funcIdx, methodName);
    const canonicalIdx = WEBGPU_CANONICAL_INDEX[methodName];
    if (canonicalIdx === undefined) {
      return errFrame(new Error(
        `browser:webgpu/gpu@0.9.0: no router handler for method '${methodName ?? '?'}'`
        + ` (wire slot ${funcIdx}, NAMES has ${NAMES.length} entries)`,
      ));
    }
    try {
      switch (canonicalIdx) {
        // 0 — [method]adapter.request-device(self, desc: device-descriptor)
        //     -> result<own<device>, gpu-error>
        case 0: {
          const adapter = handles.get(args[0]?.val >>> 0);
          const descriptor = decodeDeviceDescriptor(args[1]);
          return (async () => {
            try {
              const r = await impls.Adapter.requestDevice(adapter, descriptor);
              if (r.tag !== 'ok') {
                return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
              }
              return encodeFrame([val.ok(val.own(mint(r.val)))]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }
        // 1 — [method]device.create-shader-module(self, wgsl: string)
        //     -> result<own<shader-module>, gpu-error>
        case 1: {
          const device = handles.get(args[0]?.val >>> 0);
          const wgsl = args[1]?.val ?? '';
          const r = impls.Device.createShaderModule(device, wgsl);
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 2 — [method]device.create-command-encoder(self)
        //     -> own<command-encoder>  (no result wrap)
        case 2: {
          const device = handles.get(args[0]?.val >>> 0);
          const enc = impls.Device.createCommandEncoder(device);
          return encodeFrame([val.own(mint(enc))]);
        }
        // 3 — [method]device.submit(self, buffers: list<own<command-buffer>>)
        //     -> ()  (no result wrap)
        case 3: {
          const device = handles.get(args[0]?.val >>> 0);
          const cmdItems = args[1]?.val ?? [];
          const commands = cmdItems.map((it) => handles.get((it?.val >>> 0)));
          impls.Device.submit(device, commands);
          return encodeFrame([]);
        }
        // 4 — [method]device.create-buffer(self, desc: buffer-descriptor)
        //     -> result<own<buffer>, gpu-error>
        case 4: {
          const device = handles.get(args[0]?.val >>> 0);
          const descriptor = decodeBufferDescriptor(args[1]);
          const r = impls.Device.createBuffer(device, descriptor);
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 5 — [method]device.queue-write-buffer(self, buf: borrow<buffer>,
        //     buffer-offset: u64, data: list<u8>)  -> ()  (no result wrap)
        case 5: {
          const device = handles.get(args[0]?.val >>> 0);
          const buf = handles.get(args[1]?.val >>> 0);
          const dstOff = args[2]?.val ?? 0n;
          // Post-TAG_LIST_U8_VIEW `args[3].val` is already a
          // `Uint8Array` (see `coerceListU8` header comment above);
          // the previous per-element boxed-decode silently produced an
          // all-NUL buffer whenever the guest emitted a fast-path list.
          const data = coerceListU8(args[3]?.val);
          impls.Device.queueWriteBuffer(device, buf, dstOff, data);
          return encodeFrame([]);
        }
        // 6 — [method]device.create-bind-group-layout(self, desc)
        //     -> result<own<bind-group-layout>, gpu-error>
        case 6: {
          const device = handles.get(args[0]?.val >>> 0);
          const entriesListV = recordField(args[1], 'entries');
          const entries = decodeBindGroupLayoutEntries(entriesListV);
          const r = impls.Device.createBindGroupLayout(device, { entries });
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 7 — [method]device.create-bind-group(self, desc: bind-group-descriptor)
        //     -> result<own<bind-group>, gpu-error>
        case 7: {
          const device = handles.get(args[0]?.val >>> 0);
          const descriptor = decodeBindGroupDescriptor(args[1], handles);
          const r = impls.Device.createBindGroup(device, descriptor);
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 8 — [method]device.create-pipeline-layout(self,
        //     layouts: list<borrow<bind-group-layout>>)
        //     -> result<own<pipeline-layout>, gpu-error>
        case 8: {
          const device = handles.get(args[0]?.val >>> 0);
          const layoutItems = args[1]?.val ?? [];
          const layouts = layoutItems.map((it) => handles.get((it?.val >>> 0)));
          const r = impls.Device.createPipelineLayout(device, layouts);
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 9 — [method]device.create-compute-pipelines-async(self,
        //      descs: list<compute-pipeline-descriptor>)
        //      -> list<result<own<compute-pipeline>, gpu-error>>
        //
        // GUEST-VMCREATE-DECODER-PIPELINE-BATCH. Replaces the single-item
        // `create-compute-pipeline` here because the guest's C runtime
        // moved to the batched WGPU_FunctionCreateBatch path and LTO
        // stripped the single-item WIT import. Drives
        // `createComputePipelineAsync` per descriptor and awaits the
        // set with `Promise.all(...)` so WGSL compiles run in parallel
        // instead of serialised through the guest→host lane. Attribution
        // + motivating measurements live in
        // `cognition/docs/guest-wasm-bottleneck-investigation.md`.
        case 9: {
          const device = handles.get(args[0]?.val >>> 0);
          const descItems = args[1]?.val ?? [];
          const descriptors = descItems.map((it) =>
            decodeComputePipelineDescriptor(it, handles),
          );
          return (async () => {
            try {
              const results = await impls.Device.createComputePipelinesAsync(
                device, descriptors,
              );
              // Order is preserved by `Promise.all` — result[i]
              // corresponds to descriptors[i], which corresponds to
              // descItems[i]. The guest reads the returned list at the
              // same index it produced the descriptor at.
              const encoded = results.map((r) => {
                if (r && r.tag === 'ok') {
                  return val.ok(val.own(mint(r.val)));
                }
                return val.err(toWebGpuErrPayload(r?.val));
              });
              return encodeFrame([val.list(encoded)]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }
        // 10 — [method]command-encoder.finish(self: borrow) -> own<command-buffer>
        //      (no result wrap)
        case 10: {
          const encoder = handles.get(args[0]?.val >>> 0);
          const cb = impls.CommandEncoder.finish(encoder);
          return encodeFrame([val.own(mint(cb))]);
        }
        // 11 — [method]command-encoder.copy-buffer-to-buffer(self: borrow,
        //      src: borrow<buffer>, src-offset: u64, dst: borrow<buffer>,
        //      dst-offset: u64, size: u64) -> ()  (no result wrap)
        case 11: {
          const encoder = handles.get(args[0]?.val >>> 0);
          const src = handles.get(args[1]?.val >>> 0);
          const srcOff = args[2]?.val ?? 0n;
          const dst = handles.get(args[3]?.val >>> 0);
          const dstOff = args[4]?.val ?? 0n;
          const size = args[5]?.val ?? 0n;
          impls.CommandEncoder.copyBufferToBuffer(
            encoder, src, srcOff, dst, dstOff, size,
          );
          return encodeFrame([]);
        }
        // 12 — [method]command-encoder.begin-compute-pass(self: borrow)
        //      -> own<compute-pass-encoder>  (no result wrap)
        case 12: {
          const encoder = handles.get(args[0]?.val >>> 0);
          const pass = impls.CommandEncoder.beginComputePass(encoder);
          return encodeFrame([val.own(mint(pass))]);
        }
        // 13 — [method]buffer.map-async(self: borrow, mode: map-mode,
        //      offset: u64, size: u64) -> result<_, gpu-error>
        case 13: {
          const buffer = handles.get(args[0]?.val >>> 0);
          const mode = flagsSet(args[1]);
          const offset = args[2]?.val ?? 0n;
          const size = args[3]?.val ?? 0n;
          return (async () => {
            try {
              const r = await impls.Buffer.mapAsync(buffer, mode, offset, size);
              if (r.tag !== 'ok') {
                return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
              }
              return encodeFrame([val.ok(null)]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }
        // 14 — [method]buffer.get-mapped-range(self: borrow, offset: u64,
        //      size: u64) -> result<own<mapped-range>, gpu-error>
        case 14: {
          const buffer = handles.get(args[0]?.val >>> 0);
          const offset = args[1]?.val ?? 0n;
          const size = args[2]?.val ?? 0n;
          const r = impls.Buffer.getMappedRange(buffer, offset, size);
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 15 — [method]buffer.unmap(self) -> ()
        case 15: {
          const buffer = handles.get(args[0]?.val >>> 0);
          impls.Buffer.unmap(buffer);
          return encodeFrame([]);
        }
        // 16 — [method]buffer.destroy(self) -> ()
        case 16: {
          const buffer = handles.get(args[0]?.val >>> 0);
          impls.Buffer.destroy(buffer);
          return encodeFrame([]);
        }
        // 17 — [method]mapped-range.read(self: borrow<mapped-range>,
        //      offset: u64, size: u64) -> list<u8>  (no result wrap)
        case 17: {
          const mr = handles.get(args[0]?.val >>> 0);
          const offset = args[1]?.val ?? 0n;
          const size = args[2]?.val ?? 0n;
          const bytes = impls.MappedRange.read(mr, offset, size);
          return encodeFrame([bytesToU8List(bytes)]);
        }
        // 18 — [method]compute-pass-encoder.set-pipeline(self: borrow,
        //      pipeline: borrow<compute-pipeline>) -> ()
        case 18: {
          const pass = handles.get(args[0]?.val >>> 0);
          const pipeline = handles.get(args[1]?.val >>> 0);
          impls.ComputePassEncoder.setPipeline(pass, pipeline);
          return encodeFrame([]);
        }
        // 19 — [method]compute-pass-encoder.set-bind-group(self: borrow,
        //      index: u32, group: borrow<bind-group>,
        //      dynamic-offsets: list<u32>) -> ()
        case 19: {
          const pass = handles.get(args[0]?.val >>> 0);
          const index = args[1]?.val >>> 0;
          const group = handles.get(args[2]?.val >>> 0);
          const dynItems = args[3]?.val ?? [];
          const dynamicOffsets = dynItems.map((it) => (it?.val >>> 0));
          impls.ComputePassEncoder.setBindGroup(pass, index, group, dynamicOffsets);
          return encodeFrame([]);
        }
        // 20 — [method]compute-pass-encoder.dispatch-workgroups(self, x, y, z)
        //      -> ()
        case 20: {
          const pass = handles.get(args[0]?.val >>> 0);
          const x = args[1]?.val >>> 0;
          const y = args[2]?.val >>> 0;
          const z = args[3]?.val >>> 0;
          impls.ComputePassEncoder.dispatchWorkgroups(pass, x, y, z);
          return encodeFrame([]);
        }
        // 21 — [method]compute-pass-encoder.end(self) -> ()
        case 21: {
          const pass = handles.get(args[0]?.val >>> 0);
          impls.ComputePassEncoder.end(pass);
          return encodeFrame([]);
        }
        // 22 — request-adapter(options: adapter-options)
        //      -> option<own<adapter>>  (no result wrap)
        case 22: {
          const options = decodeAdapterOptions(args[0]);
          return (async () => {
            try {
              const adapter = await impls.Gpu.requestAdapter(options);
              const opt = adapter ? val.some(val.own(mint(adapter))) : val.none();
              return encodeFrame([opt]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }
        // 23 — [method]device.on-submitted-work-done(self)
        //      -> work-done-status  (enum: success | error | unknown)
        //
        // ORT-only slot (LTO-stripped in the TVM-batched guest, which
        // never awaits queue completion synchronously). Declared plain
        // in the WIT per browser-wit's async-model doc-comment; the
        // impl returns a Promise and the runtime-guest's JSPI shim
        // awaits it inside the guest stack. See
        // `webgpu-host-impl.js::deviceOnSubmittedWorkDone`.
        case 23: {
          const device = handles.get(args[0]?.val >>> 0);
          return (async () => {
            try {
              const status = await impls.Device.onSubmittedWorkDone(device);
              // Match wit enum order: 0 success / 1 error / 2 unknown.
              const CASE_INDEX = { success: 0, error: 1, unknown: 2 };
              const idx = status in CASE_INDEX ? CASE_INDEX[status] : 2;
              const name = status in CASE_INDEX ? status : 'unknown';
              return encodeFrame([{ tag: 'enum', val: { case: name, caseIndex: idx } }]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }
        // 24 — [method]device.create-compute-pipeline(self,
        //      desc: compute-pipeline-descriptor)
        //      -> result<own<compute-pipeline>, gpu-error>
        //
        // ORT-only slot — the single-item variant. TVM-batched guests
        // moved to `create-compute-pipelines-async` (canonical case 9)
        // after GUEST-VMCREATE-DECODER-PIPELINE-BATCH; the upstream
        // ORT-wasm producer still calls the single-item entry point.
        case 24: {
          const device = handles.get(args[0]?.val >>> 0);
          const descriptor = decodeComputePipelineDescriptor(args[1], handles);
          const r = impls.Device.createComputePipeline(device, descriptor);
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 25 — [method]adapter.get-limits(self) -> limits
        //
        // v0.8 additive (browser-wit `589b777` + `3d05984`). Reports
        // the full 31-field `GPUSupportedLimits` record via
        // `limitsRecordFromJs` in webgpu-host-impl.js. Motivating
        // consumer: ExecuTorch WebGPUUtils::clamp_workgroup_size,
        // which reads maxComputeInvocationsPerWorkgroup to
        // distinguish SwiftShader from a real GPU.
        case 25: {
          const adapter = handles.get(args[0]?.val >>> 0);
          const witLimits = impls.Adapter.getLimits(adapter);
          return encodeFrame([encodeLimitsRecord(witLimits)]);
        }
        // 26 — [method]adapter.get-features(self) -> list<feature-name>
        //
        // v0.8 additive. Callers walk this list to decide which
        // features to include in device-descriptor.required-features.
        //
        // browser:webgpu@0.9.0 declares `feature-name` as an ENUM
        // (was `string` in the initial v0.8 draft — the enum shape
        // landed with browser-wit `3d05984`).  Emit `val.enum(name,
        // ordinal)` — the ordinal comes from `WEBGPU_FEATURE_NAMES`
        // and matches the composed guest's declared enum case
        // order.  Unknown feature strings from the browser are
        // silently dropped (older browsers return legacy
        // extension names the WIT enum doesn't cover).
        case 26: {
          const adapter = handles.get(args[0]?.val >>> 0);
          const features = impls.Adapter.getFeatures(adapter);
          const cases = features
            .map((s) => {
              const idx = WEBGPU_FEATURE_NAMES.indexOf(String(s));
              return idx >= 0 ? val.enum(String(s), idx) : null;
            })
            .filter((v) => v !== null);
          return encodeFrame([val.list(cases)]);
        }
        // 27 — [method]adapter.has-feature(self, feature: string) -> bool
        case 27: {
          const adapter = handles.get(args[0]?.val >>> 0);
          const feature = String(args[1]?.val ?? '');
          const has = impls.Adapter.hasFeature(adapter, feature);
          return encodeFrame([val.bool(has)]);
        }
        // 28 — [method]device.get-limits(self) -> limits
        //
        // v0.8 additive. Same shape as adapter.get-limits — returns
        // the limits the device was actually created with.
        case 28: {
          const device = handles.get(args[0]?.val >>> 0);
          const witLimits = impls.Device.getLimits(device);
          return encodeFrame([encodeLimitsRecord(witLimits)]);
        }
        // 29 — [method]device.create-query-set(self,
        //      desc: query-set-descriptor)
        //      -> result<own<query-set>, gpu-error>
        //
        // v0.8 additive. Descriptor is `{%type, count}` where %type
        // is the `query-type` enum (occlusion | timestamp).
        case 29: {
          const device = handles.get(args[0]?.val >>> 0);
          const descVal = args[1];
          const typeField = recordField(descVal, '%type') ?? recordField(descVal, 'type');
          const { tag: typeTag } = unwrapVariant(typeField);
          const type = typeTag ?? 'occlusion';
          const count = recordField(descVal, 'count')?.val >>> 0;
          const r = impls.Device.createQuerySet(device, { type, count });
          if (r.tag !== 'ok') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }
        // 30 — [method]command-encoder.resolve-query-set(self,
        //      query-set: borrow<query-set>, first-query: u32,
        //      query-count: u32, destination: borrow<buffer>,
        //      destination-offset: u64) -> ()  (no result wrap)
        case 30: {
          const encoder = handles.get(args[0]?.val >>> 0);
          const querySet = handles.get(args[1]?.val >>> 0);
          const firstQuery = args[2]?.val >>> 0;
          const queryCount = args[3]?.val >>> 0;
          const destination = handles.get(args[4]?.val >>> 0);
          const destinationOffset = args[5]?.val ?? 0n;
          impls.CommandEncoder.resolveQuerySet(
            encoder, querySet, firstQuery, queryCount,
            destination, destinationOffset,
          );
          return encodeFrame([]);
        }
        // 31 — [method]query-set.%type(self) -> query-type
        //
        // v0.8 additive. Returns the enum arm string; wire it as an
        // enum value with case-index derived from the query-type
        // declaration order (0 = occlusion, 1 = timestamp).
        case 31: {
          const querySet = handles.get(args[0]?.val >>> 0);
          const type = impls.QuerySet.type(querySet);
          const CASE_INDEX = { occlusion: 0, timestamp: 1 };
          const idx = type in CASE_INDEX ? CASE_INDEX[type] : 0;
          const name = type in CASE_INDEX ? type : 'occlusion';
          return encodeFrame([{ tag: 'enum', val: { case: name, caseIndex: idx } }]);
        }
        // 32 — [method]query-set.count(self) -> u32
        case 32: {
          const querySet = handles.get(args[0]?.val >>> 0);
          return encodeFrame([val.u32(impls.QuerySet.count(querySet))]);
        }
        // 33 — [method]query-set.destroy(self) -> ()
        case 33: {
          const querySet = handles.get(args[0]?.val >>> 0);
          impls.QuerySet.destroy(querySet);
          return encodeFrame([]);
        }
        // 34 — [method]mapped-range.write(self: borrow<mapped-range>,
        //      offset: u64, data: list<u8>) -> result<_, gpu-error>
        //
        // ExecuTorch-only addition. Peer's wasi-dawn-shim uses this to
        // seed input tensors into a mapped GPU buffer at creation time
        // (mapped-at-creation: true → get-mapped-range → write → unmap).
        // TVM stages inputs via `queue-write-buffer` instead; the ORT-
        // wasm producer doesn't call this path either.
        case 34: {
          const mr = handles.get(args[0]?.val >>> 0);
          const offset = args[1]?.val ?? 0n;
          const data = coerceListU8(args[2]?.val);
          const r = impls.MappedRange.write(mr, offset, data);
          if (r && r.tag === 'err') {
            return encodeFrame([val.err(toWebGpuErrPayload(r.val))]);
          }
          return encodeFrame([val.ok(null)]);
        }
        // 35 — [method]adapter.info(self) -> adapter-info
        //
        // v0.8-shape name.  v0.9 expanded the record with backend-type
        // / adapter-type / vendor-id / device-id — encodeAdapterInfo
        // populates them (spec-default `unknown` / 0 when the host
        // doesn't advertise).  See browser-wit's rebinding note on
        // `record adapter-info`.
        case 35: {
          const adapter = handles.get(args[0]?.val >>> 0);
          const witInfo = impls.Adapter.info(adapter);
          return encodeFrame([encodeAdapterInfo(witInfo)]);
        }
        // 36 — [method]adapter.get-info(self) -> adapter-info
        //
        // v0.9 additive — getter-form alias of adapter.info().  Same
        // return shape; dispatches to the JS-side `getInfo` impl
        // (delegates to `info` unless the caller overrides).
        case 36: {
          const adapter = handles.get(args[0]?.val >>> 0);
          const witInfo = impls.Adapter.getInfo(adapter);
          return encodeFrame([encodeAdapterInfo(witInfo)]);
        }
        // v0.9 additive — dispatch-compute-one fused-crossing shortcut.
        // Server-side equivalent of the eight-verb dispatch sequence.
        // Adopted by ORT-wasm fork + TVM's tvm-rt-wasm accelerator's
        // unbatched dispatch path; wgpu-native amortises the per-verb
        // setup across the fused pattern (5× native win on ORT-wasm's
        // MobileNetV2 warm p50).
        case 37: {
          const device = handles.get(args[0]?.val >>> 0);
          const pipeline = handles.get(args[1]?.val >>> 0);
          const bindGroup = handles.get(args[2]?.val >>> 0);
          const x = args[3]?.val >>> 0;
          const y = args[4]?.val >>> 0;
          const z = args[5]?.val >>> 0;
          const enc = impls.Device.createCommandEncoder(device);
          const pass = impls.CommandEncoder.beginComputePass(enc);
          impls.ComputePassEncoder.setPipeline(pass, pipeline);
          impls.ComputePassEncoder.setBindGroup(pass, 0, bindGroup, []);
          impls.ComputePassEncoder.dispatchWorkgroups(pass, x, y, z);
          impls.ComputePassEncoder.end(pass);
          const cb = impls.CommandEncoder.finish(enc);
          impls.Device.submit(device, [cb]);
          return encodeFrame([]);
        }
        // v0.9 additive — per-pass fused-crossing shortcut. Fuses the
        // inner set-pipeline + set-bind-group(0, group, []) +
        // dispatch-workgroups triple. Targets runtimes (ExecuTorch,
        // LiteRT) that already amortize encoder+pass+submit across
        // many dispatches per warm inference. See the
        // WEBGPU_CANONICAL_INDEX entry for the design rationale.
        case 38: {
          const pass = handles.get(args[0]?.val >>> 0);
          const pipeline = handles.get(args[1]?.val >>> 0);
          const bindGroup = handles.get(args[2]?.val >>> 0);
          const x = args[3]?.val >>> 0;
          const y = args[4]?.val >>> 0;
          const z = args[5]?.val >>> 0;
          impls.ComputePassEncoder.dispatchConfigured(pass, pipeline, bindGroup, x, y, z);
          return encodeFrame([]);
        }
        default:
          throw new Error(
            `browser:webgpu/gpu@0.9.0: no router case for canonical index `
            + `${canonicalIdx} (method '${methodName}', wire slot ${funcIdx})`,
          );
      }
    } catch (e) {
      return errFrame(e);
    }
  };
}

// ── Pipeline ─────────────────────────────────────────────────────────

const _config = {
  /** FS provider satisfying the wasip2:host/primitives fs-* leaves.
   *  See `wasi-fs-impl.js`. `null` → the null provider (no preopens). */
  fsProvider: null,
  /** Interface names to SKIP from the import spec. Populated by
   *  `configureRuntimePipeline({ skipInterfaces: [...] })`. Used by the
   *  M13.7 tvm-wasm variant test to skip the host:onnx-runtime provider
   *  because the tvm-wasm composed component has that import satisfied
   *  by the plugged-in tvm-runtime-component. */
  skipInterfaces: [],
  /** M14 `browser:webgpu/gpu@0.9.0` provider. A `WebGpuHost` instance
   *  built via `createWebGpuHostImpl` in `webgpu-host-impl.js`. The
   *  router that wires this into `buildImportSpec` lands in 14.9 (once
   *  the tvm-webgpu composed component's WIT-import ordering is known
   *  from `wasm-tools component wit`). For now the option is accepted +
   *  stashed so tests can construct the provider ahead of that wiring;
   *  M14 sub-task 14.5's toy WebGPU test drives the provider through
   *  its impls shape directly, bypassing the router entirely. */
  webgpuProvider: null,
  /** Which browser:webgpu/gpu@0.9.0 wire-order variant the composed
   *  artefact was linked against. Selects the NAMES table + numFuncs
   *  passed to `wasmcm_register_host_provider`. See the two NAMES
   *  tables above for the difference; the wrong choice traps at
   *  `wasmcm_instantiate_with_imports_v2` with a `func_idx exceeds
   *  the HostCallback's declared num_funcs` or a canonical-ABI
   *  type-mismatch on the first crossing.
   *
   *  Values:
   *    - 'tvm-batched' (default): 23 slots, batched
   *      `create-compute-pipelines-async` at slot 9. Matches every
   *      `inflect.runtime.tvm-webgpu*` composed artefact.
   *    - 'ort': 24 slots, single-item `create-compute-pipeline`
   *      + `on-submitted-work-done`. Matches
   *      `wasi-nn-ort-smoke.runtime.wasm`.
   *    - 'executorch': 26 slots, single-item `create-compute-pipeline`
   *      + v0.8 additive introspection (adapter/device get-limits,
   *      adapter.has-feature) + `mapped-range.write`. Matches
   *      `smoke-executorch.runtime.wasm` (peer's Lane-C wasi-dawn-shim
   *      driving the WebGPU delegate). */
  webgpuVariant: 'tvm-batched',
  /** Override the composed-component URL fetched by bootRuntimePipeline.
   *  Default (null) → the built-in /runtime/inflect.runtime.wasm which
   *  every panel + test used before Item 2 landed. Set to
   *  /runtime/smoke-executorch.runtime.wasm to drive the ExecuTorch
   *  browser-tab smoke; leave null everywhere else. */
  composedUrl: null,
  /** argv passthrough for the wasip2:host/primitives args-* handlers.
   *  Populated by `configureRuntimePipeline({ args: [...] })`. Consumed
   *  by composed components that export wasi:cli/run and read argv
   *  in main (e.g. peer's ExecuTorch smoke uses argv[1] to locate
   *  the .pte file). Null → args-count returns 0 (default). */
  args: null,
  /** Which wasip2:host/primitives@0.1.0 wire-order variant the
   *  composed artefact was linked against. Selects the NAMES table +
   *  numFuncs passed to `wasmcm_register_host_provider`.
   *
   *  Values:
   *    - 'v1' (default): 19 slots. Every adopt-mode artefact composed
   *      against a wasi-rs shim stack PRIOR to `0b84d72`
   *      (feat/fs-pread-positional-read). Includes every
   *      `inflect.runtime.*.wasm` and `wasi-nn-*.runtime.wasm` currently
   *      on disk under `web/public/runtime/`.
   *    - 'v2': 21 slots. Adds `fs-pread` + `fs-pwrite` at slots 5-6,
   *      shifting `args-count` from 5 → 7 and every subsequent slot
   *      by +2. Used by `smoke-executorch.runtime.wasm` (Item 2 landing);
   *      other adopt artefacts will move to v2 as they are recomposed.
   *      Set this when the composed artefact under test declares
   *      21 primitives in its outer instance-type. Inspect via
   *      `wasm-tools print <composed.wasm>` and read the
   *      `(export (;N;) "<name>" (func ...))` order under the
   *      wasip2:host/primitives@0.1.0 outer type. */
  primitivesVariant: 'v1',
  /** m5.6 Step 8b — `host:artifact-service/service@0.2.1` backend.
   *  Accepts either:
   *    - a `HostArtifactServiceBackend` (a `createFetchBackend(...)` return
   *      value from `artifact-service-impl.js`), or
   *    - an already-constructed `ArtifactServiceImpl` (a
   *      `createArtifactServiceImpl(backend)` return value), or
   *    - `null` (default) — the spec entry is omitted so composed
   *      artifacts that DON'T import the interface still boot.
   *  Only composed .wasm artifacts declaring
   *  `import host:artifact-service/service@0.2.1` need this; today
   *  every adopt-mode artifact on disk under `web/public/runtime/`
   *  was composed BEFORE that import landed, so leave null for
   *  those. Wire an actual backend when the composed artifact under
   *  test declares the import (inspect with `wasm-tools print`). */
  artifactServiceBackend: null,
  /** wasmos:image/image@0.1.0 backend selector.
   *
   *    - `true` — enable the sharp-backed Node router. Composed
   *      artifacts that import `wasmos:image/{image,types}@0.1.0`
   *      (e.g. `wasi-nn-image-classify-*-composed.wasm`) need this
   *      wired.
   *    - `false` / `null` (default) — spec entry omitted so composed
   *      artifacts that don't declare the import still boot cleanly.
   */
  wasmosImageEnabled: false,
  /**
   * xet-wasm cognition-model-component grew wasi:http/types +
   * wasi:http/outgoing-handler imports. Composed artifacts that
   * wac-plug it need these interfaces registered on the wasmcm-
   * runtime or instantiate traps.
   *
   * Values:
   *   - `true` — register both wasi:http interfaces with scaffold
   *     routers. Instantiate succeeds; any guest CALL to
   *     wasi:http.* throws (see wasi-http-impl.js).
   *   - `false` / `null` (default) — spec entries omitted so
   *     composed artifacts that don't import wasi:http still boot
   *     cleanly.
   */
  wasiHttpEnabled: false,
  /**
   * When true AND `fsProvider` is configured, register real routers
   * for wasi:filesystem/{types,preopens}@0.2.3 backed by the
   * fsProvider (see wasi-fs-impl-p23.js).
   *
   * When false (default), those interfaces get trap-routers so
   * instantiation succeeds but any actual filesystem call raises.
   *
   * Used by the wasi-nn-image-classify-litert row and any future
   * row that leaves wasi:filesystem imports open at the outer
   * world (per slice-3 preserve-open resolution in the wasmos
   * native composer).
   */
  wasiFilesystemEnabled: false,
};

/**
 * Configure the adopt pipeline before the first `synthesize()` call.
 * Idempotent; last call wins until the pipeline boots.
 */
export function configureRuntimePipeline(opts = {}) {
  if (opts.fsProvider !== undefined) _config.fsProvider = opts.fsProvider;
  if (opts.skipInterfaces !== undefined) _config.skipInterfaces = opts.skipInterfaces;
  if (opts.webgpuProvider !== undefined) _config.webgpuProvider = opts.webgpuProvider;
  if (opts.webgpuVariant !== undefined) {
    const known = new Set(['tvm-batched', 'ort', 'executorch']);
    if (!known.has(opts.webgpuVariant)) {
      throw new Error(
        `configureRuntimePipeline: webgpuVariant must be one of `
        + `'tvm-batched', 'ort', 'executorch'; `
        + `got ${JSON.stringify(opts.webgpuVariant)}`,
      );
    }
    _config.webgpuVariant = opts.webgpuVariant;
  }
  if (opts.args !== undefined) {
    if (opts.args !== null && !Array.isArray(opts.args)) {
      throw new Error('configureRuntimePipeline: args must be an array of strings (or null)');
    }
    _config.args = opts.args;
  }
  if (opts.composedUrl !== undefined) {
    if (opts.composedUrl !== null && typeof opts.composedUrl !== 'string') {
      throw new Error('configureRuntimePipeline: composedUrl must be a string or null');
    }
    _config.composedUrl = opts.composedUrl;
  }
  if (opts.primitivesVariant !== undefined) {
    const known = new Set(['v1', 'v2']);
    if (!known.has(opts.primitivesVariant)) {
      throw new Error(
        `configureRuntimePipeline: primitivesVariant must be one of `
        + `'v1', 'v2'; got ${JSON.stringify(opts.primitivesVariant)}`,
      );
    }
    _config.primitivesVariant = opts.primitivesVariant;
  }
  if (opts.primitivesNames !== undefined) {
    if (!Array.isArray(opts.primitivesNames) || opts.primitivesNames.some((n) => typeof n !== 'string')) {
      throw new Error(
        'configureRuntimePipeline: primitivesNames must be an array of strings',
      );
    }
    _config.primitivesNames = opts.primitivesNames;
  }
  if (opts.webgpuNames !== undefined) {
    if (!Array.isArray(opts.webgpuNames) || opts.webgpuNames.some((n) => typeof n !== 'string')) {
      throw new Error(
        'configureRuntimePipeline: webgpuNames must be an array of strings',
      );
    }
    _config.webgpuNames = opts.webgpuNames;
  }
  if (opts.artifactServiceBackend !== undefined) {
    _config.artifactServiceBackend = opts.artifactServiceBackend;
  }
  if (opts.wasmosImageEnabled !== undefined) {
    _config.wasmosImageEnabled = Boolean(opts.wasmosImageEnabled);
  }
  if (opts.wasiHttpEnabled !== undefined) {
    _config.wasiHttpEnabled = Boolean(opts.wasiHttpEnabled);
  }
  if (opts.wasiTrapUnpluggedImports !== undefined) {
    _config.wasiTrapUnpluggedImports = Boolean(opts.wasiTrapUnpluggedImports);
  }
  if (opts.wasiFilesystemEnabled !== undefined) {
    _config.wasiFilesystemEnabled = Boolean(opts.wasiFilesystemEnabled);
  }
}

/**
 * Resolve the configured `artifactServiceBackend` into the
 * `ArtifactServiceImpl` shape `makeArtifactServiceRouter` expects.
 * Callers may hand in either a raw backend (needs wrapping) or an
 * already-constructed impl (pass-through). Detection: an impl has
 * `Artifact`, a backend has `read` + `lookup` but no `Artifact`.
 */
function _resolveArtifactServiceImpl(backendOrImpl) {
  if (!backendOrImpl) return null;
  if (typeof backendOrImpl.Artifact === 'function') return backendOrImpl;
  return createArtifactServiceImpl(backendOrImpl);
}

function buildImportSpec() {
  // Precedence: an explicit `primitivesNames` array wins over the
  // named variant.  Composed guests whose declared
  // `wasip2:host/primitives@0.1.0` WIT ordering diverges from
  // PRIMITIVES_NAMES_V1/V2 supply their own ordering here so the
  // index-based dispatch table (`NAMES[funcIdx]` at speech.js:668)
  // resolves the correct handler name.
  //
  // Motivating case (2026-09-18): the executorch-webgpu composed
  // guest, rebuilt through cognitionc + wasmos-compose after
  // 2026-09-14's wac_mini vendor + b62e91f5's pass-4 multi-source
  // explicit_exports, declares primitives in the WIT order
  // [fs-open, fs-close, fs-stat, fs-preopen-count, ...] rather
  // than the LEGACY order PRIMITIVES_NAMES_V2 uses.  Without an
  // override, `func_idx=3` routes to `handlers['fs-read']` (V2's
  // idx 3) whose `-> result<list<u8>, host-error>` return trips
  // wasm-cm's canon-lower against the plan's `LeafKind::U32` for
  // fs-preopen-count.  Full analysis in memory
  // `cognitionc-wac-mini-string-forms`.
  const primitivesNames = Array.isArray(_config.primitivesNames)
    ? _config.primitivesNames
    : (_config.primitivesVariant === 'v2'
      ? PRIMITIVES_NAMES_V2
      : PRIMITIVES_NAMES_V1);
  const all = [
    {
      interfaceName: 'wasip2:host/primitives@0.1.0',
      numFuncs: primitivesNames.length,
      makeRouter: () => makePrimitivesRouter(_config.fsProvider ?? undefined, _config.args ?? null, primitivesNames),
    },
    { interfaceName: 'wasi:cli/terminal-input@0.2.3', numFuncs: TERMINAL_NULL_NUM_FUNCS, makeRouter: () => makeTerminalNullRouter('wasi:cli/terminal-input@0.2.3') },
    { interfaceName: 'wasi:cli/terminal-output@0.2.3', numFuncs: TERMINAL_NULL_NUM_FUNCS, makeRouter: () => makeTerminalNullRouter('wasi:cli/terminal-output@0.2.3') },
    { interfaceName: 'wasi:cli/terminal-stdin@0.2.3', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
    { interfaceName: 'wasi:cli/terminal-stdout@0.2.3', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
    { interfaceName: 'wasi:cli/terminal-stderr@0.2.3', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
    // 2026-09-27: wasi @0.2.12 aliases.  Composed artifacts run
    // through wasmcm-transpile emit imports at @0.2.12 (via the
    // wasi-preview1-component-adapter-provider 46.0.1 recipe).  The
    // routers themselves are functionally identical between @0.2.3
    // and @0.2.12 — only the interface-name lookup key differs —
    // so register both to keep old + new artifacts both working
    // without a full string-swap across every wasi:* mention.
    { interfaceName: 'wasi:cli/terminal-input@0.2.12', numFuncs: TERMINAL_NULL_NUM_FUNCS, makeRouter: () => makeTerminalNullRouter('wasi:cli/terminal-input@0.2.12') },
    { interfaceName: 'wasi:cli/terminal-output@0.2.12', numFuncs: TERMINAL_NULL_NUM_FUNCS, makeRouter: () => makeTerminalNullRouter('wasi:cli/terminal-output@0.2.12') },
    { interfaceName: 'wasi:cli/terminal-stdin@0.2.12', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
    { interfaceName: 'wasi:cli/terminal-stdout@0.2.12', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
    { interfaceName: 'wasi:cli/terminal-stderr@0.2.12', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
    { interfaceName: 'host:onnx-runtime/runtime@0.1.0', numFuncs: ORT_NUM_FUNCS, makeRouter: makeOnnxRuntimeRouter },
  ];
  // M14.9 — attach the browser:webgpu router only when a WebGpuHost is
  // configured. The composed component's `wasmcm_register_host_provider`
  // call is skipped otherwise (matches how skipInterfaces gates ORT for
  // the tvm-wasm variant).
  //
  // M15.7b: renamed from host:webgpu/webgpu@0.1.0 → browser:webgpu/gpu@0.9.0.
  // The sibling `browser:webgpu/types@0.9.0` interface is pure typedefs
  // (variants/enums/records — no `func()` declarations) BUT the
  // wasmcm-runtime still requires an import registration for it (verified
  // by the "component-level import 'browser:webgpu/types@0.9.0' was not
  // satisfied by the caller" trap when omitted). Register it with a
  // 0-func null router — same pattern as wasi:cli/terminal-input/output.
  if (_config.webgpuProvider) {
    let webgpuNames;
    if (Array.isArray(_config.webgpuNames)) {
      // Explicit override — same escape hatch as `primitivesNames`
      // for composed guests whose browser:webgpu WIT ordering
      // diverges from any of the built-in variants.
      webgpuNames = _config.webgpuNames;
    } else {
      switch (_config.webgpuVariant) {
        case 'ort':        webgpuNames = WEBGPU_NAMES_ORT; break;
        case 'executorch': webgpuNames = WEBGPU_NAMES_EXECUTORCH; break;
        default:           webgpuNames = WEBGPU_NAMES_TVM_BATCHED; break;
      }
    }
    all.push({
      interfaceName: 'browser:webgpu/types@0.9.0',
      numFuncs: 0,
      makeRouter: () => makeTerminalNullRouter('browser:webgpu/types@0.9.0'),
    });
    all.push({
      interfaceName: 'browser:webgpu/gpu@0.9.0',
      numFuncs: webgpuNames.length,
      makeRouter: () => makeWebGpuRuntimeRouter(_config.webgpuProvider, { names: webgpuNames }),
    });
  }
  // m5.6 Step 8b — `host:artifact-service/service@0.2.1` spec entry.
  // Conditional-on-configured-backend so composed artifacts that
  // predate the import still boot. Wire ordering: WIT declaration
  // order (4 funcs, see ARTIFACT_SERVICE_NAMES_V1 in
  // artifact-service-impl.js). If a future composed artifact strips
  // funcs under LTO, pass a `names: [...]` override through the
  // impl-side `configureRuntimePipeline({ artifactServiceBackend: ... })`
  // — the router dispatches by NAME so the wire ordering is a
  // one-line table change.
  const artifactImpl = _resolveArtifactServiceImpl(_config.artifactServiceBackend);
  if (artifactImpl) {
    all.push({
      interfaceName: 'host:artifact-service/service@0.2.1',
      numFuncs: ARTIFACT_SERVICE_NUM_FUNCS,
      makeRouter: () => makeArtifactServiceRouter(artifactImpl),
    });
  }
  // wasmos:image/{image,types}@0.1.0 — the image-preprocessing
  // primitive. Wired for composed artifacts that import it (e.g.
  // `wasi-nn-image-classify-*-composed.wasm` from
  // `compose-wasi-nn-image-classify-litert.sh`). The `types`
  // interface has zero funcs but still needs registration or the
  // wasmcm-runtime traps at instantiate; matches the
  // `browser:webgpu/types@0.9.0` null-router pattern.
  if (_config.wasmosImageEnabled) {
    all.push({
      interfaceName: 'wasmos:image/types@0.1.0',
      numFuncs: 0,
      makeRouter: () => makeTerminalNullRouter('wasmos:image/types@0.1.0'),
    });
    all.push({
      interfaceName: 'wasmos:image/image@0.1.0',
      numFuncs: WASMOS_IMAGE_NUM_FUNCS,
      makeRouter: () => makeWasmosImageRouter(),
    });
  }
  // tegmentum:cognition-model-store/types@0.1.0 — types-only interface
  // (0 funcs, mirrors browser:webgpu/types + wasi:cli/terminal-input).
  // Composed artifacts that plug cognition-model-component get its
  // `/store@0.1.0` interface fused, but the `/types@0.1.0` interface
  // stays as a component-level import (typedefs, no dispatch surface).
  // Register a null router so wasmcm_instantiate_with_imports_v2
  // doesn't trap with "not satisfied by the caller".
  if (_config.wasiHttpEnabled || _config.wasmosImageEnabled) {
    all.push({
      interfaceName: 'tegmentum:cognition-model-store/types@0.1.0',
      numFuncs: 0,
      makeRouter: () => makeTerminalNullRouter('tegmentum:cognition-model-store/types@0.1.0'),
    });
  }
  // Plan-v1 composition (task #1163) cannot plug wasi_stack into
  // components whose WITs transitively reference wasi:io/streams via
  // wasi:http/types (task #1169 — wac-graph rejects the ResourceId
  // divergence at post-encode validation). The composed .wasm then
  // has open wasi:*@0.2.3 imports from cognition-model-component
  // that wasi_stack normally would have swallowed. Register trap-
  // routers so instantiation succeeds; these interfaces aren't
  // called on the bench path (fixture is loaded from a preopen dir,
  // not fetched over the CAS/HTTP surface).
  if (_config.wasiTrapUnpluggedImports) {
    // Only interfaces the composed .wasm actually declares as
    // imports — the wasmcm loader rejects a caller-supplied
    // interface that doesn't match any declared import.
    // After the plan-v1 migration (task #1164), image-classify-litert
    // skips the wasi_stack plug entirely (see compose-runtime.sh
    // — #1169 workaround), so more wasi:* interfaces land here.
    // wasi:cli/environment gets a real empty-return router — the
    // model-load path touches get-environment even on preopen
    // fixtures, and a trap-router breaks classify().
    // The composed component only declares two of the three
    // wasi:cli/environment funcs (LTO-dropped initial-cwd) —
    // numFuncs must match the .wasm's declared arity.
    all.push({
      interfaceName: 'wasi:cli/environment@0.2.3',
      numFuncs: 2,
      makeRouter: makeWasiCliEnvironmentEmptyRouter,
    });
    // Real routers for clocks — LiteRT inference calls now/resolution
    // during model load.
    all.push({
      interfaceName: 'wasi:clocks/monotonic-clock@0.2.3',
      numFuncs: 3,
      makeRouter: makeWasiMonotonicClockRouter,
    });
    all.push({
      interfaceName: 'wasi:clocks/wall-clock@0.2.3',
      numFuncs: 2,
      makeRouter: makeWasiWallClockRouter,
    });
    // stdin/stdout/stderr return an input-stream / output-stream
    // resource handle. LiteRT's tflite log path calls get-stderr
    // → write on model load. Wire them to non-fatal resource
    // handles; the handle is registered as a wasi:io/streams
    // resource that ignores writes.
    all.push({
      interfaceName: 'wasi:cli/stdin@0.2.3',
      numFuncs: 1,
      makeRouter: () => (funcIdx) => {
        if (funcIdx === 0) return encodeFrame([val.own(0)]);
        throw new Error(`wasi:cli/stdin@0.2.3: no function at slot ${funcIdx}`);
      },
    });
    all.push({
      interfaceName: 'wasi:cli/stdout@0.2.3',
      numFuncs: 1,
      makeRouter: () => (funcIdx) => {
        if (funcIdx === 0) return encodeFrame([val.own(0)]);
        throw new Error(`wasi:cli/stdout@0.2.3: no function at slot ${funcIdx}`);
      },
    });
    all.push({
      interfaceName: 'wasi:cli/stderr@0.2.3',
      numFuncs: 1,
      makeRouter: () => (funcIdx) => {
        if (funcIdx === 0) return encodeFrame([val.own(0)]);
        throw new Error(`wasi:cli/stderr@0.2.3: no function at slot ${funcIdx}`);
      },
    });
    // Filesystem — real routers when a fsProvider is configured
    // (see wasi-fs-impl-p23.js). Otherwise fall back to trap-routers
    // so instantiation still succeeds when the guest doesn't call
    // filesystem paths.
    if (_config.wasiFilesystemEnabled && _config.fsProvider) {
      all.push({
        interfaceName: 'wasi:filesystem/types@0.2.3',
        numFuncs: 16,
        makeRouter: () => makeWasiFilesystemTypesRouter(_config.fsProvider),
      });
      all.push({
        interfaceName: 'wasi:filesystem/preopens@0.2.3',
        numFuncs: 1,
        makeRouter: () => makeWasiFilesystemPreopensRouter(_config.fsProvider),
      });
    } else {
      // Composed .wasm's outer-world wasi:filesystem/types type
      // declares 16 funcs (verified via wasm-tools print type 18
      // dump on wasi-nn-image-classify-litert.runtime.wasm).
      const fsTraps = [
        ['wasi:filesystem/types@0.2.3', 16],
        ['wasi:filesystem/preopens@0.2.3', 1],
      ];
      for (const [name, numFuncs] of fsTraps) {
        all.push({
          interfaceName: name,
          numFuncs,
          makeRouter: () => makeTerminalNullRouter(name),
        });
      }
    }
    // wasi:random/random — real router (LiteRT calls
    // get-random-bytes during model init).
    all.push({
      interfaceName: 'wasi:random/random@0.2.3',
      numFuncs: WASI_RANDOM_NUM_FUNCS,
      makeRouter: makeWasiRandomRouter,
    });
    const wasiTraps = [
      ['wasi:cli/exit@0.2.3', 1],
    ];
    for (const [name, numFuncs] of wasiTraps) {
      all.push({
        interfaceName: name,
        numFuncs,
        makeRouter: () => makeTerminalNullRouter(name),
      });
    }
  }
  // wasi:http + wasi:io — cognition-model-component (from xet-wasm)
  // imports wasi:http/types + wasi:http/outgoing-handler for
  // guest-side HTTP fetching, plus wasi:io/{poll,error,streams} for
  // the response-body plumbing. Full live impl: handle() fires a
  // sync XHR; the response body is exposed to the guest as an
  // in-memory input-stream. See web/src/runtime/wasi-http-impl.js and
  // web/src/runtime/wasi-io-impl.js.
  if (_config.wasiHttpEnabled) {
    all.push({
      interfaceName: WASI_IO_POLL_INTERFACE,
      numFuncs: WASI_IO_POLL_NUM_FUNCS,
      makeRouter: () => makeWasiIoPollRouter(),
    });
    all.push({
      interfaceName: WASI_IO_ERROR_INTERFACE,
      numFuncs: WASI_IO_ERROR_NUM_FUNCS,
      makeRouter: () => makeWasiIoErrorRouter(),
    });
    all.push({
      interfaceName: WASI_IO_STREAMS_INTERFACE,
      numFuncs: WASI_IO_STREAMS_NUM_FUNCS,
      makeRouter: () => makeWasiIoStreamsRouter(
        _config.wasiFilesystemEnabled
          ? { names: STREAMS_NAMES_OUTPUT_FIRST }
          : undefined,
      ),
    });
    all.push({
      interfaceName: WASI_HTTP_TYPES_INTERFACE,
      numFuncs: WASI_HTTP_TYPES_NUM_FUNCS,
      makeRouter: () => makeHttpTypesRouter(),
    });
    all.push({
      interfaceName: WASI_HTTP_OUTGOING_HANDLER_INTERFACE,
      numFuncs: WASI_HTTP_OUTGOING_HANDLER_NUM_FUNCS,
      makeRouter: () => makeHttpOutgoingHandlerRouter(),
    });
  }
  const skip = new Set(_config.skipInterfaces || []);
  return all.filter((spec) => !skip.has(spec.interfaceName));
}

let _cached = null;

// Module-scoped invoker — buildImportSpec closes over `_config`, so
// the same invoker instance serves every subsequent boot with the
// live config.  `configureRuntimePipeline` clears `_cached` when a
// config change should force a fresh boot; the invoker's WeakMap
// then misses on the new composedBytes and rebuilds.
//
// encodeArgs / decodeResult are identity fns because callers (like
// `synthesize`) already produce a wasmos-browser frame via
// encodeFrame and want the raw response frame back to decode
// themselves — the invoker owns the boot + call substrate, not the
// WIT-verb-shape codec.
const _invoker = new WasmosBrowserInvoker({
  wasmosBrowser,
  runtimeGuestUrl: RUNTIME_GUEST_URL,
  buildImportRouters: () => buildImportSpec(),
  encodeArgs: (frame) => frame,
  decodeResult: (frame) => frame,
  beforeParseComponent: (driver) => {
    // R3-Lower B1.4 (ADR-009 Phase 2) — mint-time A/B knob for the
    // MarshalPlan fast path on canon-lower trampolines. When
    // `INFLECT_MARSHAL_PLAN_DISABLED=1` is set in the environment
    // (Node bench + test lane), toggle the plan OFF before
    // `instantiateWithImports` so every trampoline this instance
    // mints takes the interpreter fallback. The delta config-A -
    // config-B on the warm inference median is the isolated
    // R3-Lower win — see
    // `docs/wasmcm-interpreter-replacement-plan.md` §5.5.
    //
    // Runtime-guest exposes the extern as
    // `wasmcm_set_marshal_plan_enabled` (raw-extern C ABI, wraps
    // `Runtime::set_marshal_plan_enabled`). Only present in
    // binaries built from wasm-cm >= fb14902 (B1.4). Older binaries
    // silently no-op the toggle — check for the export before
    // calling so a stale-pin bench doesn't crash with "undefined is
    // not a function".
    const planToggle = typeof process !== 'undefined'
      && process.env
      && process.env.INFLECT_MARSHAL_PLAN_DISABLED === '1';
    if (!planToggle) return;
    const setter = driver.ex.wasmcm_set_marshal_plan_enabled;
    if (typeof setter === 'function') {
      setter(0);
    } else {
      // eslint-disable-next-line no-console
      console.warn(
        'INFLECT_MARSHAL_PLAN_DISABLED=1 requested but runtime-guest '
          + 'does not export wasmcm_set_marshal_plan_enabled — the pinned '
          + 'binary predates R3-Lower B1.4. Bump the vendored-binaries '
          + 'manifest to a wasm-cm SHA >= fb14902.',
      );
    }
  },
});

/**
 * Boot the runtime-guest, parse the composed Inflect wasm, and
 * instantiate it with all provider imports satisfied.  Delegates
 * the boot ceremony to @tegmentum/cognition's WasmosBrowserInvoker
 * (see `packages/cognition/src/invoker.mjs`).  Per-CMP wiring
 * (buildImportSpec, marshal-plan toggle) still lives here because
 * it's inflect-specific; the invoker owns the boot substrate.
 *
 * Yields progress callbacks so the panel can surface each stage.
 */
export async function bootRuntimePipeline(onProgress = () => {}) {
  if (_cached) return _cached;

  onProgress('fetch composed component');
  const composedUrl = _config.composedUrl ?? COMPOSED_URL;
  const compResp = await fetch(composedUrl);
  if (!compResp.ok) {
    throw new Error(`fetch ${composedUrl} failed: ${compResp.status}`);
  }
  const compBytes = new Uint8Array(await compResp.arrayBuffer());

  onProgress('boot + instantiate through WasmosBrowserInvoker');
  const boot = await _invoker.warmup(compBytes);

  _cached = {
    boot,
    componentHandle: boot.componentHandle,
    instanceHandle: boot.instanceHandle,
    composedBytes: compBytes,
  };
  return _cached;
}

/**
 * R3-Lower B1.4 (ADR-009 Phase 2) — read the MarshalPlan trampoline
 * observability counters exposed by wasm-cm >= fb14902. Returns
 * `{ used, fallback }` when the runtime-guest binary carries the
 * externs; returns `null` when the pinned binary predates B1.4.
 *
 * G13 discipline: bench harnesses read these before + after a
 * workload iteration to prove the fast path fired on cognition's
 * real WIT shapes (browser:webgpu@0.9.0, wasi-nn provider
 * callbacks) — not just on the synthetic shapes the wasm-cm test
 * suite exercises. A non-zero `used` delta = plan fired; without
 * that gate the A/B measurement is unattributable.
 */
export function readMarshalPlanCounters(boot) {
  const usedFn = boot?.driver?.ex?.wasmcm_trampoline_plan_used_count;
  const fallbackFn = boot?.driver?.ex?.wasmcm_trampoline_plan_fallback_count;
  if (typeof usedFn !== 'function' || typeof fallbackFn !== 'function') {
    return null;
  }
  return {
    used: usedFn() >>> 0,
    fallback: fallbackFn() >>> 0,
  };
}

/**
 * Pre-warm ORT sessions for every `.onnx` file the configured FS
 * provider exposes. Populates the cache in `onnx-runtime-impl.js` so
 * the sync `Session.load(bytes)` inside the wasm call chain resolves
 * by content-fingerprint lookup.
 */
async function warmupOrtSessions() {
  // Skip when the caller (M13.7 tvm-wasm variant) has excluded the ORT
  // provider — no ORT session cache needed if the composed component
  // doesn't route inference through host:onnx-runtime.
  if ((_config.skipInterfaces || []).includes('host:onnx-runtime/runtime@0.1.0')) return;
  const fsProvider = _config.fsProvider;
  if (!fsProvider || typeof fsProvider.listOnnxModels !== 'function') return;
  const models = fsProvider.listOnnxModels();
  for (const model of models) {
    await warmupSession(model.bytes);
  }
}

/**
 * Synthesize speech through the adopt pipeline.
 */
export async function synthesize(text, options = {}) {
  const { boot, instanceHandle } = await bootRuntimePipeline();

  await warmupOrtSessions();

  const optRec = [];
  if (options.speed !== undefined) optRec.push(['speed', val.some(val.f32(options.speed))]);
  else optRec.push(['speed', val.none()]);
  if (options.variation !== undefined) optRec.push(['variation', val.some(val.f32(options.variation))]);
  else optRec.push(['variation', val.none()]);
  if (options.seed !== undefined) optRec.push(['seed', val.some(val.u64(BigInt(options.seed)))]);
  else optRec.push(['seed', val.none()]);
  // Two fields added upstream (`voice`, `language`) since this
  // caller was written.  Both are `option<string>` — pass `none()`
  // so the record's declared field count matches.
  if (options.voice !== undefined) optRec.push(['voice', val.some(val.string(options.voice))]);
  else optRec.push(['voice', val.none()]);
  if (options.language !== undefined) optRec.push(['language', val.some(val.string(options.language))]);
  else optRec.push(['language', val.none()]);

  const argFrame = encodeFrame([
    val.string(text),
    val.some(val.record(optRec)),
  ]);

  const resultFrame = await boot.driver.callExport(
    instanceHandle, 'tegmentum:ai/speech#synthesize', argFrame,
  );

  const decoded = decodeFrame(resultFrame);
  if (decoded.length !== 1 || decoded[0].tag !== 'result') {
    throw new Error(`synthesize: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 200)}`);
  }
  const outer = decoded[0].val;
  if (!outer.isOk) {
    const errVariant = outer.payload;
    const caseName = errVariant?.val?.case ?? 'unknown';
    const message = errVariant?.val?.payload?.val ?? '';
    throw new Error(`speech-error::${caseName}: ${message}`);
  }
  const audioRec = outer.payload.val;
  const sampleRate = audioRec.find(([k]) => k === 'sample-rate')[1].val;
  const channels = audioRec.find(([k]) => k === 'channels')[1].val;
  const samplesWire = audioRec.find(([k]) => k === 'samples')[1].val;
  // `samples: list<f32>` decodes as a Float32Array on the fast path
  // (TAG_LIST_F32_VIEW = 26) or as an array of `{tag:'f32', val}` on
  // the slow path.  `.map(v => v.val)` on a typed array yields
  // undefineds and Float32Array.from turns those into NaN — so
  // detect the fast-path shape first.
  const samples = samplesWire instanceof Float32Array
    ? samplesWire
    : Float32Array.from(samplesWire.map((v) => v.val));
  return { sampleRate, channels, samples };
}

/**
 * Cheap boot-only entry the panel can call to prove the runtime-guest
 * loader works. Returns a diagnostic summary describing what stages
 * succeeded.
 */
export async function bootDiagnostic() {
  const stages = [];
  try {
    const { boot, componentHandle, instanceHandle } = await bootRuntimePipeline((label) => {
      stages.push(`${label}: ok`);
    });
    const decl = WebAssembly.Module.imports(boot.module);
    stages.push(`runtime-guest declares ${decl.length} host-import(s)`);
    stages.push(`composed component parsed (handle=${componentHandle})`);
    stages.push(`instance handle=${instanceHandle}`);
    return { ok: true, stages };
  } catch (e) {
    stages.push(`FAILED: ${e && e.message ? e.message : String(e)}`);
    return { ok: false, stages };
  }
}
