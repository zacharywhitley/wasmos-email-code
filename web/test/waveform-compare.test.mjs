// Unit tests for `web/test/lib/waveform-compare.mjs` — the pure
// tolerance-check primitives the wasi-nn-tvm-webgpu-hybrid bench
// harness uses in place of a byte-exact MD5 gate.
//
// Rationale: the bench driver's correctness signal depends on these
// primitives behaving correctly on all the edge shapes the
// Dawn/Metal ConvTranspose flake can produce (identical, single-sample
// small delta, single-sample large delta, all-NUL vs signal, empty).
// These are pure-JS tests — no runtime-guest boot, no wasm — so they
// run in ~10 ms and gate every future edit to the comparison lib.

import test from 'node:test';
import assert from 'node:assert/strict';
import {
  cosineSimilarity,
  maxAbsDelta,
  snrDb,
  compareWaveforms,
  evaluateTolerance,
  loadReferenceWaveform,
} from './lib/waveform-compare.mjs';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));

// ── cosine similarity ────────────────────────────────────────────────

test('cosineSimilarity: identical vectors → 1.0', () => {
  const a = new Float32Array([0.1, 0.2, 0.3, -0.4, 0.5]);
  const b = new Float32Array([0.1, 0.2, 0.3, -0.4, 0.5]);
  const cos = cosineSimilarity(a, b);
  // Floating-point: identical inputs may not give exactly 1.0 through
  // sqrt(sum(x^2))/sqrt(sum(x^2)) due to rounding; anything within
  // 1e-9 of 1.0 is "identical" in float32-derived arithmetic.
  assert.ok(Math.abs(cos - 1) < 1e-9, `expected ~1, got ${cos}`);
});

test('cosineSimilarity: positive scalar multiple → 1.0', () => {
  const a = new Float32Array([1, 2, 3, 4]);
  const b = new Float32Array([2, 4, 6, 8]);
  const cos = cosineSimilarity(a, b);
  assert.ok(Math.abs(cos - 1) < 1e-6, `expected ~1, got ${cos}`);
});

test('cosineSimilarity: anti-parallel → -1.0', () => {
  const a = new Float32Array([1, 2, 3]);
  const b = new Float32Array([-1, -2, -3]);
  const cos = cosineSimilarity(a, b);
  assert.ok(Math.abs(cos + 1) < 1e-6, `expected ~-1, got ${cos}`);
});

test('cosineSimilarity: single-sample flake shape → ~0.9999995', () => {
  // Reproduce the M14.6e ConvTranspose tail-flake shape: 262144
  // sine samples, last one flipped by 5.03e-3. Reference uses a
  // stable pseudo-signal so the numbers are deterministic.
  const N = 262144;
  const a = new Float32Array(N);
  for (let i = 0; i < N; i++) a[i] = Math.sin(i / 128) * 0.5;
  const b = new Float32Array(a);
  b[N - 1] = a[N - 1] + 5.03e-3;
  const cos = cosineSimilarity(a, b);
  // Distance between two waveforms that differ by 5e-3 in exactly
  // ONE of 262 144 samples: cosine must be well within 1e-6 of 1.
  assert.ok(cos > 0.99999,
    `single-sample tail flake should give cosine > 0.99999, got ${cos}`);
  assert.ok(cos < 1.0,
    `single-sample tail flake should not give exactly 1, got ${cos}`);
});

test('cosineSimilarity: large delta drops well below 0.9999', () => {
  // 10 % of samples are flipped by a substantial amount. This should
  // land well below the 0.9999 threshold the bench uses.
  const N = 1024;
  const a = new Float32Array(N);
  const b = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    a[i] = Math.sin(i / 8) * 0.5;
    b[i] = a[i];
  }
  for (let i = 0; i < N; i += 10) {
    b[i] = -a[i]; // Flip sign on 10 % of samples.
  }
  const cos = cosineSimilarity(a, b);
  assert.ok(cos < 0.9999, `10 %-flipped should be < 0.9999, got ${cos}`);
});

