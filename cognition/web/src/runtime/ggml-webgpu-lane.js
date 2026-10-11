// Browser-lane router for the ggml-webgpu.component.wasm composed
// artifact.  Sibling of speech.js::makeWebGpuRuntimeRouter (the
// TVM-WebGPU lane's router).
//
// Reuses the shared codec (encodeFrame/decodeFrame/val) + descriptor
// decoders exported from speech.js so we don't duplicate the wire
// plumbing.  The only lane-specific piece is the NAMES table + the
// per-slot switch that dispatches to hostWebGpuImplsFrom.
//
// # What differs from the TVM lane
//
// * Our slot set is slimmer (20 methods) — we don't use
//   dispatch-compute-one, create-bind-group-layout, or
//   create-pipeline-layout.
// * We have device.on-submitted-work-done (async; JSPI-suspended
//   returned Promise).
// * We use device.create-bind-group with inline entries+layout in
//   the descriptor (see decodeBindGroupDescriptor).
// * We use single-item device.create-compute-pipeline.
//
// # Regenerate NAMES via:
//   node web/scripts/extract-ggml-webgpu-names.mjs > \
//     web/src/runtime/ggml-webgpu-names.js

import { WEBGPU_NAMES_GGML_WEBGPU } from './ggml-webgpu-names.js';
import { hostWebGpuImplsFrom } from './webgpu-host-impl.js';
import { encodeFrame, decodeFrame, val } from './codec.js';
import {
  decodeDeviceDescriptor,
  decodeBufferDescriptor,
  decodeBindGroupDescriptor,
  decodeComputePipelineDescriptor,
  encodeLimitsRecord,
} from './speech.js';

const CANONICAL_IDX = Object.fromEntries(
  WEBGPU_NAMES_GGML_WEBGPU.map((name, i) => [name, i]),
);

function webgpuErrPayload(msg) {
  // gpu-error variant: { tag: 'internal-error', val: <string> }.
  // Matches the WIT enum shape hostWebGpuImplsFrom uses.
  // browser:webgpu@0.9.0 gpu-error variant case-ordering:
  //   0 validation, 1 out-of-memory, 2 internal, 3 device-lost, 4 other
  return val.variant('internal', 2, val.string(msg));
}

function errFrame(e) {
  const msg = e && e.message ? e.message : String(e);
  return encodeFrame([val.err(webgpuErrPayload(msg))]);
}

function toErrFramePayload(gpuErrVal) {
  // hostWebGpuImplsFrom returns {tag:'err', val: {tag,val}} where the
  // inner shape mirrors the WIT gpu-error variant.  Passthrough.
  return encodeFrame([val.err(gpuErrVal)]);
}

/**
 * Build a router closure for the ggml-webgpu composed artifact.
 * Registered with wasmos-browser via `boot.driver.registerRouter`.
 *
 * @param {import('./webgpu-host-impl.js').WebGpuHost} host
 * @param {object} [opts]
 * @param {readonly string[]} [opts.names]
 * @param {(msg: string) => void} [opts.log]
 * @param {Map<number, unknown>} [opts.handles] - optional shared
 *   resource-handle map so sibling routers (browser:webgpu-ext/*
 *   packages) resolve adapter/buffer/etc. handles this router
 *   minted.  Defaults to a private Map when omitted.
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => Uint8Array | Promise<Uint8Array>}
 */
