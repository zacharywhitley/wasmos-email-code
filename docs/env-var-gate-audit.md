# Env-var gate audit — bench-phantom risk register

**Date:** 2026-08-11.
**Status:** CLOSED — every guest-read env-var perf gate in scope
carries an allowlist prefix, a diag print, and (where applicable) a
re-measurement (see §3). Non-perf-gate reads (`INFLECT_MODEL_DIR`,
`WASI_NN_SMOKE_*`) fall back to `/models` / positional argv, which
matches the adopt-bench preopen mount — no passthrough required.
Patterns G14 + G15 (§4) and the future-gate checklist (§4) are the
durable outputs.
**Scope:** Every env-var-gated mitigation / debug / config lever in
cognition + `tegmentum/tvm-rt-wasm` (vendored at
`crates/tvm-runtime-component/vendor/tvm-rt-wasm`, currently pinned
to `4f7dfdc`) + `wasm-cm`. Cross-references
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) "Superseded
predictions" and [`perf-prediction-patterns.md`](perf-prediction-patterns.md)
§4.5 G13.

Cross-repo relationship: `wasm-cm` and `tegmentum/tvm-rt-wasm` are
scanned as authoritative sources of the env-vars a wasm guest might
try to read. Cognition owns the passthrough seam
(`web/src/runtime/speech.js`) and the docs.

---

## 0. Why this audit exists

Commit `8aa0312` in cognition (`feat(adopt/speech): allowlisted
env-var passthrough for bench-time gate flips`, 2026-08-11 07:08)
landed an allowlisted `wasip2:host/primitives#env-count` /
`env-get-at` implementation in the adopt router
(`web/src/runtime/speech.js`). **Before that commit, both handlers
returned 0 environment variables**, so every `getenv(…)` call in
the wasm guest silently returned `NULL` regardless of the shell
env. Any bench claim of the form "with `FOO=1` the wall changed
by X ms" for a `FOO` that the guest reads via `getenv` was
actually a gate-OFF vs gate-OFF measurement — the ±X ms was noise.

The GUEST-CONSTANTS-BULK-UPLOAD `−42 ms low-load regression` was
the first known casualty (see
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
§10 for the phantom, §11 for the corrected `−660 ms high-load win`
after the fix). This audit enumerates every OTHER gate that could
have been silently mis-measured through the same seam.

---

## 1. Enumeration — every env-var read across the three repos

Scanned with:

```
grep -rn 'getenv\|std::env::var\|std::env::var_os' --include='*.c' \
     --include='*.rs' --include='*.h' <repo>/
```

For each hit: what it gates, whether it's read from the wasm GUEST
(where passthrough matters) or from the HOST (build.rs, test
harness, native binary), and whether the prefix is in the current
allowlist.

**Current allowlist** (`web/src/runtime/speech.js` line 297):
`['TVM_', 'BATCH_TVM', 'RUST_LOG', 'BULK_UPLOAD_']`.
Note: `BULK_UPLOAD_` is currently redundant because the only
matching var (`TVM_BULK_UPLOAD_ENABLE`) already matches the
`TVM_` prefix — kept as a defensive slot in case a future
gate uses the bare prefix.

### 1.1 tvm-rt-wasm (vendored at `4f7dfdc`) — guest-read gates

| Env var                     | File                                  | Kind                | Prefix in allowlist | Perf gate? |
|-----------------------------|---------------------------------------|---------------------|:-------------------:|:----------:|
| `TVM_BULK_UPLOAD_ENABLE`    | `src/backends/relax_vm/relax_vm.c:320` | Guest `getenv`      |  YES (`TVM_`)       | YES        |
| `BATCH_TVM_ENABLE`          | `src/backends/relax_vm/relax_vm_runner.c:360` | Guest `getenv` |  YES (`BATCH_TVM`) | YES        |
| `TVM_LOG_DEBUG`             | `3rdparty/tvm/include/tvm/runtime/logging.h:217` | Guest `std::getenv` (C++ static init) | YES (`TVM_`) | Debug (not perf) |

### 1.2 cognition — guest-read gates (compiled to wasm)

