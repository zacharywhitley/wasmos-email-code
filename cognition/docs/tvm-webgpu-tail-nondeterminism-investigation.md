# TVM VITS `wasi-nn-tvm-webgpu-hybrid` output-MD5 nondeterminism — diagnosis

**Date:** 2026-08-10 (evening, follow-up to `guest-wasm-bottleneck-investigation.md` §"Correctness note discovered during this experiment")
**Scope:** cognition-local diagnosis of the smoke MD5 alternation observed
after commit `56d0cab` ("fix(adopt/speech): stdio-write handlers preserve
Uint8Array bytes"). Answers the "follow-up owner" question filed by the
tier-up experiment; no fixes applied here (task is investigation-only).

## Current status (2026-08-11) — recommended tolerance-check has LANDED

The cosine-similarity + max_abs_delta + SNR correctness gate
recommended in §"Recommended correctness-check strategy" below has
shipped:

- Tolerance-based waveform-compare primitives: cognition commit `c7f95df`
  (`feat(bench-lib): tolerance-based waveform-compare primitives`).
- TVM bench CORR line replaces MD5 as pass/fail signal: commit `2ee33fa`
  (`feat(bench-runtime-tvm): CORR line replaces MD5 as pass/fail signal`).
- ORT bench symmetric argmax gate: commit `b617c46`
  (`feat(bench-runtime-ort): emit CORR line for symmetric argmax gate`).
- MD5 is now demoted to advisory in both TVM and ORT benches — logged,
  not asserted (per §"Recommended correctness-check strategy" item 4).

Current TVM adopt correctness gate: **cosine ≥ 0.9999 + max_abs_delta
≤ 1e-2 (~2× headroom over observed 5.03e-3 flake) + SNR ≥ 40 dB vs
`waveform.reference.bin`**. Current ORT adopt correctness gate:
**argmax == 470 + argmax_value == 15205.5**. The load-bearing
tolerance values live in
`web/test/fixtures/vits-reference-waveform.json` (`tolerance` object);
the below "Recommended correctness-check strategy" section preserves
the original 2026-08-10 recommendation of `5e-3`, which was refined
to `1e-2` at ship time for ~2× headroom (see the sidecar's
`tolerance_rationale.max_abs_delta`).

The bimodal M14.6e Dawn/Metal ConvTranspose flake documented below
is still present in the underlying driver — the gate now tolerates
it correctly instead of tripping on the third or fourth run. The
gate + methodology is also referenced in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md)
§"Correctness-check strategy for benches with nondeterministic pipelines"
and in the top-of-doc "Current baselines" table's "Correctness gate"
column.

## Bottom line

**Not a new bug.** The alternation is the SAME Dawn/Metal ConvTranspose
driver flake documented at
[`docs/milestone-14-plan.md`](milestone-14-plan.md) §14.6e:
"floating-point non-associativity across racing workgroups; bit-identical
WebGPU command streams yet output binary-flips between exactly two
values". Before `56d0cab`, every guest stdio write silently produced an
all-NUL buffer via a decoder-shape regression, and other list<u8>
handlers (queue-write-buffer, ORT session.load) were on the same broken
codepath — the "stable" MD5 `b6d81b36…` recorded pre-fix was the
deterministic-zero-input pass through the decoder, which bypasses the
ConvTranspose reduction race entirely. Post-fix, real synthetic-sine
bytes reach the WebGPU decoder → ConvTranspose kernels reduce over real
partial sums → the known M14.6e flake surfaces as a bimodal MD5.

**Blast radius: exactly 1 sample out of 262 144** (0.0004%). Always the
very last sample (`index 262143`). Always one of two fixed values —
`2.186854e-2` (MD5 `a01e…`) or `2.690192e-2` (MD5 `d8e3…`). Delta
`5.03e-3`. Cosine similarity between the two waveforms: `0.9999995`.
SNR of the "noise" against either waveform: **59.77 dB**. Perceptually
inaudible — a one-sample glitch of that magnitude in a normalized
speech waveform is well below any human-audible impulse threshold.