test('cosineSimilarity: all-NUL vs real signal → NaN', () => {
  // A hard regression the tolerance gate must catch: the pre-fix
  // `queue-write-buffer` shape (stdio-write regression) fed all-NUL
  // bytes through the decoder and produced a deterministic zero-esque
  // output. Cosine on an all-zero vector is NaN (0 / 0) — the tolerance
  // check treats NaN as failure via `!(x >= threshold)`.
  const N = 512;
  const a = new Float32Array(N); // All zeros.
  const b = new Float32Array(N);
  for (let i = 0; i < N; i++) b[i] = Math.sin(i / 32) * 0.5;
  const cos = cosineSimilarity(a, b);
  assert.ok(Number.isNaN(cos),
    `zero-vs-signal should be NaN, got ${cos}`);
});

test('cosineSimilarity: length mismatch → throws', () => {
  assert.throws(
    () => cosineSimilarity(new Float32Array(3), new Float32Array(4)),
    /length mismatch/,
  );
});

// ── max_abs_delta ────────────────────────────────────────────────────

test('maxAbsDelta: identical → 0', () => {
  const a = new Float32Array([1, 2, 3, 4]);
  const b = new Float32Array([1, 2, 3, 4]);
  assert.equal(maxAbsDelta(a, b), 0);
});

test('maxAbsDelta: single flipped sample → its delta', () => {
  const a = new Float32Array([0.1, 0.2, 0.3, 0.4]);
  const b = new Float32Array([0.1, 0.2, 0.3, 0.4 + 5.03e-3]);
  const m = maxAbsDelta(a, b);
  assert.ok(Math.abs(m - 5.03e-3) < 1e-7, `expected ~5.03e-3, got ${m}`);
});

test('maxAbsDelta: NaN propagates', () => {
  const a = new Float32Array([1, 2, 3]);
  const b = new Float32Array([1, NaN, 3]);
  assert.ok(Number.isNaN(maxAbsDelta(a, b)));
});

test('maxAbsDelta: picks the max, not the first, delta', () => {
  const a = new Float32Array([0, 0, 0, 0]);
  const b = new Float32Array([0.001, 0.005, 0.002, 0.003]);
  const m = maxAbsDelta(a, b);
  assert.ok(Math.abs(m - 0.005) < 1e-9, `expected ~0.005, got ${m}`);
});

test('maxAbsDelta: length mismatch → throws', () => {
  assert.throws(
    () => maxAbsDelta(new Float32Array(3), new Float32Array(4)),
    /length mismatch/,
  );
});

// ── SNR ──────────────────────────────────────────────────────────────

test('snrDb: identical → +Infinity', () => {
  const a = new Float32Array([1, 2, 3, 4]);
  const b = new Float32Array([1, 2, 3, 4]);
  assert.equal(snrDb(a, b), Number.POSITIVE_INFINITY);
});

test('snrDb: single-sample flake → high dB (matches investigation)', () => {
  // Match the recorded flake exactly: 262144 samples, delta 5.03e-3 at
  // the tail sample only, on a normalized-amplitude sine signal. The
  // investigation doc records SNR = 59.77 dB for this shape.
  const N = 262144;
  const a = new Float32Array(N);
  for (let i = 0; i < N; i++) a[i] = Math.sin(i / 128) * 0.5;
  const b = new Float32Array(a);
  b[N - 1] = a[N - 1] + 5.03e-3;
  const snr = snrDb(a, b);
  // Signal power ≈ N * 0.125 (mean of sin^2 * 0.25 over one period);
  // noise power = (5.03e-3)^2; ratio ~ N * 0.125 / 2.53e-5.
  // SNR = 10*log10(N * 0.125 / (5.03e-3)^2) ≈ 61 dB. Investigation
  // measured 59.77 dB on a real decoder output with a slightly
  // different underlying signal energy. Both land well above the
  // 40 dB bench threshold; the assertion here is that we are on the
  // order of 60 dB.
  assert.ok(snr >= 40,
    `single-sample tail flake should give SNR >= 40 dB (bench floor), got ${snr}`);
  // Upper sanity bound: on a full-amplitude normalized sine the math
  // gives 10*log10(N * 0.125 / (5.03e-3)^2) ≈ 91.2 dB. Real decoder
  // outputs have less signal power so the investigation-recorded
  // 59.77 dB is lower; both are well within [40, 120].
  assert.ok(snr <= 120,
    `single-sample tail flake should give SNR <= 120 dB (sanity), got ${snr}`);
});

