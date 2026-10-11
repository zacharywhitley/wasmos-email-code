// ═════════════════════════════════════════════════════════════════════
// DORMANT — bench driver for the wasi:nn ExecuTorch adopt-mode lane.
//
// Near-copy of `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`. This
// driver is invoked once per iteration by
// `scripts/bench-wasi-nn-executorch-webgpu.sh` (which is itself
// DORMANT — see that script's header for the activation checklist).
//
// The composed artifact this driver loads
// (`wasi-nn-executorch-smoke.runtime.wasm`) does not exist today because
// the compose recipe at `scripts/compose-wasi-nn-executorch-smoke.sh`
// requires peer's v0.2+ `executorch-runtime-component` crate.
//
// See:
//   * `crates/wasi-nn-executorch-mobilenet-smoke/README.md`
//   * `docs/host-executorch-runtime-plan.md` §5.3 + §7
//   * `~/git/executorch-wasm/README.md` §"What's deferred to v0.2+"
//
// The driver's `prereqsMet` gate below returns a SKIP that the outer
// shell propagates as `exit 0` — which the outer shell in turn wraps
// with a DORMANT-error preflight so the composite exit code is 1, not
// 0, until activation.
//
// # Correctness gate (once activated)
//
// The driver expects one of two fixtures to be landed at
// $EXECUTORCH_WASM_ROOT/tests/fixtures/:
//
//   * `identity.pte` + `identity_input.bin` — identity function, output
//     ~= input. Gate: `argmax === EXPECTED_ARGMAX_IDENTITY`, whose
//     placeholder is `3` (the last index of a 4-element ramp
//     `[1.0, 2.0, 3.0, 4.0]`).
//
//   * `mobilenetv2.pte` + `mobilenetv2_sample.bin` — 1x3x224x224 fp32
//     input, 1000-logit output. Gate: `argmax === EXPECTED_ARGMAX_MOBILENETV2`,
//     whose placeholder value must be updated to the fixture-captured
//     reference at activation time (mirroring the ORT lane's `470`).
//
// The driver picks the fixture at prereq-check time — MobileNetV2 wins
// if both are present.
// ═════════════════════════════════════════════════════════════════════

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

// Fixture directory — the executorch-wasm peer smoke fixture set.
const EXECUTORCH_WASM_ROOT = process.env.EXECUTORCH_WASM_ROOT
  || '/Users/zacharywhitley/git/executorch-wasm';
const FIXTURE_DIR = resolve(EXECUTORCH_WASM_ROOT, 'tests/fixtures');

const COMPOSED_NAME = 'wasi-nn-executorch-smoke.runtime.wasm';

// PLACEHOLDER expected argmax values. Update to the fixture-captured
// reference at activation time.
//
//   * Identity fn with a strictly-increasing ramp input
//     [1.0, 2.0, 3.0, 4.0] → argmax = 3 (last element wins the max).
//   * MobileNetV2 — must be captured at fixture generation time.
//     The ORT lane uses 470 for its own MobileNetV2 fixture; the
//     ExecuTorch fixture will likely differ (different partition,
//     different weights version, different input normalization).
const EXPECTED_ARGMAX_IDENTITY = 3;
const EXPECTED_ARGMAX_MOBILENETV2 = 470; // PLACEHOLDER — verify at activation

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function pickFixture() {
  // MobileNetV2 wins when both are present — it produces bench numbers
  // directly comparable to the ORT lane.
  const mobilenetPath = resolve(FIXTURE_DIR, 'mobilenetv2.pte');
  const mobilenetInput = resolve(FIXTURE_DIR, 'mobilenetv2_sample.bin');
  if ((await exists(mobilenetPath)) && (await exists(mobilenetInput))) {
    return {
      model: mobilenetPath,
      input: mobilenetInput,
      virtualModel: '/models/mobilenetv2.pte',
      virtualInput: '/models/mobilenetv2_sample.bin',
      expectedArgmax: EXPECTED_ARGMAX_MOBILENETV2,
      tag: 'mobilenetv2',
    };
  }
  const identityPath = resolve(FIXTURE_DIR, 'identity.pte');
  const identityInput = resolve(FIXTURE_DIR, 'identity_input.bin');
  if ((await exists(identityPath)) && (await exists(identityInput))) {
    return {
      model: identityPath,
      input: identityInput,
      virtualModel: '/models/identity.pte',
      virtualInput: '/models/identity_input.bin',
      expectedArgmax: EXPECTED_ARGMAX_IDENTITY,
      tag: 'identity',
    };
  }
  return null;
}