## Reproduction

25 back-to-back runs of `scripts/bench-wasi-nn-tvm-webgpu.sh` (5 shell
runs + one 15-run scratchpad batch + one 5-run scratchpad batch), each
via a scratchpad `dump-driver.mjs` that mirrors
`web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs` and additionally writes
the raw `smoke-result.waveform-bytes` to a file keyed by MD5. Result:

| MD5 | Count | Split |
|---|---:|---:|
| `a01edbe913e6486a75134ebe6998ff5f` | 18 / 25 | 72% |
| `d8e3a20ecc462fded21429e294eb33f9` |  7 / 25 | 28% |

No third hash ever observed. Same-hash runs are byte-identical (verified
with 4× a01e-vs-a01e and 2× d8e3-vs-d8e3 pairings — 0 diff each).

## Byte-level diff (cross-hash pair)

Consistent across every cross-hash pair sampled (3 pairings shown, all
identical shape):

```
bytes=1048576 samples=262144
byte-diffs: 3 first=1048572 last=1048574
sample-diffs: 1/262144 (0.00%)
first-sample-diff=262143 last-sample-diff=262143
max-abs-delta=5.0334e-03
rmse=9.8308e-06
cosine-similarity=0.9999994726
SNR=59.77 dB
```

Byte-level detail (last 8 bytes of each waveform, hex, little-endian):

```
sample [262142]:  a01e run → fc 88 c7 3c    (both hashes identical)
                  d8e3 run → fc 88 c7 3c
sample [262143]:  a01e run → a7 25 b3 3c    = 0.021868541836738586
                  d8e3 run → 6b 61 dc 3c    = 0.026901917159557343
```

Both flip values are legitimate small-magnitude audio-shaped f32s (same
sign, same biased exponent `0x79`, mantissa differs). Not consistent
with reading uninitialized/junk memory — consistent with two stable
outcomes of a floating-point reduction that races on partial-sum
ordering.

## Which hypothesis, ruled in/out

**Input variability — RULED OUT.** The smoke consumer
(`crates/wasi-nn-vits-smoke/src/lib.rs::build_z_p` + `build_y_mask`)
builds a deterministic sine curve (no RNG, no time-based seed); the
JS bench driver passes a fixed `/models` string; `configureRuntimePipeline`
uses fixed mount table. Nothing on the input side varies between runs.

**Hypothesis 1 — pipeline setup race on the JS handler side —
RULED OUT.** `web/src/runtime/webgpu-host-impl.js::createComputePipeline`
calls `device.createComputePipeline` (SYNCHRONOUS) — not
`createComputePipelineAsync`. All 75 decoder-kernel compiles are
strictly serialized on the JS event loop by the router (each returns
its handle before the next call is decoded). Only three async surfaces
exist in the whole webgpu router: `request-adapter`, `buffer.map-async`,
`on-submitted-work-done`. None interleave pipeline creation. No JS-side
ordering race is available to explain the flake.

**Hypothesis 2 — numerical nondeterminism in a compute kernel —
CONFIRMED, and it is the previously-tracked M14.6e ConvTranspose flake.**
The signature matches point-for-point:

- **Bimodal outcome.** M14.6e: "`max_abs_diff` binary-flips between
  exactly `2.38e-6` and exactly `1.2956e-3`". Ours: MD5 binary-flips
  between exactly two values.
- **Reduction locus.** M14.6e traced the flake to Dawn/Metal ConvTranspose
  reductions — floating-point non-associativity across racing workgroups.
  Ours: the divergence is a single sample at the very end of the waveform
  — the tail sample of the HiFi-GAN-style decoder is the target of the
  tail-most workgroup in the last transposed-conv upsampling pass.
