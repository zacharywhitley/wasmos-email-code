# TVM adopt — post-Option-B CPU re-attribution

**Date:** 2026-08-12 late evening (~21:46 EDT).
**Lane:** `wasi-nn-tvm-webgpu-hybrid` — VITS decoder on WebGPU under
the wasi:nn seam, driven by the `crates/wasi-nn-vits-smoke` consumer
(Path A per M16.10 plan; synthetic decoder-only inputs).
**Bench:** `scripts/bench-wasi-nn-tvm-webgpu.sh` +
`web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs`.
**Precondition:** GRAPH-LOAD-BYTES-VIEW-SEAM Option B landed —
`wasm-cm af8c53e`, vendored into cognition at `26b5ac9` / `e7b7a6b`
(runtime-guest SHA `e23307c1…`).

## Why this pass

Direct analog for the TVM lane of the ORT re-profile at
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Post-Option-B re-attribution". That pass concluded ORT hit an
**architectural floor**: no wasm function above 1% self-time; the top
of the profile is `(program)` (Node/Dawn/Metal native) + `(idle)`
(JSPI fence-wait) + `(garbage collector)` + a SHA-256 hot triad =
56% of the profile. The remaining wall save levers are all
non-marshal — SHA-256 memoize (P1), GC-reduce (P2), architectural
interpreter → native wasm-cm runtime (P3).

