// Bench driver for the wasi:nn-TVM MobileNet adopt-mode lane.
//
// Sibling of `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` — same
// median-of-N shape, same RUN: / CORR: emit contract, same one-shot-
// per-subprocess discipline. Differences:
//
//   * Consumes `wasi-nn-tvm-mobilenet.runtime.wasm` (mobilenet variant of
//     tvm-runtime-component + wasi-nn-tvm satisfier + smoke consumer).
//   * Model path is `/models/mobilenet_v2_wasm.tar` — the piece (a)
//     compiled tar with `system_lib_prefix="mob_"`.
//   * `webgpuProvider` unset — the mobilenet variant is llvm-CPU
//     target; no WebGPU compute path.
//   * `webgpuVariant` unset (no browser:webgpu imports in the composed
//     artifact).
//   * Skip only `wasi:cli/terminal-*@0.2.3` — no host:onnx-runtime here
//     because TVM is the runtime.
//   * Fixture bundle root defaults to
//     `~/git/cognition-models/mobilenet-v2-tvm/`, mounted at /models.
//
// # Argmax check
//
// Every TVM MobileNet lane in cognition produces argmax=470,
// argmax_value=15205.5078 on the deterministic-ramp input. This
// driver asserts the argmax; a divergence signals a satisfier /
// runtime / kernel regression.
//
// # Output shape (matches ORT sibling)
//
//   RUN:  inference_ms=<f> wall_ms=<f> argmax=<n> argmax_value=<f> samples=<n>
//   CORR: argmax=<n> argmax_expected=470 pass=<bool>
//
// # Split mode (INFLECT_BENCH_SPLIT=1)
//
// Under `INFLECT_BENCH_SPLIT=1` the driver calls the smoke's
// `tester#run-split(model-path, input-path, iters)` export instead
// of `tester#run`. The smoke loads the graph + init exec-context
// once, then measures each `compute()` call inside a single
// invocation — the returned `split-smoke-result` carries
// `session-load-ms` (measured in-guest) + `inference-ms-list`
// (per-iteration in-guest compute times). The driver reports:
//
//   RUN:  inference_ms=<outer-wall> wall_ms=<f>
//         session_load_ms=<f>
//         steady_inference_ms_median=<f> steady_inference_ms_min=<f>
//         steady_iters=<n> steady_first_ms=<f>
//         argmax=<n> argmax_value=<f> samples=<n>
//
// `INFLECT_BENCH_STEADY_ITERS` (default 10) controls the compute
// iter count inside the one guest invocation.
//
// This is the "in-process warm mode" follow-up called out in
// `docs/cross-provider-shootout.md` §7.4 item 1; ORT sibling
// bench-runtime-wasi-nn-ort-webgpu.mjs added it first.

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

// Both the piece (a) mobilenet_v2_wasm.tar and the deterministic-ramp
// input fixture (mobilenetv2_sample.bin, byte-identical to the ORT +
// LiteRT lanes) live under this dir. The input is staged there rather
// than mounted from ~/git/onnxruntime-wasm/ so the fsProvider only
// needs one mount point (createNodeFsProviderFromModule treats each
// mount as a directory).
const FIXTURE_ROOT = process.env.MOBILENET_TVM_WASI_NN_ROOT
  || `${process.env.HOME}/git/cognition-models/mobilenet-v2-tvm`;

const COMPOSED_NAME = 'wasi-nn-tvm-mobilenet.runtime.wasm';

const EXPECTED_ARGMAX = 470;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(FIXTURE_ROOT, 'mobilenet_v2_wasm.tar'),
    resolve(FIXTURE_ROOT, 'mobilenetv2_sample.bin'),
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
      // sibling); alias both to our TVM MobileNet composed artifact.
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

function nowMs() { return performance.now(); }