- **Bit-identical WebGPU command stream.** M14.6e verified via
  PTR-normalized dispatch-sequence diff that the fork emits the same
  195 dispatches in the same order across the flake branches. Our
  JS-side path is deterministic (see H1 rule-out above) and calls into
  the same fork's `WGPU_FunctionRun`.
- **RMS ~2.5e-6 unchanged.** M14.6e: "RMS stays at ~2.5e-6 regardless".
  Ours: RMSE `9.83e-6` across 262 144 samples (RMSE = per-sample-averaged
  delta² sqrt; noise concentrated in a single sample of magnitude 5e-3,
  so RMSE = sqrt(5e-3² / 262144) = 9.77e-6, matches to <1%).

**Why the flake was masked pre-`56d0cab`.** `stream-stdout-write` and
`stream-stderr-write` in the router decoded `list<u8>` with
`items.map((v) => v.val & 0xff)`, which yielded all-NUL because
post-TAG_LIST_U8_VIEW the payload is already a `Uint8Array` (see
commit message). But the same shape-mismatch existed on the WebGPU
`queue-write-buffer` handler (fixed in the same commit) — so ALL bytes
uploaded to GPU buffers during decoder VMCreate + inference were NUL
too. Feeding all-NUL input tensors through a decoder yields a
deterministic all-something output (in cognition's decoder shape, MD5
`b6d81b36…`) that bypasses every ConvTranspose reduction's actual
partial-sum work. The MD5 was "stable" only because the reduction was
never exercised.

## Recommended correctness-check strategy (for the bench)

Options considered:

1. **Quantize-then-MD5** (`f32 → int16 → md5`). Rejected: our delta
   `5e-3` in normalized amplitude → `~164 int16 units`, which changes
   the quantized hash — doesn't swallow the flake.
2. **Tail-truncated MD5** (hash `samples[0..N-1]` excluding the last
   sample). Works for THIS flake shape but is fragile — a future kernel
   change could shift the racing workgroup to a different sample and
   the mask wouldn't catch it.
3. **Argmax / classification check.** Doesn't apply — VITS output is
   a waveform, not class probabilities.
4. **Cosine similarity + peak-abs-delta vs reference** ← **recommended**.
5. **RMSE / SNR vs reference.** Equivalent to (4) modulo scale
   normalization; (4) is friendlier to read in logs.

**Recommended: option 4.** Ship a reference waveform (`waveform.reference.bin`,
1 MB, one-time captured on a bit-known-good branch) alongside the bench
driver. Each bench iteration computes:

- `cosine-similarity(current, reference)` — fail if `< 0.9999`
- `max_abs_delta(current, reference)` — fail if `> 5e-3` (matches the
  observed M14.6e/tail-flake magnitude with headroom)
- `SNR = 10 * log10(power(ref) / power(delta))` — fail if `< 40 dB`
  (perceptual-audio floor)

MD5 becomes advisory: log both the current MD5 and the reference MD5,
call out drift in the bench summary, but do not fail solely on MD5
mismatch. This keeps the change-detection value ("something moved")
while separating it from correctness enforcement.

Threshold rationale:
- Cosine `0.9999` is looser than the observed `0.9999995` between the
  two flake branches — allows for ~10× the tail-flake magnitude before
  failing, and would still catch any real kernel regression that hits
  more than a handful of samples.
- Peak `5e-3` matches the observed flake and slightly exceeds the
  M14.6e decoder-test tolerance `2e-3` — that gate is CPU-oracle-vs-GPU
  (single-run), ours is GPU-vs-GPU (worst-case run-pair), and the
  bimodal-difference can be 2× a single-branch delta from an oracle.
  A future decoder change that widens the tail-flake would trip this
  gate; a driver update that eliminates the flake would tighten
  effortlessly.
- SNR 40 dB is well below CD-quality (~96 dB signal / ~0 dB noise) and
  well above any perceptually-detectable single-sample impulse
  threshold on speech-scale signals.

