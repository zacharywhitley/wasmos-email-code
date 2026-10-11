// M17.11 bench driver — one wasi:nn-ORT smoke run per subprocess
// invocation for the wasi-nn-ort-webgpu adopt-mode Node+JSPI lane.
//
// Sibling of `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs` (M16.10
// TVM driver); the shell aggregator
// `scripts/bench-wasi-nn-ort-webgpu.sh` invokes this once per
// iteration and aggregates the RUN: lines into a `BENCH:` summary.
// Same one-shot-per-subprocess discipline as the M13 / M14 drivers —
// the composed satisfier+ORT-wasm-producer stack keeps a live GPU
// device handle after `graph::load`, and jitter across a live-EP
// hop would confound the wall-clock number.
//
// # What this benches
//
// The wasi:nn ORT smoke consumer (`crates/wasi-nn-ort-mobilenet-smoke/`)
// reads MobileNetV2 model bytes + the deterministic-ramp input off
// the WASI preopen the harness mounts, then drives the satisfier via
// `graph::load(onnx, gpu) → init_execution_context → compute`. This
// is a single-graph, single-compute path — no encoder+decoder loop
// like the TVM VITS bench — so the resulting numbers are the
// wasi:nn-ORT adapter's per-`compute` overhead + a single MobileNetV2
// pass on WebGPU. Directly comparable to
// `bench-runtime-wasi-nn-tvm-webgpu.mjs`'s inference_ms with the caveat
// that the models are different sizes and shapes.
//
// # Why this driver exists
//
// `docs/thirty-second-gap-investigation.md` §10.7.1 identified this
// bench as the first missing measurement gate for PC-* per-crossing
// mitigations on the ORT lane — cognition's TVM lane took a 30-second
// gap hit that was 100% fs-read `list<u8>` codec bloat during model
// load, and the mitigations shipped assume the ORT lane has a
// materially different crossing profile. This bench is what lets us
// attribute PC-* mitigations on the ORT path where they have the
// most leverage.
//
// # Timings
//
//   - `inference_ms`: around `boot.driver.callExport(...)` for the
//     `tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run` call. Spans
//     the wasi:nn `graph::load` (which triggers the ORT session
//     load), `init-execution-context`, and `compute` — i.e. the
//     whole wasi:nn ORT seam.
//   - `wall_ms`: around the whole subprocess main — boot pipeline +
//     WebGPU adapter+device request + fetch+parse+register+instantiate
//     + callExport + decodeFrame. What a caller sees on cold start.
//
// # Argmax check
//
// The upstream fixture `mobilenetv2_reference.json` locks
// argmax = 470 under the deterministic-ramp input. The driver
// verifies this on every run — a divergence signals byte-drift in
// the ORT EP or upstream fixture regeneration, either of which
// invalidates the bench number.
//
// # Output shape
//
//   RUN:  inference_ms=<f> wall_ms=<f> argmax=<n> argmax_value=<f> samples=<n>
//   CORR: argmax=<n> argmax_expected=470 pass=<bool>
//
// Sibling of `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs`. TVM emits
// CORR: cosine/max_abs_delta/snr_db against a captured waveform
// (rationale in that driver's header); ORT is a classifier so the
// correctness signal is a discrete argmax match against the pinned
// fixture value 470. Same `CORR:` prefix so downstream aggregators
// can consume the two lane types with a uniform grep contract even
// though the fields differ.
//
// # Split mode (INFLECT_BENCH_SPLIT=1)
//
// Under `INFLECT_BENCH_SPLIT=1` the driver calls the smoke's
// `tester#run-split` export instead of `tester#run`. The smoke loads
// the graph + inits the execution context ONCE (measured inside the
// guest so no wasm-cm callExport overhead pollutes the number), then
// loops `INFLECT_BENCH_STEADY_ITERS` (default 10) `compute()` calls
// on that same context (each measured individually). The RUN: line
// gains three fields on top of the existing shape:
//
//   RUN:  inference_ms=<f> wall_ms=<f> session_load_ms=<f>
//         steady_inference_ms_median=<f> steady_inference_ms_min=<f>
//         steady_iters=<n> steady_first_ms=<f>
//         argmax=<n> argmax_value=<f> samples=<n>
//
// `inference_ms` in split mode carries the SUM of session_load_ms +
// all steady iters (so a subprocess-per-iter aggregator that only
// knows the old field name still sums to a sensible cold-start
// number). `steady_inference_ms_median` is the honest per-inference
// steady-state number for cross-baseline comparison — computed over
// iters 2..N so the first-iter WGSL-compile / kernel-warmup tail
// (`steady_first_ms`) is quoted separately. See
// `docs/cross-provider-shootout.md` §7 for how these split fields
// enter the industry-baseline ratio computation.

