// Bench driver for the wasi:nn LiteRT adopt-mode CPU lane — invoked
// once per iteration by an outer aggregator shell (per the RUN:/BENCH:
// contract other adopt-mode benches follow).
//
// Sibling of `web/test/bench-runtime-wasi-nn-executorch-webgpu.mjs`,
// with the WebGPU provider dropped (CPU lane) and the fixture + entry
// point swapped to the wasm-static LiteRT smoke.
//
// # Composition
//
// The composed artifact `wasi-nn-litert-smoke-static-cpu.runtime.wasm` is
// produced by:
//
//   bash scripts/compose-wasi-nn-litert-static-cpu.sh   # smoke + satisfier + runtime
//   bash scripts/compose-runtime.sh --provider=wasi-nn-litert-static-cpu
//
// The second step wraps the pre-fused composed with the wasi-rs shim
// stack (see `scripts/compose-runtime.sh` header) and wasmcm-transpiles
// the result for browser-lane consumption via
// `@tegmentum/wasmos-browser`'s runtime-guest.
//
// # Correctness gate
//
// MobileNetV2 1.0 224 float on the standard random-ramp fixture MUST
// produce `argmax=795 argmax_value=0.3838` — the byte-identical
// baseline every LiteRT native bench (Phase 2.5b onward) also emits
// and every executorch/ort/tvm MobileNetV2 lane targets. Any drift
// here means the wasm-side LiteRT tensor plumbing broke.
//
// # Output shape
//
//   RUN: inference_ms=<f> wall_ms=<f> argmax=<n> argmax_value=<f> samples=<n>
//   CORR: argmax=<n> argmax_expected=<n> pass=<bool> fixture=<tag>
//
// The wrapping shell (out-of-scope for this file) aggregates iterations
// into a `BENCH:` summary line — same shape as
// `scripts/bench-wasi-nn-litert-static-xnnpack.sh`, so the LiteRT row
// in `scripts/bench-mobilenetv2-all-runtimes.sh` gets both a
// native-lane data point AND a browser-lane data point once the
// aggregator is extended to the browser side.

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { deriveWireSlots, slotsFor } from '../src/runtime/derive-wire-slots.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

// Fixture dir — the same set every LiteRT native bench uses (Phase 2.5b
// onward). Override with LITERT_MOBILENET_ROOT to point at an alternate
// checkout.
const LITERT_MOBILENET_ROOT = process.env.LITERT_MOBILENET_ROOT
  || `${process.env.HOME}/git/cognition-models/mobilenet-v2-litert`;
const FIXTURE_DIR = LITERT_MOBILENET_ROOT;

const MODEL_TFLITE = 'mobilenet_v2_1.0_224.tflite';
const INPUT_BIN = 'mobilenet_v2_1.0_224_sample.bin';
const COMPOSED_NAME = 'wasi-nn-litert-smoke-static-cpu.runtime.wasm';

