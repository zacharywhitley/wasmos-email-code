// M16.10 bench driver — one wasi:nn smoke run per subprocess
// invocation for the hybrid CPU-encoder + WebGPU-decoder variant of
// cognition's wasi:nn-tvm satisfier stack.
//
// Sibling of `web/test/bench-runtime-tvm-webgpu.mjs` (M14.10 hybrid
// driver); the shell aggregator `scripts/bench-wasi-nn-tvm-webgpu.sh`
// invokes this once per iteration and aggregates the RUN: lines into a
// `BENCH:` summary. Same one-shot-per-subprocess discipline as the M13
// / M14 drivers — the dual-model tvm-runtime-component underneath the
// wasi:nn satisfier still accepts exactly two `session::load` calls per
// instance (enc + dec, eagerly loaded on first `graph::load` per M16.9.2).
//
// # What this benches — Path A per M16.10 plan
//
// The wasi:nn smoke consumer (`crates/wasi-nn-vits-smoke/`) calls into
// the satisfier with SYNTHETIC decoder-only inputs (sine-curve
// z_p[1,128,1024], y_mask[1,1,1024] all-ones — see the crate's
// `build_z_p` / `build_y_mask`). This is NOT the same workload as the
// M14/M15 bench harnesses, which drive the full text→tokens→encoder→
// decoder→audio pipeline through `tegmentum:ai/speech#synthesize`.
//
// Consequence: the resulting numbers ARE a valid baseline for the
// wasi:nn adapter's per-`compute` overhead + decoder-only TVM+WebGPU
// work, but they are NOT directly comparable to the M15 rows in
// `docs/perf-ort-vs-tvm.md`. Path B in the M16.10 plan (extending the
// smoke to run the full VITS pipeline) is deferred as follow-on if
// perf isolation requires it.
//
// # Timings
//
//   - `inference_ms`: around `boot.driver.callExport(...)` for the
//     `tegmentum:wasi-nn-vits-smoke/tester#run` call. Spans the
//     wasi:nn `graph::load` (which eagerly loads BOTH enc + dec under
//     the hood per M16.9.2), `init-execution-context`, and `compute`
//     — i.e. the whole wasi:nn seam.
//   - `wall_ms`: around the whole subprocess main — boot pipeline +
//     WebGPU adapter+device request + fetch+parse+register+instantiate
//     + callExport + decodeFrame. What a caller sees on cold start.
//
// # Output shape
//
//   RUN:  inference_ms=<f> wall_ms=<f> md5=<hex> samples=<n>
//   CORR: cosine=<f> max_abs_delta=<f> snr_db=<f> pass=<bool>
//
// The MD5 field on the RUN line is retained as an advisory
// change-detection signal — a shift means "the output moved" but is
// no longer the pass/fail gate. Per
// `docs/tvm-webgpu-tail-nondeterminism-investigation.md`, the
// Dawn/Metal ConvTranspose reduction race produces two stable MD5s
// (`a01edbe913e6486a75134ebe6998ff5f` majority, `d8e3a20ecc462fded21429e294eb33f9`
// minority) that differ in exactly one sample out of 262 144 and are
// perceptually indistinguishable; hashing them as if they were
// bit-equivalent was a false correctness signal. The CORR line is
// the load-bearing gate now: cosine >= 0.9999, max_abs_delta <= 1e-2,
// SNR >= 40 dB against the shipped `vits-reference-waveform.f32`
// fixture. A tolerance miss exits non-zero with a diagnostic listing
// the failing thresholds.
//
// # Split mode (INFLECT_BENCH_SPLIT=1)
//
// Under `INFLECT_BENCH_SPLIT=1` the driver calls the smoke's
// `tester#run-split` export instead of `tester#run`. The smoke loads
// the graph + inits the execution context ONCE (measured inside the
// guest so no wasm-cm callExport overhead pollutes the number), then
// loops `INFLECT_BENCH_STEADY_ITERS` (default 10) `compute()` calls
// on that same context (each measured individually). The RUN: line
// gains four fields on top of the existing shape:
//
//   RUN:  inference_ms=<f> wall_ms=<f> session_load_ms=<f>
//         steady_inference_ms_median=<f> steady_inference_ms_min=<f>
//         steady_iters=<n> steady_first_ms=<f>
//         md5=<hex> md5_reference=<hex> samples=<n>
//
// `inference_ms` in split mode carries the SUM of session_load_ms +
// all steady iters. `steady_inference_ms_median` is the honest
// per-inference steady-state number for cross-baseline comparison —
// computed over iters 2..N so the first-iter WGSL-compile /
// kernel-warmup tail (`steady_first_ms`) is quoted separately. See
// `docs/cross-provider-shootout.md` §8 for how these split fields
// enter the native-TVM-baseline ratio computation.

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import {
  loadReferenceWaveform,
  compareWaveforms,
  evaluateTolerance,
} from './lib/waveform-compare.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const FIXTURE_DIR = resolve(HERE, 'fixtures');
const REFERENCE_F32 = resolve(FIXTURE_DIR, 'vits-reference-waveform.f32');
const REFERENCE_JSON = resolve(FIXTURE_DIR, 'vits-reference-waveform.json');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');
const COMPOSED_NAME = 'wasi-nn-smoke-hybrid.runtime.wasm';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, COMPOSED_NAME),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      let rel = asString.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${COMPOSED_NAME}`;
      }
      const path = `${PUBLIC_ROOT}${rel}`;
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    if (asString.startsWith('file://')) {
      const path = fileURLToPath(asString);
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    throw new Error(`bench fetch shim: refusing unsupported URL '${asString}'`);
  };
}

function nowMs() {
  return performance.now();
}

async function main() {
  const wallT0 = nowMs();

  const pre = await prereqsMet();
  if (!pre.ok) {
    // eslint-disable-next-line no-console
    console.error(`SKIP bench-runtime-wasi-nn-tvm-webgpu: missing prereq: ${pre.missing}`);
    process.exit(0);
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { bootRuntimePipeline, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const { encodeFrame, decodeFrame, val } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));

  const webgpuProvider = await createWebGpuHostImpl();

  configureRuntimePipeline({
    // Same mount shape as runtime-wasi-nn-tvm-webgpu.test.mjs — nano-tvm
    // sidecar at /models so the satisfier's default INFLECT_MODEL_DIR
    // (/models) resolves against it.
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: MODEL_DIR },
    ]),
    // The wasi-nn composed variant satisfies wasi:nn via the plugged
    // wasi-nn-tvm-component and doesn't import host:onnx-runtime.
    //
    // 2026-09-27: the composed smoke's `wasi:cli/terminal-*` imports
    // are at @0.2.12 (wasmcm-transpile via wasi-preview1-component-
    // adapter-provider 46.0.1).  The runtime registers routers for
    // both @0.2.3 (legacy artifacts) and @0.2.12 (new artifacts) but
    // the wasmcm-runtime rejects extra ImportedInstance entries the
    // component doesn't declare — skip the @0.2.3 lane explicitly
    // for this artifact.
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
    ],
    // The composed artifact's `wasip2:host/primitives@0.1.0` block
    // declares 22 funcs (the V2 lineup including `fs-stat-at` +
    // `fs-pread` / `fs-pwrite`) — matches the wasi-rs step-3
    // primitives cognition's current dist rebuild wires up.  The
    // default V1 lineup is only 19 funcs; the composed guest
    // dispatching to slot >18 hits `func_idx=N exceeds num_funcs=19`.
    primitivesVariant: 'v2',
    // Exact wire order extracted 2026-09-27 from the composed
    // artifact via `wasm-tools print` — the built-in
    // WEBGPU_NAMES_TVM_BATCHED has `dispatch-compute-one` +
    // single `create-compute-pipeline` that this artifact does
    // NOT use; instead it drives batched-async pipeline creation
    // only, so its wire slots are a strict subset.  23 slots
    // total (0-22).
    webgpuNames: [
      '[method]adapter.request-device',                    // 0
      '[method]device.create-shader-module',               // 1
      '[method]device.create-command-encoder',             // 2
      '[method]device.submit',                             // 3
      '[method]device.create-buffer',                      // 4
      '[method]device.queue-write-buffer',                 // 5
      '[method]device.create-bind-group-layout',           // 6
      '[method]device.create-bind-group',                  // 7
      '[method]device.create-pipeline-layout',             // 8
      '[method]device.create-compute-pipelines-async',     // 9  (v0.8 batched-async)
      '[method]command-encoder.finish',                    // 10
      '[method]command-encoder.copy-buffer-to-buffer',     // 11
      '[method]command-encoder.begin-compute-pass',        // 12
      '[method]buffer.map-async',                          // 13
      '[method]buffer.get-mapped-range',                   // 14
      '[method]buffer.unmap',                              // 15
      '[method]buffer.destroy',                            // 16
      '[method]mapped-range.read',                         // 17
      '[method]compute-pass-encoder.set-pipeline',         // 18
      '[method]compute-pass-encoder.set-bind-group',       // 19
      '[method]compute-pass-encoder.dispatch-workgroups',  // 20
      '[method]compute-pass-encoder.end',                  // 21
      'request-adapter',                                   // 22
    ],
    webgpuProvider,
  });

  const { readMarshalPlanCounters } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));

  const { boot, instanceHandle } = await bootRuntimePipeline();

  // R3-Lower B1.4 (ADR-009 Phase 2) — G13 counter snapshot BEFORE
  // the workload iteration. See sibling
  // `bench-runtime-wasi-nn-ort-webgpu.mjs` for the full contract; the
  // TVM lane exercises `browser:webgpu/gpu@0.9.0` +
  // `webgpu:command-encoder@0.8.0` + `webgpu:queue@0.8.0` (fewer
  // aggregate-shape crossings than ORT per §5.5 prediction band).
  const planCountersBefore = readMarshalPlanCounters(boot);

  // Split-mode gate — see the header docstring "Split mode" section.
  // When set, invoke the smoke's `tester#run-split` export instead of
  // `tester#run` and emit the extended RUN: line shape.
  const SPLIT_MODE = process.env.INFLECT_BENCH_SPLIT === '1';
  const STEADY_ITERS = SPLIT_MODE
    ? Math.max(1, Number(process.env.INFLECT_BENCH_STEADY_ITERS ?? '10'))
    : 0;

  let inferenceMs;
  let sessionLoadMs = NaN;
  let steadyMedianMs = NaN;
  let steadyMinMs = NaN;
  let steadyFirstMs = NaN;
  let steadyItersCount = 0;
  let resultFrame;

  if (!SPLIT_MODE) {
    // `tester#run` signature: `run(model-dir: string) -> result<smoke-result, string>`.
    const argFrame = encodeFrame([val.string('/models')]);
    const inferT0 = nowMs();
    resultFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-vits-smoke/tester#run',
      argFrame,
    );
    inferenceMs = nowMs() - inferT0;
  } else {
    // `tester#run-split` signature:
    //   `run-split(model-dir: string, iters: u32) -> result<split-smoke-result, string>`.
    const argFrame = encodeFrame([val.string('/models'), val.u32(STEADY_ITERS)]);
    const inferT0 = nowMs();
    resultFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-vits-smoke/tester#run-split',
      argFrame,
    );
    inferenceMs = nowMs() - inferT0;
  }

  const decoded = decodeFrame(resultFrame);
  if (decoded.length !== 1 || decoded[0].tag !== 'result') {
    throw new Error(`bench: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 200)}`);
  }
  const outer = decoded[0].val;
  if (!outer.isOk) {
    const message = outer.payload?.val ?? '<no message>';
    throw new Error(`bench smoke error: ${message}`);
  }
  const rec = outer.payload.val;
  const sampleCount = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
  const md5 = rec.find(([k]) => k === 'md5')[1].val;

  if (SPLIT_MODE) {
    sessionLoadMs = rec.find(([k]) => k === 'session-load-ms')[1].val;
    const infListRaw = rec.find(([k]) => k === 'inference-ms-list')[1].val;
    const infList = infListRaw.map((entry) => entry.val);
    steadyItersCount = infList.length;
    steadyFirstMs = infList.length > 0 ? infList[0] : NaN;
    // Discard iter 1 for the steady-state median/min — matches the
    // discipline the native TVM baseline script applies (cold call
    // 2841 ms → warm call 1845-2409 ms in §8.1).
    const warmSamples = infList.slice(1);
    if (warmSamples.length > 0) {
      const sorted = [...warmSamples].sort((a, b) => a - b);
      steadyMinMs = sorted[0];
      steadyMedianMs = sorted.length % 2 === 1
        ? sorted[(sorted.length - 1) >> 1]
        : (sorted[sorted.length / 2 - 1] + sorted[sorted.length / 2]) / 2;
    } else {
      steadyMinMs = steadyFirstMs;
      steadyMedianMs = steadyFirstMs;
    }
  }
  // The waveform-bytes field is a `list<u8>` — the codec's
  // TAG_LIST_U8_VIEW fast path decodes it as `{tag:'list', val: Uint8Array}`
  // (see web/src/runtime/codec.js §TAG_LIST_U8_VIEW). The bytes view
  // shares the frame's backing buffer, so we copy into a
  // freshly-allocated ArrayBuffer before framing as Float32Array —
  // the frame buffer's lifetime is bounded by the callExport return
  // path and we want the reference-comparison arithmetic to work
  // against a stable region.
  const waveformEntry = rec.find(([k]) => k === 'waveform-bytes');
  if (!waveformEntry) {
    throw new Error(
      `bench: smoke-result missing 'waveform-bytes' field — `
      + `smoke crate must be rebuilt against the world.wit that includes it`,
    );
  }
  const waveformBytes = waveformEntry[1].val;
  if (!(waveformBytes instanceof Uint8Array)) {
    throw new Error(
      `bench: 'waveform-bytes' decoded as ${typeof waveformBytes} `
      + `(expected Uint8Array from TAG_LIST_U8_VIEW fast path)`,
    );
  }
  if (waveformBytes.byteLength !== sampleCount * 4) {
    throw new Error(
      `bench: waveform-bytes length ${waveformBytes.byteLength} `
      + `!= sample-count ${sampleCount} * 4 (dtype mismatch)`,
    );
  }
  const waveformCopy = new Uint8Array(waveformBytes); // Detach from frame.
  const candidate = new Float32Array(
    waveformCopy.buffer,
    waveformCopy.byteOffset,
    sampleCount,
  );

  // Load the shipped reference + tolerance metadata. One-shot per
  // subprocess is fine — the file is 1 MB and readFile is cheap
  // against a warm page cache.
  const { reference, metadata } = await loadReferenceWaveform(
    { readFile }, REFERENCE_F32, REFERENCE_JSON,
  );
  if (reference.length !== candidate.length) {
    throw new Error(
      `bench: reference has ${reference.length} samples, `
      + `candidate has ${candidate.length} — decoder graph or shape changed; `
      + `regenerate web/test/fixtures/vits-reference-waveform.f32`,
    );
  }

  const metrics = compareWaveforms(reference, candidate);
  const verdict = evaluateTolerance(metrics, metadata.tolerance);

  const wallMs = nowMs() - wallT0;

  // R3-Lower B1.4 — G13 counter deltas + A/B mode. See sibling
  // ORT bench for the field contract; identical shape.
  let planFields = '';
  if (planCountersBefore !== null) {
    const planCountersAfter = readMarshalPlanCounters(boot);
    const usedDelta = (planCountersAfter.used - planCountersBefore.used) >>> 0;
    const fallbackDelta =
      (planCountersAfter.fallback - planCountersBefore.fallback) >>> 0;
    const planEnabled = process.env.INFLECT_MARSHAL_PLAN_DISABLED === '1'
      ? 'false'
      : 'true';
    planFields = ` plan_used_delta=${usedDelta} plan_fallback_delta=${fallbackDelta} marshal_plan_enabled=${planEnabled}`;
  }

  if (SPLIT_MODE) {
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `session_load_ms=${sessionLoadMs.toFixed(1)} `
      + `steady_inference_ms_median=${steadyMedianMs.toFixed(3)} `
      + `steady_inference_ms_min=${steadyMinMs.toFixed(3)} `
      + `steady_iters=${steadyItersCount} `
      + `steady_first_ms=${steadyFirstMs.toFixed(1)} `
      + `md5=${md5} md5_reference=${metadata.reference_md5} `
      + `samples=${sampleCount}${planFields}\n`,
    );
  } else {
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `md5=${md5} md5_reference=${metadata.reference_md5} `
      + `samples=${sampleCount}${planFields}\n`,
    );
  }
  process.stdout.write(`${verdict.corrLine}\n`);

  if (!verdict.pass) {
    process.stderr.write(
      `bench-runtime-wasi-nn-tvm-webgpu: correctness FAIL — `
      + `${verdict.fails.join('; ')}\n`
      + `  reference: ${REFERENCE_F32}\n`
      + `  reference_md5: ${metadata.reference_md5} (majority branch per investigation)\n`
      + `  candidate_md5: ${md5}\n`
      + `  see docs/tvm-webgpu-tail-nondeterminism-investigation.md for the flake shape\n`,
    );
    // Force exit with error before setImmediate wgpu-drain path.
    process.exit(2);
  }

  // wgpu-native's live GPUDevice keeps the event loop alive; force
  // exit so the wrapper shell script can move on to the next
  // iteration. Same discipline as runtime-tvm-webgpu.test.mjs.
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-wasi-nn-tvm-webgpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
