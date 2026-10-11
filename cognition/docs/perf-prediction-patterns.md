# Perf prediction patterns — the calibration ledger + investigation guardrails

**Date:** 2026-08-11.
**Status:** Meta-pattern lessons doc. Cross-referenced from
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) "Superseded
predictions" section.
**Revised 2026-08-11 (afternoon):** WGSL-COMPILE-CACHE added as the
fourth false-large-prediction (target collapsed with the pre-mitigation
baseline). GUEST-CONSTANTS-BULK-UPLOAD reclassified from "false
prediction (−42 ms regression at low load)" to "prediction over-shot
~4× but delivered a real 660 ms high-load win" after a silently-broken
env-var passthrough in `web/src/runtime/speech.js` was found to have
invalidated the initial regression measurement. New guardrail **G13**
(§4.5) — verify the mitigation actually took effect before trusting
any before/after measurement.
**Revised 2026-08-11 (later, this pass):** BATCH-TVM reclassified
from "false prediction / correctness-blocked" to "real 15-44% wall
win (correctness-verified)" after the Dawn "buffer used in submit
while destroyed" trap that had blocked its re-measurement since the
`e0f5acd` primitive landing was root-caused and fixed
(`tvm-rt-wasm@89e1606`). Post-fix bench sweep: gate ON delivers
−44% wall_med at low load (~5-7), −15% at high load (~100),
correctness gate green (cosine ≥ 0.99999947). See §1.2 for the full
narrative + audit trail.
**Revised 2026-08-11 (even later, this pass):** BATCH-TVM promoted
to default-ON at `tvm-rt-wasm@cb1ecba` — gate polarity inverted
(`BATCH_TVM_ENABLE=0` as escape hatch). Clean-box promotion
re-measurement at load-avg 6-13 collapses the ON-vs-OFF Δ into
noise (default ON 1051 ms vs OFF 1029 ms wall_med), because the
shipping baseline is now ~1 s (not the executorch-contaminated
4886 ms baseline the -44% figure was measured against — see G16
compound-false-negative case in §5). Ship-default-ON regardless
because correctness is verified and the flip removes the phantom-
gate observability failure mode. See §1.2 for the promotion table.
**Revised 2026-08-11 (this pass, docs-only):** New guardrail
**G16 (§4.6)** — fix correctness bugs BEFORE trusting any perf
measurement of the same mitigation — added after the BATCH-TVM
compound-false-negative story (correctness FAIL on the mitigation
path + silently-broken env-var passthrough simultaneously hid a
real -44%/-15% wall win for ~24 hours). New §5 case study captures
the pattern; §4.7 adds a false-negative × guardrail cross-reference
table so future agents can pair G13 (verify live) with G16 (verify
correct) explicitly.
**Revised 2026-08-12 (this pass, docs-only):** New guardrail
**G19 (§4.7c)** — post-ship attribution reconciliation: verify
absolute time before proposing a "grew" phase as new top mitigation
— added after the post-Option-B re-profile
([`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Post-Option-B re-attribution") showed SHA-256's profile share
jumped from 2.5% to 9.24% while its absolute time stayed flat at
~100 ms; the denominator collapsed (marshal/codec/drop-glue 55.4%
→ ~1%), the phase didn't grow. Naive proportional-only reading
would have ranked SHA-256 as new P0; absolute-time reconciliation
correctly ranks it as P1 (100 ms is real but not headline). New §6
worked example captures the pattern; §4.7 cross-reference table
adds a "phase-share grew due to denominator collapse, not phase
growth" row (catches: G17 + G19 together). Superseded-predictions
context also updated: GRAPH-LOAD-BYTES-VIEW-SEAM Option B is the
first strictly-accurate prediction of this arc — predicted 400-900 ms,
measured 696-1484 ms (median-of-medians 828 ms wall save, inside
the top of the band); noted in §3.2 as an update to the earlier
Option-A-only success and in §8 (counterintuitive notes) as
supersession of the pre-Option-B "success caveat".
**Scope:** Pattern extraction across five consecutive perf mitigations
(four false-large-predictions + one wrong-layer flag experiment) whose
predictions overshot measurement by 10-100×, plus one prediction
(GUEST-CONSTANTS-BULK-UPLOAD) that over-shot by ~4× and still delivered
a real ~660 ms high-load win. Purpose: prevent the next agent from
spending 3-5 days on a mitigation whose hypothesis shape is doomed
the same way.

---

## 0. Why this doc exists

The `perf-mitigation-plan.md` ledger shows a run of predictions that
were **individually plausible in isolation** and **wrong on delivery**
by one to two orders of magnitude. The individual investigation docs
already recorded each miss, but the pattern only becomes visible when
you look across them. Distilling it is high-leverage: 5-15 engineer-days
per false prediction, several already spent, several plausibly to
come. Naming the shape short-circuits the next occurrence.

This doc is not a critique of the individual predictions — every one
of them was reasoned from real numbers and shipped only after a
plausibility check. What went wrong is more subtle: the numbers being
reasoned from were **aggregate profile counters** or **micro-bench
readings from the wrong sample regime**, and the mechanisms being
attacked were **already dominated by an adjacent term** the profile
didn't isolate.

---

## 1. The five false predictions plus one prediction over-shoot

Each row: one-sentence prediction, one-sentence measurement,
one-sentence root cause, and the **shape** of what the mitigation
was targeting. "Shape" is the load-bearing column — it's what recurs.

§§1.1, 1.3, 1.4 are false-large-predictions (predicted save 10-100×
above measurement). §1.5 is a wrong-layer false rejection (compile-tier
flags for what turned out to be shim cost). §1.6 is BULK-UPLOAD after
its reclassification — a real per-crossing count reduction that
delivered a real 660 ms high-load win but at ~28% of the extrapolated
ceiling; the initial "−42 ms regression at low load" report turned
out to be a phantom measurement (gate OFF vs gate OFF) caused by a
silently-broken env-var passthrough. See §1.6 + G13 (§4.5) for the
full history.
**§1.2 is BATCH-TVM after its 2026-08-11 reclassification** — a real
15-44% wall win once the correctness-blocking Dawn buffer-lifetime
bug was root-caused and fixed. Kept in the §1.2 slot for continuity
with the phantom-era audit trail rather than moved into the wins
table; the narrative there is now "correctness-blocker on a real
lever, once cleared the prediction stood up".

### 1.1 H1 codec (TAG_LIST_U8_VIEW inline fast path)

- **Prediction.** ~2× MobileNetV2 wall reduction (~15 s of ~30 s) by
  eliminating the tagged `list<u8>` codec on `queue-write-buffer`.
  Origin: wasmos investigation §1 sized codec at ~830 ms handler
  cost + wasm-side symmetric cost.
- **Measured.** ~0 wall on `bench-ort-wasm-mobilenetv2-node`
  (inference median unchanged at ~29.7 s across 3 runs, well inside
  bench noise). See `perf-mitigation-plan.md` §3 "H1 landing status".
- **Root cause.** Codec was <0.5% of the 30 s bench wall on that
  workload; the workload was dominated by cold WGSL/Metal shader
  compile (~28 s) that the codec fix didn't touch.
- **Shape.** Per-crossing cost reduction targeting a payload the
  aggregate profile said was hot.

### 1.2 BATCH-TVM (share encoder+pass+submit across kernels) — reclassified 2026-08-11 (was §1.2 "false prediction", now real win after correctness fix)

- **Prediction.** 3× on decoder crossings → ~15% wall pre-fix,
  scaling to more once the giants moved.
- **Measured (pre-fix, phantom).** ~15% wall was reported on the
  runner-hook-active window before the env-var gate landed, but that
  measurement was against a decoder path ALSO hitting the Dawn
  "buffer used in submit while destroyed" correctness FAIL — see
  audit caveat below. The "~100-200 ms post-fix" figure derived from
  `15% × post-fix decoder 1-2 s` was a projection, never actually
  measured on the post-fix baseline.
- **Root-cause of the correctness FAIL** (found 2026-08-11).
  POOL-TVM's `AllocDataSpace` / `AllocWorkspace` pools cap at
  128 / 100 entries. On the 200-kernel VITS decoder graph, peak-live
  buffer count exceeded the caps; subsequent `WGPU_MemoryAlloc`
  returned UNTRACKED buffers, and the paired `FreeDataSpace` /
  `FreeWorkspace` fell through to `WGPU_MemoryFree →
  wgpu_wit_buffer_destroy`. That destroy fired mid-batch — while the
  shared compute pass's retained bind-groups still borrowed the
  buffer's underlying handle. At `WGPU_FlushKernelBatch`
  `device.submit()`, Dawn validation caught the destroyed buffer in
  the pending command list → tail-flake correctness FAIL
  (cosine=NaN, max_abs_delta=0.094 on the tail-flake MD5 branch).
- **Fix** (`tvm-rt-wasm@89e1606`, 2026-08-11). Approach (B) — give
  the batch a `pending_frees` queue; while `batch.active == 1`,
  `WGPU_MemoryFree` enqueues the record instead of destroying it;
  `WGPU_FlushKernelBatch` drains the queue AFTER submit via a private
  `wgpu_memory_free_immediate` helper. POOL benefits preserved on the
  sub-cap buffer set (pool's `is_free` flip short-circuits before the
  fallback that would enqueue). Semantics outside a batch unchanged.
- **Measured (post-fix, real, 2026-08-11).** `wasi-nn-tvm-webgpu-
  hybrid` bench, `INFLECT_BENCH_RUNS=3-5`, tree at
  `tvm-rt-wasm@89e1606`:
  - Load ~5-7: gate OFF wall_med 4886 ms → gate ON wall_med
    2741 ms (**−44%**), inference_med 3421 → 2135 ms (−37%).
  - Load ~100: gate OFF wall_med 4655 ms → gate ON wall_med 3970 ms
    (**−15%**), wall_min 3211 → 2550 ms (−21%).
  - Correctness gate green: cosine ≥ 0.99999947, max_abs_delta ≤
    5.03e-3, snr_db ≥ 59.8 dB on every iteration in both passes.
- **Promoted to default-ON (`tvm-rt-wasm@cb1ecba`, 2026-08-11 later).**
  Gate polarity inverted: unset (default) → ON; `BATCH_TVM_ENABLE=0`
  → OFF. Clean-box promotion re-measurement at load-avg 6-13,
  `INFLECT_BENCH_RUNS=5` × 3 alternating passes: default (ON)
  wall_med 1051 ms vs force-OFF wall_med 1029 ms. The Δ collapsed
  into noise because the clean-box baseline is ~1 s (not the
  executorch-contaminated 4886 ms baseline that motivated the
  promotion), yet BATCH-TVM ships default-ON regardless because
  (a) correctness is verified, (b) the primitive is the largest
  still-tabled TVM-lane lever if any downstream perf regression
  re-inflates the baseline, and (c) the flip removes the phantom-
  gate observability failure mode G13 was created to catch. Diag
  print `BATCH_TVM_DIAG: batch open` fires once per subprocess on
  default runs, zero times on `BATCH_TVM_ENABLE=0` runs (verified
  via per-iteration stderr capture).
- **Reclassification.** Removed from the "false prediction" table.
  The prediction sized the axis correctly (crossings per kernel) and
  the ceiling turned out HIGHER than the pre-fix ~15% figure
  suggested — at low load the crossing-reduction dividend compounds
  with reduced JSPI thrash, delivering ~40%+ wall. Kept in the
  §1.2 slot for the audit-narrative continuity: it WAS a phantom
  before the correctness fix; now it is a real, verified P0 win.
- **Shape.** Correctness-blocker on a real per-crossing lever. Once
  the mid-batch destroy invariant was restored (defer free until
  submit completes), the underlying prediction stood up. Ledger
  narrative: this row is a case study in why "gate the primitive
  behind an env var and measure it later" (`f373716`) is safer than
  "leave it live and hope the correctness bug doesn't fire" — the
  original bug hid inside the primitive from `e0f5acd` onward until
  the audit doc forced a re-measurement.
- **2026-08-11 audit caveat (G13 / [`env-var-gate-audit.md`](env-var-gate-audit.md))
  — retained for historical trail.** Any bench with
  `BATCH_TVM_ENABLE=1` between 2026-08-10 07:13 and 2026-08-11 07:08
  was PHANTOM — the adopt router's env-var passthrough returned 0
  entries, so the guest `getenv` never saw the flag. The trustworthy
  "~15% pre-fix" figure was measured *before* the env-var gate
  landed (during the runner-hook-active window, no gate needed), but
  was ALSO measured against the correctness-failing path. The
  post-fix 2026-08-11 re-measurement above is the real number.

### 1.3 ORT-EP-SUBMIT-BATCH (coalesce 101 sync fences)

- **Prediction.** 5-15 s save on `session.run` (of ~37.5 s) by
  eliminating 101 `on-submitted-work-done` JSPI unwinds per
  inference.
- **Measured.** 0 measurable warm-state save. All A/B iterations
  landed inside 5% pass-to-pass variance; the "fix" run's minimum
  was *worse* than one baseline pass's minimum. Rejected at commit
  `8f4fa4f`.
- **Root cause.** The 37.5 s baseline was **cold-first-inference**
  and dominated by WGSL/Metal shader compile (~28 s inside Dawn).
  Warm-state `session.run` is only ~1.9 s. Within that 1.9 s, each
  fence is waiting for GPU work that the next map-async / next-op
  submit would need to wait for anyway — removing the fence shifts
  the wait, doesn't remove it.
- **Shape.** Per-op elimination sized against a cold-cache
  aggregate wall figure, targeting a mechanism whose cost is
  overlapped with a required downstream wait.

### 1.4 WGSL-COMPILE-CACHE (persist Dawn shader cache / pre-compile pipelines / serialize session)

- **Prediction.** ~28 s cold-first-subprocess save by persisting the
  Dawn/Metal shader binary cache across `session::load`, pre-compiling
  the 57 in-session-run pipelines at load time, or serialising the
  compiled ORT session to disk. Origin: the pre-mitigation 37 s cold
  session.run baseline was attributed ~28 s to WGSL→MSL compile
  inside Dawn.
- **Measured.** ~313 ms delta between cold-of-day inference (Apple
  Metal shader binary cache freshly evicted via the new
  `INFLECT_BENCH_COLD_OF_DAY=1` pre-flight) and warm baseline
  inference. Rejected 2026-08-11. See
  `ort-104s-bench-investigation.md` §"Cold-of-day measurement
  (2026-08-11)".
- **Root cause.** The 28 s figure was attributed against the
  pre-mitigation 37 s baseline. That baseline shrank ~15× during
  the mitigation arc (FS-READ-CHUNK-SIZE, GRAPH-LOAD-BYTES-VIEW-SEAM,
  H1, ADR-017 trampoline-inline, others). Whatever share of the old
  wall was WGSL compile shrank with the rest — cold-of-day Metal
  cache eviction shows the ORT bench writes only ~1-3 MiB of shader
  libraries per run (vs 33 MiB of unrelated Node/webgpu accumulation
  across 3 days), consistent with milliseconds-per-pipeline compile
  today.
- **Shape.** Aggregate-attribution overestimate on an **obsolete
  baseline** — the same shape as ORT-EP-SUBMIT-BATCH (§1.3). The
  target collapsed along with the mitigation arc, but the attribution
  was carried forward as if the pre-mitigation wall still applied.

### 1.5 GUEST-VMCREATE-DECODER-TIERUP (V8 tier-up flags, REJECTED)

- **Prediction.** `--no-liftoff` (skip Liftoff, direct TurboFan)
  would reduce compile latency on the ~2666 ms guest-code
  sub-phase.
- **Measured.** `--no-liftoff` +15% worse; `--wasm-sync-tier-up`
  +87% worse; `--no-wasm-lazy-compilation` breaks the driver.
  Rejected at commit `d9cd602`.
- **Root cause.** The setup functions (per-kernel init) each
  execute exactly once during VMCreate, so TurboFan's compile cost
  never amortizes — Liftoff-first is the right shape for one-shot
  code. Compile-tier was not the bottleneck at all; the ~2666 ms
  was per-crossing shim cost on a large number of small WebGPU
  handler crossings, which no compile-tier flag can touch.
- **Shape.** Wrong-layer mitigation — the profile said "guest wasm
  code time", the hypothesis assumed "wasm execution speed", the
  actual cost lived in per-crossing shim work below the wasm layer.

### 1.6 GUEST-CONSTANTS-BULK-UPLOAD (collapse 470 crossings → 2 via aliasing) — prediction over-shot ~4×, real high-load win

- **Prediction.** ~103 ms save (low-load) / ~2635 ms save
  (high-load) by packing 235 constants into one 12 MB parent buffer
  aliased by sub-view offsets. Origin: extrapolation from a small
  low-load window sizing per-crossing cost at ~5.6 ms at load 30-50.
- **Measured (initial, phantom).** Bench harness reported +42 ms
  median **regression** at load-avg 12-22 (gate ON: 838.6 ms median
  vs 796.3 ms gate OFF). **This measurement was invalid.** The adopt
  router's `wasip2:host/primitives#env-count` / `env-get-at` handlers
  in `web/src/runtime/speech.js` hard-coded 0 environment variables,
  so `getenv("TVM_BULK_UPLOAD_ENABLE")` in the wasm guest always
  returned `NULL` regardless of the shell env. The bench was measuring
  gate OFF vs gate OFF; the ±40 ms swing was noise. Preserved as a
  historical record of a phantom measurement — see G13 (§4.5) and
  `tvm-vmcreate-parse-investigation.md` §10 for the original writeup.
- **Measured (corrected, env-passthrough fixed).** Under sustained
  load-avg 42-95 (`SUSTAIN_YES=40`, 48 iterations), gate OFF median
  3632 ms vs gate ON median 2972 ms → **−660 ms (18% wall reduction
  at high load)**. Cosine ≥ 0.99999947 on every iteration; correctness
  gate green 48/48. See `tvm-vmcreate-parse-investigation.md` §11.
- **Why the corrected prediction still over-shot.** Actual save is
  ~28% of the extrapolated 2360 ms ceiling. Two contributors: (a)
  per-crossing cost saturates and does not scale linearly with load
  — 660 ms / 468 crossings ≈ 1.4 ms/crossing under high load, not
  the 5.6 ms extrapolated from the small low-load window; (b) the
  aliased-binding tax also scales with load — the per-dispatch
  resource-usage tracker's cost grows on the same contended JS main
  thread, so at load-avg 60 the tax approaches ~120 ms, eating into
  the ceiling save.
- **Shape.** Real per-crossing count reduction that delivered a real
  high-load win but at ~4× less than the extrapolated ceiling. Not
  a false prediction — a **prediction over-shot** where the
  extrapolation axis (per-crossing cost scaling linearly with
  load-avg) was the wrong model. Gate stays default OFF because a
  real ~40-115 ms low-load regression persists in the control runs
  of the corrected pass (§11.4 of the tvm-vmcreate-parse doc), which
  is a production concern for the common case; env var
  `TVM_BULK_UPLOAD_ENABLE=1` is the operational lever for
  known-high-load deployments (server-side TTS batch pipelines at
  load-avg > 30 sustained).

---

## 2. The common shape

**All five false predictions targeted per-crossing count reduction,
per-op elimination, or per-layer compile-tier optimisation.** All
were sized from **aggregate profile attribution** or **micro-bench
readings** that did not isolate the mechanism the mitigation would
actually attack. The one over-shoot (BULK-UPLOAD) shares §2.2 and
§2.3 shape traits (cost-shifting + wrong-regime extrapolation) but
still delivered a real high-load win.

Concretely, the failures share three recurring shapes. A given miss
usually involves more than one:

### 2.1 Aggregate-attribution overestimate

The wall figure the mitigation was sized against was a total that
included dominant-elsewhere terms. Examples:

- H1 sized against a 30 s wall that was ~28 s cold WGSL compile;
  codec was actually <0.5% of the wall on that bench.
- ORT-EP-SUBMIT-BATCH sized against a 37.5 s wall that was ~28 s
  cold WGSL compile plus ~9 s cold graph::load; warm-state
  session.run was ~1.9 s.
- WGSL-COMPILE-CACHE sized against the same pre-mitigation 37 s cold
  session.run baseline; that baseline collapsed 15× during the
  mitigation arc (FS-READ-CHUNK-SIZE + GRAPH-LOAD-BYTES-VIEW-SEAM
  + H1 + trampoline-inline), and the WGSL compile share collapsed
  with it — cold-of-day now measures ~313 ms, not 28 s.
- Tier-up flags sized against a 2666 ms wall attributed to
  "guest-code time" that was actually per-crossing shim time.

The shape: **wall_total × attributed_share = attackable_ms** treats
the share as fungible with the mechanism. In practice, the share can
be a rollup of *many* mechanisms with different per-op costs, and
the mitigation only attacks the cheap ones.

### 2.2 Cost-shifting rather than cost-removing

The mitigation successfully removed the thing it targeted, but the
work moved to an adjacent layer that the analysis did not include.

- BULK-UPLOAD: removed 468 crossings and delivered a real 660 ms
  high-load win, but the driver's per-dispatch aliased-binding
  tracker added a load-scaling tax (~120 ms at load-avg 60) that
  ate into the extrapolated ceiling and reversed the sign at low
  load (~40 ms regression).
- ORT-EP-SUBMIT-BATCH: removed 101 explicit fence waits, shifted
  the wait onto the next map-async / next-op submit.
- BATCH-TVM: removed cheap per-kernel setup crossings, left the
  expensive `list<u8>` bind-group entry crossings intact.

The shape: **the mechanism was real, but the cost was overlapped
with, or coupled to, an adjacent required cost that survives the
mitigation.**

### 2.3 Wrong-sample-regime attribution

The profile that motivated the mitigation was taken under a regime
that doesn't represent the target regime.

- ORT-EP-SUBMIT-BATCH: baseline was cold-first-inference-per-
  subprocess, mitigation attacked warm-state.
- H1: attributed against a `bench-ort-wasm-mobilenetv2-node`
  30 s median which was cold-per-subprocess (WGSL compile
  dominated), mitigation targeted the codec on `queue-write-buffer`
  (a warm-path cost).
- BULK-UPLOAD: original 2635 ms figure was extrapolated from a
  small load-30-50 window under a per-crossing-cost model that
  assumed linear load-avg scaling. Corrected high-load measurement
  (load-avg 42-95) shows per-crossing cost saturates at ~1.4 ms
  rather than 5.6 ms, giving a ~4× over-shoot on the ceiling
  extrapolation. Separately, the aliased-binding tax scales with
  load too, so the low-load regime remains net-negative and the
  gate stays default-OFF.

The shape: **cold vs warm was conflated, or load-avg regime was
not held constant (or the extrapolation axis was wrong), so the
"% of wall" number didn't apply to the mitigation's target phase.**

---

## 3. What kinds of predictions ARE trustworthy

Two mitigations delivered close to prediction. They shared a
different reasoning shape.

### 3.1 FS-READ-U8-VIEW + skip-tar

- **Prediction.** 30 s wall save. Origin: isolated micro-bench of
  the JS-side encoder path (`scratchpad/microbench-fs-read-encode.mjs`)
  on 2112 × 40 KB payloads. Fast path measured 1290× faster than
  status quo on that exact operation — 38 686 ms vs 30 ms.
- **Measured.** 31.4 s reduction (37 s → 5.6 s).
- **Why it worked.** The prediction came from an **isolated
  micro-bench of the exact operation** the mitigation would replace,
  running on the **exact byte volume and call shape** of the real
  workload. The mitigation replaced the measured operation with a
  faster path that had been separately measured on the same inputs.
  Attribution was mechanistic (source-code trace pinned every step)
  and the isolated bench matched the in-context handler cost within
  a small factor (1290× isolated → the in-bench wasm-side residual
  kept it to ~35× realised, still an order of magnitude).

### 3.2 GRAPH-LOAD-BYTES-VIEW-SEAM (marshal fast path)

- **Prediction (Option A).** ~2-3 s save on cold graph::load (30-45%
  of the measured 6836 ms cross-component crossing).
- **Measured (Option A).** In-band with the prediction (landed and
  re-baselined ORT cold graph::load).
- **Prediction (Option B, `ComponentValue::Bytes(Vec<u8>)` variant,
  landed 2026-08-12).** 400-900 ms wall save on ORT `session.run`
  warm median by collapsing the residual per-byte enum boxing across
  `load_list_dyn`, `store_value_at_dyn`, `encode_value`,
  `decode_value`, and the implicit `drop_glue<ComponentValue>`.
- **Measured (Option B).** 3-pass × 10-iter clean re-measure at
  load-inflated 41-92: warm median 1907 ms → 1078 ms
  (median-of-medians, **-828 ms, -43%**); dip window Pass 1 min
  497 ms (**-1411 ms, -74%**). Correctness gate green (argmax=470
  on 30/30 iters). Predicted 400-900 ms, measured 828 ms
  median-of-medians and 696-1484 ms range across passes —
  **in-band at the top of the band**. See
  [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  §"P0 measured outcome — Option B SHIPPED 2026-08-12" and
  §"Post-Option-B re-attribution".
- **Why it worked.** The prediction came from a **line-by-line walk
  of `marshal.rs`** that pinned the 6836 ms to (a) 14M single-byte
  `memory_read_u8` on sender canon-lower and (b) 14M single-byte
  `memory_write` on receiver canon-lift, plus a ~448-672 MB
  transient `Vec<ComponentValue::U8>`. Option A replaces both with
  one bulk `memory_read` / `memory_write` when `elem_ty ==
  PrimValType::U8`; Option B further flattens the intermediate
  `Vec<ComponentValue::U8>` into a direct `Vec<u8>`, removing the
  per-byte enum-boxing residual. Attribution was **source-code
  mechanistic**, not aggregate profile counter. Post-ship
  symbolicated re-attribution confirmed the marshal/codec/drop-glue
  triad collapsed from 55.4% → ~1.0% of profile (~55× per-function
  collapse); projected 55% × 1907 ms = ~1050 ms reconciles with the
  measured 828 ms wall delta inside 15% (G7 pass; see §6 for the
  post-ship reconciliation walk-through and G19 for the reading
  discipline).
- **Why Option B counts as a strict counter-example to the false-
  prediction pattern.** Option B is the first prediction in this
  arc that was (a) sized from mechanistic attribution, (b) delivered
  strictly inside the pre-shipped prediction band, and (c) post-ship
  reconciliation confirmed the mechanism claim. It is the shape §3
  is trying to teach — a scoped, mechanism-anchored prediction with
  a modest band and post-ship confirmation on both wall and
  mechanism.

### 3.3 PC-1 TRAMPOLINE-INLINE

- **Prediction.** ~2 ms per inference at 2500 crossings — a tiny
  absolute number.
- **Measured.** ~0 measurable on TVM, invisible in bench noise on
  the 30 s ORT wall.
- **Why this counts as honest.** The prediction band was already
  small (~2 ms out of 30 000 ms), so "invisible in bench noise" is
  in-band for the prediction — the mitigation delivered as
  advertised. It did not claim to move the wall.

### 3.4 Common shape of the successful predictions

**Attribution was source-code-mechanistic** — a walk of the exact
code path with per-line cost accounting, or a micro-bench that
isolated the exact operation the mitigation would replace on the
exact input shape. Not "profile says this phase is X% of wall",
but "this loop runs N times and each iteration does M byte-level
operations".

The successful predictions also **sized modestly** — 2-3 s save
out of a phase measured directly at 6.8 s, or 30 s save from an
isolated micro-bench that itself measured 38 s. They did not
multiply an aggregate attribution by an assumed per-op cost.

### 3.5 Caveat — luck vs skill

FS-READ-U8-VIEW's success is partly luck: the wasm-side residual
was significant (12-27 s post-mitigation before skip-tar landed),
so the isolated 1290× speedup **overpredicted** in-bench savings.
The prediction band was wide enough to cover the realised outcome,
but not because the analysis correctly modelled the residual.
Skip-tar (a different mitigation) closed the gap by eliminating the
reads entirely. So one honest read is: the mechanistic attribution
was correct about the JS-side, but the wasm-side ran on top of the
JS fix and remained a giant until independently addressed.

The lesson survives: **mechanistic per-mechanism attribution is
more trustworthy than aggregate-profile attribution, but even
mechanistic attribution can be blindsided by an adjacent mechanism
sitting on top of the one you fixed.**

---

## 4. Guardrails for future perf-mitigation predictions

These are concrete — not "be careful", not "measure more". Each is
a rule that, if applied to one of the false predictions above, would
have caught the miss.

### 4.1 On sizing

**G1. Do not predict >10% wall save from reducing per-crossing count
unless per-crossing IS empirically >X% of wall in the baseline
attribution, where X ≥ predicted-save-percent × 2.** BATCH-TVM and
BULK-UPLOAD both violated this — per-crossing cost on the collapsed
crossings was <5% of wall.

**G2. Multiply the per-op cost by the correct N, not the total N.**
Compute-pipeline setup runs once per kernel; kernel dispatch runs
per-inference. Mixing these gives a bad wall figure. Say the phase
explicitly (VMCreate cold, inference warm, session.load cold-of-day).

**G3. If prediction bands are >10× uncertainty (e.g., 100 ms - 2600 ms
depending on load regime), flag as speculative, don't ship without
a gate.** BULK-UPLOAD's 25× low-vs-high-load ceiling should have
made this an env-var gate from the outset (it did, but only after
prototyping — the plumbing landed default-OFF).

### 4.2 On regime discipline

**G4. Distinguish cold-of-day / cold-per-subprocess / cold-per-session /
warm-steady in every measurement claim.** The ORT-EP-SUBMIT-BATCH
miss was ~two orders of magnitude entirely because "session.run =
37.5 s" was cold-per-subprocess, and the mitigation attacked
warm-steady. Any "session.run is X ms" claim must qualify which
sample.

**G5. Include the load-avg (`uptime`) in every prediction and every
measurement.** This is now the top-of-doc discipline in
`perf-mitigation-plan.md`. Load-avg 5 vs load-avg 30-50 is a 25×
factor on constants-copy per-crossing cost. Every "X ms saved"
number needs the load-avg attached.

**G6. When benching mitigation A/B, do at least three passes: a
baseline pass, a fix pass, and a second baseline pass.** BULK-UPLOAD's
phantom +42 ms regression (later shown to be gate-OFF-vs-gate-OFF —
see G13 §4.5) sat inside 5% pass-to-pass variance without the second
baseline; SUBMIT-BATCH's "5% gap" was inside baseline variance. Two
baselines let you see whether the "delta" is inside the drift.
Note: two baselines can't rescue a broken passthrough (both passes
measure the same code path); G13 covers that failure mode
separately.

### 4.3 On mechanism vs attribution

**G7. Prefer source-code-mechanistic attribution over aggregate
profile attribution.** Walk the code path, count the operations,
size each. "Line-by-line marshal.rs walk" caught the 14M byte-level
reads that motivated VIEW-SEAM correctly; "profile says fs-read is
25 s" caught the giant but not the internal shape.

**G8. If the mitigation removes an op, ask "what else pays for what
this op was doing?" before predicting the save.** SUBMIT-BATCH
removed the fence but not the wait it enforced; BULK-UPLOAD removed
the crossings but the driver's per-dispatch tracker now pays.
Cost-shifting is the default outcome for GPU-driver-adjacent
mitigations.

**G9. Do not assume WebGPU / Dawn / Metal driver overhead scales
linearly with crossing count.** Dawn's resource-usage tracker,
pipeline validation, bind-group construction — all have
super-linear or super-additive behaviour under specific access
patterns (aliasing, shared parent buffers, many-small vs one-big).

### 4.4 On mitigation shape

**G10. For any GPU-driver-adjacent mitigation, prototype behind a
gate first — measure, don't ship.** BULK-UPLOAD followed this
pattern (landed default-OFF); SUBMIT-BATCH did too (build-time
flag). Both wins for post-hoc auditability. Do this for every
mitigation whose ceiling depends on GPU driver behaviour.

**G11. Wasmos-boundary mitigations are safer to size than
GPU-driver mitigations.** The wasm-cm codec's per-byte cost is
CPU-bound and empirically measurable in isolation (the
micro-bench harness at `scratchpad/microbench-fs-read-encode.mjs`
gets ±few-percent precision). GPU-side costs depend on driver
version, hardware, and pipeline shape — much harder to isolate.
Prefer wasmos-boundary mitigations at equal expected reward.

**G12. Wrong-layer mitigations (attacking compile speed when the
cost is per-crossing shim) are usually caught by a source-code walk
that asks: "if I halved the wasm execution speed, would this
number halve?" If no, the wasm-execution axis is not what's
dominating.** Tier-up flags would have been avoided by this check.

### 4.5 On instrumentation — verify the mitigation is live before trusting the measurement

**G13. Verify the mitigation actually took effect before trusting
any before/after measurement.** A silently-broken env-var passthrough
(adopt-router `env-count` / `env-get-at` handlers in
`web/src/runtime/speech.js` returning 0 environment variables)
invalidated all prior gate-flip measurements this session. The
"−42 ms regression at low load" attributed to GUEST-CONSTANTS-BULK-UPLOAD
was measuring gate OFF vs gate OFF because `getenv` in the guest
never saw the shell's `TVM_BULK_UPLOAD_ENABLE=1`. Concrete practices:

- **Add a one-line diag print on entry to the mitigation code
  path** (e.g. `fprintf(stderr, "BULK_UPLOAD_DIAG: firing bulk
  path\n")`) so the harness can prove the fast path fired at least
  once per subprocess.
- **Assert on the first invocation that the expected code path is
  live** — fail loud if the fast path never fires despite the gate
  flag being set. Silent OFF-when-flag-ON is the failure mode this
  rule catches.
- **Include the diag in the bench harness output** so the parser
  confirms the mitigation was live for the measurement, and so
  post-hoc auditing can distinguish "gate ON delivered N ms" from
  "gate flag never reached the guest".
- **Before a bench pass, grep the harness for env-var-to-guest
  passthrough machinery** (adopt-router `env-count` handler,
  `wasi:cli/environment` satisfier, any `getenv`-consuming code
  path) and prove the value reaches the guest at least once — an
  `ADOPT_ENV_DIAG=1` trace, a startup echo, or an equivalent
  ground-truth signal. Passthrough that "looks wired" but returns
  0 entries is the exact failure this session hit.
- **Prefer runtime gates over build-time gates when practical** —
  a runtime gate can be flipped mid-bench and the diag/echo
  confirms the flip. A build-time gate collapses the flag into
  the binary and offers no in-bench check.

The BULK-UPLOAD phantom measurement cost 3-5 engineer-days of
downstream reasoning ("cost-shifting into per-dispatch validation")
that turned out to be reasoning about noise. Cheap to add on the
mitigation side, expensive to omit.

### 4.6 On correctness gating measurement — fix the crash before believing the number

**G16. Fix correctness bugs BEFORE trusting any perf measurement of
the same mitigation.** A crashing / corrupting / driver-validation-
failing mitigation may look like a rejection or a small-win. If the
mitigation path fails correctness at any load (wrong output, NaN,
crash, driver validation error, or a silently-zeroed output the
harness happens not to detect), any perf "measurement" against it is
meaningless — you're measuring the crashed / degraded / no-op path,
not the mitigation. G16 pairs with G13 (§4.5): G13 asks "did the
mitigation fire?", G16 asks "did the mitigation produce the intended
output?". Both must be green before an A/B claim is trustworthy.

Concrete practices:

- **If the mitigation triggers a correctness failure at any load,
  STOP perf measurement until the correctness bug is fixed.** A
  "known issue, mitigation unsuitable pending fix" filing is a
  correct hold, but flag it explicitly on the ledger row so the
  next agent re-measures after the fix rather than inheriting the
  reject verdict.
- **If a prior measurement of the mitigation was near-zero or
  negative AND correctness has since improved (bug fixed, gate
  landed, code path re-plumbed), re-measure before accepting the
  reject verdict.** This is the exact hole the BATCH-TVM story
  fell through — the "correctness-blocked" tag propagated forward
  after the underlying bug was fixed, and no one re-ran the bench
  until the audit doc forced the re-run.
- **Distinguish "correctness fail + crashed" from "correctness fail
  + garbage output" — both invalidate perf, but garbage output can
  silently trick the harness.** A crash bails the run and is
  self-evident. Garbage output (all-zeros, NaN, or a wrong-but-in-
  range tensor) can produce a plausible-looking wall number if the
  correctness gate is loose (MD5 on the tail, a wide cosine floor,
  no snr_db threshold). Prefer perceptual correctness gates
  (cosine ≥ 0.9999, max_abs_delta ≤ 0.01, snr_db ≥ 40) over MD5
  on GPU-reduction-race paths.
- **After landing any perf-adjacent bug fix (correctness fix,
  passthrough fix, gate-plumbing fix), list all mitigations
  touching the same code path and re-measure them.** Bug fixes
  are compound-false-negative solvents: they clear the noise term
  that was hiding real signal on adjacent gates.
- **Treat "correctness fail on the mitigation path" as a work item,
  not a rejection.** The mitigation earned its way onto the P0/P1
  list on a real prediction; the correctness bug is a blocker,
  not a refutation. Track the two independently.

The BATCH-TVM case (§5) is the worked example: a correctness FAIL
(Dawn "buffer used in submit while destroyed" on the 200-kernel
VITS decoder) hid a real -44% wall win at low load for the full
`e0f5acd` → `89e1606` window (weeks of calendar time compressed
into one commit once root-caused), and the false-negative was
mutually reinforced by a broken env-var passthrough (§4.5 G13)
during a ~24-hour phantom window. Neither guardrail alone would
have unlocked the reclassification — the audit had to fix both
before the real number surfaced.

### 4.7a G17. Re-attribute after mitigation-arc collapse

**G17. When a mitigation-arc collapses the wall by >2×, re-do attribution before ranking further mitigations.** Proportional shifts in a phase table can misread as "the small phase became the top lever" when what actually happened is the big phase got collapsed and every remaining phase's *proportional* share went up while its *absolute* share stayed put.

Concrete case (from ORT session.run 1.94 s post-mitigation-arc profile, `docs/ort-session-run-1.94s-investigation.md`):

- Pre-arc (37.5 s cold): guest-CPU 99%, JS-side 1%
- Post-arc (1.9 s warm): guest-CPU 91%, JS-side 9%

Naive reading: "JS-side went from 1% to 9%, that's 9× — new top lever?" Wrong. Absolute: JS-side went 0.375 s → 0.17 s (actually *shrank*, just less than the guest-CPU shrunk). Guest-CPU still dominates 22× more absolute time. Ranking mitigations against the new proportional table would put a JS-handler batch above a guest-CPU op-fusion pass — inverting the actual leverage.

Concrete practices:

- **After any mitigation-arc landing that moves the wall >2×, redo the layered attribution before re-ranking future mitigations.** Do not extrapolate rankings from pre-arc numbers.
- **When quoting a share, always cite both the proportional AND the absolute number** ("JS-side is 9% / 170 ms of 1.9 s"). Absolute anchors the ranking; proportional says how much room to move that lever has *relative to its neighbors*.
- **Watch for phases that disappeared** — if a phase went from 15 s → 0.1 s, that's a mitigation that already landed; don't propose the same mitigation again against the residual. The G3 "prediction band" hygiene extends here: if pre-arc predicted 10× on a phase and post-arc that phase is 0.1× of its pre-arc absolute value, the predicted 10× has already happened; no more leverage on that lever.
- **The trap is inheriting the pre-arc mitigation catalog and ranking against post-arc proportions.** Every mitigation whose target phase collapsed becomes a "small-return" candidate on the new table — but so does every other mitigation targeting any other collapsed phase. The ranking is fictional if the arc rewrote the shape.

Pairs with G7 (mechanistic over aggregate attribution) — after a big collapse, aggregate profile tables are especially misleading; the mechanistic walk of what code path each mitigation touches becomes the tie-breaker.

### 4.7b G18. Verify wasm-function[N] frames map to the layer you think they do

**G18. When a V8 CPU profile shows `wasm-function[N]` frames without symbol resolution, do NOT infer which source-language function each frame is from the shape of the top-N distribution alone.** The layer you assume the frames come from may be a different wasm producer entirely — a wasm-based interpreter interpreting a second wasm producer will show up as the interpreter's frames, not the interpreted producer's frames, and the two producers have completely different function-count distributions.

Concrete case (from `docs/ort-session-run-1.94s-investigation.md` §Symbolicated attribution 2026-08-12):

- Prior aggregate table read: "top-9 `wasm-function[N]` = 66% of profile self-time; index range consistent with ORT-wasm mid-body; probable ORT-wasm hotpath ops."
- Symbolicated re-read: those 9 functions are all `wasmcm_runtime::marshal::*` / `wasmcm_runtime_guest::codec::*` / `drop_glue<ComponentValue>` in a Rust wasm-cm interpreter. Zero ORT frames in the profile. ORT-wasm C++ runs as opcodes inside `load_value_at_dyn` / `store_value_at_dyn` on the interpreter's value stack — it never gets JITed by V8 at all.

The prior "probable ORT-wasm hotpath" annotation was a plausible-sounding guess that survived one round of review because the shape looked ORT-shaped. It was actually interpreter-shaped. The distinguishing signal was in the table all along: 9 functions covering 92% of the wasm bucket is *itself* suspicious for an op-heavy runtime — MobileNetV2 has 101 ops across ~30 distinct kernel implementations, so a fair ORT distribution would show ≥15-20 functions with >1% self-time each, not 9 with 7-17% each and a cliff to sub-1%. An interpreter's opcode-dispatch loop lands exactly like the observed shape.

Concrete practices:

- **Before drawing kernel-level conclusions from `wasm-function[N]` frames, confirm the wasm module the frames come from.** V8's CPU profile records `callFrame.url` as `wasm://wasm/<module_name>.wasm-<hash>` — if the module name is your interpreter's cdylib, the frames are the interpreter, not the code the interpreter is running.
- **A distribution of ~7-17% self-time in 5-10 functions with a cliff to sub-1% is an interpreter-shaped distribution, not a kernel-shaped distribution.** Kernel-heavy runtimes have more but flatter peaks; interpreter hot loops concentrate in a small number of dispatch / marshal / value-manipulation functions.
- **Symbolicate before ranking mitigations.** The cost of rebuilding one wasm producer with names preserved (this pass: ~3 minutes and one env-var) is negligible compared to the cost of ranking mitigations against the wrong code layer for weeks.
- **Wasm-in-wasm interpretation is a first-class layer to attribute.** When the composition chain includes a wasm-cm host executing a wasm component, the interpreter's cost is on the profile whether or not you're looking for it; the component's C++ kernels can be dwarfed by the interpreter's dispatch cost for op-arithmetic-light workloads (MobileNetV2's per-op arithmetic is small enough here to be invisible under the marshal cost).

Pairs with G7 (mechanistic over aggregate). G7 says "walk the source, don't trust aggregate"; G18 says "even the aggregate labels can be wrong when the aggregation crosses a wasm-in-wasm boundary — verify which wasm you're looking at before trusting the labels".

### 4.7c G19. Post-ship attribution reconciliation — verify absolute time before proposing a "grew" phase as new top mitigation

**G19. When a mitigation ships and a specific phase's proportional share increases in the post-ship profile, verify that the phase grew in absolute time before adding it to the P0 ranking.** The phase's proportional share can grow because the phase itself grew (worth chasing) OR because the *denominator* collapsed (the mitigation ate an adjacent phase, leaving the "grew" phase looking bigger only in relative terms). Compute the absolute-time delta first; rank against absolute impact, not proportional share.

**Distinction from G17 (§4.7a).** G17 says "when a mitigation arc collapses the wall by >2×, redo the layered attribution before ranking further mitigations". G19 assumes the attribution has been redone (per G17) and checks *how you read* the new attribution: proportional shifts alone are misleading when the arc rewrote the denominator; cross-check against absolute time before treating any phase as "newly-worse".

**Distinction from G18 (§4.7b).** G18 says "verify wasm-function[N] frames map to the wasm producer you think they do". G19 assumes symbolication is already done (per G18) and checks that the pre/post absolute-time deltas reconcile with what shipped.

Concrete case (from `docs/ort-session-run-1.94s-investigation.md` §"Post-Option-B re-attribution", 2026-08-12):

- Pre-Option-B ORT `session.run` profile: SHA-256 (three sha2 monomorphs) was 2.5% of profile / ~48 ms absolute on a 1907 ms warm baseline.
- Post-Option-B ORT `session.run` profile: SHA-256 is **9.24% of profile / ~100 ms absolute** on a 1078 ms warm median. Proportional share grew ~3.7×; absolute share grew ~2× (near-flat given load-inflated conditions on the post-ship pass).

Naive proportional reading: "SHA-256 went from 2.5% to 9.24%, that's ~4×; new top wasm-side lever, prioritise for P0." Wrong. The absolute-time delta is small (~50 ms of a ~830 ms wall save arc, dominated by the marshal collapse from 55.4% → ~1%). SHA-256 didn't get worse; the *denominator* collapsed. Ranking SHA-256 as P0 on the post-ship table would misallocate a 1-2 day mitigation against a 30-100 ms save, when the actual P0 axis is now architectural (interpreter-under-V8 execution model, per §"Verdict — architectural floor confirmed" in the investigation doc).

The correct ranking treats SHA-256 as a *newly-visible* opportunity (not a *newly-worse* problem): 30-100 ms is real, actionable, and cheap-to-scope; it lands at P1, not P0. See the investigation doc's "Ranked next-mitigation catalog (post-Option-B)" for the ranking that resulted from applying G19 correctly.

Concrete practices:

- **Always cite proportional AND absolute together** when reading a post-ship profile: "9.24% / ~100 ms of 1078 ms post-Option-B; was 2.5% / ~48 ms of 1907 ms pre-Option-B — proportional grew 3.7×, absolute grew ~2× (near-flat, most of the growth is denominator collapse)."
- **If absolute time is unchanged (or nearly so)**: the phase is a *newly-visible* opportunity, not a *newly-worse* problem. Rank against absolute-time impact, not against the new proportional share. Do not upgrade to P0 on proportional-shift evidence alone.
- **If absolute time grew**: cost-shifting is suspected — check G8 / G9 (the shipped mitigation may have displaced cost onto the "grew" phase). Trace which mechanism now pays for what the removed op was doing.
- **If absolute time shrank**: the shipped mitigation had a bigger-than-recorded effect on the "grew" phase too (adjacent-lift). Note it as a compound win; the reduced phase becomes an even weaker candidate for further attack.

Pairs with G17 (redo attribution after collapse) and G7 (mechanistic over aggregate). G17 says "the whole table needs to be re-read"; G19 says "when re-reading it, don't trust proportional shifts alone — every row's absolute delta is the load-bearing number, not its new share". G7 says "walk source code, not aggregate counters"; G19 extends it to the *post-ship* profile — the aggregate counters are especially misleading right after a big collapse because every remaining row's proportional share moved.

### 4.7 False-negative × guardrail cross-reference

Which guardrail catches which failure mode? Use this table when
inheriting a "small win / rejected" verdict from a previous
investigation and deciding whether to re-measure:

| False-negative shape                                    | Catches | Also relevant |
|---------------------------------------------------------|:-------:|:-------------:|
| Mitigation code path never fires (build-time flag off, env-var passthrough broken, feature gate stripped) | **G13** | G16 |
| Mitigation code path fires but produces wrong output (crash, NaN, all-zeros, garbage tensor) | **G16** | G13, G6 |
| Mitigation code path fires + correct output, but wall gain hidden inside ambient drift | **G6** (two-baseline A/B) | G4, G5 |
| Mitigation attacks the wrong regime (cold-measured, warm-attacked, or vice versa) | **G4** | G5 |
| Load-avg regime not held constant across the A/B | **G5** | G6 |
| Aggregate-attribution overestimate — mitigation targets a small share of the wall | **G1**, **G7** | G2 |
| Wasm-function[N] frames attributed to the wrong wasm producer (wasm-in-wasm interpretation) | **G18** | G7 |
| Post-ship profile: mitigation-arc collapsed the wall and every remaining phase's proportional share moved — ranking off the new proportions inverts leverage | **G17** | G19, G7 |
| Post-ship profile: a specific phase's proportional share "grew" (share went up) but its absolute time did not — phase looks like a new top mitigation but is actually just newly-visible | **G19** | G17, G8 |
| **Phase-share grew due to denominator collapse, not phase growth** — proportional shift is real but reads as a new top lever until absolute-time reconciliation is done | **G17 + G19 together** (this row) | G7, G8 |
| Cost-shifting: mitigation removes op X, adjacent layer now pays cost Y | **G8**, **G9** | G12, G19 |
| Wrong-layer mitigation (compile-tier flag for per-crossing shim cost) | **G12** | G7 |
| Prediction band too wide (>10× uncertainty) — ships default-ON, regresses low-load | **G3**, **G10** | — |
| **Compound false-negative: two of the above simultaneously** — each one alone might be caught by a careful eye; two at once creates a stable-looking (but wrong) narrative | **G13 + G16 together** (this row) | G4-G6, G10 |

**Compound false-negatives are the hardest case.** Each individual
false-negative might survive one round of review. Two simultaneous
false-negatives across independent axes (fires vs. correct, live vs.
regime) create a narrative that looks self-consistent — the "small
win" is stable across benches, the reject verdict is stable across
review passes, and the underlying real signal is invisible until
both false-negatives are cleared. G13 + G16 together are the
minimum tool set; add G6 (two-baseline A/B) if the mitigation's
target regime is ambient-drift-adjacent.

**Compound false-positives are the mirror-image trap.** After a
mitigation-arc collapses the wall, the post-ship proportional table
looks like every surviving phase "grew" (their absolute share moved
up because the denominator shrank). Reading proportional-only can
promote a small-absolute phase to P0 on shape alone. G17 + G19
together are the minimum discipline: G17 says "redo the whole
attribution before ranking further", G19 says "when re-reading,
cross-check every 'grew' phase against absolute time before
proposing it as new top mitigation". See §6 for the SHA-256
post-Option-B worked example — a 2.5% → 9.24% proportional shift
where absolute time was near-flat, correctly ranked as P1 (not P0)
by applying G19.

---

## 5. Compound false-negatives — the BATCH-TVM story

The BATCH-TVM mitigation is a worked example of compound
false-negatives hiding a real major win for ~24 hours across
multiple review rounds. Each false-negative alone might have been
caught by a careful eye; two simultaneous false-negatives created
a stable-looking (but wrong) narrative that survived multiple review
rounds until an unrelated audit doc forced a re-measurement. This
section is the pattern-recognition record — kept deliberately as a
teaching case, not blame.

### 5.1 Setup — a strong prediction, gated behind an env var

BATCH-TVM was sized at 3× on decoder crossings (~15% wall pre-fix,
projected 100-200 ms post-fix as the decoder inference collapsed
under adjacent mitigations). Landed opt-in behind the `BATCH_TVM_ENABLE`
env var at `tvm-rt-wasm@f373716` (2026-08-10 07:13) precisely
because prior gate-OFF measurements had suggested correctness risk
on the 200-kernel VITS decoder path. **G10 (§4.4) was applied
correctly** — the mitigation prototype rode behind a runtime gate
so it could be flipped without a rebuild. This should have been the
happy path.

### 5.2 Measurement 1 — gate ON crashed, filed as "correctness-blocked"

First gate-ON A/B pass hit the Dawn "buffer used in submit while
destroyed" trap on the 200-kernel VITS decoder. Every gate-ON bench
crashed with correctness FAIL (cosine=NaN, max_abs_delta ≈ 0.094,
audible garbage on playback). Root cause was not yet understood;
the shape looked like a POOL-TVM cap overflow interacting with
batched bind-groups but the audit trail was thin.

Filed as "known issue, mitigation unsuitable pending fix — see
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) §BATCH-TVM
correctness on aliased-in-place kernels." Deprioritised behind
BULK-UPLOAD and JS-CODEC-FAST-PATHS. **The filing was correct** —
a crashing mitigation is not shippable. **The framing was wrong** —
"unsuitable" propagated forward as a reject verdict rather than as
a work item.

### 5.3 Meanwhile — env-var passthrough silently broke

Independently and unrelated, cognition's adopt router
(`web/src/runtime/speech.js`) shipped a `wasip2:host/primitives#env-count`
/ `env-get-at` implementation that hard-coded 0 environment
variables. Every `getenv("BATCH_TVM_ENABLE")` call in the wasm
guest silently returned `NULL` regardless of the shell env. The
gate flag from the bench harness never reached the code that would
have consumed it.

Window: 2026-08-10 07:13 (gate landed in tvm-rt-wasm) → 2026-08-11
07:08 (`8aa0312` in cognition allowlisted the passthrough). Every
"gate ON" measurement in that ~24-hour window was gate OFF vs. gate
OFF. See [`env-var-gate-audit.md`](env-var-gate-audit.md) §2.1 for
the landing timeline.

### 5.4 Measurement 2 — "~15%" reported, actually gate-OFF-vs-gate-OFF noise

During the phantom window, a re-run of the BATCH-TVM bench produced
a "~15%" wall figure at low load. It was reported as the pre-fix
measurement in the ledger. But the guest never saw the gate flag,
so both baselines and both "fix" passes measured the same unbatched
decoder code path — the ±15% swing was ambient drift within a 5%
pass-to-pass variance envelope.

The "~15%" number **reinforced the "small win" narrative** — small
enough to accept as plausibly measurable, small enough to justify
the "correctness-blocked, revisit later" hold. It was invisibly
consistent because it was measuring nothing. G6 (two-baseline A/B)
would not have caught this — both baselines and both fix passes
measured the same code path.

### 5.5 24 hours later — env-var passthrough fixed

`8aa0312` (2026-08-11 07:08) landed the allowlisted passthrough for
`TVM_*`, `BATCH_TVM*`, `RUST_LOG`, `BULK_UPLOAD_*` prefixes.
Motivated by the BULK-UPLOAD phantom regression (see §1.6), not by
BATCH-TVM. The BULK-UPLOAD story surfaced the passthrough bug
because BULK-UPLOAD's gate ON was expected to *reduce* wall — a
"gate ON hurts" reading was suspicious enough to force an audit.
BATCH-TVM's gate ON crashed, which felt correct given the known
Dawn bug, so the phantom-window symptom for BATCH-TVM was invisible.

**One false-negative down. One still open.** The correctness bug
was untouched.

### 5.6 Later same day — correctness bug root-caused and fixed

The env-var gate audit ([`env-var-gate-audit.md`](env-var-gate-audit.md)
§2.2 and §3) forced a re-measurement of BATCH-TVM under the fixed
passthrough. Iteration 1 immediately crashed with the same Dawn
trap — the crash was reachable, correctness was still failing, but
now visibly so. That crash traceback led to the root cause:

POOL-TVM's `AllocDataSpace` / `AllocWorkspace` pools cap at
128 / 100 entries. On the 200-kernel VITS decoder, peak-live buffer
count exceeded the caps; subsequent `WGPU_MemoryAlloc` returned
UNTRACKED buffers, and the paired `FreeDataSpace` / `FreeWorkspace`
fell through to `WGPU_MemoryFree → wgpu_wit_buffer_destroy`. That
destroy fired mid-batch — while the shared compute pass's retained
bind-groups still borrowed the buffer's underlying handle. Dawn
caught it at `device.submit()`.

Fix at `tvm-rt-wasm@89e1606` (Approach B): give the batch a
`pending_frees` queue; while `batch.active == 1`, `WGPU_MemoryFree`
enqueues; `WGPU_FlushKernelBatch` drains AFTER submit. POOL benefits
preserved on the sub-cap buffer set. G13 diag print
(`BATCH_TVM_DIAG: batch open`) landed alongside so future
measurements can prove the fast path fired.

### 5.7 Real measurement — the win that had been hiding

Post-fix bench sweep, `wasi-nn-tvm-webgpu-hybrid`,
`INFLECT_BENCH_RUNS=3-5`, tree at `tvm-rt-wasm@89e1606`:

- Load ~5-7: gate OFF wall_med 4886 ms → gate ON wall_med 2741 ms
  (**-44%**), inference_med 3421 → 2135 ms (-37%).
- Load ~100: gate OFF wall_med 4655 ms → gate ON wall_med 3970 ms
  (**-15%**), wall_min 3211 → 2550 ms (-21%).
- Correctness gate green: cosine ≥ 0.99999947, max_abs_delta ≤
  5.03e-3, snr_db ≥ 59.8 dB on every iteration in both passes.

The prediction stood up. The lever was real. The axis was correctly
sized. The compound false-negatives had hidden a P0 win for ~24
hours.

### 5.8 Pattern-recognition summary

- **False-negative #1: correctness bug on the mitigation path.**
  Dawn "buffer used in submit while destroyed" caused the batched
  decoder to produce cosine=NaN output. Every gate-ON bench in the
  first measurement window bailed the harness on iteration 1.
  Filed as "mitigation unsuitable pending fix". Correct filing;
  wrong forward-propagation — the "reject" tag survived after the
  bug was later fixed, and no one re-ran until the audit doc forced
  it. **G16 catches this.**
- **False-negative #2: env-var passthrough returned 0 entries for
  ~24 hours.** Adopt router's `env-count` / `env-get-at` handlers
  hard-coded 0 vars. Every gate-flip measurement in the window was
  gate OFF vs. gate OFF. The "~15%" number in the doc was drift
  noise. **G13 catches this.**
- **Compound effect.** Each false-negative alone might have been
  caught by a careful eye:
  - #1 alone: someone re-runs after the correctness fix and finds
    the win.
  - #2 alone: someone diffs `getenv` return values and finds the
    passthrough.
  Two at once: the "~15%" phantom-window reading looked consistent
  with the "small win, correctness-blocked" filing, and the "small
  win" filing looked consistent with the "~15%" phantom reading.
  Mutually reinforcing narrative. Stable across multiple review
  rounds. Real -44% signal invisible until both were cleared.
- **What forced the re-measurement.** The BULK-UPLOAD phantom
  regression (§1.6) was an unrelated mitigation with a suspicious
  "gate ON hurts" reading. Auditing it surfaced the passthrough
  bug. The env-var audit doc ([`env-var-gate-audit.md`](env-var-gate-audit.md))
  then swept every gated mitigation, including BATCH-TVM, and its
  first gate-ON attempt reproduced the Dawn crash — which led to
  the root-cause work. Neither the correctness fix nor the
  passthrough fix was motivated by BATCH-TVM specifically; both
  landed for other reasons, and BATCH-TVM's real win surfaced as a
  side effect.

**The lesson.** Compound false-negatives can hide real wins for
days across multiple review rounds. When a mitigation carries a
"small win" or "rejected" verdict AND any perf-adjacent
infrastructure (correctness gate, env-var passthrough, gate
plumbing, harness parser) has been touched since the verdict was
recorded, **re-measure before inheriting the verdict**. The
guardrail cost is ~15 minutes of bench time per gated mitigation
after any infra fix; the miss cost was 24+ hours here, and would
have been longer if BULK-UPLOAD's suspicious reading hadn't forced
the audit.

The historical framing of the BATCH-TVM investigation — the initial
"correctness-blocked" filing was correct at the time; the
subsequent phantom "~15%" measurement was noise; the eventual
root-cause work was months of investigation compressed into one
commit — is preserved deliberately. The pattern lesson is about
recognising when to re-measure, not about assigning blame for the
individual missed re-measurement opportunities.

---

## 6. Denominator collapse hides a phase's true rank — the SHA-256 post-Option-B case

Companion worked example to G17 (§4.7a) and G19 (§4.7c). Where §5's BATCH-TVM story shows compound false-negatives hiding a real win, this section shows a compound false-*positive*: a wasm function whose proportional share tripled after a shipped mitigation, tempting a P0 upgrade that would have misallocated a week of engineering against a 30-100 ms save.

### 6.1 Setup — a marshal-triad mitigation ships

`GRAPH-LOAD-BYTES-VIEW-SEAM` Option B (`ComponentValue::Bytes(Vec<u8>)` variant, wasm-cm `af8c53e`, cognition `26b5ac9` + `e7b7a6b`) shipped 2026-08-12 with a predicted 400-900 ms wall save on ORT `session.run`. Post-ship 3-pass × 10-iteration bench at load-inflated conditions (41-92 1m-load): median-of-medians wall dropped from 1907 ms → 1078 ms (**-828 ms, -43%**); dip window Pass 1 min hit 497 ms (-1411 ms, -74%). Correctness gates green (argmax=470 on 30/30). Prediction stood up at the top of its band. See [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md) §"Post-Option-B re-attribution" for the full pass. G7 (mechanistic > aggregate) held: the projected 55.4% × 1907 ms = ~1050 ms save reconciled with the measured 828 ms wall delta inside 15%.

### 6.2 Post-ship symbolicated re-profile — the marshal triad collapsed 55×

Recipe A rebuild of `wasmcm-runtime-guest.wasm` with `CARGO_PROFILE_RELEASE_STRIP=none`, three back-to-back `node --cpu-prof` subprocesses of the bench driver. The pre-Option-B marshal / codec / drop-glue triad — six functions that had summed to 55.4% of profile self-time — collapsed to ~1.0% (24-54× per function; three functions dropped off the top-60 entirely). Absolute wall save at the marshal boundary matched the wall-clock delta: 55% of 1907 ms = ~1050 ms projected, actually measured 829 ms (inside 15%).

### 6.3 The tempting reading — SHA-256 tripled, "new top lever"

With 55% of the wasm bucket suddenly gone, every remaining phase's proportional share moved up. The eye-catching one:

| Function | Pre-Option-B (of 1907 ms profile) | Post-Option-B (of 1078 ms profile) | Absolute delta |
|---|---:|---:|---:|
| SHA-256 (three sha2 monomorphs, `sha256_digest_round_x2` + `compress256` + `schedule`) | 2.5% / ~48 ms | 9.24% / ~100 ms | ~+50 ms (mostly load-inflation, near-flat under a quiet box) |

The proportional-only read: "SHA-256 was 2.5%, now it's 9.24% — that's ~3.7× and the biggest single wasm-function bump on the table. New top wasm-side mitigation candidate; P0-upgrade." Under that read, the ranking table looks like:

- **P0**: SHA-256 SKIP-OR-MEMOIZE (9.24% of profile, "grew 3.7× post-ship")
- **P1**: everything else in the sub-5% tail

That ranking is wrong. It reasons from proportional share only, treats "grew" as "got worse", and skips absolute-time reconciliation entirely.

### 6.4 The correct reading — absolute time is nearly flat

Applying G19 (absolute-time cross-check on any "grew" phase):

- **Pre-ship absolute**: 2.5% × 1907 ms ≈ 48 ms
- **Post-ship absolute**: 9.24% × 1078 ms ≈ 100 ms
- **Absolute delta**: +52 ms — of which most is load-inflation on the post-ship 3-pass bench (load 41-92 vs load 12 baseline). Under a quiet box the post-ship absolute would be closer to the pre-ship 48 ms. SHA-256 did not get "3.7× worse" in wall-time terms. Its share grew because the denominator collapsed.

SHA-256 is a *newly-visible* opportunity, not a *newly-worse* problem. The correct ranking, following G19:

- **P1** (not P0): SHA-256 SKIP-OR-MEMOIZE — 50-100 ms off 1078 ms warm median (5-10% of wall), MEDIUM confidence. Real and cheap-to-scope (1-2 days), but not the headline; the headline was Option B, and the next headline (if any) is architectural (interpreter-under-V8), not a hotspot.
- **P0**: none in the wasm-hotspot layer. The wall floor is now the interpreter's per-opcode dispatch cost inside `(program)` and the JSPI fence-wait `(idle)` bucket — neither is a hotspot-mitigation shape, both are architectural.

### 6.5 Why the naive reading was so tempting

Three shape-signals conspired to make SHA-256's proportional bump look bigger than it was:

1. **The other candidates all shrank on the same axis.** With marshal at 55% → 1%, SHA-256 became the largest single non-`(program)` / non-`(idle)` row on the table. Being "the largest wasm function on the post-ship table" reads as "the top wasm lever" — but the largest row on a shrunk table is a smaller absolute lever than a mid-sized row on the pre-ship table.
2. **The load-inflated post-ship profile bumped SHA-256's absolute up 50 ms.** Under a quiet box the pre/post would be flat (~48 ms → ~50-70 ms depending on load). The extra 30-50 ms of load-attributable growth on top of the proportional shift makes the "grew" reading feel supported by two independent signals — but both signals are the same denominator effect (load inflates the wall, marshal collapse shrinks the wall, share moves).
3. **The pre-ship ranking already had SHA-256 as P1.** G7 (mechanistic > aggregate) held on the marshal collapse. So it's tempting to trust the post-ship proportional table on the same axis — but G17 says the whole table needs to be re-read, and G19 says the reading itself needs an absolute-time cross-check.

### 6.6 Pattern-recognition summary

- **False-positive shape.** Post-ship proportional bump on a small-absolute phase reads as "new top lever" until absolute-time reconciliation is done. The G17 + G19 pairing catches this: G17 says "re-do attribution after collapse"; G19 says "when re-reading, don't trust proportional shifts alone".
- **What caught it.** Reading the pre-ship absolute (~48 ms) next to the post-ship absolute (~100 ms, mostly load-attributable) directly. The proportional table alone couldn't tell you which was which — you had to compute the wall-share against each profile's total, then compare deltas.
- **What would have missed it.** Ranking off the new proportional table alone (SHA-256 = 9.24% = "top wasm lever"). Or citing only the proportional shift ("SHA-256 tripled post-ship!") without the absolute anchor. This is why G19's concrete practice is "always cite proportional AND absolute together" — the paired citation makes the denominator-collapse effect visible.
- **Contrast with §5 (BATCH-TVM).** §5 is a compound false-*negative* — a real win was hidden by two simultaneous bugs. §6 is a compound false-*positive*-in-waiting — a real-but-small win looked big because of two simultaneous denominator effects (marshal collapse + load inflation). Both are cases where the naive reading of a profile misleads the ranking, but the mechanisms are inverse: hidden-real vs. inflated-small.

**The lesson.** Post-ship profiles are especially easy to misread because every proportional share moved, most non-target phases stayed near-flat in absolute terms, and every non-target phase's proportional share therefore looks "grown". G17 forces the re-read; G19 forces the absolute cross-check. Both together are the minimum discipline for reading a post-collapse profile.

---

## 7. Recommended investigation-prompt boilerplate

For future perf-investigation agent briefs, include the following
language explicitly:

> **Attribution requirements.** Attribute the target cost at the
> mechanism level (source-code trace of the exact loop and its
> per-iteration cost), not just wall-time profile. If your
> attribution is "profile says phase X is Y% of wall", follow it
> with a mechanistic decomposition of phase X into per-op costs
> before predicting a save.
>
> **Regime discipline.** Every measurement claim distinguishes
> cold-of-day / cold-per-subprocess / warm-steady. Every wall
> number cites the `uptime` load-avg at capture time. Every
> mitigation prediction cites the regime it applies to.
>
> **Cost-shifting check.** If the mitigation removes an op or a
> crossing, list what else is expecting that op's side-effect
> (fence, wait, allocation, buffer identity) and confirm the
> mitigation doesn't leave the downstream side of that
> expectation to pay a different cost.
>
> **Gate-before-ship for GPU-driver-adjacent work.** Any
> mitigation whose ceiling depends on GPU driver behaviour
> (Dawn/Metal binding, dispatch cost, shader cache, pipeline
> validation) ships behind an env-var or build-time gate on first
> land. Move the default only after warm + cold + high-load bench
> data confirm the prediction.
>
> **Prediction band discipline.** If the expected-save band spans
> more than 10× (e.g., "100 ms low-load, 2600 ms high-load"),
> mark the mitigation as speculative in the plan doc. Prototype
> behind a gate. Do not ship a default-ON change on a >10×
> uncertainty band.
>
> **Two-baseline A/B.** For any measurement claim, run baseline →
> fix → baseline (three passes minimum). A single-baseline A/B
> can't distinguish the fix delta from ambient drift.
>
> **Live-mitigation verification (G13).** Before trusting a
> before/after measurement, prove the mitigation actually took
> effect for the "after" pass. Add a diag print on entry to the
> mitigation code path, echo it into the bench harness output, and
> grep the env-var-to-guest passthrough machinery to confirm the
> gate flag reaches the code that consumes it. Silent OFF-when-
> flag-ON (e.g. an env-var passthrough that returns 0 entries)
> invalidates the entire A/B.
>
> **Correctness-before-perf (G16).** Before trusting a before/after
> measurement, prove the mitigation produces correct output for the
> "after" pass. If correctness fails (crash, NaN, driver validation
> error, or a plausible-looking wrong tensor), STOP measurement
> until the correctness bug is fixed — the perf number against a
> crashed / degraded / no-op path is not a measurement of the
> mitigation. When inheriting a "small win" or "rejected" verdict
> from a previous investigation, check whether any perf-adjacent
> infrastructure has been touched since the verdict was recorded
> (correctness fix, gate plumbing, env-var passthrough, harness
> parser); if so, re-measure before inheriting the verdict.
> Compound false-negatives (G13 failure + G16 failure at the same
> time) can hide real wins for days across multiple review rounds —
> see §5 for the BATCH-TVM worked example.
>
> **Post-ship attribution reconciliation (G17 + G19).** After any
> mitigation-arc landing that moves the wall >2×, redo the layered
> attribution before ranking further mitigations (G17). When
> reading the new attribution, do not trust proportional shifts
> alone — cross-check every "grew" phase against its absolute-time
> delta before proposing it as a new top mitigation (G19). Always
> cite proportional AND absolute together: "9.24% / ~100 ms of
> 1078 ms post-ship; was 2.5% / ~48 ms of 1907 ms pre-ship". If
> absolute time is unchanged, the phase is a newly-*visible*
> opportunity, not a newly-*worse* problem — rank against absolute
> impact, not proportional share. If absolute time grew, suspect
> cost-shifting (G8/G9). If it shrank, note the compound win. See
> §6 for the SHA-256 post-Option-B worked example.
>
> **Wasm-in-wasm attribution (G18).** When a V8 CPU profile shows
> `wasm-function[N]` frames without symbol resolution, verify which
> wasm producer the frames come from before drawing kernel-level
> conclusions. A 5-10 function distribution with 7-17% self-time each
> and a cliff to sub-1% is interpreter-shaped, not kernel-shaped.
> Symbolicate with `CARGO_PROFILE_RELEASE_STRIP=none` on the suspect
> producer before ranking mitigations.

---

## 8. Additional false-prediction candidates noticed in this session

Beyond the five (six, counting the BULK-UPLOAD over-shoot) documented above, review of the ledger
surfaced two additional candidates worth noting for future
inclusion:

- **PIPELINE-BATCH (compute-pipelines-async).** Predicted:
  meaningful pipeline-create latency reduction from 75 → 1
  crossings on TVM decoder VMCreate. Measured: tepid — "-233 ms
  floor, median inside noise" per the ledger; the 75-to-1 crossing
  collapse landed as intended but the wall move was under detection
  threshold. Same **shape** as BATCH-TVM (§1.2): per-crossing count
  reduction where the collapsed crossings were already cheap. Not
  as dramatic a miss as the four documented (it didn't claim a
  giant save), so it did not appear in the ledger's "Superseded
  predictions" table — but the shape is identical.
- **POOL-TVM (AllocDataSpace pool).** Predicted: ~5% reward,
  measurable delta. Measured: 0 on cold one-shot bench per the
  ledger; the pool starts cold each subprocess. Same **shape** as
  ORT-EP-SUBMIT-BATCH (§1.3): mitigation attacks warm-state, bench
  measures cold-per-subprocess. Prediction was arguably
  well-caveated ("prerequisite for bind-group caching") but the
  headline reward was over-sold.

Both are noted here for pattern-completeness; neither justifies
retroactive re-classification of the ledger.

---

## 9. Counterintuitive notes on the successful predictions

Two observations that don't obviously fit the "attribution was
mechanistic, so it worked" story:

- **FS-READ-U8-VIEW's micro-bench overpredicted by ~2×.** The
  isolated bench measured 1290× on the JS-side encode; in-context
  wall savings were ~15.7 s alone (37 → 21.3 s), not 30+ s. The
  wasm-side residual (guest decoder + wit-bindings extract pass
  over 84M `ComponentValue::U8`) held the wall at 21 s until
  skip-tar removed the reads entirely. So the honest attribution
  is: JS-side mechanistic attribution was right about the JS side,
  but the wasm-side residual was a separate mechanism the
  micro-bench did not measure. The "success" is partly the wide
  prediction band (13-27 s) covering the realised (~15.7 s)
  outcome, and partly the follow-on mitigation (skip-tar) closing
  the wasm-side residual.
- **GRAPH-LOAD-BYTES-VIEW-SEAM's Option A 30-45% prediction was
  in-band on a scoped subset, and Option B (landed 2026-08-12) then
  attacked and delivered on the residual.** As of ADR-018 Option A
  ship, the "success" was against a scoped subset of the attackable
  cost — the full 6.8 s cross was not eliminated, only ~2-3 s of it.
  Full elimination was deferred behind Option B (`ComponentValue::Bytes
  (Vec<u8>)` variant), which shipped 2026-08-12 (`af8c53e` in wasm-cm,
  `26b5ac9` + `e7b7a6b` in cognition) at a predicted 400-900 ms wall
  save and measured 828 ms median-of-medians (696-1484 ms across
  passes) — in-band at the top of the band. See §3.2 (updated) for
  the full prediction/measurement pair and §6 for the post-ship
  reconciliation. **This supersedes the pre-Option-B "success caveat"
  above** — the residual has now been attacked and the caveat is
  historical.

**Reading:** even in the "successful" predictions, the reasoning
was partially right and partially covered by prediction-band width
or by follow-on work — but Option B's landing is one of the first
strict counter-examples in this arc where a scoped, mechanism-
anchored prediction shipped and delivered on the residual at the
top of the pre-shipped band, with post-ship reconciliation
confirming the mechanism claim. Mechanistic attribution is *more
trustworthy* than aggregate attribution, but neither is guaranteed.
The guardrails above (§4) apply to all predictions, not just the
ones sized from aggregate counters; §6 shows that even a
successful, in-band prediction leaves the post-ship profile easy
to misread (G19 catches the specific proportional-share reading
trap).

---

## 10. Honest self-assessment of this synthesis

The pattern extracted here — "per-crossing count reduction from
aggregate profile attribution consistently overpredicts" — is a
real regularity across the misses. But the sample is small (five
false predictions plus one over-shoot in one perf-work arc) and
the domain is narrow
(wasm-cm boundary crossings + WebGPU driver behaviour on Apple
arm64 / Node 26.5). The guardrails in §4 are calibrated to this
specific perf terrain. Applying them to a different perf domain
(pure CPU, or a different runtime) would require re-checking that
the underlying shape still holds.

The **shape** claim ("aggregate attribution × per-op cost = bad
prediction") is broadly applicable and worth teaching. The
**magnitude** claim ("predictions overshoot by 10-100×") is
specific to this arc's peculiar mix of GPU-driver caching effects
+ V8 wasm compilation caching + JSPI overheads. Do not generalise
the magnitude beyond this stack.

Where the pattern is weakest: the "successful predictions" set is
only two (three counting PC-1), and both had significant caveats.
"Successful" was defined as "delivered within prediction band" —
FS-READ-U8-VIEW's band was 13-27 s and it delivered 15.7 s, which
counts but leans toward the low end. If the sample were only
"delivered at the predicted median", the success rate would be
lower still. Take this as a reminder that even the "good"
predictions had a wide band of possible outcomes.

---

## 11. Cross-links

- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §
  "Superseded predictions" — calibration ledger for
  H1, BATCH-TVM, ORT-EP-SUBMIT-BATCH, WGSL-COMPILE-CACHE, and the
  GRAPH-LOAD-BYTES-VIEW-SEAM Option B in-band-accurate counter-
  example row.
- [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  §"P0 measured outcome — Option B SHIPPED 2026-08-12" — Option B
  A/B pass numbers cited in §3.2. §"Post-Option-B re-attribution" —
  post-ship symbolicated re-profile that motivated G19 and the §6
  SHA-256 case study; contains the full pre/post proportional
  table (marshal triad 55.4% → ~1.0%) and the SHA-256 absolute-time
  reconciliation.
- [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  § "Prototype outcome (REJECTED)" — SUBMIT-BATCH A/B measurement.
- [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  § "Cold-of-day measurement (2026-08-11)" — WGSL-COMPILE-CACHE
  rejection writeup (~313 ms measured vs ~28 s predicted).
- [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  § "Baseline methodology" — cold-vs-warm reconciliation
  framework that motivated §4.4's regime-discipline guardrails.
- [`thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md)
  §9.3 "Reconciliation vs predictions" — earliest write-up of the
  "individually correct in isolation, ceiling ~2× optimistic"
  pattern.
- [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §10 "Landed — GUEST-CONSTANTS-BULK-UPLOAD Option 1" — original
  BULK-UPLOAD writeup + Dawn per-dispatch attribution (the +42 ms
  low-load reading was the phantom measurement; retained as
  historical record — see §11 for the corrected pass).
- [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §11 "High-load verification pass (2026-08-11 morning)" —
  BULK-UPLOAD corrected measurement (−660 ms at load-avg 42-95)
  after fixing the env-var passthrough that motivated G13.
- [`env-var-gate-audit.md`](env-var-gate-audit.md) §2.1-§3 —
  landing timeline of the env-var passthrough fix (`8aa0312`),
  per-gate phantom-risk verdict, and the BATCH-TVM re-measurement
  pass that surfaced the Dawn correctness FAIL leading to the
  `tvm-rt-wasm@89e1606` fix. Motivated G14 and G15 (env-passthrough
  discipline — audit-doc-local pattern rules, distinct from this
  meta-doc's G-numbering; see the audit doc's §"Pattern G14" and
  §"Pattern G15") and, coupled with the correctness fix, the §5
  compound-false-negative case study that motivates G16.
- [`wider-kernel-batch-investigation.md`](wider-kernel-batch-investigation.md)
  §6.6.3 "REJECT + reframe" — wider kernel-batch primitive
  attribution that avoided a false prediction by measuring before
  scoping.
- [`guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
  § "Tier-up flag experiment" — V8 tier-up flag REJECTED writeup.
