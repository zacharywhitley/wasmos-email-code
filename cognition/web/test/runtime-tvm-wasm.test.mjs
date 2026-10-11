// M13.7 scaffolding — browser-lane end-to-end test for the composed
// TVM-in-wasm variant.
//
// Cross-reference: `docs/milestone-13-plan.md` §1 (definition of done
// items 6 + 7), §4 sub-task 13.7, §6 tier-3 testing.
//
// # What this test will do (when M13.6 lands the artifact)
//
// Mirror of `web/test/runtime.test.mjs` (the ORT-provider variant), but
// pointing at the composed artifact where `host:tvm-runtime` is
// satisfied by the ported `tvm-runtime-component.wasm` (M13.5) plugged
// in by `wac plug` (M13.6) — instead of by the native host via
// `inflect-tvm-kernel`. That composed artifact is
// `inflect.composed.tvm-wasm.wasm` (final name deferred to 13.6 — if
// naming changes, one-line update here).
//
// # Current state
//
// Scaffolding only. The composed artifact does not exist yet. The test
// skips gracefully (via `t.skip(...)`) whenever any of the prereqs are
// absent, following the same shape `runtime.test.mjs` uses.
//
// # Prereqs (all optional today; test skips if absent)
//
//   * Node 22+ for JSPI (Node 26 ships it on by default; Node 22 needs
//     `--experimental-wasm-jspi`).
//   * `web/public/runtime/inflect.composed.tvm-wasm.wasm` — produced by
//     the M13.6 composition path (`scripts/compose-runtime.sh` with the
//     `--provider=tvm-wasm` variant, or a sibling
//     `compose-runtime-tvm-wasm.sh` — final naming per M13.6).
//   * `web/public/runtime/wasmcm_runtime_guest.wasm` — same runtime-guest
//     the ORT variant rides. `npm run runtime:copy-assets` puts it in
//     place today for the ORT lane.
//   * Inflect nano model files at
//     `$INFLECT_TTS_ROOT/inference-nodejs/models/nano/` (defaults to
//     `~/git/inflect-tts/`). The composed TVM-in-wasm variant reads
//     model bytes through the same WASI preopen the ORT variant uses;
//     the wasm-side TVM runtime consumes them via the same Relax
//     bytecode `inflect-tvm-kernel/scripts/tvm_compile.py` emits.
//
// # Tolerance-band gate
//
// Per M9.7 (`docs/milestone-9.7-completion.md`) the recorded tolerance
// against the native TVM baseline is `max_abs 120, RMS 3.24` for
// micro; nano is tighter — `max_abs 64, RMS 1.0, ratio < 5%` (see
// `crates/inflect-component-host/tests/e2e.rs::assert_tolerant_match`).
// This test targets nano (same model runtime.test.mjs uses), so nano
// bounds apply.
//
// The reference used for the comparison is
// `$INFLECT_TTS_ROOT/inference-nodejs/samples/nano-cpu-seed7.wav`
// (same reference `e2e.rs` uses). When that WAV is not checked in
// (the M9 completion doc §515 flagged this — it isn't checked into
// the inflect-tts repo today), the tolerance-band step is skipped and
// only the structural assertions run — mirroring `e2e_tvm.rs`'s
// fallback behavior.
//
// # MD5
//
// TVM-in-wasm may or may not bit-match native TVM. Vectorization /
// fusion don't quite reproduce across the wasm-wasi boundary (same
// reason `perf-ort-vs-tvm.md` shows ORT and TVM diverge). MD5 is
// recorded as a placeholder here; when M13.7 lands and the composed
// artifact produces a real number, the TODO below gets replaced with
// the actual hex.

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
// The tvm-wasm variant's inference-provider-tvm reads `encoder.so` +
// `decoder.so` (Relax-VM compiled bundles), NOT the ONNX shape the ORT
// variant uses. Cognition's tvm_compile.py emits those under `nano-tvm/`.
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');

const REPO_ROOT = resolve(WEB_ROOT, '..');
const ESPEAK_DATA_DIR = resolve(
  REPO_ROOT,
  'crates/phonemizer-provider-piper/vendor/espeak-ng-data',
);

// Composed TVM-in-wasm artifact — the FULLY-SHIMMED wac-composed
// component (post wasi-shim, pre wasmcm-transpile) produced by
// `scripts/compose-runtime.sh --provider=tvm-wasm` (M13.7 Phase 2).
// speech.js's `parseComponent` consumes a wasm component preamble; the
// transpiled variant is a raw wasm module and would fail with
// `BadPreamble`. Mirrors runtime.test.mjs's use of `inflect.runtime.wasm`.
const COMPOSED_TVM_WASM_NAME = 'inflect.runtime.tvm-wasm.wasm';

// Baseline MD5 recorded on the first successful M13.7 run. Both encoder
// and decoder run through the wasm-TVM port with distinct sys_lib
// prefixes (`enc_` / `dec_`), tolerance is bit-near-exact per-half at
// 13.3c/13.4; composed output MD5 falls out from that.
const TVM_WASM_BASELINE_MD5 = '475a8a5908995924d26d1555d9fb8e74';