export function makeGgmlWebgpuRouter(host, opts = {}) {
  const NAMES = opts.names ?? WEBGPU_NAMES_GGML_WEBGPU;
  const log = opts.log ?? (() => {});
  const impls = hostWebGpuImplsFrom(host);

  const handles = opts.handles ?? new Map();
  // Persist the seq counter on the shared Map so sibling routers
  // (browser:webgpu-ext/*) mint fresh handles without collision.
  if (typeof handles._seq !== 'number') handles._seq = 1;
  const mint = (obj) => { const h = handles._seq++; handles.set(h, obj); return h; };
  const resolve = (h) => handles.get((h >>> 0));

  const canonicalIdx = opts.names
    ? Object.fromEntries(opts.names.map((n, i) => [n, i]))
    : CANONICAL_IDX;

  return function router(funcIdx, argsFrame) {
    const methodName = NAMES[funcIdx];
    log(`ggml-webgpu-lane: slot=${funcIdx} name=${methodName}`);
    const idx = canonicalIdx[methodName];
    if (idx === undefined) {
      return errFrame(new Error(
        `ggml-webgpu-lane: unrouted method '${methodName ?? '?'}' at slot ${funcIdx}`,
      ));
    }

    let args;
    try {
      args = decodeFrame(argsFrame);
    } catch (e) {
      return errFrame(new Error(`argsFrame decode failed: ${e.message ?? e}`));
    }

    try {
      switch (idx) {
        // 0 — adapter.request-device(self, desc) -> result<own<device>, gpu-error>
        case 0: {
          const adapter = resolve(args[0]?.val);
          const descriptor = decodeDeviceDescriptor(args[1]);
          return (async () => {
            try {
              const r = await impls.Adapter.requestDevice(adapter, descriptor);
              if (r.tag !== 'ok') return toErrFramePayload(r.val);
              return encodeFrame([val.ok(val.own(mint(r.val)))]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }

        // 1 — adapter.get-limits(self) -> limits
        //
        // ggml-webgpu's kernel init divides by workgroup-size fields
        // it reads out of this record, so we MUST return real
        // adapter-reported values.  An empty record would produce a
        // divide-by-zero trap during `create_webgpu_device`, and the
        // WebGPU backend would silently register with device_count=0
        // — every layer then routes to CPU.  Encoding lifts the JS
        // GPUSupportedLimits shape into WIT-record field order via
        // the shared `encodeLimitsRecord` (speech.js).
        case 1: {
          const adapter = resolve(args[0]?.val);
          const jsLimits = impls.Adapter.getLimits(adapter);
          return encodeFrame([encodeLimitsRecord(jsLimits)]);
        }

        // 2 — device.create-shader-module(self, wgsl: string)
        //     -> result<own<shader-module>, gpu-error>
        case 2: {
          const device = resolve(args[0]?.val);
          const wgsl = args[1]?.val ?? '';
          const r = impls.Device.createShaderModule(device, wgsl);
          if (r.tag !== 'ok') return toErrFramePayload(r.val);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        // 3 — device.create-command-encoder(self) -> own<command-encoder>
        case 3: {
          const device = resolve(args[0]?.val);
          const enc = impls.Device.createCommandEncoder(device);
          return encodeFrame([val.own(mint(enc))]);
        }

        // 4 — device.submit(self, buffers: list<own<command-buffer>>) -> ()
        case 4: {
          const device = resolve(args[0]?.val);
          const cmdItems = args[1]?.val ?? [];
          const commands = cmdItems.map((it) => resolve(it?.val));
          impls.Device.submit(device, commands);
          return encodeFrame([]);
        }

        // 5 — device.on-submitted-work-done(self) -> work-done-status  (ASYNC)
        //     Enum { success, error, unknown } — ordinals per the
        //     browser:webgpu@0.9.0 WIT declaration.
        case 5: {
          const device = resolve(args[0]?.val);
          return (async () => {
            const status = await impls.Device.onSubmittedWorkDone(device);
            const cases = ['success', 'error', 'unknown'];
            const name = cases.includes(status) ? status : 'success';
            return encodeFrame([val.enum(name, cases.indexOf(name))]);
          })();
        }

        // 6 — device.create-buffer(self, desc) -> result<own<buffer>, gpu-error>
        case 6: {
          const device = resolve(args[0]?.val);
          const descriptor = decodeBufferDescriptor(args[1]);
          const r = impls.Device.createBuffer(device, descriptor);
          if (r.tag !== 'ok') return toErrFramePayload(r.val);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        // 7 — device.queue-write-buffer(self, buf, offset, data) -> ()
        case 7: {
          const device = resolve(args[0]?.val);
          const buf = resolve(args[1]?.val);
          const offset = args[2]?.val ?? 0n;
          // Post-TAG_LIST_U8_VIEW args[3].val is already a Uint8Array.
          const data = args[3]?.val instanceof Uint8Array
            ? args[3].val
            : new Uint8Array(args[3]?.val ?? []);
          impls.Device.queueWriteBuffer(device, buf, offset, data);
          return encodeFrame([]);
        }

        // 8 — device.create-bind-group(self, desc)
        //     -> result<own<bind-group>, gpu-error>
        case 8: {
          const device = resolve(args[0]?.val);
          const descriptor = decodeBindGroupDescriptor(args[1], handles);
          const r = impls.Device.createBindGroup(device, descriptor);
          if (r.tag !== 'ok') return toErrFramePayload(r.val);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        // 9 — device.create-compute-pipeline(self, desc)
        //     -> result<own<compute-pipeline>, gpu-error>
        case 9: {
          const device = resolve(args[0]?.val);
          const descriptor = decodeComputePipelineDescriptor(args[1], handles);
          const r = impls.Device.createComputePipeline(device, descriptor);
          if (r.tag !== 'ok') return toErrFramePayload(r.val);
          return encodeFrame([val.ok(val.own(mint(r.val)))]);
        }

        // 10 — command-encoder.finish(self) -> own<command-buffer>
        case 10: {
          const encoder = resolve(args[0]?.val);
          const cb = impls.CommandEncoder.finish(encoder);
          return encodeFrame([val.own(mint(cb))]);
        }

        // 11 — command-encoder.copy-buffer-to-buffer(self, src, srcOff, dst, dstOff, size) -> ()
        case 11: {
          const encoder = resolve(args[0]?.val);
          const src = resolve(args[1]?.val);
          const srcOff = args[2]?.val ?? 0n;
          const dst = resolve(args[3]?.val);
          const dstOff = args[4]?.val ?? 0n;
          const size = args[5]?.val ?? 0n;
          impls.CommandEncoder.copyBufferToBuffer(encoder, src, srcOff, dst, dstOff, size);
          return encodeFrame([]);
        }

        // 12 — command-encoder.begin-compute-pass(self) -> own<compute-pass-encoder>
        case 12: {
          const encoder = resolve(args[0]?.val);
          const pass = impls.CommandEncoder.beginComputePass(encoder);
          return encodeFrame([val.own(mint(pass))]);
        }

        // 13 — buffer.map-async(self, mode: map-mode, offset, size) -> result<_, gpu-error>
        //      ASYNC.
        //
        // `map-mode` is a WIT flags value; the codec decodes it as
        // `{tag:'flags', val: ['read', 'write', ...]}`.  Translate
        // to a bitmask the host impl's `decodeMapMode` numeric
        // arm understands.  Skipping this step (the previous
        // impl) passed the labels array through, `decodeMapMode`
        // interpreted it as an object with no .read/.write
        // properties, and produced `MapMode::None` — WebGPU then
        // rejects the mapAsync at validation.
        case 13: {
          const buffer = resolve(args[0]?.val);
          const modeRaw = args[1]?.val;
          let modeBits = 0;
          if (Array.isArray(modeRaw)) {
            for (const label of modeRaw) {
              if (label === 'read') modeBits |= (1 << 0);
              else if (label === 'write') modeBits |= (1 << 1);
            }
          } else if (typeof modeRaw === 'number') {
            modeBits = modeRaw;
          }
          const offset = args[2]?.val ?? 0n;
          const size = args[3]?.val ?? 0n;
          return (async () => {
            try {
              const r = await impls.Buffer.mapAsync(buffer, modeBits, offset, size);
              if (r && r.tag === 'err') return toErrFramePayload(r.val);
              return encodeFrame([val.ok(val.tuple([]))]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }

        // 14 — buffer.unmap(self) -> ()
        case 14: {
          const buffer = resolve(args[0]?.val);
          impls.Buffer.unmap(buffer);
          return encodeFrame([]);
        }

        // 15 — buffer.destroy(self) -> ()
        case 15: {
          const buffer = resolve(args[0]?.val);
          impls.Buffer.destroy(buffer);
          return encodeFrame([]);
        }

        // 16 — compute-pass-encoder.set-pipeline(self, pipeline: borrow<compute-pipeline>) -> ()
        case 16: {
          const pass = resolve(args[0]?.val);
          const pipeline = resolve(args[1]?.val);
          impls.ComputePassEncoder.setPipeline(pass, pipeline);
          return encodeFrame([]);
        }

        // 17 — compute-pass-encoder.set-bind-group(self, index, bind-group, dyn-offsets?) -> ()
        case 17: {
          const pass = resolve(args[0]?.val);
          const index = args[1]?.val ?? 0;
          const bindGroup = resolve(args[2]?.val);
          const dynOffs = args[3]?.val ?? null;
          const dynArr = dynOffs && Array.isArray(dynOffs)
            ? dynOffs.map((v) => v?.val ?? 0)
            : (dynOffs?.val instanceof Uint32Array ? Array.from(dynOffs.val) : undefined);
          impls.ComputePassEncoder.setBindGroup(pass, index, bindGroup, dynArr);
          return encodeFrame([]);
        }

        // 18 — compute-pass-encoder.dispatch-workgroups(self, x, y, z) -> ()
        case 18: {
          const pass = resolve(args[0]?.val);
          const x = args[1]?.val ?? 0;
          const y = args[2]?.val ?? 0;
          const z = args[3]?.val ?? 0;
          impls.ComputePassEncoder.dispatchWorkgroups(pass, x, y, z);
          return encodeFrame([]);
        }

        // 19 — compute-pass-encoder.end(self) -> ()
        case 19: {
          const pass = resolve(args[0]?.val);
          impls.ComputePassEncoder.end(pass);
          return encodeFrame([]);
        }

        // 20 — request-adapter(options: adapter-options) -> option<own<adapter>>
        //      Top-level function on browser:webgpu/gpu@0.9.0.  Async because
        //      the underlying host call is `navigator.gpu.requestAdapter`.
        case 20: {
          const options = args[0]?.val ?? {};
          return (async () => {
            try {
              const adapter = await impls.Gpu.requestAdapter(options);
              if (adapter == null) return encodeFrame([val.none()]);
              return encodeFrame([val.some(val.own(mint(adapter)))]);
            } catch (e) {
              return errFrame(e);
            }
          })();
        }

        default:
          return errFrame(new Error(
            `ggml-webgpu-lane: canonicalIdx=${idx} out of range 0-20`,
          ));
      }
    } catch (e) {
      return errFrame(e);
    }
  };
}