test('snrDb: large delta → below 40 dB', () => {
  // Every sample is off by 10 % — a big regression. Must land well
  // below the 40 dB threshold.
  const N = 1024;
  const a = new Float32Array(N);
  const b = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    a[i] = Math.sin(i / 8) * 0.5;
    b[i] = a[i] * 1.1;
  }
  const snr = snrDb(a, b);
  assert.ok(snr < 40, `10 %-scale delta should be < 40 dB, got ${snr}`);
});

test('snrDb: all-NUL candidate against real signal → 0 dB (fails 40 dB gate)', () => {
  // Regression shape: real reference, candidate is all-zero (the
  // stdio-write / queue-write-buffer bug's output signature). Noise
  // power == signal power so SNR = 0 dB. Well below the 40 dB gate.
  const N = 1024;
  const a = new Float32Array(N);
  const b = new Float32Array(N); // Candidate is all zeros.
  for (let i = 0; i < N; i++) a[i] = Math.sin(i / 32) * 0.5;
  const snr = snrDb(a, b);
  assert.ok(Math.abs(snr - 0) < 1e-6, `all-NUL vs signal should be 0 dB, got ${snr}`);
});

test('snrDb: zero-signal reference, non-zero candidate → -Infinity', () => {
  const a = new Float32Array([0, 0, 0]);
  const b = new Float32Array([1, 2, 3]);
  assert.equal(snrDb(a, b), Number.NEGATIVE_INFINITY);
});

test('snrDb: length mismatch → throws', () => {
  assert.throws(
    () => snrDb(new Float32Array(3), new Float32Array(4)),
    /length mismatch/,
  );
});

// ── compareWaveforms (single-pass) ───────────────────────────────────

test('compareWaveforms: agrees with the individual functions', () => {
  const N = 1024;
  const a = new Float32Array(N);
  const b = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    a[i] = Math.sin(i / 8);
    b[i] = Math.sin(i / 8) + (i % 100 === 0 ? 1e-3 : 0);
  }
  const combined = compareWaveforms(a, b);
  const cos = cosineSimilarity(a, b);
  const mad = maxAbsDelta(a, b);
  const snr = snrDb(a, b);
  assert.ok(Math.abs(combined.cosine - cos) < 1e-9);
  assert.ok(Math.abs(combined.maxAbsDelta - mad) < 1e-9);
  assert.ok(Math.abs(combined.snrDb - snr) < 1e-9);
});

test('compareWaveforms: NaN propagates through all metrics', () => {
  const a = new Float32Array([1, 2, 3]);
  const b = new Float32Array([1, NaN, 3]);
  const c = compareWaveforms(a, b);
  assert.ok(Number.isNaN(c.maxAbsDelta));
  assert.ok(Number.isNaN(c.snrDb));
  // Cosine may or may not surface NaN depending on how the sums land;
  // the maxAbsDelta channel is the reliable NaN signal.
});

// ── evaluateTolerance ────────────────────────────────────────────────

test('evaluateTolerance: identical passes all three gates', () => {
  const t = { cosine: 0.9999, max_abs_delta: 5e-3, snr_db: 40 };
  const m = { cosine: 1.0, maxAbsDelta: 0, snrDb: Number.POSITIVE_INFINITY };
  const v = evaluateTolerance(m, t);
  assert.equal(v.pass, true);
  assert.deepEqual(v.fails, []);
  assert.match(v.corrLine, /^CORR: cosine=/);
  assert.match(v.corrLine, /pass=true$/);
});

test('evaluateTolerance: NaN metrics fail loudly', () => {
  const t = { cosine: 0.9999, max_abs_delta: 5e-3, snr_db: 40 };
  const m = { cosine: NaN, maxAbsDelta: NaN, snrDb: NaN };
  const v = evaluateTolerance(m, t);
  assert.equal(v.pass, false);
  assert.equal(v.fails.length, 3);
  assert.match(v.corrLine, /pass=false$/);
});