Reference-capture protocol (one-time, session-local, not automated
here): run `dump-driver.mjs` N=20 times, hash the outputs, pick the
majority hash's waveform as the reference (72/28 split → `a01e…` is
majority today; deterministic input + majority-branch capture is
reproducible), record the reference MD5 in the bench source so a future
majority-flip is visible.

Alternative deferred to owner discretion: if the bench harness must
stay MD5-first for CI simplicity, an **allowlist** of known-good MD5s
(currently `{a01e…, d8e3…}`) works as a bandage but drifts every time
a graph, driver, or WebGPU-kernel-selection touchpoint changes.

## Coordination note — #267 pipeline batching

Task brief flagged that `#267 GUEST-VMCREATE-DECODER-PIPELINE-BATCH`
may touch `docs/perf-mitigation-plan.md` and asked whether the two
should coordinate.

**No coordination needed.** The M14.6e flake is a
kernel-execution-side reduction race, not a pipeline-creation race
(§Hypothesis-1 rule-out above). #267 batches
`createComputePipelineAsync` at load time; the decoder inputs are
already deterministic and the pipelines are created once per graph
load. Batching pipeline compile can neither cause nor cure a
race that fires later during `WGPU_FunctionRun` on ConvTranspose
partial sums. Confidence: HIGH.

Two caveats worth flagging for #267:

1. #267's plan-doc entry claims "wall save 200-400 ms" if async pipeline
   creation is batched. That save is orthogonal to correctness — it does
   not change how many samples flip.
2. If #267 lands and someone happens to re-baseline the MD5 on the
   post-#267 tree, they may observe the same 72/28 (or a different)
   bimodal split. That is expected and does not indicate a #267
   regression. The reference-waveform + cosine-similarity check
   recommended above cleanly separates "#267 regressed vs "#267 shifted
   the flake distribution".

## Deliverables ledger

- **Byte-level diff summary:** exactly 1 sample of 262 144 differs,
  always index 262143, always the same two f32 values, delta `5.03e-3`,
  cosine `0.9999995`, SNR 59.77 dB.
- **Diagnosis:** M14.6e-tracked Dawn/Metal ConvTranspose driver flake,
  previously masked by the pre-`56d0cab` stdio/list<u8> regression that
  routed all-NUL bytes through `queue-write-buffer`.
- **Recommended correctness check:** cosine similarity ≥ 0.9999 and
  peak-abs-delta ≤ 5e-3 vs a captured reference waveform, MD5 demoted
  to advisory log-only field. See §"Recommended correctness-check
  strategy" above.
- **Coordination with #267:** none required; independent axes.

## Session artifacts (scratchpad, not committed)

- `scratchpad/dump-driver.mjs` — bench driver clone that additionally
  writes `smoke-result.waveform-bytes` to
  `scratchpad/dumps/waveform-<md5>-<pid>-<ts>.bin`.
- `scratchpad/diff-waveforms.mjs` — pairwise waveform diff (byte + sample
  stats, cosine, SNR, delta histogram, contiguous-diff regions,
  first/last differing samples).
- `scratchpad/dumps/` — 25 raw waveform captures across 2 hashes.

## Cross-links

- [`docs/milestone-14-plan.md`](milestone-14-plan.md) §14.6e — original
  ConvTranspose flake diagnosis (2e-3 tolerance-band gate, 10/10 pass).
- [`docs/guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
  §"Correctness note discovered during this experiment" — the filing
  this doc closes out (see §"Follow-up owner" — that owner is now
  answered).
- [`docs/perf-mitigation-plan.md`](perf-mitigation-plan.md) §"Correctness-
  check strategy for benches with nondeterministic pipelines" (new
  section added in the same commit as this doc).
- commit `56d0cab` — the STDIO fix that unmasked the flake.
- commit `d9cd602` — the tier-up experiment that first noticed the MD5
  alternation.