`inference-provider-tvm`, `inference-provider-ort`,
`wasi-nn-tvm-component`, `wasi-nn-ort-mobilenet-smoke`,
`wasi-nn-vits-smoke` all compile to wasm and their `std::env::var`
reads therefore go through the same seam.

| Env var                            | File / line                                          | Kind             | Prefix in allowlist | Adopt-bench relevance |
|------------------------------------|------------------------------------------------------|------------------|:-------------------:|-----------------------|
| `INFLECT_MODEL_DIR`                | `crates/inference-provider-tvm/src/lib.rs:181`, `crates/inference-provider-ort/src/lib.rs:172`, `crates/wasi-nn-tvm-component/src/lib.rs:514` | Guest `std::env::var` (functional path config) | NO | Falls back to `/models` default; the adopt bench mounts `/models` via preopen, so the env-var path is unused. Not a perf gate. |
| `WASI_NN_SMOKE_MODEL_DIR`          | `crates/wasi-nn-vits-smoke/src/lib.rs:369`           | Guest `std::env::var` in `wasi:cli/run.run()` entry | NO | Only exercised by the standalone-wasmtime path (`wasi:cli/run`), not the adopt `tester#run` path. Not a perf gate. |
| `WASI_NN_ORT_SMOKE_MODEL_PATH`     | `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs:308`  | Same shape       | NO | Same — standalone path only. Not a perf gate. |
| `WASI_NN_ORT_SMOKE_INPUT_PATH`     | `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs:309`  | Same shape       | NO | Same. Not a perf gate. |
| `WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK` | `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs:135` | Guest `std::env::var` (validation bypass) | NO | Standalone path only. Not a perf gate. |

### 1.3 cognition — build-time / native-only (do NOT go through the seam)

Not exhaustive — all `TARGET`, `CARGO_MANIFEST_DIR`, `OUT_DIR`,
`HOME`, `WASI_SDK_DIR`, `TVM_ENABLE_WEBGPU*`, `TVM_MODEL_KERNELS_LIB`,
`WASI_NN_ORT_VARIANT`, `WASI_NN_TVM_VARIANT` in `build.rs` files;
plus `INFLECT_TTS_ROOT`, `INFLECT_TVM_*` in native test harnesses
and `inflect-tvm-kernel` (the native compiler stub). These run on
the host cargo/native side, never see the wasm passthrough seam,
and are unaffected by the fix.

### 1.4 wasm-cm — host-only

Only three hits, all host-side test / native code:
- `crates/wasmcm-wamr-proxy/src/build.rs` (build.rs)
- `crates/wasmcm-runtime/tests/probe_inflect_adopt.rs` (native test)
- `crates/wasmcm-runtime/tests/tesseract_recursion_repro.rs` (native test)

No guest-read env vars in `wasm-cm`. Nothing to add to the allowlist.

---

## 2. Phantom-risk assessment

Only three guest-read env vars gate anything at all: `TVM_BULK_UPLOAD_ENABLE`,
`BATCH_TVM_ENABLE`, and `TVM_LOG_DEBUG` (debug logging, not a perf
gate). All three prefixes are in the current allowlist post-8aa0312.

The remaining guest-read `std::env::var` reads in cognition
(`INFLECT_MODEL_DIR`, `WASI_NN_SMOKE_*`) are functional-path config
whose default (`/models`, or positional-argv fallback) matches what
the adopt bench provides via preopen mount, so the passthrough gap
never became visible for them.

### 2.1 Landing timeline (all dates 2026-08-1x, times America/New_York)

| Commit    | When              | What                                                        |
|-----------|-------------------|-------------------------------------------------------------|
| `f373716` | 2026-08-10 07:13  | tvm-rt-wasm: gate BATCH-TVM runner hook behind `BATCH_TVM_ENABLE=1` |
| `4f7dfdc` | 2026-08-11 06:38  | tvm-rt-wasm: gate GUEST-CONSTANTS-BULK-UPLOAD behind `TVM_BULK_UPLOAD_ENABLE=1` (vendored) |
| `8aa0312` | 2026-08-11 07:08  | cognition: allowlisted env-var passthrough (this fix)       |
| `7b30df4` | 2026-08-11 (post-fix) | cognition docs: BULK-UPLOAD re-measurement at load-avg 42-95 (−660 ms verified) |
| `89e1606` | 2026-08-11 (later this day) | tvm-rt-wasm: defer WGPU_MemoryFree during open batch (BATCH-TVM correctness fix, this pass) |