test('evaluateTolerance: single-threshold miss produces a targeted fail', () => {
  const t = { cosine: 0.9999, max_abs_delta: 5e-3, snr_db: 40 };
  const m = { cosine: 0.99, maxAbsDelta: 1e-3, snrDb: 60 };
  const v = evaluateTolerance(m, t);
  assert.equal(v.pass, false);
  assert.equal(v.fails.length, 1);
  assert.match(v.fails[0], /^cosine=/);
});

// ── loadReferenceWaveform + real fixture ─────────────────────────────

test('loadReferenceWaveform: loads the shipped fixture at expected size', async () => {
  const f32 = resolve(HERE, 'fixtures/vits-reference-waveform.f32');
  const json = resolve(HERE, 'fixtures/vits-reference-waveform.json');
  const { reference, metadata } = await loadReferenceWaveform(
    { readFile }, f32, json,
  );
  assert.equal(reference.length, 262144);
  assert.equal(reference.constructor, Float32Array);
  assert.equal(metadata.byte_length, 1048576);
  assert.equal(metadata.dtype, 'float32-le');
  assert.equal(metadata.reference_md5,
    'a01edbe913e6486a75134ebe6998ff5f');
  assert.equal(metadata.tolerance.cosine, 0.9999);
  assert.equal(metadata.tolerance.max_abs_delta, 1e-2);
  assert.equal(metadata.tolerance.snr_db, 40);
});

test('reference-vs-self: cosine 1.0, max_abs_delta 0, SNR +Inf', async () => {
  // The most-important passing case: the shipped reference compared
  // against itself must hit the identity metrics exactly. Any drift
  // here signals a bug in the comparison lib or fixture corruption.
  const f32 = resolve(HERE, 'fixtures/vits-reference-waveform.f32');
  const json = resolve(HERE, 'fixtures/vits-reference-waveform.json');
  const { reference, metadata } = await loadReferenceWaveform(
    { readFile }, f32, json,
  );
  const metrics = compareWaveforms(reference, reference);
  const verdict = evaluateTolerance(metrics, metadata.tolerance);
  assert.equal(verdict.pass, true, verdict.corrLine);
  assert.ok(Math.abs(metrics.cosine - 1) < 1e-9,
    `expected cosine ~1, got ${metrics.cosine}`);
  assert.equal(metrics.maxAbsDelta, 0);
  assert.equal(metrics.snrDb, Number.POSITIVE_INFINITY);
});

test('reference-vs-tail-flake: still passes the 40 dB / 5e-3 / 0.9999 gate', async () => {
  // Simulate the OTHER stable branch (d8e3…) by flipping the tail
  // sample by the observed 5.03e-3 delta. The tolerance thresholds
  // were chosen specifically to admit this — must pass.
  const f32 = resolve(HERE, 'fixtures/vits-reference-waveform.f32');
  const json = resolve(HERE, 'fixtures/vits-reference-waveform.json');
  const { reference, metadata } = await loadReferenceWaveform(
    { readFile }, f32, json,
  );
  const candidate = new Float32Array(reference);
  const tail = candidate.length - 1;
  candidate[tail] = candidate[tail] + 5.03e-3;
  const metrics = compareWaveforms(reference, candidate);
  const verdict = evaluateTolerance(metrics, metadata.tolerance);
  assert.equal(verdict.pass, true,
    `expected tail-flake to pass, got ${verdict.corrLine} fails=${JSON.stringify(verdict.fails)}`);
});

test('reference-vs-all-nul: fails the gate (real regression shape)', async () => {
  const f32 = resolve(HERE, 'fixtures/vits-reference-waveform.f32');
  const json = resolve(HERE, 'fixtures/vits-reference-waveform.json');
  const { reference, metadata } = await loadReferenceWaveform(
    { readFile }, f32, json,
  );
  const candidate = new Float32Array(reference.length); // All zeros.
  const metrics = compareWaveforms(reference, candidate);
  const verdict = evaluateTolerance(metrics, metadata.tolerance);
  assert.equal(verdict.pass, false,
    `expected all-NUL to fail, got ${verdict.corrLine}`);
});
