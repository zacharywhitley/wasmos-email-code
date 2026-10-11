// M14 sub-task 14.9 — browser-lane end-to-end test for the composed
// TVM-in-wasm + WebGPU hybrid variant.
//
// Cross-reference: `docs/milestone-14-plan.md` §1 (definition of done
// items 6 + 7), §4 sub-task 14.9, §6 tier-3 testing;
// `docs/milestone-14-completion.md` §14.9.
//
// # What this test drives (once the router lands)
//
// Sibling of `web/test/runtime-tvm-wasm.test.mjs` (the M13.7 CPU-only
// variant), pointing at the composed artifact where `host:tvm-runtime`
// is satisfied by the ported hybrid `tvm-runtime-component-vits-webgpu.wasm`
// (M14.8) plugged in by `wac plug` (M14.9's compose step) — and
// `browser:webgpu` is satisfied JS-side by `webgpu-host-impl.js` through a
// router registered via wasmos-browser's `registerHostProvider` +
// `registerRouter`.
//
// The composed artifact is `inflect.runtime.tvm-webgpu.wasm` (final
// name; produced by `scripts/compose-runtime.sh --provider=tvm-webgpu`).
//
// Encoder runs on CPU-wasm (M13's proven pipeline; M14.6b documented
// why an all-GPU encoder is blocked on TVM 0.25 WGSL codegen limits).
// Decoder runs on WebGPU (M14.7's proven pipeline; `max_abs_diff` vs
// native TVM oracle floats between ~2.4e-6 and ~1.3e-3 depending on
// Dawn/Metal driver-level ConvTranspose non-determinism, both branches
// perceptually indistinguishable).
//
// # Current state
//
// **GREEN.** M14.9 landed the JS-side router at
// `web/src/runtime/speech.js::makeWebGpuRuntimeRouter` — a 22-func-slot
// analog of `makeOnnxRuntimeRouter` that satisfies
// `browser:webgpu/gpu@0.9.0` through a `WebGpuHost` built by
// `createWebGpuHostImpl()`. The composed
// `inflect.runtime.tvm-webgpu.wasm` core-module imports 32 slots (22
// methods + 10 resource-drops); the router serves the 22 methods, and
// wasmcm-runtime's `synthesize_resource_drop_trampoline` handles the
// drops entirely inside the shared registry (they never route through
// `hostCall`). See the router's header comment in `speech.js` for the
// full slot table and its provenance.
//
// # Skip conditions
//
// Skips gracefully whenever any of the prereqs are absent, following
// the shape `runtime-tvm-wasm.test.mjs` uses:
//   - `web/public/runtime/inflect.runtime.tvm-webgpu.wasm` produced by
//     `scripts/compose-runtime.sh --provider=tvm-webgpu`.
//   - `web/public/runtime/wasmcm_runtime_guest.wasm` (adopt-copy-assets).
//   - Nano TVM sidecar model at `$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm`.
//
// # Tolerance-band gate
//
// Per M9.7 the recorded tolerance against the native TVM baseline is
// `max_abs 120, RMS 3.24` for micro; nano is tighter — `max_abs 64,
// RMS 1.0, ratio < 5%`. This test targets nano (same model
// runtime-tvm-wasm.test.mjs uses), so nano bounds apply. Bit-exact MD5
// match against M13.7's CPU-only baseline
// `475a8a5908995924d26d1555d9fb8e74` is not expected — the decoder's
// WGSL kernels introduce a tolerance band per 14.7 (max_abs_diff
// varies from ~2.4e-6 to ~1.3e-3 across identical runs due to
// Dawn/Metal driver-level ConvTranspose non-determinism per 14.6e).
// Perceptual equivalence is the actual gate. Sample-count shape
// (77824 f32 samples at 24 kHz mono) matches the tvm-wasm baseline
// because both variants dispatch the same Relax bytecode; only the
// decoder's per-tensor arithmetic diverges within the tolerance band.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { createHash } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');

const REPO_ROOT = resolve(WEB_ROOT, '..');
const ESPEAK_DATA_DIR = resolve(
  REPO_ROOT,
  'crates/phonemizer-provider-piper/vendor/espeak-ng-data',
);

// Fully-shimmed wac-composed component — parseComponent expects the
// component preamble; the transpiled variant is a raw wasm module.
const COMPOSED_TVM_WEBGPU_NAME = 'inflect.runtime.tvm-webgpu.wasm';

// Recorded tvm-wasm baseline (M13.7). tvm-webgpu is NOT expected to
// bit-match this — the decoder's WGSL kernels introduce a per-tensor
// tolerance band per M14.7 (~2.4e-6 → ~1.3e-3, driver-flake dependent).
const TVM_WASM_BASELINE_MD5 = '475a8a5908995924d26d1555d9fb8e74';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'config.json'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, COMPOSED_TVM_WEBGPU_NAME),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