### 2.2 Per-gate phantom-risk verdict

**`TVM_BULK_UPLOAD_ENABLE` — phantom already caught + corrected**

- Window in which "with `TVM_BULK_UPLOAD_ENABLE=1`" measurements
  were phantom: 2026-08-11 06:38 → 07:08 (30 min). The `−42 ms
  low-load regression` recorded at commit `3231632` fell in this
  window (see
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §10 and [`perf-prediction-patterns.md`](perf-prediction-patterns.md)
  §1.6 for the historical record).
- Post-8aa0312 verification pass at load-avg 42-95 (commit `7b30df4`)
  measures the real gate-ON delta and it is real (−660 ms at high
  load; gate stays default OFF because of the low-load regression).
- No further action.

**`BATCH_TVM_ENABLE` — phantom candidate identified; gate ON path
correctness-fixed 2026-08-11 (later this same day)**

- Window in which "with `BATCH_TVM_ENABLE=1`" measurements were
  phantom: 2026-08-10 07:13 → 2026-08-11 07:08 (~24 hours). Any
  bench in that window claiming to measure the gate ON path was
  actually measuring gate OFF.
- **Trustworthy pre-gate baseline exists.** The "~15% wall pre-fix
  (33,753 ms → ~28,600 ms)" figure in
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md) line 562 was
  measured *before* `f373716` landed, when BATCH-TVM was
  runner-hook-active *without needing an env var*. That measurement
  is trustworthy on the gate axis — the code path was live because
  it was the only path.
- **`~100-200 ms post-fix` figure is a PROJECTION, not a measurement.**
  Line 999 (§9.2 P1 reshuffle) derives `100-200 ms` from the
  pre-fix `15%` × post-fix decoder inference `1-2 s`. No corroborating
  measured re-baseline exists.
- **Re-measurement attempted (this audit, §3 below): the gate now
  reaches the guest, but the BATCH-TVM code path currently corrupts
  200-kernel VITS decoder output** (Dawn "buffer used in submit
  while destroyed" — the known bug documented in
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §BATCH-TVM,
  line 542-547). Any wall claim with `BATCH_TVM_ENABLE=1` on the
  wasi-nn-tvm-webgpu-hybrid bench measures an incorrect-output path.
- **Verdict.** The "~15% pre-fix" measurement is preserved as
  trustworthy on the gate axis but was **also** measuring the
  incorrect-output decoder path (the decoder Dawn bug pre-dates
  the env-var gate — the gate was added *because* of the bug).
- **Root-cause + fix landed 2026-08-11 (same day as this audit,
  later this pass).** POOL-TVM's `AllocDataSpace` /
  `AllocWorkspace` pools cap at 128 / 100 entries. On the
  200-kernel VITS decoder, peak-live buffer count exceeded the
  caps; subsequent `WGPU_MemoryAlloc` returned UNTRACKED buffers,
  and the paired `FreeDataSpace` / `FreeWorkspace` fell through to
  `WGPU_MemoryFree → wgpu_wit_buffer_destroy`. That destroy fired
  mid-batch — while the shared compute pass's retained bind-groups
  still borrowed the buffer's handle. Dawn caught it at
  `device.submit()`. Fix: `tvm-rt-wasm@89e1606` gave the batch a
  `pending_frees` queue; `WGPU_MemoryFree` during an open batch
  enqueues instead of destroying; `WGPU_FlushKernelBatch` drains
  the queue AFTER submit. POOL benefits preserved on the sub-cap
  buffer set. Also lands a G13 diag print
  (`BATCH_TVM_DIAG: batch open`) on `WGPU_BeginKernelBatch` so
  future re-measurements can prove the fast path fired.