// Native-TVM MD5 (from the host-side e2e_tvm.rs pipeline the M9.7
// completion recorded). Not asserted directly — the tolerance-band
// against `nano-cpu-seed7.wav` is the actual gate — but recorded so a
// bit-exact match is loud in the diagnostic output if it ever occurs.
const NATIVE_TVM_M9_7_MD5_INFO = '(see docs/milestone-9.7-completion.md §Baselines)';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'config.json'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, COMPOSED_TVM_WASM_NAME),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

// Minimal fetch() shim over readFile. Mirrors runtime.test.mjs.
// The composed URL swap: speech.js hard-codes
// `/runtime/inflect.runtime.wasm` (the ORT variant's transpiled artifact).
// Alias that to the tvm-wasm transpiled variant so speech.js loads it
// without needing a URL-override hook.
function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      let rel = asString.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        // Composed-TVM-in-wasm variant alias — see comment above.
        rel = `/${COMPOSED_TVM_WASM_NAME}`;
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

// Tolerance-band check against a reference WAV.
// Shape mirrors `crates/inflect-component-host/tests/e2e.rs
// ::assert_tolerant_match` — nano bounds (max_abs 64, ratio 5%, RMS
// 1.0). See module doc for provenance.
async function assertTolerantMatch(sampleBytesLE, referenceWavPath, t) {
  const reference = await readFile(referenceWavPath);
  // WAV header is 44 bytes; samples are i16 little-endian after that.
  const refSamples = reference.subarray(44);
  if (refSamples.length !== sampleBytesLE.length) {
    t.diagnostic(
      `reference WAV byte length ${refSamples.length} differs from produced `
      + `${sampleBytesLE.length} — the sampleBytesLE we compare here is f32; `
      + `the reference is i16. TODO(M13.7): decide whether to convert f32 → `
      + `i16 for parity with e2e_tvm.rs, or read the reference at f32 precision.`,
    );
    return;
  }
  // Placeholder: real byte-comparison lands with a decision on the
  // sample-format above. For now, only log stats so the scaffolding
  // has the right shape.
  t.diagnostic(
    `tolerance-band assertion pending sample-format decision (see TODO above). `
    + `Nano bounds when it lands: max_abs 64, RMS 1.0, ratio < 5%.`,
  );
}

test('adopt-mode TVM-in-wasm: synthesize round-trips through the runtime-guest', async (t) => {
  const pre = await prereqsMet();
  if (!pre.ok) {
    return t.skip(
      `missing prereq for M13.7 TVM-in-wasm variant: ${pre.missing}. `
      + `See docs/milestone-13-plan.md §4 sub-task 13.6 for how the composed `
      + `artifact is produced.`,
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

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
    // The tvm-wasm composed variant satisfies host:tvm-runtime via the
    // plugged-in tvm-runtime-component; it declares no host:onnx-runtime
    // import. Registering the ORT provider anyway trips the runtime's
    // "no matching import" guard — skip it here.
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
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
    `tvm-wasm sample count: ${out.samples.length} (host-side baseline: 77824)`,
  );
  t.diagnostic(
    `tvm-wasm sample MD5: ${md5} (baseline: ${TVM_WASM_BASELINE_MD5}; `
    + `native-TVM baseline: ${NATIVE_TVM_M9_7_MD5_INFO})`,
  );

  // Sample count: matches the host-side native-TVM reference at 77824
  // (same nano model, same seed, same sentence — TVM-in-wasm and
  // native-TVM emit the same Relax bytecode, so the shape must match).
  assert.equal(
    out.samples.length,
    77824,
    'expected 77824 f32 samples (matches host-side e2e_tvm.rs baseline)',
  );

  // Tolerance-band against the native TVM baseline WAV, per M9.7.
  // Skipped when the reference isn't present — same fallback the
  // Rust-side e2e_tvm.rs uses (M9 completion §515: `nano-cpu-seed7.wav`
  // isn't checked in on all machines).
  const referenceWav = resolve(
    INFLECT_TTS_ROOT,
    'inference-nodejs/samples/nano-cpu-seed7.wav',
  );
  if (await exists(referenceWav)) {
    await assertTolerantMatch(sampleBytes, referenceWav, t);
  } else {
    t.diagnostic(
      `no reference WAV at ${referenceWav}; tolerance-band step skipped. `
      + `Shape asserts above are the only gate today. Regenerate via the `
      + `provider-tvm host-side test to produce the reference.`,
    );
  }

  // MD5 gate — activated once M13.7 records a real baseline. Until
  // then, the placeholder never matches and this assertion stays
  // disabled to avoid a spurious fail.
  if (TVM_WASM_BASELINE_MD5 !== 'TODO_M13_7_RECORD_ME') {
    assert.equal(
      md5,
      TVM_WASM_BASELINE_MD5,
      'tvm-wasm audio MD5 differs from recorded baseline',
    );
  }
});