import { readFile, stat, mkdtemp, rm } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve, join } from 'node:path';
import { tmpdir } from 'node:os';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

// Fixture directory — the upstream ORT-wasm smoke fixture set. The
// smoke crate expects `mobilenetv2.ort` (~14 MB) and
// `mobilenetv2_sample.bin` (~600 KB) both to be present. The
// reference JSON is used by the shell aggregator for argmax checks.
const ORT_WASM_ROOT = process.env.ORT_WASM_ROOT
  || '/Users/zacharywhitley/git/onnxruntime-wasm';
const FIXTURE_DIR = resolve(ORT_WASM_ROOT, 'tests/fixtures');

// Per-run scratch dir the guest writes status blobs into (currently
// `/scratch/ort-status.txt` from host_onnx_runtime_impl.cc's
// EP-register path). Created fresh per bench invocation; the mount
// carries `readWrite: true` on the JS side. See
// docs/bench-ort-adopt-howto.md for the surface.
const SCRATCH_DIR = await mkdtemp(join(tmpdir(), 'ort-bench-scratch-'));

// Composed artifact filename. Overridable via
// `WASI_NN_ORT_COMPOSED_NAME` so a wrapper bench script can point
// this harness at a variant-specific compose without swapping the
// on-disk `wasi-nn-ort-smoke.runtime.wasm` (the M17.11 default) —
// for the xnnpack aggregator row that composes against a
// separate ORT binary with `--with-xnnpack-ep`.
const COMPOSED_NAME =
  process.env.WASI_NN_ORT_COMPOSED_NAME || 'wasi-nn-ort-smoke.runtime.wasm';