// Gold baseline. Byte-identical across every LiteRT leg (Phase 2.5b
// through 5.1 XNNPACK, static-cpu-aot, etc.). Divergence == broken
// tensor plumbing, not a fixture-drift concern.
const EXPECTED_ARGMAX = 795;
// argmax_value is checked for reasonableness (float32 comparison, not
// byte-equality), since browser-lane accumulation order may differ
// from native by ULPs. Native prints `0.3838`.
const EXPECTED_ARGMAX_VALUE_APPROX = 0.3838;
const ARGMAX_VALUE_EPSILON = 1e-3;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const composed = resolve(PUBLIC_ROOT, COMPOSED_NAME);
  const runtimeGuest = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');
  const model = resolve(FIXTURE_DIR, MODEL_TFLITE);
  const input = resolve(FIXTURE_DIR, INPUT_BIN);
  for (const p of [composed, runtimeGuest, model, input]) {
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
      // The runtime-guest fetches `/runtime/inflect.runtime.wasm` and
      // `/runtime/inflect.runtime.transpiled.wasm` under the shared boot
      // pipeline — alias both to our variant so speech.js doesn't need
      // to learn about the LiteRT composed name.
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
    console.error(`SKIP bench-runtime-wasi-nn-litert-cpu: missing prereq: ${pre.missing}`);
    console.error('    Build recipe:');
    console.error('      bash scripts/compose-wasi-nn-litert-static-cpu.sh');
    console.error('      bash scripts/compose-runtime.sh --provider=wasi-nn-litert-static-cpu');
    console.error('    Fixture: $HOME/git/cognition-models/mobilenet-v2-litert/');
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
    // The LiteRT wasm-static composed .wasm was built against the V2
    // shape of `wasip2:host/primitives` (21-slot table — includes the
    // extended clock/env surface). The pipeline defaults to V1 (19
    // slots); mismatch triggers `canon-lower target func_idx=19
    // exceeds the HostCallback's declared num_funcs=19` at
    // instantiation.
    primitivesNames: slotsFor(deriveWireSlots(resolve(PUBLIC_ROOT, COMPOSED_NAME)), 'wasip2:host/primitives@0.1.0'),
    // Smoke opens both model + input under a /models preopen. Same
    // fixture layout compose-wasi-nn-litert-static-cpu.sh mounts for
    // native `wasmtime run --dir $HOME/git/cognition-models/
    // mobilenet-v2-litert::/models`.
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: FIXTURE_DIR },
    ]),
    // `skipInterfaces` REMOVES an entry from speech.js's default
    // import spec (see `buildImportSpec` line ~1800) — so it means
    // "the composed .wasm handles this internally, don't register a
    // host provider for it". The composed LiteRT smoke does NOT
    // import `host:onnx-runtime/runtime@0.1.0` (that's the Inflect
    // workload's Layer-1); registering it would still pass through
    // the runtime-guest, but skipping keeps the wire clean.
    //
    // The terminal-* interfaces (five of them) DO remain as open
    // imports on the composed and are covered by the default entries
    // in speech.js's import spec (null/stdio-none routers) — so they
    // must NOT appear in skipInterfaces.
    //
    // NO host:litert-runtime — fused into the composed via
    // scripts/compose-wasi-nn-litert-static-cpu.sh step 4a.
    // NO browser:webgpu — this is the CPU lane; no webgpuProvider set.
    // NO host:artifact-service — the composed .wasm doesn't import it
    //   (verified via `wasm-tools component wit` at build time; the
    //   smoke uses wasi:filesystem preopens, not artifact-service).
    skipInterfaces: [
      'host:onnx-runtime/runtime@0.1.0',
    ],
  });

  const { boot, instanceHandle } = await bootRuntimePipeline();

  // `tester#run` signature (from crates/wasi-nn-litert-mobilenet-smoke):
  //   run(model-path: string, input-path: string) -> result<smoke-result, string>
  const argFrame = encodeFrame([
    val.string(`/models/${MODEL_TFLITE}`),
    val.string(`/models/${INPUT_BIN}`),
  ]);

  // Warm-vs-cold inner-loop support (same discipline as
  // bench-runtime-ort-wasm.mjs). When INFLECT_INNER_RUNS > 1 the driver
  // loops the callExport() N times against the ALREADY-BOOTED
  // runtime-guest + composed instance. First RUN: line is cold
  // (runtime-guest boot + composed instantiation + WASI-fs preopen
  // setup dominant); subsequent lines carry `warm=1` so the shell
  // aggregator can separate cold-inclusive from steady-state
  // per-inference cost. Distinguishes "how much of the 665ms is
  // one-time boot" from "how much recurs per session.run".
  //
  // NOTE: The LiteRT wasm-static smoke re-loads its model bytes from
  // wasi:filesystem preopen on EVERY tester#run call — that per-run
  // work is included in inference_ms. A future signal-extraction
  // improvement would add an internal warm-run hook to the smoke
  // crate itself, but for now warm-vs-cold captures the
  // wasmos-browser boot overhead vs the recurring per-run cost.
  const INNER_RUNS = Math.max(1, parseInt(process.env.INFLECT_INNER_RUNS || '1', 10));

  const sampleCountRefs = [];
  const argmaxRefs = [];
  const argmaxValueRefs = [];

  for (let i = 0; i < INNER_RUNS; i++) {
    // Two clocks: `iterT0` for the per-iteration wall (cold iter
    // includes only the callExport span since boot happened once
    // above); `wallT0` fossilizes the cold-inclusive "how long from
    // process start to first result" span, reported once on iter 0.
    const iterT0 = nowMs();
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'tegmentum:wasi-nn-litert-mobilenet-smoke/tester#run',
      argFrame,
    );
    const inferenceMs = nowMs() - iterT0;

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
    const argmax = rec.find(([k]) => k === 'argmax')[1].val >>> 0;
    const argmaxValueEntry = rec.find(([k]) => k === 'argmax-value');
    const argmaxValue = argmaxValueEntry ? argmaxValueEntry[1].val : NaN;
    sampleCountRefs.push(sampleCount);
    argmaxRefs.push(argmax);
    argmaxValueRefs.push(argmaxValue);

    if (argmax !== EXPECTED_ARGMAX) {
      throw new Error(
        `bench: argmax=${argmax}, expected ${EXPECTED_ARGMAX} `
        + `(gold baseline — divergence means wasm-side LiteRT tensor `
        + `plumbing broke; see docs/litert-wasm-phases/PHASE_2_5B_FINDINGS.md)`,
      );
    }
    const argmaxValueDelta = Math.abs(argmaxValue - EXPECTED_ARGMAX_VALUE_APPROX);
    if (argmaxValueDelta > ARGMAX_VALUE_EPSILON) {
      throw new Error(
        `bench: argmax_value=${argmaxValue}, expected ~${EXPECTED_ARGMAX_VALUE_APPROX} `
        + `(|delta|=${argmaxValueDelta.toExponential(2)} > ${ARGMAX_VALUE_EPSILON}); `
        + `browser-lane accumulation may differ from native by ULPs, but this delta `
        + `is beyond that noise floor.`,
      );
    }

    const iterWallMs = nowMs() - iterT0;
    // `wall_ms` on the cold iteration is DIFFERENT from later warm
    // iterations: for the cold iter we report the full cold-inclusive
    // wall (from process start through this iter — includes runtime-
    // guest boot + composed instantiation + FS preopen setup). For
    // warm iters we report per-iteration wall (just the callExport
    // span). This split lets the shell aggregator take
    // `inference_median_ms` / `wall_median_ms` from warm-only lines
    // and `cold_wall_ms` from the cold line.
    const wallMs = i === 0 ? (nowMs() - wallT0) : iterWallMs;
    process.stdout.write(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} samples=${sampleCount} `
      + `warm=${i === 0 ? 0 : 1}\n`,
    );
    process.stdout.write(
      `CORR: argmax=${argmax} argmax_expected=${EXPECTED_ARGMAX} `
      + `pass=true fixture=mobilenetv2_litert\n`,
    );
  }

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-wasi-nn-litert-cpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