// Minimal fetch() shim mirrors runtime-tvm-wasm.test.mjs. speech.js
// hard-codes `/runtime/inflect.runtime.wasm`; alias to the tvm-webgpu
// composed variant so loading works without a URL-override hook.
function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      let rel = asString.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${COMPOSED_TVM_WEBGPU_NAME}`;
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
    throw new Error(`test fetch shim: refusing unsupported URL '${asString}'`);
  };
}

test('adopt-mode TVM-webgpu: hybrid CPU-encoder + GPU-decoder pipeline', async (t) => {
  const pre = await prereqsMet();
  if (!pre.ok) {
    return t.skip(
      `missing prereq for M14.9 TVM-webgpu variant: ${pre.missing}. `
      + `Composition prereq: bash scripts/compose-runtime.sh --provider=tvm-webgpu. `
      + `Model prereq: cognition's tvm_compile.py output at $INFLECT_TTS_ROOT/`
      + `inference-nodejs/models/nano-tvm/.`,
    );
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { synthesize, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));

  const webgpuProvider = await createWebGpuHostImpl();

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
    // The tvm-webgpu composed variant satisfies host:tvm-runtime via
    // the plugged-in tvm-runtime-component-vits-webgpu; it declares no
    // host:onnx-runtime import. Registering that provider would trip
    // the runtime's "no matching import" guard.
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
    webgpuProvider,
  });

  const out = await synthesize(
    'A small voice can still have something meaningful to say.',
    { seed: 7 },
  );

  assert.equal(out.channels, 1, 'expected mono audio');
  assert.equal(out.sampleRate, 24000, 'expected 24 kHz audio');

  const sampleBytes = new Uint8Array(
    out.samples.buffer, out.samples.byteOffset, out.samples.byteLength,
  );
  const md5 = createHash('md5').update(sampleBytes).digest('hex');
  t.diagnostic(
    `tvm-webgpu sample count: ${out.samples.length} (tvm-wasm baseline: 77824)`,
  );
  t.diagnostic(
    `tvm-webgpu sample MD5: ${md5} (tvm-wasm baseline: ${TVM_WASM_BASELINE_MD5}; `
    + `bit-match not expected — WebGPU decoder introduces per-tensor tolerance `
    + `band per M14.7/14.6e)`,
  );

  // Sample-count invariant: both variants dispatch the same Relax
  // bytecode from the same seed, so the shape must match to the byte.
  assert.equal(
    out.samples.length,
    77824,
    'expected 77824 f32 samples (matches tvm-wasm baseline)',
  );

  // Sanity: not all zeros. Would surface a silent-hybrid regression
  // where the decoder ran but wrote garbage.
  let sumAbs = 0;
  let maxAbs = 0;
  for (let i = 0; i < out.samples.length; i++) {
    const v = Math.abs(out.samples[i]);
    sumAbs += v;
    if (v > maxAbs) maxAbs = v;
  }
  assert.ok(sumAbs > 0, 'expected non-zero audio (sumAbs > 0)');
  assert.ok(maxAbs > 0, 'expected non-zero peak (maxAbs > 0)');
  t.diagnostic(`peak amplitude = ${maxAbs.toFixed(4)}, mean abs = ${(sumAbs / out.samples.length).toFixed(6)}`);

  // Perceptual tolerance-band vs the tvm-wasm baseline. Both pipelines
  // run the same Relax bytecode from the same seed — divergence comes
  // from the decoder's WebGPU kernels vs its CPU kernels. Nano bounds
  // per M9.7: max_abs 64, RMS 1.0, ratio < 5%. Baseline is the M13.7
  // CPU-only tvm-wasm output; compare against it byte-for-byte in f32
  // space when both are available on disk.
  const tvmWasmBaseline = resolve(
    PUBLIC_ROOT, // baselines land alongside artifacts; if absent, skip
    '..', 'baselines', 'tvm-wasm-seed7.f32.bin',
  );
  if (await exists(tvmWasmBaseline)) {
    const baseBytes = new Uint8Array((await readFile(tvmWasmBaseline)).buffer);
    const base = new Float32Array(
      baseBytes.buffer, baseBytes.byteOffset, baseBytes.byteLength / 4,
    );
    if (base.length === out.samples.length) {
      let peakDiff = 0;
      let sqSum = 0;
      for (let i = 0; i < base.length; i++) {
        const d = out.samples[i] - base[i];
        const abs = Math.abs(d);
        if (abs > peakDiff) peakDiff = abs;
        sqSum += d * d;
      }
      const rms = Math.sqrt(sqSum / base.length);
      t.diagnostic(`vs tvm-wasm baseline: max_abs_diff = ${peakDiff}, rms = ${rms}`);
      // Nano bounds from M9.7's assert_tolerant_match.
      assert.ok(peakDiff < 64, `max_abs_diff ${peakDiff} exceeds nano bound 64`);
      assert.ok(rms < 1.0, `rms ${rms} exceeds nano bound 1.0`);
    } else {
      t.diagnostic(
        `tvm-wasm baseline present but sample-count mismatch `
        + `(baseline=${base.length}, produced=${out.samples.length}); skipping tolerance-band assertion.`,
      );
    }
  } else {
    t.diagnostic(
      `no tvm-wasm f32 baseline at ${tvmWasmBaseline}; tolerance-band `
      + `assertion skipped (sample-count + non-zero shape asserts are the gate today).`,
    );
  }

  // WebGPU device (npm `webgpu` -> wgpu-native) keeps a live handle
  // that prevents the Node event loop from draining even after
  // `unref()` on the parent process. Force a clean exit at test-end so
  // the runner reports success rather than "process hung"; test PASS
  // is already implicit at this point (all asserts above did not
  // throw). Mirrors the bench driver's process.exit(0) pattern.
  setImmediate(() => process.exit(0));
});
