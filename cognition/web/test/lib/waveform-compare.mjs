// Pure tolerance-based comparison primitives for f32 waveforms.
//
// Introduced by the `wasi-nn-tvm-webgpu-hybrid` bench replacement of
// the previously-hard-checked MD5 gate. Per
// `docs/tvm-webgpu-tail-nondeterminism-investigation.md`, decoder
// output exhibits 1-of-262 144-sample non-determinism from a
// Dawn/Metal ConvTranspose reduction race — perceptually inaudible
// but breaks byte-exact hashing. Cosine similarity + peak-abs-delta
// + SNR gate against a captured reference admits both stable branches
// (and any future driver-noise variant within tolerance) while still
// catching real kernel regressions.
//
// All functions are pure: they read `Float32Array` inputs, allocate
// nothing outside their return value, and never touch I/O. The bench
// driver loads the reference off disk once and calls these on each
// iteration's decoder output.
//
// Design constraints:
//
//   * Inputs must be the same length. Length mismatch is a hard
//     programming error (wrong reference or wrong graph) — throw
//     rather than silently pad / truncate.
//
//   * All three metrics tolerate NaN in the delta by returning NaN
//     for the whole metric (so the caller's threshold check fails
//     loudly rather than silently). Reference waveforms are trusted
//     not to contain NaN; if the candidate contains NaN, that itself
//     is a regression signal.
//
//   * `snrDb` for an identical pair returns `+Infinity` (delta power
//     = 0). Callers using `>= threshold` semantics get the right
//     answer without special-casing.
//
//   * All functions use plain-loop summation rather than
//     `reduce()` / `map()` — the workload is 262 144 samples per
//     call and iterator overhead is measurable at that size.

/**
 * Cosine similarity between two equal-length f32 vectors:
 *
 *   cos(a, b) = (a · b) / (||a|| * ||b||)
 *
 * Range: [-1, 1]. Identical (up to positive scalar) vectors → 1.
 * Orthogonal → 0. Anti-parallel → -1.
 *
 * @param {Float32Array} a
 * @param {Float32Array} b
 * @returns {number} cosine similarity, or NaN if either norm is zero
 *   or the delta contains NaN.
 */
export function cosineSimilarity(a, b) {
  if (a.length !== b.length) {
    throw new Error(
      `cosineSimilarity: length mismatch (${a.length} vs ${b.length})`,
    );
  }
  let dot = 0;
  let na = 0;
  let nb = 0;
  const n = a.length;
  for (let i = 0; i < n; i++) {
    const x = a[i];
    const y = b[i];
    dot += x * y;
    na += x * x;
    nb += y * y;
  }
  if (na === 0 || nb === 0) return NaN;
  // Double-precision sqrt on the accumulated squared norms; f32 was
  // used only for the elementwise multiply. This avoids catastrophic
  // cancellation on the ratio when the two vectors are nearly
  // identical.
  return dot / (Math.sqrt(na) * Math.sqrt(nb));
}

/**
 * Maximum absolute per-element delta between two equal-length f32
 * vectors:
 *
 *   max_abs_delta(a, b) = max(|a[i] - b[i]|)  for i in [0, len)
 *
 * Range: [0, +Infinity). Identical vectors → 0. NaN in either input
 * propagates to the return value.
 *
 * @param {Float32Array} a
 * @param {Float32Array} b
 * @returns {number} maximum absolute delta, or NaN if any delta is
 *   NaN.
 */
export function maxAbsDelta(a, b) {
  if (a.length !== b.length) {
    throw new Error(
      `maxAbsDelta: length mismatch (${a.length} vs ${b.length})`,
    );
  }
  let m = 0;
  const n = a.length;
  for (let i = 0; i < n; i++) {
    const d = Math.abs(a[i] - b[i]);
    // Explicit NaN propagation — `Math.abs(NaN)` is NaN, `NaN > m` is
    // false so we'd silently miss it without this branch.
    if (Number.isNaN(d)) return NaN;
    if (d > m) m = d;
  }
  return m;
}