async function main() {
  const wallT0 = nowMs();

  const pre = await prereqsMet();
  if (!pre.ok) {
    console.error(`SKIP bench-runtime-wasi-nn-tvm-mobilenet: missing prereq: ${pre.missing}`);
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
  const { encodeFrame, decodeFrame, val } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));

  configureRuntimePipeline({
    // The TVM composed was built against the V2 shape of
    // `wasip2:host/primitives` (21-slot table).
    primitivesNames: slotsFor(deriveWireSlots(resolve(PUBLIC_ROOT, COMPOSED_NAME)), 'wasip2:host/primitives@0.1.0'),
    // Both files live under FIXTURE_ROOT (see comment above); single
    // mount point resolves both /models/mobilenet_v2_wasm.tar and
    // /models/mobilenetv2_sample.bin.
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: FIXTURE_ROOT },
    ]),
    // Skip interfaces speech.js defaults to registering but the TVM
    // composed doesn't declare: host:onnx-runtime is only in the ORT
    // lane; wasi:cli/terminal-* is satisfied by the wac-plugged
    // terminal-null-shim.
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
    ],
    // No webgpuProvider — mobilenet variant is llvm-CPU target.
  });

  const { boot, instanceHandle } = await bootRuntimePipeline();

  // tester#run signature:
  //   run(model-path: string, input-path: string) -> result<smoke-result, string>
  //
  // INFLECT_INNER_RUNS loops the tester#run call N times inside one
  // subprocess. First call is cold (MobilenetGraphCache miss); every
  // subsequent call should hit the cache — the smoke crate's
  // `MobilenetGraphCache` thread_local skips graph::load +
  // init_execution_context on warm iterations, landing directly at
  // ctx.compute. Same discipline as the ORT sibling's driver (commit
  // 744cf91). Emits per-iteration RUN: lines with warm=0/1 tags.
  const SPLIT_MODE = process.env.INFLECT_BENCH_SPLIT === '1';
  const STEADY_ITERS = SPLIT_MODE
    ? Math.max(1, Number(process.env.INFLECT_BENCH_STEADY_ITERS ?? '10'))
    : 1;
  const MODEL_PATH = '/models/mobilenet_v2_wasm.tar';
  const INPUT_PATH = '/models/mobilenetv2_sample.bin';

  let lastArgmax = null;

  if (SPLIT_MODE) {
    // ── Split path — session-load / steady-inference honest split ─
    //
    // tester#run-split signature:
    //   run-split(model-path: string, input-path: string, iters: u32)
    //     -> result<split-smoke-result, string>
    // The smoke measures session_load_ms + one inference_ms per
    // compute() call inside the guest; we time the outer callExport
    // wall for the outer `inference_ms` field so aggregators that
    // only know that name still see a coherent cold-start number.
    const argFrame = encodeFrame([
      val.string(MODEL_PATH),
      val.string(INPUT_PATH),
      val.u32(STEADY_ITERS),
    ]);
    const inferT0 = nowMs();
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-tvm-mobilenet-smoke/tester#run-split',
      argFrame,
    );
    const inferenceMs = nowMs() - inferT0;
    const wallMs = nowMs() - wallT0;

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
    const sampleCount = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
    const argmax = rec.find(([k]) => k === 'argmax')[1].val >>> 0;
    const argmaxValueEntry = rec.find(([k]) => k === 'argmax-value');
    const argmaxValue = argmaxValueEntry ? argmaxValueEntry[1].val : NaN;
    const sessionLoadMs = rec.find(([k]) => k === 'session-load-ms')[1].val;
    const infListRaw = rec.find(([k]) => k === 'inference-ms-list')[1].val;
    // `list<f32>` decodes as an array of `{tag:'f32', val:number}` (see
    // web/src/runtime/codec.js §TAG_LIST). Flatten to numbers.
    const infList = infListRaw.map((entry) => entry.val);
    const steadyItersCount = infList.length;
    const steadyFirstMs = infList.length > 0 ? infList[0] : NaN;
    // Discard iter 1 for the steady-state median/min — matches the
    // ORT sibling's discipline (bench-runtime-wasi-nn-ort-webgpu.mjs).
    let steadyMedianMs = NaN;
    let steadyMinMs = NaN;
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

    if (argmax !== EXPECTED_ARGMAX) {
      throw new Error(
        `bench: argmax=${argmax}, expected ${EXPECTED_ARGMAX} `
        + `(fixture drift or TVM kernel regression)`,
      );
    }
    lastArgmax = argmax;
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `session_load_ms=${sessionLoadMs.toFixed(1)} `
      + `steady_inference_ms_median=${steadyMedianMs.toFixed(3)} `
      + `steady_inference_ms_min=${steadyMinMs.toFixed(3)} `
      + `steady_iters=${steadyItersCount} `
      + `steady_first_ms=${steadyFirstMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue} samples=${sampleCount}\n`,
    );
  } else {
    const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));
    const argFrame = encodeFrame([
      val.string(MODEL_PATH),
      val.string(INPUT_PATH),
    ]);

    // Emit ONE RUN: line per iteration — shape mirrors bench-runtime-ort-
    // wasm.mjs so the shared awk aggregator in bench-wasi-nn-tvm-
    // mobilenet.sh (and cross-runtime scripts/bench-mobilenetv2-all-
    // runtimes.sh) can parse both with the same loop. Each line carries
    // `inference_ms` (per-iter guest time), `wall_ms` (cumulative from
    // subprocess start — so cold's wall_ms = boot + cold inference,
    // warm's wall_ms = boot + cold + this-warm), `warm=0/1` tag, plus
    // argmax fields. No trailing summary line — per-iter is the source
    // of truth.
    for (let i = 0; i < INNER_RUNS; i++) {
      const inferT0 = nowMs();
      const resultFrame = await boot.driver.callExport(
        instanceHandle,
        'tegmentum:wasi-nn-tvm-mobilenet-smoke/tester#run',
        argFrame,
      );
      const iterInferenceMs = nowMs() - inferT0;
      const iterWallMs = nowMs() - wallT0;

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

      if (iterArgmax !== EXPECTED_ARGMAX) {
        throw new Error(
          `bench: argmax=${iterArgmax}, expected ${EXPECTED_ARGMAX} `
          + `(fixture drift or TVM kernel regression)`,
        );
      }

      process.stdout.write(
        `RUN: inference_ms=${iterInferenceMs.toFixed(1)} `
        + `wall_ms=${iterWallMs.toFixed(1)} `
        + `argmax=${iterArgmax} argmax_value=${iterAxv} `
        + `samples=${iterSample} warm=${i === 0 ? 0 : 1}\n`,
      );
      lastArgmax = iterArgmax;
    }
  }

  process.stdout.write(
    `CORR: argmax=${lastArgmax} argmax_expected=${EXPECTED_ARGMAX} pass=true\n`,
  );

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  console.error(`bench-runtime-wasi-nn-tvm-mobilenet: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