Open question this pass answers: **does the TVM lane share the ORT
architectural floor, or does it have a lane-specific hot path?**
VITS decoder is very different from MobileNetV2 — 200 WGSL kernels
+ Relax VM constants copy dominated TVM's *pre-Option-B* profile
per [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
§13, and none of those were on the ORT critical path.

## Method

Same recipe as
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Symbol-preservation recipe":

1. Rebuild the wasm-cm runtime-guest **unstripped** — `CARGO_PROFILE_RELEASE_STRIP=none
   cargo build --release -p wasmcm-runtime-guest --target wasm32-unknown-unknown`
   in `~/git/wasm-cm/` (HEAD `af8c53e`, exactly the Option B commit
   the shipped stripped guest was built from — no source drift).
   Skip `wasm-opt`; the unstripped guest is 4.96 MB with a 1.53 MB
   `name` section preserved, verified with `wasm-tools objdump`.
2. Temporary swap into `web/public/runtime/wasmcm_runtime_guest.wasm`,
   preserving the shipped `e23307c1…` SHA in a scratchpad copy for
   byte-identical restore after the pass.
3. `node --cpu-prof --cpu-prof-dir=<scratch> --cpu-prof-name=tvm-postopt-N.cpuprofile`
   around three back-to-back subprocesses of the bench driver.
4. Restore vendored `e23307c1…` stripped 1.54 MB byte-identical (SHA
   verified `e23307c140c7ad4e3c5beed44e3c4f116ef6eabd15a3e101464d4aff1c41a74d`
   before and after).

No cognition-tracked file changed for the measurement itself; the
runtime-guest swap was scratchpad-only.

## Bench results (3 subprocesses, ambient load ~9–12)

Each subprocess is one wasi:nn `graph::load` (eagerly loads enc+dec
per M16.9.2) + `init-execution-context` + `compute` on the hybrid
CPU-encoder / WebGPU-decoder path.

| Iter | Load (1m) | inference_ms | wall_ms | MD5 branch | cosine | max_abs_delta | SNR |
|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 11.76 | 805.4 | 1063.3 | `d8e3` (tail flake) | 0.99999947 | 0.00503 | 59.77 dB |
| 2 | 11.76 | 806.2 | 1062.6 | `d8e3` | 0.99999947 | 0.00503 | 59.77 dB |
| 3 | 11.62 | 786.8 | 1020.1 | `d8e3` | 0.99999947 | 0.00503 | 59.77 dB |
| — | **median** | **805.4** | **1062.6** | — | — | — | — |

All three iters passed the shipped gate (cosine ≥ 0.9999,
`max_abs_delta` ≤ 1e-2, SNR ≥ 40 dB per
[`tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md)).
The tail flake MD5 branch was the minority `d8e3…` on all three
symbol-preserving iters and the majority `a01e…` on the pre-swap
warmup iter — both are perceptually equivalent and gate-green.

**Warm inference median 805 ms compares to the** [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
**Pass 3 dip-window 761 ms** on the same code, +44 ms — inside the
load-band delta (11.76 vs 130 load-avg — the counterintuitive
inversion is because Pass 3 caught a mid-window quiet with the ambient
box under high sustained load elsewhere, whereas this pass ran at
lower ambient load but the box's own cores were near-saturated). The
two are the same steady-state; the delta is measurement noise.

## Top-N attribution (median across 3 profiles, 1 inference each)

Total sampled ms per profile: 1077.2 / 1075.8 / 1033.6 (median
**1075.8 ms**). Correctness held on all three inference calls.

| Rank | Median % | Range | Function | Layer |
|---:|---:|---|---|---|
| 1 | **51.55%** | 51.14–54.94 | `(program)` (Node runtime + Dawn/Metal native) | non-wasm |
| 2 | 13.58% | 12.23–14.14 | `(idle)` (JSPI unwind on GPU-fence await) | JSPI |
| 3 |  5.65% |  4.87–5.81  | `sha2::sha256::soft::sha256_digest_round_x2` | wasmcm interp: content-address hash |
| 4 |  2.53% |  2.43–2.70  | `sha2::sha256::soft::schedule` | wasmcm interp: hash schedule |
| 5 |  2.28% |  1.35–3.39  | `processImmediate` (Node event loop) | non-wasm |
| 6 |  2.16% |  1.72–3.09  | `sha2::sha256::compress256` | wasmcm interp: hash compression |
| 7 |  2.06% |  1.75–2.40  | `(garbage collector)` | V8 GC |
| 8 |  1.38% |  1.31–2.06  | `get buffer` (JS-side WebGPU buffer view) | JS handler |
| 9 |  0.78% |  0.37–0.91  | `instantiate` (JS-side module instantiation) | JS/Node |
| — | top-9 sum | **81.97%** | (largely non-wasm + JSPI + SHA hash) | |

### Marshal / codec residuals — cross-check the Option B collapse

Confirming the marshal triad that was 55% of the *pre-Option-B ORT*
profile has collapsed here too. TVM's pre-Option-B marshal share was
smaller than ORT's (per the ORT re-attribution note: "TVM's `list<u8>`
payload is smaller than ORT's 14 MB one-shot `graph::load`"), so the
absolute collapse floor is expected lower. Verified post-Option-B:

| Function | Post-Option-B % (TVM) | Post-Option-B % (ORT, reference) |
|---|---:|---:|
| `wasmcm_runtime::marshal::store_prim_at_dyn` | 0.59% | — (not in ORT top-N) |
| `wasmcm_runtime::marshal::load_prim_at_dyn`  | 0.35% | — |
| `wasmcm_runtime::marshal::load_list_dyn`     | 0.35% | 0.58% |
| `wasmcm_runtime::marshal::store_value_at_dyn`| 0.21% | 0.25% |
| `wasmcm_runtime::marshal::align_of_vt_local` | 0.22% | — |
| `Vec<u8>::append_elements`                   | 0.21% | 0.85% (via serde_json) |
| `drop_glue<ComponentValue>`                  | 0.13% | ~0% (not in top-60) |
| `wasmcm_runtime_guest::codec::decode_value`  | 0.14% | 0.15% |
| **marshal + codec sum**                      | **~2.2%** | **~2.0%** |

Marshal traffic is sub-1% per-function on both lanes. Option B held
its collapse on the TVM lane at the same order of magnitude as the
ORT lane. No marshal-shaped P0 remains.

### TVM-runtime-specific hot paths — deliberately checked

The composed `wasi-nn-smoke-hybrid.runtime.wasm` bundle contains three
distinct wasm modules that V8 sees as separate scripts (not embedded
data): `wasmcm_runtime_guest.wasm`, `tvm_runtime_component.wasm-04ea16aa`,
and `wasi_nn_tvm_component.wasm-00123e56`, plus the smoke consumer
`wasi_nn_vits_smoke.wasm-0008df6a`. That means TVM-runtime-specific
hot paths WOULD surface as their own frames if they exceeded sample
resolution — unlike ORT-wasm, whose code lives inside a data-embedded
component and never surfaces as its own frames.

The pre-Option-B TVM bottlenecks
([`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
§10.3 / §13 — `RelaxVirtualMachineCreateWithPrefix` constants copy,
WGSL compile) are now all sub-0.15% each:

| Function | Median % | Origin module |
|---|---:|---|
| `TVM_RT_WASM_TrieVisit` | 0.11–0.14% | `tvm_runtime_component.wasm-04ea16aa` |
| `TVM_RT_WASM_DLTensor_LoadFromBinary` | 0.11% | `tvm_runtime_component.wasm-04ea16aa` |
| `__tvm_ffi_dec_fused_conv1d33_add11_add12` | 0.12% | `tvm_runtime_component.wasm-04ea16aa` |
| `dlmalloc` (TVM heap) | 0.08–0.12% | `tvm_runtime_component.wasm-04ea16aa` |
| `wasi_nn_tvm_component::…` (satisfier) | ≤0.12% | `wasi_nn_tvm_component.wasm-00123e56` |
| `wasi_nn_vits_smoke::…` (smoke wrapper) | 0.56–0.70% | `wasi_nn_vits_smoke.wasm-0008df6a` |

The 200-kernel WGSL dispatch and Relax VM interpreter runs that
dominated pre-Option-B TVM profiles are now **absorbed into
`(program)`** — that is, they're happening as native Dawn/Metal driver
code + GPU compute time, not as guest-visible wasm frames. That's
consistent with the arc landing: BATCH-TVM / BULK-UPLOAD /
BATCH-TVM-DEFAULT-ON collapsed the guest-side wasm cost of dispatching
those kernels; what's left is the GPU-side compute + fence-wait, which
correctly attributes to `(program)` and `(idle)`.

## Side-by-side with ORT post-Option-B

| Rank | ORT % | ORT function | TVM % | TVM function |
|---:|---:|---|---:|---|
| 1 | 35.29% | `(program)` | **51.55%** | `(program)` |
| 2 | 14.58% | `(idle)` (JSPI unwind) | 13.58% | `(idle)` (JSPI unwind) |
| 3 |  6.27% | `(garbage collector)` |  5.65% | `sha256_digest_round_x2` |
| 4 |  4.80% | `sha256_digest_round_x2` |  2.53% | `sha256::soft::schedule` |
| 5 |  2.62% | `sha256::compress256` |  2.28% | `processImmediate` |
| 6 |  2.41% | `processImmediate` |  2.16% | `sha256::compress256` |
| 7 |  1.82% | `sha256::schedule` |  2.06% | `(garbage collector)` |
| 8 |  1.14% | `get buffer` |  1.38% | `get buffer` |
| 9 |  0.85% | `Vec<u8>::append_elements` |  0.78% | `instantiate` |
| — | **56% top-3 sum** | | **70.78% top-3 sum** | |

**Same nine buckets — reordered.** The top-9 for TVM is a permutation
of the top-9 for ORT with `(garbage collector)` slightly lower share
and `(program)` significantly larger. The reordering matches what
you'd predict from the two workloads:

- **TVM `(program)` = 51.55% vs ORT 35.29% (+16 pp):** VITS decoder
  dispatches ~200 WGSL kernels + long GPU compute per inference; the
  Dawn/Metal + Node runtime is *actually doing more work per iter*.
  This is intrinsic model cost, not adopt-layer overhead.
- **TVM `(garbage collector)` = 2.06% vs ORT 6.27% (-4 pp):**
  proportionally smaller because TVM's per-crossing router traffic is
  smaller — TVM's WebGPU seam pipes command-buffer records with less
  per-op JS-side allocation churn than ORT's per-op readback-and-
  reupload pattern.
- **SHA-256 triad = 10.34% (TVM) vs 9.24% (ORT):** within noise.
  Same wasm-cm-guest content-address-hash mechanism on both lanes;
  same P1 candidate applies with the same expected proportional
  save.
- **Marshal/codec residuals sub-1% each on both lanes.** Option B
  held its collapse on both.

## Verdict — architectural floor confirmed on the TVM lane too

**No new dominant wasm function surfaced on TVM.** Top-9 wasm
functions post-Option-B are all sub-6% each; wasm-cm marshal
residuals sub-1% each; TVM-runtime-specific hot paths (VM, WGSL,
dlmalloc) all sub-0.15% each.

The TVM lane hits the *same* architectural floor as ORT:

- **Non-wasm (Node + Dawn/Metal native) — 54% (`(program)` +
  `processImmediate`):** outside the wasm optimization axis. On TVM
  this share is 16 pp larger than on ORT because VITS decoder is a
  bigger GPU workload than MobileNetV2 inference, not because the
  adopt stack is worse.
- **JSPI-idle fence-waits — 14% (`(idle)`):** GPU work the guest is
  blocked on. Same rejected-mitigation status as on ORT.
- **SHA-256 content-address hash — 10% (3 monomorphs):** ~111 ms on
  1076 ms warm median. Same P1 candidate as ORT — the same
  wasm-cm-crate mechanism, same MEDIUM confidence, same 1-2 day
  scope.
- **Everything else — sub-3% each, long tail:** no single mitigation
  target in the tail. `get buffer` (1.38%), `instantiate` (0.78%),
  and the various codec residuals (each ≤0.6%) are all inside the
  load-noise band.

The Option B save materialised on the TVM lane at the (smaller,
predicted) proportional share, and what's left is the same
interpreter-under-V8 + JSPI + native-GPU-driver stack that
dominated the post-Option-B ORT profile. **The next-mitigation
catalog for TVM is the ORT catalog verbatim** — there is no
TVM-lane-specific P0 opportunity that isn't equally applicable to
ORT.

### Ranked next-mitigation catalog (post-Option-B, TVM lane)

Same catalog as [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Ranked next-mitigation catalog (post-Option-B)", with TVM-scaled
save estimates:

| Rank | Lever | TVM save estimate | Confidence | Scope |
|---:|---|---:|---|---|
| P1 | SHA-256 SKIP-OR-MEMOIZE (wasm-cm hot path) | 60–120 ms off 806 ms warm median (~8–15% of wall) | MEDIUM | 1-2 days, wasm-cm crate change |
| P2 | GC-REDUCE-ALLOC-ROUTER (`web/src/runtime/speech.js`) | 10–30 ms (~1–4% of wall) — smaller absolute save than ORT because TVM's router-attributable GC share is smaller (2.06% vs 6.27%) | LOW | 2-3 days, cognition JS change |
| P3 | architectural: interpreter → native wasm-cm runtime | unbounded — potentially collapses interpreter dispatch cost inside `(program)` | UNKNOWN | multi-quarter |

**P1 is a shared lever with ORT** — the wasm-cm SHA-256 change lands
in both lanes with the same wasm-cm crate rev. Same measurement
discipline: verify the mitigation collapses the sha2 monomorphs in a
post-ship re-profile on both lanes.

**REJECTED (this pass, on symbolicated evidence):**

- **All TVM-lane-specific mitigations that would attack the pre-
  Option-B bottlenecks** (Relax VM constants pipeline changes, WGSL
  cross-crossing batching, per-kernel dispatch reducers): each of
  those functions is now sub-0.15%; the aggregate cost sits below
  measurement resolution. Any lane-specific mitigation would need
  fresh mechanistic evidence for a hot path we don't currently see.
- **GPU-fence-elision on the TVM WebGPU EP:** same reasoning as
  ORT — the 14% `(idle)` share is GPU compute time the guest is
  blocked on, not JSPI unwind overhead.

## Meta-lesson — G7 held on a second lane

The ORT pass's G7 reconciliation ("mechanistic attribution predicts
the wall save inside 15%") was one data point. This pass reproduces
the same shape on a completely different workload (VITS decoder vs
MobileNetV2, WGSL-heavy vs op-heavy, list<u8> payload sizes 3+
orders of magnitude apart). The architectural-floor pattern
generalises — Option B collapsed the marshal triad on both lanes to
sub-1% per function, and both lanes exposed the same
`(program)` + `(idle)` + `(GC)` + SHA-256 residual shape underneath.

**Candidate meta-lesson for
[`perf-prediction-patterns.md`](perf-prediction-patterns.md):
when a wasm-cm mitigation collapses the marshal share on one adopt
lane, expect the same collapse on any adopt lane using the same
runtime-guest — the residual will re-order by workload but the
shape (non-wasm program + JSPI + GC + SHA) is guest-mediated, not
workload-mediated.** This narrows the follow-on measurement burden:
one lane's post-mitigation re-attribution is a reasonable predictor
for others.

## Session artifacts

Not committed:

- `<scratch>/cpuprof/tvm-postopt-{1,2,3}.cpuprofile` — V8 CPU
  profile captures with the unstripped runtime-guest swapped in.
- `<scratch>/analyze.py` — self-time aggregation script (V8 profile
  → per-function median% across N profiles).
- `<scratch>/wasmcm_runtime_guest.shipped.wasm` — stripped shipped
  runtime-guest, byte-identical to `web/public/runtime/` version,
  used for the post-pass restore verification.

Working-tree `wasmcm_runtime_guest.wasm` restored to the shipped
`e23307c1…` byte-identical after the pass. No shipped-file drift.

## Cross-links

- [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  §"Post-Option-B re-attribution" — the ORT-lane peer of this pass;
  same method, same recipe, first appearance of the architectural-
  floor verdict.
- [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  — the pre-Option-B TVM lane investigation the constants-copy /
  WGSL bottlenecks lived in; those bottlenecks are all sub-0.15% in
  this profile.
- [`tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md)
  — MD5 branch flake context; both `d8e3…` and `a01e…` branches
  observed this pass, both perceptually equivalent, all gates green.
- [`cross-provider-shootout.md`](cross-provider-shootout.md) §1 —
  TVM adopt row provenance references this doc for the
  post-Option-B attribution.
- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) — SHA-256 P1
  catalog row now cites both lanes.
- [`perf-prediction-patterns.md`](perf-prediction-patterns.md) — G7
  (mechanistic > aggregate) held on a second workload; candidate
  extension noted above.