/**
 * Signal-to-noise ratio in decibels, treating `reference` as the
 * signal and `(candidate - reference)` as the noise:
 *
 *   SNR = 10 * log10(power(reference) / power(delta))
 *
 * where power(x) = mean(x^2) (equivalent to sum-of-squares divided by
 * length; the length cancels between numerator and denominator so we
 * work with sums directly).
 *
 * Semantics:
 *
 *   * Identical inputs → +Infinity (delta power = 0). Callers using
 *     `>= threshold_db` semantics accept identical inputs unconditionally.
 *
 *   * Zero-signal reference → -Infinity when candidate differs
 *     (delta power > 0 but reference power = 0). NaN when both are
 *     all-zero (0 / 0). Both cases fail any positive-dB threshold.
 *
 *   * NaN in the delta → NaN return.
 *
 * @param {Float32Array} reference
 * @param {Float32Array} candidate
 * @returns {number} SNR in dB, may be +Infinity, -Infinity, or NaN
 *   per the semantics above.
 */
export function snrDb(reference, candidate) {
  if (reference.length !== candidate.length) {
    throw new Error(
      `snrDb: length mismatch (${reference.length} vs ${candidate.length})`,
    );
  }
  let sigPow = 0;
  let noisePow = 0;
  const n = reference.length;
  for (let i = 0; i < n; i++) {
    const r = reference[i];
    const d = candidate[i] - r;
    sigPow += r * r;
    noisePow += d * d;
  }
  if (Number.isNaN(noisePow)) return NaN;
  if (noisePow === 0) {
    // Perfect match — return +Infinity so `>= threshold` semantics
    // pass regardless of the reference power.
    return Number.POSITIVE_INFINITY;
  }
  if (sigPow === 0) {
    // Non-zero delta against a silent reference — any threshold in dB
    // should fail. -Infinity makes `>= threshold` false for any real
    // threshold.
    return Number.NEGATIVE_INFINITY;
  }
  return 10 * Math.log10(sigPow / noisePow);
}

/**
 * Compute all three metrics in one pass. Convenience wrapper for the
 * bench driver — computes cosine, max-abs-delta, and SNR from a
 * single loop over the vectors so long buffers don't get three
 * separate memory traversals.
 *
 * Returns the same values the individual functions would compute
 * (verified by the unit tests).
 *
 * @param {Float32Array} reference
 * @param {Float32Array} candidate
 * @returns {{cosine:number, maxAbsDelta:number, snrDb:number}}
 */
export function compareWaveforms(reference, candidate) {
  if (reference.length !== candidate.length) {
    throw new Error(
      `compareWaveforms: length mismatch (${reference.length} vs ${candidate.length})`,
    );
  }
  let dot = 0;
  let na = 0;
  let nb = 0;
  let sigPow = 0;
  let noisePow = 0;
  let m = 0;
  let sawNaN = false;
  const n = reference.length;
  for (let i = 0; i < n; i++) {
    const r = reference[i];
    const c = candidate[i];
    const d = c - r;
    dot += r * c;
    na += r * r;
    nb += c * c;
    sigPow += r * r;
    noisePow += d * d;
    const absd = Math.abs(d);
    if (Number.isNaN(absd)) {
      sawNaN = true;
    } else if (absd > m) {
      m = absd;
    }
  }
  const cosine = na === 0 || nb === 0
    ? NaN
    : dot / (Math.sqrt(na) * Math.sqrt(nb));
  let snr;
  if (sawNaN || Number.isNaN(noisePow)) {
    snr = NaN;
  } else if (noisePow === 0) {
    snr = Number.POSITIVE_INFINITY;
  } else if (sigPow === 0) {
    snr = Number.NEGATIVE_INFINITY;
  } else {
    snr = 10 * Math.log10(sigPow / noisePow);
  }
  return {
    cosine,
    maxAbsDelta: sawNaN ? NaN : m,
    snrDb: snr,
  };
}

/**
 * Load a captured reference waveform + its sidecar tolerance
 * metadata. Path-based helper so the bench driver stays terse — the
 * two files travel as a pair.
 *
 * The sidecar's `byte_length` field is asserted against the actual
 * fixture size to catch a truncated or overwritten reference. The
 * caller receives the raw `Float32Array` alongside the parsed
 * metadata; comparison thresholds live at `metadata.tolerance`.
 *
 * @param {typeof import('node:fs/promises')} fs
 * @param {string} f32Path
 * @param {string} jsonPath
 * @returns {Promise<{
 *   reference: Float32Array,
 *   metadata: {
 *     shape: number[],
 *     dtype: string,
 *     byte_length: number,
 *     reference_md5: string,
 *     tolerance: {cosine:number, max_abs_delta:number, snr_db:number},
 *     [k: string]: unknown,
 *   },
 * }>}
 */