// Model name (fixture stem) + expected argmax. Defaults to the M17.11
// mobilenetv2 fixture; wrappers can select alternates already present
// under `~/git/onnxruntime-wasm/tests/fixtures/` (currently:
// `mobilenetv2` argmax=470, `efficientnet_lite4` argmax=916). See
// docs/bench-ort-adopt-howto.md "Multi-model coverage".
const MODEL_NAME = process.env.WASI_NN_ORT_MODEL || 'mobilenetv2';
const EXPECTED_ARGMAX = Number(process.env.WASI_NN_ORT_ARGMAX || 470) >>> 0;
const MODEL_PATH = `/models/${MODEL_NAME}.ort`;
const MODEL_SAMPLE = `/models/${MODEL_NAME}_sample.bin`;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(FIXTURE_DIR, `${MODEL_NAME}.ort`),
    resolve(FIXTURE_DIR, `${MODEL_NAME}_sample.bin`),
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
      // speech.js's boot pipeline resolves the composed artifact by
      // requesting `/runtime/inflect.runtime.wasm` (or the transpiled
      // sibling); alias both to our ORT smoke composed artifact so
      // the harness picks it up without needing a URL-override.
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
    console.error(`SKIP bench-runtime-wasi-nn-ort-webgpu: missing prereq: ${pre.missing}`);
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
    // The ORT-wasm composed was built against the V2 shape of
    // `wasip2:host/primitives` (21-slot table — adds fs-pread + fs-
    // pwrite at slots 5-6). Pipeline defaults to V1 (19 slots);
    // mismatch triggers `canon-lower target func_idx=19 exceeds num_funcs=19`
    // at instantiation. Same discipline the LiteRT adopt bench needs
    // (see web/test/bench-runtime-wasi-nn-litert-cpu.mjs comments).
    primitivesNames: slotsFor(deriveWireSlots(resolve(PUBLIC_ROOT, COMPOSED_NAME)), 'wasip2:host/primitives@0.1.0'),
    // The smoke opens both model + input under a preopen root. Mount
    // the fixture dir at /models so the smoke crate's paths
    // (/models/mobilenetv2.ort, /models/mobilenetv2_sample.bin) resolve.
    // /models is the read-only fixture mount; /scratch is a writable
    // per-run tempdir the guest can drop status blobs into
    // (host_onnx_runtime_impl.cc writes /scratch/ort-status.txt at
    // session::load — bench reads it after run to confirm the EP
    // requested by ORT_EP was actually registered). Isolated per-run
    // dir so parallel benches don't collide.
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: FIXTURE_DIR },
      { virtualPath: '/scratch', hostPath: SCRATCH_DIR, readWrite: true },
    ]),
    // Skip interfaces the composed ORT smoke internally covers so
    // `registerHostProvider` isn't attempted for imports the component
    // doesn't declare (wasmcm_instantiate_with_imports_v2 rejects
    // unexpected ImportedInstance entries).
    //   - `host:onnx-runtime/runtime@0.1.0`: satisfied by the plugged
    //     upstream ORT-wasm runtime component
    //     (~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm).
    //   - `wasi:cli/terminal-*@0.2.3`: satisfied by the wac-plugged
    //     `crates/terminal-null-shim` (see
    //     `docs/thirty-second-gap-investigation.md` §10.7.1 for why
    //     the terminal-null-shim exists at all — the upstream ORT-wasm
    //     producer imports @0.2.6 terminal-*, and speech.js's default
    //     import spec supplies @0.2.3 null-routers which the composed
    //     artifact would otherwise refuse as unmatched imports).
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
    ],
    webgpuProvider,
    // The upstream ORT-wasm producer's browser:webgpu/gpu@0.9.0 imports
    // include the single-item `create-compute-pipeline` and
    // `on-submitted-work-done` — both stripped from the TVM-batched
    // composed guest (which moved to `create-compute-pipelines-async`
    // and never awaits queue completion synchronously). The ORT variant
    // has 24 wire slots (vs 23 in tvm-batched); routing them through the
    // TVM NAMES table trapped at instantiation with
    //   `canon-lower target func_idx=23 exceeds the HostCallback's
    //    declared num_funcs=23`.
    // Selecting 'ort' picks the 24-slot NAMES table + registers the
    // matching numFuncs with wasmcm_runtime_guest, and routes the extra
    // two slots into the router's canonical case 23/24 handlers.
    webgpuVariant: 'ort',
  });

  const { readMarshalPlanCounters } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));

  const { boot, instanceHandle } = await bootRuntimePipeline();

  // R3-Lower B1.4 (ADR-009 Phase 2) — G13 counter snapshot BEFORE
  // the workload iteration. Non-zero delta on
  // `trampoline_plan_used_count` at RUN: emit time proves the plan
  // fast path fired on cognition's real WIT shapes
  // (browser:webgpu@0.9.0 gpu-provider callbacks, wasi:nn provider
  // callbacks). See `docs/wasmcm-interpreter-replacement-plan.md`
  // §5.5. Returns `null` when the pinned wasm-cm binary predates
  // fb14902 (B1.4) — the RUN: line then omits the plan_* fields
  // rather than crashing.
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
  let sampleCount;
  let argmax;
  let argmaxValue;

  if (!SPLIT_MODE) {
    // ── Legacy one-shot path (existing bench semantics) ───────────
    //
    // `tester#run` signature:
    //   `run(model-path: string, input-path: string) -> result<smoke-result, string>`.
    //
    // Optional INFLECT_INNER_RUNS support: loop the tester#run call
    // N times inside one subprocess. First call is cold (populates
    // the smoke's MobilenetGraphCache — landed preemptively in commit
    // 14f5a79); subsequent calls are warm and should hit the cache
    // if the sibling ORT smoke's cache is exercised as intended.
    // Emits per-iteration RUN: lines with warm=0/1 tags matching the
    // discipline the ORT direct bench uses (bench-runtime-ort-wasm.mjs).
    const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));
    const argFrame = encodeFrame([
      val.string(MODEL_PATH),
      val.string(MODEL_SAMPLE),
    ]);

    let lastRec = null;
    for (let i = 0; i < INNER_RUNS; i++) {
      const inferT0 = nowMs();
      const resultFrame = await boot.driver.callExport(
        instanceHandle,
        'tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run',
        argFrame,
      );
      const iterInferenceMs = nowMs() - inferT0;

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
      const iterSample = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
      const iterArgmax = rec.find(([k]) => k === 'argmax')[1].val >>> 0;
      const iterAxvEntry = rec.find(([k]) => k === 'argmax-value');
      const iterAxv = iterAxvEntry ? iterAxvEntry[1].val : NaN;

      if (INNER_RUNS > 1) {
        // Per-iteration RUN: line. First (i=0) is warm=0 (cold —
        // smoke cache miss); subsequent are warm=1.
        process.stdout.write(
          `RUN: inference_ms=${iterInferenceMs.toFixed(1)} `
          + `argmax=${iterArgmax} argmax_value=${iterAxv.toFixed ? iterAxv.toFixed(4) : iterAxv} `
          + `samples=${iterSample} warm=${i === 0 ? 0 : 1}\n`,
        );
      }
      lastRec = { iterSample, iterArgmax, iterAxv, iterInferenceMs };
    }

    // Preserve the legacy single-value emit for INNER_RUNS=1 callers
    // and callers that only look at the outer inference_ms.
    inferenceMs = lastRec.iterInferenceMs;
    sampleCount = lastRec.iterSample;
    argmax = lastRec.iterArgmax;
    argmaxValue = lastRec.iterAxv;
  } else {
    // ── Split path — session-load / steady-inference honest split ─
    //
    // `tester#run-split` signature:
    //   `run-split(model-path: string, input-path: string, iters: u32)
    //     -> result<split-smoke-result, string>`.
    // The smoke measures session_load_ms + one inference_ms per
    // compute() call inside the guest; we time the outer callExport
    // wall for the legacy `inference_ms` field so aggregators that
    // only know that name still see a coherent cold-start number.
    const argFrame = encodeFrame([
      val.string(MODEL_PATH),
      val.string(MODEL_SAMPLE),
      val.u32(STEADY_ITERS),
    ]);
    const inferT0 = nowMs();
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run-split',
      argFrame,
    );
    inferenceMs = nowMs() - inferT0;

    const decoded = decodeFrame(resultFrame);
    if (decoded.length !== 1 || decoded[0].tag !== 'result') {
      throw new Error(`bench: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 200)}`);
    }
    const outer = decoded[0].val;
    if (!outer.isOk) {
      const message = outer.payload?.val ?? '<no message>';
      throw new Error(`bench smoke error (split): ${message}`);
    }
    const rec = outer.payload.val;
    sampleCount = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
    argmax = rec.find(([k]) => k === 'argmax')[1].val >>> 0;
    const argmaxValueEntry = rec.find(([k]) => k === 'argmax-value');
    argmaxValue = argmaxValueEntry ? argmaxValueEntry[1].val : NaN;
    sessionLoadMs = rec.find(([k]) => k === 'session-load-ms')[1].val;
    const infListRaw = rec.find(([k]) => k === 'inference-ms-list')[1].val;
    // `list<f32>` decodes as an array of `{tag:'f32', val:number}` (see
    // web/src/runtime/codec.js §TAG_LIST). Flatten to numbers.
    const infList = infListRaw.map((entry) => entry.val);
    steadyItersCount = infList.length;
    steadyFirstMs = infList.length > 0 ? infList[0] : NaN;
    // Discard iter 1 (WGSL first-run compile, kernel warm-up) for the
    // steady-state median/min — matches the discipline the industry
    // baseline scripts apply (they warm the session once before their
    // 10-iter warm window).
    const warmSamples = infList.slice(1);
    if (warmSamples.length > 0) {
      const sorted = [...warmSamples].sort((a, b) => a - b);
      steadyMinMs = sorted[0];
      steadyMedianMs = sorted.length % 2 === 1
        ? sorted[(sorted.length - 1) >> 1]
        : (sorted[sorted.length / 2 - 1] + sorted[sorted.length / 2]) / 2;
    } else {
      // Only one iter available — the "warm" median is undefined;
      // fall back to steadyFirstMs so downstream aggregators see
      // *some* number (with steady_iters=1 as the signal that it
      // reflects cold-per-session cost).
      steadyMinMs = steadyFirstMs;
      steadyMedianMs = steadyFirstMs;
    }
  }

  if (argmax !== EXPECTED_ARGMAX) {
    if (process.env.WASI_NN_ORT_ALLOW_ARGMAX_MISMATCH === '1') {
      process.stderr.write(
        `ARGMAX_MISMATCH: got=${argmax} axv=${argmaxValue} expected=${EXPECTED_ARGMAX}\n`,
      );
    } else {
      throw new Error(
        `bench: argmax=${argmax}, expected ${EXPECTED_ARGMAX} `
        + `(fixture drift or ORT EP divergence — see `
        + `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_reference.json)`,
      );
    }
  }

  const wallMs = nowMs() - wallT0;

  // R3-Lower B1.4 (ADR-009 Phase 2) — G13 counter snapshot AFTER
  // the workload. Emit the deltas on the RUN: line as
  // `plan_used_delta` / `plan_fallback_delta` plus the
  // `marshal_plan_enabled` snapshot (mirrors the env var so the
  // aggregator can tell A from B without re-parsing environment
  // metadata). Field group is entirely omitted when the pinned
  // binary predates B1.4 — no default emit so older aggregators
  // don't misparse zeros as "path never fired".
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

  // EP-register status from the guest's /scratch/ort-status.txt write
  // (host_onnx_runtime_impl.cc session::load). Inlined into the RUN:
  // line so the shell aggregator's awk pass picks it up alongside
  // inference_ms — no separate line to plumb through the RUN:-only
  // grep filter. Best-effort: absent file (older ORT binary or a
  // harness that doesn't wire the /scratch readWrite mount) reports
  // `ep_registered=unknown`.
  let epFields = ' ep_registered=unknown';
  try {
    const raw = fs.readFileSync(join(SCRATCH_DIR, 'ort-status.txt'), 'utf8');
    const status = JSON.parse(raw.trim());
    epFields = ` ep_name=${status.ep} ep_registered=${status.registered}`;
  } catch { /* noop */ }

  if (SPLIT_MODE) {
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `session_load_ms=${sessionLoadMs.toFixed(1)} `
      + `steady_inference_ms_median=${steadyMedianMs.toFixed(3)} `
      + `steady_inference_ms_min=${steadyMinMs.toFixed(3)} `
      + `steady_iters=${steadyItersCount} `
      + `steady_first_ms=${steadyFirstMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue} samples=${sampleCount}`
      + `${planFields}${epFields}\n`,
    );
  } else {
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue} samples=${sampleCount}`
      + `${planFields}${epFields}\n`,
    );
  }
  // Mirror the TVM driver's CORR: convention. argmax is the discrete
  // correctness signal for a classifier — a bench iteration that
  // reached this point has already asserted equality above (the
  // driver throws + exits non-zero otherwise), so pass is always
  // true when this line is emitted. The line exists so downstream
  // shell aggregators can grep `^CORR:` uniformly across TVM (which
  // uses cosine/max_abs_delta/snr_db) and ORT (this argmax gate).
  process.stdout.write(
    `CORR: argmax=${argmax} argmax_expected=${EXPECTED_ARGMAX} `
    + `pass=true\n`,
  );

  // EP-register status side-channel — read what the guest wrote to
  // /scratch/ort-status.txt during session.load. Format is JSON
  // `{"ep":"<name>","registered":true|false[,"error":"..."]}` per
  // host_onnx_runtime_impl.cc. Absent file = guest didn't write
  // (older ORT binary or a bench harness that doesn't wire the
  // scratch mount). Emit a EP: line so the shell aggregator can
  // distinguish real EP registration from silent CPU fallback.
  try {
    const raw = await readFile(join(SCRATCH_DIR, 'ort-status.txt'), 'utf8');
    const status = JSON.parse(raw.trim());
    process.stdout.write(
      `EP: name=${status.ep} registered=${status.registered}${status.error ? ` error=${JSON.stringify(status.error)}` : ''}\n`,
    );
  } catch {
    // Best-effort — older ORT binaries don't write the file at all.
    process.stdout.write('EP: name=? registered=? note=no-status-file\n');
  }

  // Optional profile trace summary. When the caller sets
  // `ORT_PROFILE_PREFIX=/scratch/ort-profile-` (per
  // host_onnx_runtime_impl.cc's ORT_PROFILE_PREFIX read at session::load),
  // ORT writes a Chrome Trace Event JSON to
  // `/scratch/ort-profile-<timestamp>.json` during Run. Count events
  // per EP so the PROFILE: line surfaces per-op delegation delta —
  // gives task #489's definitive proof beyond the trap-pattern +
  // ep_registered=true signal.
  if (process.env.ORT_PROFILE_PREFIX) {
    try {
      const { readdir } = await import('node:fs/promises');
      const entries = await readdir(SCRATCH_DIR);
      const profiles = entries.filter((e) => e.startsWith('ort-profile-') && e.endsWith('.json'));
      if (profiles.length === 0) {
        process.stdout.write('PROFILE: note=no-profile-json-in-scratch\n');
      } else {
        // Pick the newest by name (ORT appends a monotonic timestamp).
        profiles.sort();
        const profileName = profiles[profiles.length - 1];
        const profileRaw = await readFile(join(SCRATCH_DIR, profileName), 'utf8');
        // ORT sometimes writes trailing garbage or an unclosed array
        // when the profile file is truncated mid-flush. Best-effort
        // JSON.parse — on failure surface the raw event count.
        let events = [];
        try {
          events = JSON.parse(profileRaw);
          if (!Array.isArray(events)) events = [];
        } catch {
          // Truncated JSON — surface the fact.
          process.stdout.write(`PROFILE: file=${profileName} note=truncated-json bytes=${profileRaw.length}\n`);
        }
        if (events.length > 0) {
          const byEp = new Map();
          let opCount = 0;
          for (const ev of events) {
            const cat = ev && ev.cat;
            if (typeof cat !== 'string') continue;
            // ORT event categories look like "Node" for op events;
            // the executing EP is on args.provider (e.g.
            // "CPUExecutionProvider", "XnnpackExecutionProvider",
            // "BrowserWebGpuExecutionProvider"). Also accept the older
            // provider_type key just in case an upstream rename slips.
            if (cat !== 'Node') continue;
            opCount += 1;
            const provider = (ev.args && (ev.args.provider || ev.args.provider_type))
              || 'unknown';
            byEp.set(provider, (byEp.get(provider) || 0) + 1);
          }
          const breakdown = [...byEp.entries()]
            .sort((a, b) => b[1] - a[1])
            .map(([ep, n]) => `${ep}=${n}`)
            .join(' ');
          process.stdout.write(
            `PROFILE: file=${profileName} node_events=${opCount} ${breakdown || 'no-node-events'}\n`,
          );
        }
      }
    } catch (e) {
      process.stdout.write(`PROFILE: note=read-failed err=${JSON.stringify(String(e))}\n`);
    }
  }
  // Clean up per-run scratch dir. Gate on `INFLECT_KEEP_SCRATCH=1`
  // for debugging a failed EP-status read out-of-band.
  if (process.env.INFLECT_KEEP_SCRATCH === '1') {
    process.stdout.write(`SCRATCH: dir=${SCRATCH_DIR}\n`);
  } else {
    try { await rm(SCRATCH_DIR, { recursive: true, force: true }); } catch { /* noop */ }
  }

  // wgpu-native's live GPUDevice keeps the event loop alive; force
  // exit so the wrapper shell script can move on to the next
  // iteration. Same discipline as runtime-tvm-webgpu.test.mjs.
  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-wasi-nn-ort-webgpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