- **Re-measurement post-fix (2026-08-11).** With gate ON, cosine >=
  0.99999947, max_abs_delta <= 5.03e-3, snr_db >= 59.8 dB across
  3-5 iterations at load-avg 5-100 — correctness gate green. Wall
  reduction: −44% at low load (~5-7), −15% at high load (~100).
  See [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §3.1
  "BATCH-TVM" for the full re-measurement table and
  [`perf-prediction-patterns.md`](perf-prediction-patterns.md) §1.2
  for the reclassification narrative.
- **Gate promoted to default-ON 2026-08-11 (later).**
  `tvm-rt-wasm@cb1ecba` inverts the polarity of `BATCH_TVM_ENABLE`:
  unset → BATCH-TVM ON; `BATCH_TVM_ENABLE=0` (or `=false` / `=no`,
  case-insensitive) → OFF. Reuses the existing knob rather than
  minting a new namespace. The G13 diag print (`BATCH_TVM_DIAG:
  batch open`, single-shot per subprocess) stays intact and now
  fires by default — verified via per-iteration stderr capture that
  default runs emit exactly one line per subprocess and
  `BATCH_TVM_ENABLE=0` runs emit zero. The phantom-gate failure
  mode that motivated this audit is now closed — a future
  measurement that forgets to set the env var still measures the
  fast path.

**`TVM_LOG_DEBUG` — no risk**

Debug-only logging in vendored TVM code (`3rdparty/tvm/include/tvm/runtime/logging.h`).
Not a perf gate; not benched. Allowlisted incidentally via `TVM_`
prefix.

---

## 3. BATCH-TVM re-measurement (this audit)

**Setup.** Post-8aa0312 cognition tree (branch
`feat/add-executorch-family`), vendored tvm-rt-wasm at `4f7dfdc`
(contains both `f373716` runner-hook gate + the BULK-UPLOAD gate),
composed `wasi-nn-smoke-hybrid.runtime.wasm` rebuilt 2026-08-11 06:38
(post-4f7dfdc, so the batched code path is compiled in and the gate
is present).

**Pass 1: gate ON.**

```
BATCH_TVM_ENABLE=1 INFLECT_BENCH_RUNS=3 \
  scripts/bench-wasi-nn-tvm-webgpu.sh
```

Load-avg at capture: `uptime | 7:29 up 3 days, 22:24, 14 users,
load averages: 5.55 6.84 16.20` (short-window ~5, medium ~7).

Result — iteration 1 failed on the correctness gate:

```
bench-runtime-wasi-nn-tvm-webgpu: correctness FAIL —
  cosine=NaN < 0.9999;
  max_abs_delta=0.093924433 > 0.01;
  snr_db=0.0000000 < 40
  candidate_md5: b6d81b360a5672d80c27430f39153e2c
```

Bench harness bails on first correctness fail; subsequent iterations
not attempted.

**Interpretation.**

- The correctness fail path is now reachable from the shell — this
  is **positive verification that the env-var passthrough is
  working end-to-end** (pre-8aa0312 the guest would have seen
  `getenv("BATCH_TVM_ENABLE") == NULL`, the runner hook would have
  short-circuited, and the decoder pass would have produced normal
  output on the unbatched code path).
- The `cosine=NaN` + `max_abs_delta=0.094` on the tail-flake
  MD5 branch (candidate_md5 `b6d81b36…` vs reference
  `a01edbe9…`) is the **exact Dawn "buffer used in submit while
  destroyed" issue** documented in
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §BATCH-TVM.
- **Pass 2 (gate OFF) not run.** The gate-OFF baseline is already
  the current top-of-doc baseline in
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §Current
  baselines (TVM adopt VITS decoder: cold ~985 ms, warm ~780 ms
  at load-avg ~12.75). Re-running would duplicate the existing
  baseline without a valid gate-ON to compare against.

**Deliverable (initial audit, morning 2026-08-11).** BATCH-TVM cannot
be re-measured for wall improvement on the `wasi-nn-tvm-webgpu-hybrid`
bench until the decoder Dawn buffer-lifetime bug is root-caused. The
"~15% pre-fix" figure remains in the ledger as a historical
measurement but should now carry an inline caveat that it was also
measured against an incorrect-output decoder path (see §2.2 verdict
above).

Follow-up recommendations (all THREE CLOSED, 2026-08-11 later this
same day):

1. ✅ Root-caused the "submit while destroyed" trap. Prime suspect was
   correct: POOL-cached-pool-cap-overflow buffers freed via
   `FreeDataSpace` (or `FreeWorkspace`) while a batched pass's
   bind-group still referenced them. Fix landed at
   `tvm-rt-wasm@89e1606` — Approach (B) from the fix menu: give the
   batch a `pending_frees` queue; while `batch.active == 1`,
   `WGPU_MemoryFree` enqueues the record instead of destroying it;
   `WGPU_FlushKernelBatch` drains via a private
   `wgpu_memory_free_immediate` helper AFTER submit. POOL benefits
   preserved on the sub-cap buffer set.
2. ✅ Diag print landed (permanent, single-shot per subprocess):
   `BATCH_TVM_DIAG: batch open` on `WGPU_BeginKernelBatch`.
   Verified firing via `[adopt stderr] BATCH_TVM_DIAG: batch open`
   on a `BATCH_TVM_ENABLE=1` bench iteration.
3. ✅ Re-measured. `wasi-nn-tvm-webgpu-hybrid`,
   `INFLECT_BENCH_RUNS=3-5`, both loads:
   - Load ~5-7: gate OFF wall_med 4886 ms → gate ON 2741 ms
     (−44%); inference_med 3421 → 2135 ms (−37%).
   - Load ~100: gate OFF wall_med 4655 ms → gate ON 3970 ms (−15%);
     wall_min 3211 → 2550 ms (−21%).
   - Correctness gate green in every iteration (cosine ≥
     0.99999947, max_abs_delta ≤ 5.03e-3, snr_db ≥ 59.8 dB).

---

## 4. Pattern generalization

**Pattern G14: guest-read `getenv` gates in tvm-rt-wasm C code
must land in the cognition adopt-router allowlist (`web/src/runtime/speech.js`)
in the SAME landing PR as the gate itself.** The tvm-rt-wasm gate
lands upstream first (the fork owner controls that repo); cognition
must land the allowlist prefix immediately after, or the gate is
silently OFF for every bench thereafter. Both BATCH-TVM (24-hour
window) and BULK-UPLOAD (30-minute window) hit this. The
BULK-UPLOAD window was short only because it was noticed within
hours; the BATCH-TVM window ran a full day.

**Pattern G15: Any new `std::env::var` read in a wasm-target
cognition crate (anything under `crates/*/src/*.rs` that compiles
to wasm) needs a passthrough decision at the same landing PR** —
either add its prefix to the allowlist, or explicitly document that
the guest-read path is functional-only-config with a safe fallback
(as `INFLECT_MODEL_DIR` and the `WASI_NN_SMOKE_*` vars are today).
No new guest-read env-var perf gates should ship without both the
prefix in the allowlist and a diag print per G13.

**Concrete allowlist review checklist for future gate additions:**

- [ ] Prefix added to `_ENV_ALLOWLIST_PREFIXES` in
      `web/src/runtime/speech.js`.
- [ ] `web/test/runtime.test.mjs` covers env-count / env-get-at over
      the new prefix (defensive against future silent regressions).
- [ ] Diag print on entry to the mitigation code path
      (fprintf/eprintln! per G13).
- [ ] Bench harness parses / echoes the diag so the operator can
      confirm the gate fired.
- [ ] Landed in the same PR as the tvm-rt-wasm / crate-side gate
      OR immediately after (documented as such in the commit
      message).

---

## 5. What was NOT re-measured (time-box)

Per the audit brief, this audit is investigation + narrow
re-measurement, not a giant re-run of every mitigation. Items NOT
re-measured (and why they don't need it):

- **BULK-UPLOAD low-load and high-load** — already re-measured
  post-8aa0312 at commit `7b30df4` (48 iterations across four
  passes, load-avg 42-95).
- **All non-perf-gate env vars** (§1.2 rows: `INFLECT_MODEL_DIR`,
  `WASI_NN_SMOKE_MODEL_DIR`, etc.) — not perf gates; adopt bench
  works with the default fallback path.
- **`RUST_LOG`** — allowlisted defensively for guest-side
  `log`/`tracing` debug; not a perf gate.
- **Build-time env vars** (§1.3) — never went through the seam.

The single perf-gate re-measurement (BATCH-TVM) hit a correctness
wall in the first iteration; further wall re-measurement is not
useful until the underlying Dawn bug is fixed.