export async function loadReferenceWaveform(fs, f32Path, jsonPath) {
  const [rawBytes, metaText] = await Promise.all([
    fs.readFile(f32Path),
    fs.readFile(jsonPath, 'utf-8'),
  ]);
  const metadata = JSON.parse(metaText);
  if (typeof metadata.byte_length === 'number'
      && metadata.byte_length !== rawBytes.byteLength) {
    throw new Error(
      `loadReferenceWaveform: sidecar declares byte_length=${metadata.byte_length}`
      + ` but ${f32Path} is ${rawBytes.byteLength} bytes`,
    );
  }
  if (metadata.dtype && metadata.dtype !== 'float32-le') {
    throw new Error(
      `loadReferenceWaveform: dtype '${metadata.dtype}' unsupported`
      + ` (only 'float32-le' is implemented)`,
    );
  }
  if (rawBytes.byteLength % 4 !== 0) {
    throw new Error(
      `loadReferenceWaveform: byte_length ${rawBytes.byteLength} is not a multiple of 4`,
    );
  }
  // Copy into a fresh backing store so the returned view is not
  // aliased to Node's Buffer pool (Buffer.readFile returns a slice
  // over a shared allocator and re-using its ArrayBuffer would risk
  // downstream views seeing unrelated bytes).
  const backing = rawBytes.buffer.slice(
    rawBytes.byteOffset,
    rawBytes.byteOffset + rawBytes.byteLength,
  );
  const reference = new Float32Array(backing);
  return { reference, metadata };
}

/**
 * Evaluate a comparison against the sidecar tolerance and return a
 * pass/fail verdict plus a machine-readable summary line the bench
 * harness can emit alongside its own `RUN:` line.
 *
 * @param {{cosine:number, maxAbsDelta:number, snrDb:number}} metrics
 * @param {{cosine:number, max_abs_delta:number, snr_db:number}} tolerance
 * @returns {{
 *   pass: boolean,
 *   fails: string[],
 *   corrLine: string,
 * }}
 */
export function evaluateTolerance(metrics, tolerance) {
  const fails = [];
  if (!(metrics.cosine >= tolerance.cosine)) {
    // Note: `!(x >= y)` catches NaN as well as strictly-less values;
    // `x < y` would let NaN silently pass.
    fails.push(
      `cosine=${formatMetric(metrics.cosine)} < ${tolerance.cosine}`,
    );
  }
  if (!(metrics.maxAbsDelta <= tolerance.max_abs_delta)) {
    fails.push(
      `max_abs_delta=${formatMetric(metrics.maxAbsDelta)} > ${tolerance.max_abs_delta}`,
    );
  }
  if (!(metrics.snrDb >= tolerance.snr_db)) {
    fails.push(
      `snr_db=${formatMetric(metrics.snrDb)} < ${tolerance.snr_db}`,
    );
  }
  const corrLine =
    `CORR: cosine=${formatMetric(metrics.cosine)}`
    + ` max_abs_delta=${formatMetric(metrics.maxAbsDelta)}`
    + ` snr_db=${formatMetric(metrics.snrDb)}`
    + ` pass=${fails.length === 0 ? 'true' : 'false'}`;
  return { pass: fails.length === 0, fails, corrLine };
}

function formatMetric(v) {
  if (Number.isNaN(v)) return 'NaN';
  if (v === Number.POSITIVE_INFINITY) return '+Infinity';
  if (v === Number.NEGATIVE_INFINITY) return '-Infinity';
  // Enough digits to see the flake headroom (cosine 0.9999995 needs
  // 7 digits after the decimal to distinguish from the 0.9999
  // threshold). `toPrecision(8)` gives ~1 ULP resolution on f32-scale
  // metrics without going full f64.
  return Number(v).toPrecision(8);
}