async function prereqsMet() {
  const composed = resolve(PUBLIC_ROOT, COMPOSED_NAME);
  const runtimeGuest = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');
  if (!(await exists(composed))) return { ok: false, missing: composed };
  if (!(await exists(runtimeGuest))) return { ok: false, missing: runtimeGuest };
  const fixture = await pickFixture();
  if (!fixture) {
    return {
      ok: false,
      missing: `.pte fixture at ${FIXTURE_DIR}/{identity,mobilenetv2}.pte + companion .bin`,
    };
  }
  return { ok: true, fixture };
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
    console.error(`SKIP bench-runtime-wasi-nn-executorch-webgpu: missing prereq: ${pre.missing}`);
    console.error('    This lane is DORMANT — see crates/wasi-nn-executorch-mobilenet-smoke/README.md');
    process.exit(0);
  }

  const fixture = pre.fixture;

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
    // The smoke opens both model + input under a preopen root. Mount
    // the fixture dir at /models so the smoke crate's virtual paths
    // resolve.
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: FIXTURE_DIR },
    ]),
    // Skip interfaces the composed ExecuTorch smoke internally covers.
    // ACTIVATION NOTE: `host:executorch-runtime/runtime@0.1.0` is the
    // Layer-1 primitive that the wac-plugged executorch-runtime-component
    // will supply once it exists (v0.2+). Terminal-null-shim covers the
    // wasi:cli/terminal-* imports the same way the ORT lane does.
    skipInterfaces: [
      'host:executorch-runtime/runtime@0.1.0',
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
    ],
    webgpuProvider,
    // ACTIVATION NOTE: The `webgpuVariant` selection depends on the shape
    // of the executorch-runtime-component's browser:webgpu import table.
    // If the runtime component follows the ORT variant shape (24 wire
    // slots including `create-compute-pipeline` and
    // `on-submitted-work-done`), keep `'ort'`. If it follows the
    // tvm-batched shape (23 slots), switch to `'tvm-batched'`. Verify
    // at activation time via `wasm-tools component wit` on the composed
    // artifact.
    webgpuVariant: 'ort',
  });

  const { boot, instanceHandle } = await bootRuntimePipeline();

  // `tester#run` signature: `run(model-path: string, input-path: string) -> result<smoke-result, string>`.
  const argFrame = encodeFrame([
    val.string(fixture.virtualModel),
    val.string(fixture.virtualInput),
  ]);

  const inferT0 = nowMs();
  const resultFrame = await boot.driver.callExport(
    instanceHandle,
    'tegmentum:wasi-nn-executorch-mobilenet-smoke/tester#run',
    argFrame,
  );
  const inferenceMs = nowMs() - inferT0;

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

  if (argmax !== fixture.expectedArgmax) {
    throw new Error(
      `bench: argmax=${argmax}, expected ${fixture.expectedArgmax} `
      + `(fixture drift or ExecuTorch delegate divergence — see `
      + `${fixture.model} generator and `
      + `crates/wasi-nn-executorch-mobilenet-smoke/README.md § "Activation steps")`,
    );
  }

  const wallMs = nowMs() - wallT0;

  process.stdout.write(
    `RUN: inference_ms=${inferenceMs.toFixed(1)} `
    + `wall_ms=${wallMs.toFixed(1)} `
    + `argmax=${argmax} argmax_value=${argmaxValue} samples=${sampleCount}\n`,
  );
  process.stdout.write(
    `CORR: argmax=${argmax} argmax_expected=${fixture.expectedArgmax} `
    + `pass=true fixture=${fixture.tag}\n`,
  );

  setImmediate(() => process.exit(0));
}

main().catch((e) => {
  // eslint-disable-next-line no-console
  console.error(`bench-runtime-wasi-nn-executorch-webgpu: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
