# Cross-provider perf shootout — TVM vs ORT vs ExecuTorch

**Date:** 2026-08-12 (post-Option-B re-measure + re-attribution pass).
**Status:** Living cross-provider comparison doc. Fed by (not
authoritative over) the per-provider investigation docs.
**Scope:** Same hardware (Apple Silicon, arm64, Node 26.5), matched
methodology **where possible**, side-by-side numbers for cognition's
three inference providers. Sizes each provider's cost against every
other provider we ship, so the next agent can pick the right lane
for the right workload without re-discovering the numbers.

**Important — read §2 before quoting any single number from §§1, 3, 4.**
Two of the three providers currently run through completely different
execution stacks (wasm+JSPI+wasm-cm+Dawn vs native rlib), and one
runs a different model (VITS decoder vs MobileNetV2). Cross-provider
ratios ARE computable but MUST carry the stack + model caveat every
time — see §2.

---

## 1. Bottom line

Three providers, three states as of 2026-08-11:

| Provider | Model | Stack | Wall (steady) | Inference (steady) | Argmax / correctness | Load-avg at capture |
|---|---|---|---:|---:|---|---:|
| **TVM adopt** *(pre-Option-B baseline, historical)* | VITS decoder | wasm+JSPI+wasm-cm+Dawn | ~1018 ms | ~812 ms | cosine ≥ 0.99999947, `d8e3a20e…` MD5 branch (M14.6e tail flake) | 6.00 (1m) |
| **TVM adopt** *(post-Option-B, 2026-08-12 clean pass)* | VITS decoder | wasm+JSPI+wasm-cm+Dawn (ADR-018 Option B, `af8c53e`) | Pass 3 warm median 991 ms; Pass 3 iters 1-6 held 733-760 ms consistently (~79 ms UNDER 812 ms baseline) | Pass 3 warm median **760.8 ms** / min **733.5 ms** — median-of-medians across 3 load-inflated passes is 1663 ms (Passes 1/2 at load 131-131) | cosine ≥ 0.99999947, `max_abs_delta` ≤ 0.005, SNR ≥ 59.77 dB on all 30 iters (both MD5 branches; both perceptually equivalent) | 130-131 (1m) at pass start — Pass 3 caught a mid-window quiet |
| **TVM adopt — split methodology** *(2026-08-13 honest split)* | VITS decoder | wasm+JSPI+wasm-cm+Dawn (same stack as row above) — smoke `tester#run-split` loads + inits ONCE, then loops N `compute()` on the live execution context | (session-load + first-of-session + steady) | **`session_load_ms` 627 ms median** (loads BOTH enc+dec eagerly per M16.9.2) / **`steady_inference_ms_median` 297 ms** across 3 subprocesses × 10 iters / **`steady_inference_ms_min` 259 ms** / `steady_first_ms` 330 ms median (WGSL first-run compile tail) — the ~760 ms "steady" number in the row above was **session-load dominated**; the honest steady-state per-inference cost is **~3× smaller**, landing native-TVM ratio at ~4-8× cognition-faster (§8.2) | cosine=0.99999947, max_abs_delta=0.00503, SNR=59.77 dB, `d8e3a20e…` MD5 branch, byte-identical across all 30 iters (the split preserves correctness exactly) | 12.7-13.8 (1m) — matched cognition's baseline load band |
| **ORT adopt — split methodology** *(2026-08-13 honest split)* | MobileNetV2 | wasm+JSPI+wasm-cm+Dawn (same stack) — smoke `tester#run-split` loads + inits ONCE, then loops N `compute()` on the live execution context | (session-load + first-of-session + steady) | **`session_load_ms` 70 ms median** (ORT session::load lazy-defers WGSL/EP-registration to the first `compute`) / **`steady_inference_ms_median` 381 ms** across 3 subprocesses × 10 iters / **`steady_inference_ms_min` 320 ms** / `steady_first_ms` ~396 ms (first-compute is only ~15 ms over the warm median so the WGSL tail is small on this lane) — most of the ~1012 ms "steady" figure in the row above was NOT session-load but per-compute cost, landing the industry ratio at ~50× cognition-slower vs ORT Web (§7.2.2) instead of the pre-split 71-133× range | argmax=470, argmax_value=15205.5 on 30/30 iters | 12.7 (1m) — matched cognition's baseline load band |
| **ORT adopt — R3-Lower A/B** *(2026-08-13, wasm-cm `fb14902`)* | MobileNetV2 | wasm+JSPI+wasm-cm+Dawn (R3-Lower B1.1-B1.4 wired — MarshalPlan on canon-lower trampolines) — split methodology, 10-iter steady window × 5 subprocesses × 2 configs × 2 passes | (config A plan-on vs config B plan-off, plan hit rate 0.22%) | **A (plan on): `steady_inference_ms_median` 297.9 ms** (10-sample median-of-medians) / min-of-mins 280 ms; **B (plan off): 322.55 ms** / min 276 ms; **A vs B delta: -7.6% median** (mid-band of 5-15% prediction); +1.4% min. G13 verified: `plan_used_delta=69` per subproc across all 20 iters (deterministic) — see `docs/wasmcm-interpreter-replacement-plan.md` §5.5.1 | argmax=470, argmax_value=15205.5009765625 on 200/200 iters (both configs); toggle wire verified (INFLECT_MARSHAL_PLAN_DISABLED=1 → plan_used=0, fallback bumps by the same 69) | 14.07 - 75.58 (1m) — load band drifted mid-window; noise-dominated |
| **TVM adopt — R3-Lower A/B** *(2026-08-13, wasm-cm `fb14902`)* | VITS decoder | wasm+JSPI+wasm-cm+Dawn (R3-Lower B1.1-B1.4 wired) — split methodology, 10-iter steady × 5 subproc × 2 configs × 2 passes | (config A vs B, plan hit rate 0.31%) | **A: `steady_inference_ms_median` 269.55 ms** (10-sample median-of-medians) / min 235 ms; **B: 263.35 ms** / min 241 ms; **A vs B delta: +2.4% median (regression)**, -2.5% min. Contradictory per-pass (Pass 1 A wins by 3.4%; Pass 2 A loses by 5%) → noise-dominated. Below the 3-10% prediction band on median; bottom edge on min. G13 verified: `plan_used_delta=34` per subproc (deterministic) | cosine=0.99999947, max_abs_delta=0.00503, SNR=59.77 dB on 200/200 iters, both configs, both MD5 branches | 12.27 - 75.58 (1m) — noise-dominated same as ORT row |
| **ORT adopt — R4+G7+R4.N Phase 1 combined A/B** *(2026-08-13, wasm-cm `2ab76cd`)* | MobileNetV2 | wasm+JSPI+wasm-cm+Dawn (R3-Lower B1.4 + R4 memfull + G7 local-types + R4.N Phase 1 variant/option/result payload memfull COMBINED) — warm-mode bench, 5 subprocesses × 2 configs | (config A plan-on vs config B plan-off, plan **hit rate 89.9%** — 2824/3141 crossings; total-crossings identical A/B) | **A (plan on): `warm_inference_ms_median` 480.2 ms** (4-warm-sample) / min-of-runs 452.5 ms; **B (plan off): 488.1 ms** / min 477.7 ms; **A vs B delta: -1.6% median / -5.3% min**. Median load-inflated; `inference_min_ms` at 5-15% prediction band edge. G13 verified: `plan_used_delta=2824` per subproc across all 5 iters (deterministic); toggle wire honest (`INFLECT_MARSHAL_PLAN_DISABLED=1` → plan_used=0, fallback bumps by exactly 2824). See §5.5.5. | argmax=470, argmax_value=15205.5009765625 on 10/10 iterations (5 plan-on + 5 plan-off) | 17.92 - 24.94 (1m) — WELL above the ≤5 target; `sudo purge` unavailable (no password); wall-delta noise-dominated. Load-controlled re-measurement attempted 2026-08-13 late — blocked (ambient load 116-154), see `wasmcm-interpreter-replacement-plan.md` §5.5.5.1 |
| **TVM adopt — R4+G7+R4.N Phase 1 combined A/B** *(2026-08-13, wasm-cm `2ab76cd`)* | VITS decoder | wasm+JSPI+wasm-cm+Dawn (same combined stack as ORT row above) — warm-mode bench, 5 subprocesses × 2 configs | (config A vs B, plan **hit rate 80.6%** — 1453/1802 crossings; total-crossings identical A/B) | **A: `warm_inference_ms_median` 950.4 ms** (4-warm-sample) / min 891.3 ms; **B: 907.0 ms** / min 881.3 ms; **A vs B delta: +4.8% median / +1.1% min (regression persists)**. The R3-Lower B1.4 baseline +2.4% TVM regression did NOT flip to a win under the combined 80.6% coverage lift — consistent with TVM lane being GPU-latency-dominated (§5.5.3 hypothesis 1). G13 verified: `plan_used_delta=1453` per subproc across all 5 iters (deterministic) | cosine ≥ 0.99999947 on 10/10 iterations, `pass=true` on 10/10; reference-md5 match on 8/10 (2 tail-flakes at max_abs_delta=0.005, SNR=59.77 dB — known M13.7 GPU-schedule nondeterminism, not a combined-plan regression) | 17.92 - 24.94 (1m) — noise-dominated same as ORT row. Load-controlled re-measurement attempted 2026-08-13 late — blocked (ambient load 116-154), see `wasmcm-interpreter-replacement-plan.md` §5.5.5.1 |
| **ORT adopt** *(pre-Option-B baseline, historical)* | MobileNetV2 | wasm+JSPI+wasm-cm+Dawn | ~2.1 s (steady) / ~2.6 s (cold) | ~1.94 s (steady) / ~2.5 s (cold) | argmax == 470, argmax_value == 15205.5 | ~7 |
| **ORT adopt** *(post-Option-B, 2026-08-12 clean pass)* | MobileNetV2 | wasm+JSPI+wasm-cm+Dawn (ADR-018 Option B, `af8c53e`) | median-of-medians **1483.8 ms** across 3× 10-iter passes at load-inflated 41-92 | median-of-medians **1078.6 ms** (Pass 1 min 496.7 ms in a load dip = **-1411 ms, -74%** vs 1907 ms baseline; load-inflated overall **-828 ms, -43%**) | argmax == 470, argmax_value == 15205.5 (identical on every iter, 30/30) | 41-92 (1m) at capture — baseline was captured at load 12; peer VTK-wasi-p2 build held ambient load high |
| **ExecuTorch native-rust** (CPU / XNNPACK) | MobileNetV2 | rlib-direct (`executorch-sys` → C++ 1.4.0) | (N/A — no wasm boundary; the "wall" IS the inference) | **~4.48 ms** warm median (cold ~24 ms) | argmax == 904 | not captured — see G16 flag in §6 |
| **ExecuTorch native-rust** (GPU / CoreML) | MobileNetV2 | rlib-direct + CoreML delegate | (N/A) | **~0.47 ms** warm median (cold ~88 ms first-of-day) | argmax == 904, 0.14% value delta vs CPU (fp16 envelope) | not captured — see §6 |
| **ExecuTorch adopt-cpu** (wasm+JSPI+wasm-cm) | MobileNetV2 | executorch-native-host + XNNPACK direct-driver | ~60.8 ms | ~54.0 ms | argmax == 904 | not captured (RUNS=5, see §6 G5 flag) |
| **ExecuTorch adopt-gpu** (wasm+JSPI+wasm-cm) | MobileNetV2 | executorch-native-host + CoreML direct-driver | ~60.5 ms | ~56.2 ms | argmax == 904 | not captured (RUNS=5, see §6 G5 flag) |
| **ExecuTorch adopt-cpu-warm** (v0.3 SessionCache) *(2026-08-16, `--warm --runs=5`)* | MobileNetV2 | executorch-native-host + SessionCache (blake3 content-hash) + XNNPACK direct-driver | 64.40 ms cold (iter 1) | **42.70 ms warm median** / 42.60 min | argmax == 904 (5/5) | 6.39 / 13.04 / 9.77 — load ELEVATED; relative COLD→WARM reduction (26%) is load-invariant. See [`executorch-adopt-v03-graph-retention.md`](executorch-adopt-v03-graph-retention.md). |
| **ExecuTorch adopt-gpu-warm** (v0.3 SessionCache) *(2026-08-16, `--warm --runs=5`)* | MobileNetV2 | executorch-native-host + SessionCache + CoreML direct-driver | 80.00 ms cold (iter 1) | **23.05 ms warm median** / 22.60 min | argmax == 904 (5/5) | 6.39 / 13.04 / 9.77 — same window. **58% cold→warm reduction** (55.60 → 23.05 ms); CoreML delegate compile is the biggest per-iter cost that retention lets us skip. |
| **ExecuTorch adopt-tiered-cpu** (Tiered VM Phase 5.1 correctness gate) *(2026-08-18, `--legs=cpu --runs=5`)* | MobileNetV2 | executorch-native-host extended with `add_graph_loader_to_linker` + shared `SharedTvmHost` behind `host:executorch-runtime` — the guest smoke calls `host:graph-loader/loader.load-into-tvm-composed(path)` → 24-byte TIER header → `wasi:nn/graph::load([header])`; the wasm side never touches `.pte` bytes. The satisfier decodes the TIER header and dispatches through `host:executorch-runtime.session::load-by-handle(s)` on the host side. See [`tiered-vm-phase5-mobilenet-correctness-gate.md`](tiered-vm-phase5-mobilenet-correctness-gate.md) for the full plumbing. | subprocess-per-iter wall median **48.53 ms** (5-iter, 4 warm samples); cold 58.47 ms | subprocess-per-iter inference median **47.80 ms** / min 40.60 ms — **within noise of the non-tiered adopt-cpu 82.90 ms median** (actually faster, because the tiered path saves one 14 MB WIT crossing that the non-tiered `graph::load([bytes])` pays; the tiered wire's marginal cost — one host-side region write — is smaller than the crossing it replaces on this shape) | **argmax == 904 (5/5)** — Phase 5.1 correctness gate holds green; tiered wire is byte-transparent through single-region composition. Blesses the same wire for the >4 GiB Llama-Q4 fixture (Phase 5.2, blocked on Phase 0). | not captured (RUNS=5 spot bench) |
| **ExecuTorch adopt-webgpu** (wasm-cm+wasmtime+wgpu) | `(a+b)*a+b` fp32 smoke | executorch-wasm (wasi-sdk) → wasi-dawn-shim → browser:webgpu@0.8.0 → browser-webgpu-host + wgpu 26 (Metal) | **~740 ms** cold / **~9 ms** warm (5-iter median, iters 3-4) | ~9 ms warm | expected `[21, 64, 129, 216]` — matched exactly | not captured (spot bench, see §6 G21 flag below) |
| **ORT Web WebGPU (Node) — industry baseline** *(2026-08-12)* | MobileNetV2 | onnxruntime-web 1.27.0 (jsep bundle) + `webgpu` npm binding (webgpu-native, same package cognition uses) — direct JS→WebGPU, no wasm-cm, no JSPI unwind | subprocess-per-iter wall median **566.2 ms** (6-iter, 5 warm samples) | subprocess-per-iter inference median **85.5 ms** / in-process warm median **7.6 ms** (10 iters, session held live) | argmax=470, argmax_value=15205.4922 (matches reference within fp32 tolerance on all 22 runs — 6 subproc + 10 in-proc warm iters + 6 subproc at load-inflated 73-134 quality check, 0 drift) | 22.50 (1m) subproc-bench / 19.66 (1m) inproc-bench |
| **Native ORT CPU — industry baseline** *(2026-08-12)* | MobileNetV2 | onnxruntime 1.28.0 (Homebrew, `libonnxruntime.1.28.0.dylib`, arm64-apple-darwin) via Python bindings, `CPUExecutionProvider` — no wasm, no JS, no GPU | subprocess-per-iter wall median **22.9 ms** (6-iter, 5 warm samples) | subprocess-per-iter inference median **8.494 ms** / in-process warm median **8.191 ms** (10 iters) | argmax=470, argmax_value=15205.4951 (byte-exact reference match on all 16 runs) | 19.66 (1m) |
| **Native ORT CoreML — industry baseline** *(2026-08-12)* | MobileNetV2 | onnxruntime 1.28.0 (Homebrew) via Python bindings, `CoreMLExecutionProvider` — dispatches supported subgraphs to Apple Neural Engine / GPU via CoreML | subprocess-per-iter wall median **456.2 ms** (dominated by CoreML model-compile per subprocess) | subprocess-per-iter inference median **1.803 ms** / in-process warm median **1.147 ms** / min **0.565 ms** | argmax=470, argmax_value=15232.0 (0.17% delta vs CPU/reference — CoreML fp16 execution envelope; argmax preserved on all 16 runs) | 18.16 (1m) |
| **Native TVM CPU — industry baseline** *(2026-08-12)* | VITS decoder | Apache TVM 0.25.0.post1 Python bindings, Relax VM in-process; **same** pre-tuned `decoder.so` cognition's satisfier consumes (`cognition-models/inflect-tvm/nano/arm64-apple-darwin/decoder.so`, 300-trial-tuned LLVM CPU compile of the nano VITS decoder ONNX) — no wasm, no JSPI, no wasm-cm, no Dawn; Relax VM invoked directly via `tvm.runtime.load_module` + `vm["main"](...)` | (N/A — Python driver, wall == inference for the timed call) | in-process warm median **2408.7 ms** / min **1845.5 ms** (10 iters, sine z_p + all-ones y_mask matching `wasi-nn-vits-smoke::build_z_p/build_y_mask`; cold call 2841 ms; load_module 77 ms one-shot) | cosine=**0.9999995** / max_abs_delta=**5.03e-3** / SNR=**59.76 dB** vs `web/test/fixtures/vits-reference-waveform.f32` (cognition's shipped reference — numerically identical to cognition's own captured metrics to 3 decimals) | 81.50 (1m) — heavily load-inflated; see §8.1 for the load-corrected read |
| **TVMjs WebGPU (Node) — industry baseline** *(2026-08-13)* | VITS decoder | `@mlc-ai/web-runtime` 0.26.0-dev0 (Apache TVM's JS/WebGPU runtime, current maintained fork of `tvmjs`) + `webgpu` npm binding (webgpu-native / Dawn / Metal — same package cognition uses via `web/node_modules/webgpu`). Same decoder ONNX, recompiled to tvmjs's wasm bundle format via `tvm.contrib.tvmjs.create_tvmjs_wasm` (see §8.6) — direct JS→emcc→wgpu, no wasm-cm, no JSPI unwind | subprocess-per-iter wall median **1510.8 ms** (10-iter); session_load median **179 ms**; first-of-subprocess inference median **1332.7 ms** (includes WGSL first-run compile) | in-process warm steady median **85 ms** (27 warm samples across 3 subprocesses × 9 warm iters; range 78-87 ms); steady_min **77.8 ms**; session_load median **114 ms**; first-of-process (WGSL compile) median **851 ms** | 55.6 (1m) subproc / 64.1 (1m) inproc | cosine=**0.99999947** / max_abs_delta=**0.00503** / SNR=**59.76 dB** on all 40 iters (10 subproc + 30 in-proc warm) — same `d8e3a20e…` MD5 tail-flake branch as cognition's own output, byte-identical, 0 drift |
| **ORT adopt — transpile-path probe (Option E Deployment Phase 1)** *(2026-08-16)* | MobileNetV2 (`tester#run`) | wit-js-bindgen transpile output (self-contained `.mjs`) + JSPI-wrapped `browser:webgpu/gpu@0.9.0` (per Phase 2k.1); wit-js-bindgen pin `1759c3d`. Phase 1.2 driver stubs `request-adapter` → `null` and does NOT translate wasi-libc fd → preopen id, so the guest fails at `std::fs::read` BEFORE reaching any JSPI-wrapped WebGPU call | subprocess-per-iter wall median **145.8 ms** warm / cold 193.1 ms (5-iter, 4 warm samples) — dominated by module compile + instantiate | **`warm_inference_ms_median` 1.9 ms** — **NOT a real inference**, it's the guest-err round-trip through `smoke::run` → `std::fs::read` → wasi-rs shim → `fs-open` → `not-found`. The load-bearing measurables are **`warm_compile_ms_median` 128.3 ms** (base64 decode + `WebAssembly.compile` × 27 core modules) + **`warm_instantiate_ms_median` 13.5 ms** (chain-instantiate across 107 core instances / 42 scopes); `promising_reachable=true` (JSPI escape hatch through `_exports._instances[N][export]` is available for Phase 2) | argmax=-1 (guest-err path). Companion interpreter-path bench at same load window: `warm_inference_ms_median=387.0` argmax=470/470. See [`wasmcm-interpreter-replacement-option-e-deployment-phase1.md`](wasmcm-interpreter-replacement-option-e-deployment-phase1.md) §3 for the honest attribution and §5 for the two Phase 2 handoff gaps blocking full-inference A/B | 7.25 (1m) at bench start — G5-adjacent (≤5 target); interpreter companion captured at 6.96 (1m); cleanest cross-path A/B this session |

Provenance:

- **TVM adopt** row: 3-iteration median at 1-min load-avg 6.00,
  vendor submodule @`89e1606` (post-BATCH-TVM default-ON promotion
  at `cb1ecba` also verified — noise-bounded on the clean-box
  ~1 s baseline). Anchored at cognition `41c2472` /
  `7aa5d31` (both post-executorch-family perf commits). Full
  reconciliation in
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §13.3.
- **TVM adopt post-Option-B attribution** (2026-08-12 late) in
  [`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md).
  Same method as the ORT re-attribution (symbol-preserving
  runtime-guest swap + `node --cpu-prof` × 3 subprocesses). Warm
  inference median 805 ms at ambient load 11.76, correctness gates
  green on 3/3 iters. **Architectural floor confirmed on the TVM
  lane too** — top-9 is a permutation of the ORT top-9 with
  `(program)` even larger at 51.55% (VITS decoder is a bigger GPU
  workload than MobileNetV2, hence more Dawn/Metal native time);
  `(idle)` JSPI 13.58%; SHA-256 triad 10.34% (near-identical to
  ORT's 9.24%); marshal + codec residuals sub-1% each (same Option
  B collapse). Pre-Option-B TVM bottlenecks
  (`RelaxVirtualMachineCreateWithPrefix`, WGSL compile) all sub-
  0.15% — absorbed into `(program)` as native GPU work. **No
  TVM-lane-specific P0 opportunity**; the next-mitigation catalog
  is the ORT catalog verbatim (P1 SHA-256 memoize is a shared
  lever landing in both lanes with a single wasm-cm crate rev).
- **ORT adopt** row: FS-READ-CHUNK-SIZE + GRAPH-LOAD-BYTES-VIEW-SEAM
  landed; 3-run median (argmax=470 held across all runs), cognition
  `33d02d9`. Detail in
  [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  §"FS-READ-CHUNK-SIZE — Measured outcome (2026-08-10 late)".
  **2026-08-12 deep-profile attribution** of the ~1.94 s steady
  residual in
  [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  (baseline confirmed at ~1908 ms warm median at load-avg 12;
  guest-CPU 91% / JS-side 9%; 3098 WebGPU crossings unchanged from
  pre-mitigation baseline; no P0 remaining, best-case P1 stack save
  ~300-600 ms).
- **Post-Option-B re-attribution** (2026-08-12 evening) in
  [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  §"Post-Option-B re-attribution". The marshal + codec + drop-glue
  triad that was **55.4% of profile pre-ship collapsed to ~1.0%
  post-ship (55×)**. `(program)` non-wasm (Node/Dawn/Metal native)
  grew from 12.6% → 35.29% share as the wasm bucket shrank;
  `(idle)` JSPI unwind grew from 2.8% → 14.58% share.
  **Architectural floor confirmed** — no wasm function above 1%.
  Ranked next-mitigation catalog top-3: (P1) SHA-256 skip-or-memoize
  (~9% profile = ~100 ms save, MEDIUM confidence, 1-2 days),
  (P2) GC-reduce-alloc-router (~2-6% save, LOW confidence),
  (P3) interpreter → native wasm-cm runtime (unbounded, unbounded
  cost). The pre-ship 400-900 ms prediction band correctly bracketed
  the measured -828 ms clean-load median / -1411 ms Pass-1 load-dip
  min — G7 mechanistic attribution reconciled with the wall save
  inside 15%.
- **ExecuTorch native-rust** rows: 20 warm iterations per leg on
  Apple Silicon, peer commit `5170bef`
  (`feat(executorch): v0.2 bench + smoke — first working end-to-end
  inference`) via
  `scripts/bench-wasi-nn-executorch-cpu.sh --legs=cpu,gpu`. See also
  [`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
  §3.2 v0.2 bench validation block.
- **ExecuTorch adopt-cpu/adopt-gpu** rows: `crates/executorch-native-host/`
  landed as cognition `7fb9762` (crate) + `c9de440` (bench harness)
  from #301. Numbers from `scripts/bench-wasi-nn-executorch-adopt.sh`
  RUNS=5 warm median. **Note: these are the *direct-driver* adopt path
  (executorch-native-host → CoreML/XNNPACK directly), NOT the
  browser:webgpu path that is user's stated mandate for browser
  deployment (see §12 in perf-mitigation-plan.md's ExecuTorch deployment
  matrix).** Steady-state gap vs native-rust (12× CPU, 120× GPU) is
  dominated by per-iteration graph reload — smoke wasm re-runs
  `graph::load + init-execution-context + compute` per call; host
  rebuilds Store per iteration → CoreML re-compiles its compiled model
  each call. Peer's native-rust bench keeps one `Module` alive across
  N warm forward()s. Bringing to parity is a v0.3 concern (smoke to
  hold wasi:nn graph handle across calls, OR host to reuse Store).
  Design in
  [`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
  §5.3 + §6.
- **ExecuTorch adopt-webgpu** row (2026-08-12, first end-to-end
  wasm-through-WebGPU inference for ExecuTorch): 5-iteration
  `--repeat` bench on the `browser-webgpu-host` `--repeat` cache-reuse
  path (Engine + Linker + Component cached across iterations, fresh
  Store + HostState + Instance per iteration). Cold subprocess-per-
  iteration wall spans ~660-900 ms (median ~740 ms), dominated by the
  ~613 ms `Component::from_file` parse of the 5 MB smoke component.
  Warm iters 3-4 land at 8.4-9.1 ms per iteration wall with `run_ms`
  8.2-9.0 ms — essentially all guest work (Module::load_forward +
  WebGPU compute + readback). Stack: executorch-wasm `smoke.wasm`
  (wasi-sdk `--command`) → wasi-dawn-shim static-link → 38
  `browser:webgpu@0.8.0` imports → hand-embedded-with-`wasm-tools
  component embed` full-world component → browser-wit
  `browser-webgpu-host` (wasmtime 47.0.2, wgpu 26.0.1, Metal
  backend, macOS arm64). Correctness: matches the runner's
  torch-reference exactly (`21 64 129 216` = `((a+b)*a)+b` on
  a=[1,2,3,4], b=[10,20,30,40]) — three ops all on the
  browser:webgpu op-allowlist, one VulkanBackend delegate. Two
  drift issues surfaced and were resolved locally, both in
  `~/git/browser-wit/`:
  1. `browser-webgpu-host` was built on 2026-08-09, before the
     `webgpu.wit` `limits` record widening to 31 fields
     (browser-wit `3d05984`); the shim (rebuilt after `3d05984`)
     sends 31 fields and the host rejected them with a
     type-mismatch. Rebuilt the host with stubs for the v0.8
     additions (`adapter.{get-limits, get-features, has-feature}`,
     `device.{get-limits, create-query-set}`,
     `command-encoder.resolve-query-set`, `query-set.*`).
  2. `wasi-dawn-shim`'s `wgpuCommandBufferRelease` calls
     `[resource-drop]command-buffer` on the wit handle **after**
     `queue.submit(...)` has already own-transferred it under
     `list<own<command-buffer>>` — canonical ABI trap ("unknown
     handle index"). Changed `device.submit` in
     `browser-wit/webgpu.wit` from `list<command-buffer>` (implicit
     own) to `list<borrow<command-buffer>>` so the guest retains
     the handle across submit and the shim's release is legitimate.
     Local WIT change only — not yet pushed to browser-wit.
  See [`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
  §Wasm-through-WebGPU first-run measurement.

**Browser-tab deployment (Item 2, 2026-08-16).** Row 3 of the
ExecuTorch deployment matrix (Browser + WebGPU) — wiring the same
`smoke.component.wasm` through **wasmos** (browser runtime-guest)
instead of the standalone `browser-webgpu-host` wasmtime binary —
now lands end-to-end. Compose recipe
(`scripts/compose-executorch-webgpu-smoke.sh`), test page
(`web/test/executorch-adopt-webgpu.html`), and headless Node driver
(`web/test/executorch-adopt-webgpu.headless.mjs`) all in place. The
JS satisfier for the 26-slot ExecuTorch `browser:webgpu@0.8.0`
variant (`WEBGPU_NAMES_EXECUTORCH` in `web/src/runtime/speech.js` —
distinct from the 23-slot TVM-batched and 24-slot ORT variants) is
new this pass, plus the `mapped-range.write` router case
`wasi-dawn-shim` needs, plus the `primitivesVariant: 'v2'` router
selector (21-slot post-fs-pread wasip2:host/primitives, with
`fs-pread` + `fs-pwrite` slotted at 5-6 and `args-count` shifted
5 → 7). The wasi-rs unblock landed in two commits: `0b84d72`
(fs-pread + fs-pwrite primitives + non-zero-offset routing) and
`1459361` (offset==0 pread correctness fix — the shortcut through
sequential `fs-read` returned wrong bytes on repeated
`pread(offset=0)` from `FileDataLoader::load_into`; both offsets
now route through positional `fs-pread`, matching the WIT-
positional contract + wasmtime's reference impl). Headless
verify emits `HEADLESS: SMOKE PASS output=[21, 64, 129, 216]`
matching the torch reference. See
[`executorch-browser-tab-proof.md`](executorch-browser-tab-proof.md)
for the full unblock walk.

Deployment matrix Row 3 status:

| Cell | Path | Status |
|---|---|---|
| Browser + WebGPU (wasmos) | wasm ExecuTorch + wasi-dawn-shim + browser:webgpu@0.8.0 satisfier + wasi-rs shim stack | ✅ end-to-end PASS (headless runner matches torch reference `[21, 64, 129, 216]`; browser tab expected to match — identical wire stack) |

**Cold-start mitigation (`--cache-dir`, 2026-08-12).** The ~613 ms
`Component::from_file` that dominates the cold subprocess wall of
every wasmtime-consumer row above (`ExecuTorch adopt-cpu/gpu`,
`ExecuTorch adopt-webgpu`) is now opt-in-collapsible via wasmtime
47's built-in code cache. Enabled by `--cache-dir PATH` on both
`browser-webgpu-host` and cognition's `executorch-native-host` (env
var equivalents `BROWSER_WEBGPU_HOST_CACHE_DIR` /
`EXECUTORCH_NATIVE_HOST_CACHE_DIR`), the cost drops to ~64 ms on a
cache hit — a 13.8× reduction measured on 15 MB ORT-wasm at
load-avg ~11-19, arm64-apple-darwin (proportionally ~613 → ~40-50
ms at the quiet load-avg the baseline row was captured at). Cache
key is content-addressed and wasmtime-version-keyed via wasmtime's
`HashedEngineCompileEnv`, so a wasmtime upgrade invalidates entries
automatically — no stale-code hazard. Off by default; existing
rows above are pre-mitigation and remain the reference for
cold-of-day comparisons. See
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) mitigation
ledger `COMPONENT-FROM-FILE-CACHE` for the full attribution and
[`browser-webgpu-host/README.md`](../../browser-wit/browser-webgpu-host/README.md)
"Cold-start mitigation" section for the invalidation contract.
`scripts/bench-wasi-nn-executorch-adopt.sh` reads the env var and
threads `--cache-dir` through each iteration when set —
`EXECUTORCH_NATIVE_HOST_CACHE_DIR=$(mktemp -d)
scripts/bench-wasi-nn-executorch-adopt.sh` for a with-cache pass;
unset for pre-mitigation reference.

Correctness gates: TVM uses cosine ≥ 0.9999 + `max_abs_delta` ≤
1e-2 + SNR ≥ 40 dB (VITS produces real waveform, so perceptual
gates are meaningful); ORT + ExecuTorch use argmax (MobileNetV2
classifier top-1). All benches: subprocess-per-iteration, no
in-process warmup, load-avg stamped on the BENCH: line for the
wasm+JSPI benches (native-rust bench needs a load-stamp on its
BENCH: line — see §6 G13/G16 flag).

---

## 2. Comparability caveats — read before quoting

Three axes of comparability. Any cross-provider ratio has to name
which axes match and which don't.

### 2.1 Model axis — VITS decoder ≠ MobileNetV2

- **TVM lane runs a custom VITS decoder** (speech synthesis; the
  decoder half of the M14.6e tail-flake pipeline). ~200 kernels,
  ~2600 WebGPU crossings per inference, produces a waveform that
  perceptual gates (cosine + SNR) validate.
- **ORT + ExecuTorch lanes run MobileNetV2** (image classifier).
  101 ops (ORT), ~2600 crossings per inference (ORT), single-shot
  argmax gate.

**Implication.** TVM's wall is NOT comparable to ORT's or
ExecuTorch's on the model axis. A "TVM is 2× faster than ORT" claim
using the current numbers is measuring VITS decoder vs MobileNetV2,
not TVM-runtime vs ORT-runtime. See §4 for the one apples-adjacent
comparison this enables (TVM VITS vs ORT MobileNetV2 through the
same wasm+JSPI stack) and its explicit limitations.

Fixing this would require exporting MobileNetV2 for TVM — see §5.

### 2.2 Stack axis — wasm+JSPI (TVM, ORT) ≠ native rlib (ExecuTorch)

- **TVM + ORT adopt lanes** run wasm-side (V8 wasm, JSPI-async host
  crossings, wasm-cm codec, adopt router in
  `web/src/runtime/speech.js`, browser-webgpu-host, Dawn). Every
  inference pays a per-crossing floor (~1.5-3 µs empty, ~1-5 ms
  wall for typical GPU-adjacent handlers) times the crossing count
  (~2600 for both models).
- **ExecuTorch native-rust lane** runs rlib-direct through
  `executorch-sys` → C++ 1.4.0. NO wasm boundary, NO JSPI, NO
  wasm-cm codec. Executes on the CPU (XNNPACK) or GPU (CoreML) with
  the runtime cost floor set by the delegate itself.

**Implication.** ExecuTorch native-rust numbers are the floor of
what MobileNetV2 costs on this hardware with a given delegate.
They are NOT the floor of what an ExecuTorch-through-adopt path
would cost — that pending row (see §1) will pay the same
~2.6 s / ~1.94 s adopt-crossing floor the ORT lane pays today,
plus whatever the ExecuTorch host primitive itself costs. §3
computes the ratio between the two anyway to size the ceiling of
"how much would we save by shortening the adopt stack?", but that
ratio's headline number (~4100× on GPU) is dominated by the wasm
boundary, not the runtime.

Fixing this requires #301 (`crates/executorch-native-host/`).

### 2.3 Load-avg axis — every number moves ~25× under sustained load

Per
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) top-of-doc,
uninstrumented TVM baseline measures ~985 ms at load-avg ~5 and
~3-5 s under sustained load-avg 30-50. That's a ~25× per-crossing
cost multiplier from V8's task scheduler contending with other
processes. Any wall figure without a load-avg stamp is
uninterpretable across sessions.

**Implication.** Every row in §1 that carries a load-avg was
measured in a load-avg 5-13 window (clean box). The ExecuTorch
native-rust rows lack a load-avg stamp — flagged in §6 for a
re-run with a load-stamped BENCH: line. Best-guess: the peer's
20-warm-iter median is stable enough that a small load fluctuation
doesn't move the 4.48 ms / 0.47 ms medians materially (both are
1-2 orders of magnitude below the ~25× multiplier band that
matters for adopt), but the discipline point stands.

---

## 3. Same-model comparison — MobileNetV2, ORT adopt vs ExecuTorch native-rust

The two lanes we ship today that both run MobileNetV2 on this
hardware, back-to-back:

| Path | Wall / Inference | Argmax | Load-avg | Stack |
|---|---:|:---:|---:|---|
| ORT adopt wasm+JSPI (steady) | ~2.1 s wall / ~1.94 s inference | 470 | ~7 | wasm+JSPI+wasm-cm+Dawn |
| ExecuTorch native-rust CPU (XNNPACK) | ~4.48 ms warm median | 904 | (unstamped) | rlib-direct |
| ExecuTorch native-rust GPU (CoreML) | ~0.47 ms warm median | 904 | (unstamped) | rlib-direct + CoreML delegate |

Naive ratios (with caveats):

- ExecuTorch CPU (XNNPACK) is **~433× faster** than ORT adopt on
  the same model.
- ExecuTorch GPU (CoreML) is **~4100× faster** than ORT adopt on
  the same model.

**Do not quote either ratio without the stack caveat.** ORT adopt
pays a wasm+JSPI+wasm-cm+Dawn floor that ExecuTorch native-rust
does not; the ratio is dominated by that floor. When ExecuTorch
adopt (wasm+JSPI, pending #301) is measurable, the honest
comparison becomes ExecuTorch-adopt vs ORT-adopt through the same
stack, and the ratio will tighten to the runtime axis (WebGPU EP
vs XNNPACK/CoreML delegate) rather than the stack axis.

**Why the ratio is nonetheless informative.** It sizes the
**ceiling** of what shortening the adopt stack could deliver, on
this workload, on this hardware. If the ExecuTorch adopt pending
row lands at (say) ~2 s wall — i.e. the adopt-crossing floor
dominates — that would confirm the ~4100× gap is >99% wasm+JSPI+
wasm-cm+Dawn, and the runtime itself is essentially free. If it
lands at (say) ~50 ms — orders of magnitude below the adopt
floor — that would refute the "adopt-crossing floor dominates"
story and point at some ExecuTorch-side inefficiency in the
adopt path.

**Different-argmax caveat.** ORT's argmax=470 and ExecuTorch's
argmax=904 come from different input tensors (deterministic ramp
for ExecuTorch's bench vs the ORT bench's specific input fixture);
both are correctness-gated internally to their bench's expected
output but they are NOT running the same input through the same
model. If a strict apples-to-apples correctness cross-check is
needed later, both benches would run against the same input
fixture — deferred to the #301 landing pass (that pass will
also want to unify the argmax expectation across both benches for
comparability).

---

## 4. Same-stack comparison — wasm+JSPI adopt, TVM (VITS) vs ORT (MobileNetV2)

The two adopt-mode lanes that run through the same wasm+JSPI+
wasm-cm+Dawn stack today, back-to-back:

| Path | Model | Wall (steady) | Inference (steady) | Correctness | Load-avg |
|---|---|---:|---:|---|---:|
| TVM adopt VITS decoder | VITS decoder | ~1018 ms | ~812 ms | cosine ≥ 0.99999947 | 6.00 |
| ORT adopt MobileNetV2 | MobileNetV2 | ~2114 ms | ~1944 ms | argmax=470 | ~7 |

Naive ratio: ORT adopt wall is **~2.08× TVM adopt wall**.

**Do not quote this ratio without the model caveat.** VITS
decoder and MobileNetV2 are entirely different workloads — kernel
count, per-kernel work, WebGPU crossing pattern, correctness
shape all differ. The ratio measures "VITS-through-adopt vs
MobileNetV2-through-adopt", not "TVM-runtime vs ORT-runtime".

**Why the ratio is nonetheless informative.** Both lanes pay
essentially the same wasm+JSPI+wasm-cm+Dawn per-crossing floor,
and both do ~2500-2900 WebGPU crossings per inference (see
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) §1.2). If the
stack were the dominant term, both walls would sit near the same
floor. That ORT's wall is ~2× TVM's suggests the stack is not
uniformly dominant on both — either ORT is doing meaningfully more
GPU work per crossing (`session.run` overhead, WGSL cache misses,
buffer thrash), or TVM is doing less per crossing (BATCH-TVM
default-ON since `cb1ecba` collapses 13 → 5 crossings/kernel on
the decoder; ORT's WebGPU EP does its own crossing-level batching
but the shape is different).

**Fixing the model mismatch** requires exporting MobileNetV2 for
TVM — which is not currently on the roadmap. See §5 for what a
future clean 3-way comparison would require.

---

## 5. What's needed for a direct 3-way comparison

Two independent gates. Landing #301 alone unblocks the
**same-model 2-way** (ORT-adopt vs ExecuTorch-adopt through the
same stack). Landing #301 **and** exporting MobileNetV2 for TVM
unblocks the **same-model 3-way**.

### 5.1 Same-model 2-way (ORT-adopt vs ExecuTorch-adopt, MobileNetV2)

**Gate:** peer PR #301 (`crates/executorch-native-host/`) —
delivers the wasmtime-host binary satisfying
`host:executorch-runtime@0.1.0` for the composed wasi-nn-executorch
smoke wasm. Design at
[`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
§5.3 + §6, estimated ~800 LOC by browser-webgpu-host precedent.

**Deliverable on #301 land:**

1. Populate the pending ExecuTorch adopt row in §1 with numbers
   directly comparable to the ORT adopt row (same MobileNetV2
   fixture, same subprocess-per-iteration bench discipline, same
   correctness gate — see §3 note on unifying argmax expectation).
2. Add a "MobileNetV2 through the adopt stack" side-by-side row to
   §3 that IS apples-to-apples.
3. Recompute the ~4100× ratio in §3 against the actual
   ExecuTorch-adopt number; that recomputed ratio is the honest
   size of the wasm+JSPI+wasm-cm+Dawn stack floor.

### 5.2 Same-model 3-way (all three providers on MobileNetV2)

**Gate:** #301 (as above) **plus** a MobileNetV2 export for TVM.
Non-trivial: today TVM ships only the VITS decoder path (encoder
CPU + decoder WebGPU) via the M14.6e tail-flake stable branch.
MobileNetV2 through TVM Relax VM would need:

1. A MobileNetV2 → Relax IR conversion (Relax importer for ONNX or
   PyTorch → Relax exists in the TVM 0.20 vendor drop; workflow
   not currently exercised in cognition).
2. A WebGPU codegen pass for MobileNetV2's ops (Relax's WebGPU
   backend targets the same op set the VITS decoder uses; likely
   works out of the box for MobileNetV2's op set, but not verified).
3. A cognition-side wasi-nn-tvm-mobilenetv2 smoke crate and
   compose recipe (mirrors `wasi-nn-ort-mobilenet-smoke` and
   `wasi-nn-executorch-mobilenet-smoke`).

Estimated ~3-5 days of TVM export + Relax-backend work + ~1 day
of cognition-side scaffolding. Not currently prioritised — the
2-way is the higher-leverage gate.

### 5.3 Same-model native-vs-native comparison (optional)

The three providers all have a native path (or can have one):

- **TVM native:** would require a TVM AoT MobileNetV2 build
  linking a native Relax VM. Not currently shipped.
- **ORT native:** `~/git/onnxruntime-wasm/` has an upstream
  MobileNetV2 bench that runs native ORT (~253 ms per
  [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  §"Comparison to native ORT"). Not through cognition's stack; a
  reference floor.
- **ExecuTorch native:** shipped today (§1 rows above).

If a "which runtime is fastest at native MobileNetV2 on Apple
Silicon" question ever needs an answer, the shape is: ORT native
~253 ms vs ExecuTorch CPU 4.48 ms vs ExecuTorch GPU 0.47 ms
(TVM native unshipped). ORT native is measured through
wasm-with-node's ORT-wasm-standalone bench, so it's not
strictly "native" either — the honest ratio is ExecuTorch native-
rust vs ORT-wasm-standalone. Note this in the future doc if
needed; not folded into §3 today because it's not a same-input
same-stack comparison.

---

## 6. Living-doc discipline

Every measurement claim in this doc carries:

- **Commit sha** (cognition or vendor submodule, whichever is
  load-bearing for the number).
- **Load-avg at capture** (1-min minimum; 5-min / 15-min preferred
  when the reconciliation matters — see
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §13.5 for the "capture all three windows" recommendation).
- **Cold / warm / steady distinction** (per
  [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  §"Baseline methodology" — Run 1 = cold, median of Runs 2..N =
  steady).
- **N** (subprocess-per-iteration count; INFLECT_BENCH_RUNS).
- **Correctness gate** (cosine + max_abs_delta + SNR for VITS;
  argmax for MobileNetV2; MD5 advisory only on M14.6e tail-flake
  paths).

If a provider's cost story shifts (peer lands a big
optimization, a giant collapses, a mitigation ships), **add a row,
don't rewrite history.** The provenance chain — commit + load +
correctness + N — is what makes a "3-day-old number is stale"
claim auditable. See
[`perf-prediction-patterns.md`](perf-prediction-patterns.md)
§4 G1-G16 for the full measurement discipline set the individual
investigation docs feed off.

### 6.1 Known stale / unstamped numbers as of 2026-08-11

Two rows in §1 have known measurement-hygiene gaps that a
follow-up pass should close:

- **ExecuTorch native-rust rows lack a load-avg stamp on the
  BENCH: line.** Peer's `5170bef` commit body doesn't record the
  `uptime` reading at capture. Not a correctness concern (the
  measurements are 1-2 orders of magnitude below the ~25×
  load-multiplier band that matters for adopt), but a G5
  (regime discipline) hygiene gap. Follow-up: add load-avg
  emission to `crates/executorch-bench-native/src/main.rs`'s
  BENCH: line — mirror the shape in
  `scripts/bench-wasi-nn-ort-webgpu.sh`.
- **Both ExecuTorch bench legs run against a deterministic ramp
  input, not the ORT bench's MobileNetV2 fixture.** ExecuTorch's
  bench validates against expected argmax=904 (from the ramp);
  the ORT bench validates against argmax=470 (from its own
  fixture). Both are internally correctness-gated, but a strict
  apples-to-apples 2-way (§5.1 deliverable) needs both benches
  running the same input through the same model — a small
  cognition-side scaffolding follow-up on #301 land.

Neither gap invalidates the §1 numbers; both should be closed
before the ExecuTorch adopt row is populated so the eventual
3-way comparison has clean methodology across all rows.

- **G21 (2026-08-12): ExecuTorch adopt-webgpu row is a
  spot-bench, not a full RUNS-N median with load-avg + argmax
  gate.** The row measures the first-ever
  wasm-through-WebGPU ExecuTorch inference — subprocess-per-
  iteration warm-cold split plus a single 5-iteration `--repeat`
  run. Numbers are honest but the discipline is lighter than the
  other §1 rows: no load-avg stamp on the timing lines, no
  bench-script wrapper aggregating warm-cold split into a
  `BENCH:` line, and the workload is a 3-op fp32 smoke rather
  than MobileNetV2. Follow-ups:
  (a) land the browser-wit `list<borrow<command-buffer>>` change
      (currently local only) so `browser-webgpu-host` can consume
      the executorch-wasm smoke without a session-side patch;
  (b) re-vendor `crates/wasi-dawn-shim` if the upstream
      `wgpuCommandBufferRelease` double-drop is fixed in the shim
      instead;
  (c) port the compute smoke to a real MobileNetV2 fixture
      exported via WebGPU partitioning so the argmax=904
      correctness gate applies here too;
  (d) wrap the run in a `scripts/bench-wasi-nn-executorch-webgpu.sh`
      shape matching the ORT/TVM webgpu benches, then re-quote
      the row against RUNS=5 warm median + load-avg stamp.
  The measurement is load-bearing today only for **"wasm-through-
  WebGPU ExecuTorch works end-to-end at all"** — the first-ever
  positive signal on the mandate lane. It is not yet suitable for
  cross-provider ratio quoting.

### 6.2 Cross-refs — where each per-provider deep dive lives

- **TVM adopt lane:**
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  (VMCreate constants-copy attribution + BATCH-TVM /
  BULK-UPLOAD mitigations + §13 clean-baseline reconciliation).
- **ORT adopt lane:**
  [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  (phase attribution of `session.run` + FS-READ-CHUNK-SIZE +
  GRAPH-LOAD-BYTES-VIEW-SEAM + WGSL-COMPILE-CACHE rejection).
- **ExecuTorch native lane:**
  [`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
  (design + backend-ID verification + v0.2 bench validation).
- **Broader mitigation ledger + measurement discipline:**
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md)
  (top-of-doc "Current baselines" is the authoritative
  same-lane table; this shootout doc adds the cross-lane view).
- **Meta-pattern lessons:**
  [`perf-prediction-patterns.md`](perf-prediction-patterns.md)
  (G1-G16 measurement discipline; §5 BATCH-TVM
  compound-false-negative case study).
- **Branch state + concurrent-agent coordination:**
  [`executorch-branch-state.md`](executorch-branch-state.md)
  (feat/add-executorch-family branch state; peer-session
  coordination notes for #301).

---

## 7. Cognition vs industry-standard baselines — ORT lane

The prior §§3-4 compare cognition's providers against each other and
against ExecuTorch native. This section adds the **outside baselines
the ML industry actually ships** for MobileNetV2 on Apple Silicon —
so a reader can see what cognition's browser-deployment stack costs
relative to what a JavaScript developer would reach for today
(onnxruntime-web) and what a native binary reaches for
(`libonnxruntime.dylib`). Same fixture bytes, same model, same
hardware, same host, same 1-min load-avg band as cognition's
post-Option-B clean baseline.

### 7.1 The three baselines

Measurements captured 2026-08-12 evening at 1-min load 18-22 (close
to but slightly worse than cognition's baseline load 11-12; the
ratios below carry that ±25% envelope). Full BENCH: lines archived
in the scratchpad (`bench-ortweb-webgpu.sh` + `bench-native-ort.sh`);
raw driver code is `bench-ortweb-webgpu-iter.mjs` +
`bench-native-ort-iter.py`.

| Baseline | Runtime | EP | subprocess-per-iter *(matches cognition's discipline)* | in-process warm *(industry deployment pattern)* | Load-avg | Correctness |
|---|---|---|---|---|---|---|
| **ORT Web WebGPU (Node)** | `onnxruntime-web` 1.27.0 (jsep bundle) | WebGPU via `navigator.gpu` shim to `webgpu` npm binding (webgpu-native, same package cognition uses via `web/node_modules/webgpu`) | inference median **85.5 ms** / wall median **566.2 ms** (cold session_create 470 ms; 5 warm samples) | inference median **7.6 ms** (session held live, 10 iters, cold iter 78 ms → warm iters 6.4-9.5 ms) | 22.50 (1m) subproc / 19.66 (1m) inproc | argmax=470, argmax_value=15205.4922 (matches reference within fp32 tolerance on 30/30 iters) |
| **Native ORT CPU** | `onnxruntime` 1.28.0 (Homebrew `libonnxruntime.1.28.0.dylib`, arm64-apple-darwin) via Python bindings | `CPUExecutionProvider` | inference median **8.494 ms** / wall median **22.9 ms** (cold session_create 19.5 ms; 5 warm samples) | inference median **8.191 ms** (10 iters) | 19.66 (1m) | argmax=470, argmax_value=15205.4951 (byte-exact reference match, 16/16 iters) |
| **Native ORT CoreML** | `onnxruntime` 1.28.0 (Homebrew) via Python bindings | `CoreMLExecutionProvider` (Apple Neural Engine / GPU via CoreML) | inference median **1.803 ms** / wall median **456.2 ms** (cold session_create 387 ms — CoreML model-compile per subprocess) | inference median **1.147 ms** / min **0.565 ms** (10 iters, session held live) | 18.16 (1m) | argmax=470, argmax_value=15232.0 (0.17% delta vs reference — CoreML fp16 execution envelope; argmax preserved 16/16 iters) |

**Load-inflation stamp.** A second ORT Web subprocess-per-iter pass at
load 73-134 landed inference median 384.6 ms / wall median 2969.3 ms —
the ~4.5× multiplier from load 22 → 100 is consistent with the ~25×
per-crossing multiplier band documented in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) §"Current
baselines" for the wasm+JSPI stack, but a JS-only runtime is less
sensitive to V8 scheduler contention because it has no
JSPI-stack-unwind cost per WebGPU crossing. Ratios below use the
load-22 clean-band numbers.

### 7.2 Ratios — cognition ORT adopt vs the three baselines

**Cognition's number to compare against:** the post-Option-B
2026-08-12 clean-load baseline of **~1012 ms warm inference** at load
11-12 (per
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
"Post-Option-B re-attribution"). Cognition's ORT adopt
`inference_ms` field wraps wasi:nn `graph::load` + `init-execution-context`
+ `compute` — i.e. session load + one compute — into a single
per-subprocess measurement (see
`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` header). The
baselines split those two out, so both ratios (session+inference and
inference-only) are computed below with the mapping made explicit.

**Split-methodology update (2026-08-13).** §7.4 follow-ups 1-2
landed: the smoke crate's `tester#run-split` export loads the
session ONCE, then loops N `compute()` calls on the live execution
context with each iter measured individually inside the guest (see
`crates/wasi-nn-ort-mobilenet-smoke/wit/world.wit`'s
`split-smoke-result` record). Driver
`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` invokes it under
`INFLECT_BENCH_SPLIT=1 INFLECT_BENCH_STEADY_ITERS=<n>` (default 10).
The 3-subprocess × 10-iter measurement at matched load 12.7 lands:

- `session_load_ms`: 70 ms median (67 / 70 / 77 across 3 subprocesses)
- `steady_inference_ms_median` (iters 2-10): 381 ms median (357 /
  381 / 389)
- `steady_inference_ms_min`: 320 ms (best across all 30 iters)
- `steady_first_ms` (iter 1): 396 ms median — only ~15 ms above the
  warm median, so **the WGSL first-run tail is small on the ORT lane**
- Correctness: argmax=470 on 30/30 iters, argmax_value=15205.5

**Key finding.** The ~1012 ms `inference_ms` baseline is NOT
dominated by session-load — session_load is only ~70 ms. The
per-`compute` cost is ~381 ms and the 1012 ms figure implies each
subprocess-per-iter measurement included ~2-3× the raw compute cost
in wasm-cm + JSPI + marshal overhead — most of which the split
methodology exposes as steady-state compute cost, not session-load.
§7.2.2 below quotes the honest steady-state ratio (using
`steady_inference_ms` 381 ms) alongside the pre-split conflated
ratio for continuity; the honest number is the load-bearing one for
cross-baseline comparison.

#### 7.2.1 Under matched methodology (subprocess-per-iter, session+inference in one measurement)

The apples-to-apples ratio for cognition's bench discipline:

| Baseline | Baseline session+inference | Cognition inference_ms | Ratio (cognition slower by) |
|---|---:|---:|---:|
| ORT Web WebGPU (Node) | 566.2 ms | 1012 ms | **1.79×** |
| Native ORT CPU | 22.9 ms | 1012 ms | **44.2×** |
| Native ORT CoreML | 456.2 ms | 1012 ms | **2.22×** *(CoreML dominated by per-subprocess model-compile)* |

**What the small ratios say.** Under matched methodology, cognition
is **1.8-2.2× slower than the JS-runtime and CoreML baselines** and
**~44× slower than native CPU**. The 1.8× ratio against ORT Web is
smaller than one might guess for a wasm+JSPI+wasm-cm+Dawn stack vs a
direct JS+WebGPU stack — ORT Web pays a ~470 ms cold session_create
per subprocess (loading `ort.all.min.mjs`, compiling
`ort-wasm-simd-threaded.jsep.wasm`, WGSL kernel first-run) that
partially closes the gap.

**What the 2.22× CoreML ratio says.** Cognition's ORT adopt (1012 ms)
is only ~2.2× slower than native CoreML on wall — because native
CoreML pays ~387 ms per subprocess to compile the CoreML model
representation, and that dominates the wall for a one-inference
subprocess. Once the CoreML session is warm the actual inference
per call is 1.147 ms.

#### 7.2.2 Under industry norm (in-process warm, session held alive across N inferences)

Long-lived-session inference is how the JS ecosystem quotes
onnxruntime-web numbers and how any production JS inference path
would actually run (create session once per page load, run N
inferences from user input). Cognition does not currently ship an
equivalent in-process warm bench mode — the wasi:nn smoke driver
does one graph::load + one compute per subprocess. To estimate a
comparable per-inference cost we subtract the largest
plausible session-load overhead from cognition's 1012 ms number,
which lower-bounds the ratio.

| Baseline | Baseline warm inference (session live) | Cognition (upper bound: full 1012 ms) | Cognition (lower bound: 1012 − 470 ms ORT-Web-equivalent session load) | Ratio range (cognition slower by) |
|---|---:|---:|---:|---:|
| ORT Web WebGPU (Node) | 7.6 ms | 1012 ms | 542 ms | **71-133×** |
| Native ORT CPU | 8.191 ms | 1012 ms | 542 ms | **66-124×** |
| Native ORT CoreML | 1.147 ms | 1012 ms | 542 ms | **473-882×** |

**How to read the range.** The upper bound (133×, 124×, 882×) is
the ratio if cognition's entire 1012 ms is per-inference GPU work.
The lower bound (71×, 66×, 473×) is the ratio if all of ORT Web's
470 ms session_create equivalent is subtracted from cognition's
number. The true ratio is somewhere in between — closing this to a
single number requires cognition to add an in-process warm mode to
`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` (session held live
across N iters, warm inference median reported separately). Marked
as follow-up in §7.4.

### 7.3 Honest framing — what these ratios do and do not mean

**They do measure:** the per-inference cost of the browser-oriented
adopt stack (wasm+JSPI+wasm-cm+Dawn) that cognition ships, relative
to what a JS developer would get from the JS ecosystem's own
WebGPU-backed ONNX runtime (onnxruntime-web), and what a native
binary gets from the CPU C++ runtime and the CoreML delegate on
this hardware.

**They do not measure "cognition is worse than these":** the whole
point of cognition's adopt stack is to run inside the browser's
security envelope with a wasi-nn adapter that any wasm-cm component
can consume — a shape the industry baselines do not offer. ORT Web
runs in the browser too but requires a specific JS integration
(no wasm-cm interop, no shared graph handle across
languages/frameworks). Native ORT does not run in a browser at all
without a native-messaging bridge or a WebView2 shell.

**The honest one-line summary:** cognition's ORT adopt pays a
**~70-130× per-inference tax** vs the JS ecosystem's own
WebGPU-backed runtime and native CPU for MobileNetV2 on Apple
Silicon, in exchange for wasm-cm interoperability and a
browser-deployable wasi:nn seam. A **~470-880× tax** vs native
CoreML on this same hardware sizes the ceiling of what a CoreML-
backed adopt path (parallel to the ExecuTorch adopt-gpu row in §1)
could deliver if the wasm+JSPI+wasm-cm+Dawn floor were shortened.

**Cross-provider context.** The §3 comparison of ORT adopt vs
ExecuTorch native (~433× CPU, ~4100× CoreML) uses cognition's
pre-Option-B baseline (~1944 ms warm inference) and dominates its
ratio by the same wasm+JSPI+wasm-cm+Dawn floor these new baselines
size directly on the ORT lane. Post-Option-B (1012 ms) the ratio
tightens by ~1.9× on both axes. The floor is real and shared across
providers — the ExecuTorch adopt-cpu (60.8 ms) and adopt-gpu
(60.5 ms) rows in §1 sit ~7-9× above the equivalent industry
baseline (Native ORT CPU 22.9 ms, native CoreML wall 456 ms) —
which is a much tighter ratio than ORT adopt's 1.8-2.2× only because
ExecuTorch's adopt-cpu/gpu direct-driver path avoids the wasi:nn
graph::load cost by rebuilding the CoreML model per-iter (see §1
provenance for that row).

### 7.4 Follow-ups the baselines identify

1. **~~Add in-process warm mode to cognition's wasi:nn smoke
   driver.~~ DONE.** ORT sibling
   `bench-runtime-wasi-nn-ort-webgpu.mjs` grew `INFLECT_BENCH_SPLIT=1`
   support first; cognition commit `91ded8c` ported the same
   discipline to `bench-runtime-wasi-nn-tvm-mobilenet.mjs`. Both
   benches now report a `session_load_ms` +
   `steady_inference_ms_median` + `steady_inference_ms_min` split
   on the RUN: line (and BENCH: line under
   `bench_mode=split`), so §4 can compute in-process warm ratios
   directly. `INFLECT_BENCH_STEADY_ITERS` (default 10) controls
   the inner iter count.
2. **~~Cognition-side session-load attribution.~~ DONE.** Same
   pair of commits. The RUN: / BENCH: lines under SPLIT_MODE now
   carry `session_load_ms` measured in-guest across
   `graph::load + init-execution-context`, plus a warm-inference
   median that skips iter 1's WGSL compile / kernel warm-up.
   Downstream consumers can pick which number is comparable to
   which baseline without §7.2.2's estimation range.
3. **CoreML backend consideration for the adopt lane.** The
   ~470-880× ratio vs native CoreML sizes the theoretical ceiling
   of a CoreML-through-adopt path. The ExecuTorch adopt-gpu row
   in §1 (60.5 ms via `executorch-native-host + CoreML
   direct-driver`) sits at ~53× the native CoreML wall (see also
   the "graph reload per iteration" caveat in that row's
   provenance). Bringing a CoreML lane to cognition's ORT adopt is
   NOT on the roadmap today — but the number sizes what
   `wasi-nn-ort-adopt-coreml` (a hypothetical MPS/CoreML EP for
   the ORT WebGPU stack) could unlock relative to the current
   wgpu 26 Metal path.
4. **Second baseline pass at load 11-12.** These baselines were
   captured at load 18-22, which is within the ±25% band of
   cognition's baseline load 11-12 but not exact. A follow-up pass
   at matched load (probably requires waiting for the machine's
   background workload to quiet) would tighten the ratio confidence.

### 7.5 Provenance

- **Fixtures:** `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`
  (14 MB, MobileNetV2-7 opset-7 model from ONNX Model Zoo, sha-stamped
  by `gen_mobilenetv2.py`) and `mobilenetv2_sample.bin` (deterministic
  ramp 0.5 + 0.25 × j, 1×3×224×224 fp32). Same fixture bytes cognition's
  `bench-wasi-nn-ort-webgpu.sh` consumes via `$ORT_WASM_ROOT`.
- **Reference:** `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_reference.json`
  — argmax=470, argmax_value=15205.4951171875, top-10 stable.
  Correctness gate on every §7 row: argmax==470 required, argmax_value
  compared for byte-exact match (Native ORT CPU) or within 0.2%
  (ORT Web WebGPU webgpu.wgsl fp32) or with the CoreML fp16 envelope
  documented in the CoreML row.
- **Environment:** Node v26.5.0, Python 3 with `onnxruntime==1.28.0`,
  Homebrew `onnxruntime 1.28.0` (`/opt/homebrew/opt/onnxruntime`).
  `onnxruntime-web@1.27.0` from
  `~/git/onnxruntime-wasm/js/node_modules/onnxruntime-web` (npm-installed
  as a devDependency, not built from source). `webgpu` npm binding
  (webgpu-native) from the same `node_modules` — the same package
  cognition uses in `web/node_modules/webgpu` (see
  `scripts/bench-wasi-nn-ort-webgpu.sh` preflight). macOS 15.5, arm64.
- **Bench scripts:** `bench-ortweb-webgpu.sh` +
  `bench-ortweb-webgpu-iter.mjs` for ORT Web; `bench-native-ort.sh` +
  `bench-native-ort-iter.py` for native. Live in scratchpad only —
  not committed to cognition. RUNS=6 subprocess-per-iter default; each
  script emits a full `BENCH:` line with cold + warm split + load
  stamps in the shape §1/§3/§4 quote from.
- **ORT Web setup notes:** ort-web's `webgpu` backend expects
  `navigator.gpu` + a handful of bare `GPU*` constants
  (`GPUBufferUsage`, `GPUShaderStage`, `GPUMapMode`, etc.) to be
  present on globalThis. The `webgpu` npm package exposes both — the
  driver hoists `webgpu.globals` onto globalThis before importing
  ort-web. Wasm asset path pinned via `ort.env.wasm.wasmPaths` to
  the local dist directory (`file://…/dist/`); `numThreads=1`
  because Node has no cross-origin isolation. Same jsep bundle
  the ORT team ships to browsers.

---

## 8. Cognition vs industry-standard baselines — TVM lane

Parallel to §7 on the ORT lane. Same question, different provider:
how does cognition's TVM adopt path (wasm+JSPI+wasm-cm+Dawn hybrid,
WebGPU decoder) compare to native Apache TVM running the exact same
model on the exact same hardware? The answer here is meaningfully
different from the ORT lane's — the workload shape and the native-
runtime constraints steer the ratio in the opposite direction.

### 8.1 The one native baseline that works

Only **one** native TVM configuration produces the same waveform as
cognition's WebGPU-hybrid path within the tolerance envelope. The
other two configurations attempted:

| Configuration | Warm inference | Correctness | Status |
|---|---:|---|---|
| **Native TVM CPU (pre-tuned .so)** — LLVM arm64-apple-darwin, tuned 300 evolutionary trials, driven by `tvm.runtime.load_module + relax.VirtualMachine` in-process | **2408.7 ms** median (10 iters, load 81.50) / **1845.5 ms** min | cosine=**0.9999995**, max_abs=5.03e-3, SNR=59.76 dB vs `vits-reference-waveform.f32` — **PASS** (numerically indistinguishable from cognition's own WebGPU output to 3 decimals) | **shipped** — the §1 native TVM row |
| Native TVM Metal — TVM Metal codegen, `Target("metal", host="llvm")`, freshly compiled from `nano/decoder.onnx` | 70.28 ms median (5 iters, load 78.87) / min 69.44 ms | cosine=**0.0141** vs reference, cosine=**-0.0535** vs fork's LLVM oracle on the fork's exact random_normal input — **FAIL** (output is uncorrelated with the correct waveform) | **not shipped** — real TVM 0.25 Metal codegen bug for this VITS decoder (fast, but wrong; see §8.4) |
| Native TVM LLVM CPU (untuned, freshly compiled from the same nano/decoder.onnx via `tvm.compile(mod, Target("llvm"))`) | 51 600 - 156 800 ms per iter (load 63-78, 5 iters, timed out before completing 5) | not reached | **not usable** — untuned Relax IR on CPU is dominated by ConvTranspose reductions the fork's oracle bypasses via 300-trial evolutionary tuning; drops from ~50s → ~2.4s once tuning is applied (row 1) |

**The one usable native baseline** is therefore the pre-tuned .so via
Python — i.e. the exact same artifact cognition's own wasi-nn-tvm
satisfier consumes (`session::load(module_bytes)` at cognition's seam,
`tvm.runtime.load_module` at the Python seam; the underlying `.so`
bytes are identical). What differs is only the runtime shell (native
Relax VM in-process vs cognition's wasm-cm-wrapped tvm-rt-wasm C
runtime that hands the decoder off to the WebGPU device).

### 8.2 Cognition vs native TVM — the ratio

**Cognition's number:** the post-Option-B **805 ms warm inference
median** at load-avg 11.76 documented in
[`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md)
§"Bench results". Same wasi-nn seam scope as this native baseline
(load module + init + one compute per measurement window; native
Python bench is in-process warm so its load_module cost is
amortized after the first iter).

**Split-methodology update (2026-08-13).** §8.5 follow-up 3 landed
alongside §7.4 follow-ups 1-2: the smoke crate's `tester#run-split`
export loads the session ONCE, then loops N `compute()` calls on
the live execution context. The 3-subprocess × 10-iter measurement
at matched load 13.8:

- `session_load_ms`: 627 ms median (623 / 626 / 913 across 3
  subprocesses — the eager enc+dec load per M16.9.2 dominates)
- `steady_inference_ms_median` (iters 2-10): 297 ms median (293 /
  297 / 323)
- `steady_inference_ms_min`: 259 ms (best across all 30 iters)
- `steady_first_ms` (iter 1): 330 ms median — only ~35 ms above the
  warm median, so WGSL first-run compile is a small tail
- Correctness: cosine=0.99999947, max_abs_delta=0.00503, SNR=59.77 dB
  on 30/30 iters (`d8e3a20e…` MD5 branch, byte-identical across all)

**Key finding.** The ~805 ms `inference_ms` post-Option-B baseline
was **session-load dominated on the TVM lane** (unlike the ORT lane
where session-load was only ~70 ms). Session_load (627 ms) is the
majority of the wall; steady inference is only 297 ms per compute.
Native TVM's Python driver amortizes its `tvm.runtime.load_module`
(77 ms one-shot) across all `vm["main"]` calls, so the comparable
ratio uses cognition's `steady_inference_ms` against native's
warm-median. Recomputed ratios below.

**Honest ratio table (split methodology):**

| Reading | Native TVM CPU | Cognition adopt `steady_inference_ms` | Ratio (cognition faster by) |
|---|---:|---:|---:|
| Raw, load-uncorrected — median | 2408.7 ms @ load 81 | 297 ms @ load 13 | **8.1×** |
| Raw, load-uncorrected — min | 1845.5 ms @ load 81 | 259 ms @ load 13 | **7.1×** |
| Load-corrected upper bound (native median / 1.5× strip) | ~1600 ms | 297 ms | **5.4×** |
| Load-corrected best-case native (min / 1.5× strip) | ~1230 ms | 297 ms | **4.1×** |

**Session-load caveat.** Cognition's session-load (627 ms) is ~8×
slower than native's `load_module` (77 ms) — for a single-shot
inference (cold-start use case, no session persistence) the ratio
inverts and cognition is ~2× slower on wall. The right ratio
depends on the target workload: long-lived-session use cases (a
browser page running many inferences) heavily favor cognition;
single-shot use cases favor native. The `session_load_ms` field on
the split RUN: line makes this trade-off legible.

**Directional conclusion (split-methodology):** cognition's
wasm+JSPI+wasm-cm+Dawn+WebGPU path is **4.1-8.1× FASTER** on
per-inference steady-state than the tuned native LLVM CPU path for
the VITS decoder on this hardware (previously 1.5-3.0× under the
conflated methodology). Once session-load is amortized across many
inferences (the industry convention), the GPU-compute win from
routing ~200 kernels × ~2600 crossings through Dawn/Metal on the
Apple GPU dominates over the wasm-cm+JSPI+SHA-256+marshal overhead.
A **material positioning win**: browser-deployable inference at 4-8×
the throughput of tuned native CPU on the workload the TVM lane
targets.

**Load-avg gap.** The native measurement was captured at load 81.5;
cognition's baseline at load 11.76. Per
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) top-of-doc
"~25× at load 30-50" note, the load-inflation multiplier at 81 vs 12
is meaningful — but the pre-tuned .so path is largely CPU-bound TIR
kernels, less sensitive than a JSPI-heavy wasm+JSPI stack to V8
scheduler contention. Best-case load-normalized: native TVM CPU
lands somewhere in the 1200-1800 ms band at cognition's load 12,
using the min-observed 1845 ms and a conservative 1.5× multiplier
strip. Ratio range:

| Reading | Native TVM CPU | Cognition adopt (WebGPU) | Ratio (cognition faster by) |
|---|---:|---:|---:|
| Raw, load-uncorrected | 2408.7 ms @ load 81 | 805 ms @ load 12 | **3.0×** |
| Load-corrected lower bound (native min 1845 / 1.0× multiplier) | ~1850 ms | 805 ms | **2.3×** |
| Load-corrected upper bound (native median 2409 / 1.5× strip) | ~1600 ms | 805 ms | **2.0×** |
| Load-corrected best-case native (native min 1845 / 1.5× strip) | ~1230 ms | 805 ms | **1.5×** |

**Directional conclusion:** cognition's wasm+JSPI+wasm-cm+Dawn+WebGPU
path is **1.5-3.0× FASTER** than the tuned native LLVM CPU path for
the VITS decoder on this hardware. The GPU-compute win from routing
~200 kernels × ~2600 crossings through Dawn/Metal on the Apple GPU
outweighs the wasm-cm+JSPI+SHA-256+marshal overhead the profile
attribution catalogs at ~35% of the wall (per
[`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md)
top-9 table: 51.55% `(program)` native GPU + 13.58% `(idle)` JSPI +
~10% SHA-256 triad + ~5% Node/V8 residuals).

### 8.3 Why this is the opposite of the ORT lane story

§7's ORT-lane conclusion is "cognition ORT adopt pays a 70-130× tax
vs the JS ecosystem's own WebGPU-backed runtime and native CPU."
This TVM-lane conclusion is "cognition TVM adopt is 1.5-3× faster
than native TVM CPU." Why the flip?

- **The ORT lane's baselines have a fast native-GPU option** — native
  ORT CoreML lands at 1.147 ms warm inference for MobileNetV2. The
  wasm+JSPI+wasm-cm+Dawn+WebGPU stack cannot match that no matter
  how much overhead is shaved. Even matched-methodology (§7.2.1)
  the ratio is ~2×.
- **The TVM lane's native options are constrained** — TVM Metal is
  broken for this decoder (§8.4); TVM CoreML would require an
  Apple-first Relax backend that TVM 0.25 does not ship; TVM Vulkan
  needs MoltenVK and isn't compiled into the Homebrew/pip TVM. The
  best native GPU option for TVM on Apple Silicon today IS the same
  WebGPU codegen cognition consumes — which lands at the same
  wall-clock band regardless of whether the runtime shell is
  wasm-cm-wrapped or native.
- **VITS decoder is not MobileNetV2** — 200 kernels × ~2600 GPU
  crossings vs ~101 kernels × ~2600 crossings; the per-inference
  GPU work is enough to dominate over the wasm-cm crossing floor
  in the TVM lane, where in the ORT lane the smaller MobileNetV2
  workload leaves the crossing floor as the top of the profile.

**Implication for the perf story.** The wasm+JSPI+wasm-cm+Dawn floor
that dominates the ORT lane is present in the TVM lane too — but
gets absorbed by a larger GPU-compute term. That's a workload-
dependent conclusion: a hypothetical smaller TVM model (e.g. VITS
encoder alone) would probably show a much larger cognition-vs-native
gap on the TVM lane, closer to the ORT-lane ratio.

**Update (2026-08-13) — TVMjs baseline (§8.6) partially reverses the
"opposite" framing.** The above bullets are correct for the *native*
comparison (cognition beats native TVM CPU 4-8× because the CPU
path lacks a fast GPU option). But once we compare against the JS
ecosystem's own WebGPU-TVM runtime (TVMjs / `@mlc-ai/web-runtime`),
cognition **loses** by 3.3-4.6× on steady-state per-inference (§8.6.2).
Two things reconcile the apparent contradiction:

- The TVM lane's TAX vs JS baseline (3.3-4.6×) is still an order of
  magnitude smaller than the ORT lane's ~50× tax vs ORT Web (§7.2.2),
  because the per-inference GPU work is 10× larger on VITS decoder
  than on MobileNetV2 — the wasm-cm marshal floor divides into a
  bigger denominator.
- The native-CPU comparison in §8.2 remains valid for the CPU-only
  deployment case; TVMjs is only reachable when the target has a
  WebGPU device. On CPU-only hardware, cognition's WebGPU-hybrid
  path via wasm-cm is still 4-8× faster than the tuned native CPU
  path — that ratio is unchanged.

The complete honest story: cognition's TVM adopt path is 4-8× faster
than native TVM CPU AND 3-5× slower than TVMjs on the same WebGPU
device. The winning lane depends on which baseline is the deployment
alternative — a Node backend has TVMjs available; a browser plugin
running in a sandbox where a JS-only TVM runtime is not deployable
(the shape cognition's wasm-cm adopt targets) does not.

### 8.4 TVM Metal codegen bug — do not use for VITS decoder benchmarking

TVM 0.25's Metal codegen produces uncorrelated output for the
nano VITS decoder graph. Confirmed on two axes:

- **Sine input** (`wasi-nn-vits-smoke::build_z_p`) vs cognition's
  `vits-reference-waveform.f32`: cosine=0.0141, max_abs=0.103, SNR=
  -5.16 dB. Waveform is essentially noise.
- **Random_normal(seed=13004) input** (from fork's
  `test/decoder_webgpu_out/z_p.bin`) vs the fork's LLVM oracle at
  `test/decoder_webgpu_out/oracle_waveform.bin`: cosine=-0.0535,
  max_abs=0.248. Uncorrelated.

The fork's LLVM oracle at that path IS byte-exact matched by the
pre-tuned decoder.so on the same inputs (cosine=1.0000014, max_abs=
6.31e-7, SNR=102 dB), so the ONNX → Relax → LLVM path is correct.
Only the Metal codegen path diverges — most likely the
ConvTranspose kernel lowering (WGSL codegen path has documented
issues per
[`tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md);
Metal codegen may share the same class of issue).

Warm timing for reference (broken output but measured):
- Metal compile: 34.9 s (first pass); cold call: 2.87 s; warm iters:
  69.4 – 71.9 ms median 70.28 ms (5 iters, load 78.87)

If the Metal codegen were correct, this would be an extraordinary
number — a **~11.5× speedup vs cognition adopt**. But it isn't
correct, so it doesn't count. Filed for future investigation as
follow-up in §8.5.

### 8.5 Follow-ups the TVM baseline identifies

1. **File TVM Metal-codegen-bug repro upstream.** Minimal repro:
   `nano/decoder.onnx` (nano VITS ONNX, ~12 MB), pinned shapes
   `z_p=[1,128,1024] y_mask=[1,1,1024]`, compile via
   `tvm.compile(mod, Target("metal", host="llvm"))`, invoke via
   Relax VM, diff against LLVM native-oracle path. Byte-exact
   match on LLVM, uncorrelated on Metal. Save the two waveforms
   and delta as an attachment. Not on cognition's critical path
   (native TVM Metal is not a shipped baseline lane) but
   valuable-to-upstream since it's a genuine codegen defect.
   [**LANDED**](tvm-025-metal-codegen-bug-repro.md) — repro reproduced
   over 5 fresh compiles, output is **non-deterministic across
   compiles of the same IR** (cosine 0.014 – 0.114 vs LLVM oracle,
   never correct). Standalone ConvTranspose1D counterexample rules
   out the simplest single-op hypothesis. Upstream report body is
   ready-to-copy; decision to publicly file the ONNX is deferred to
   the model-licensing owner.
   **Refined 2026-08-14** ([`docs/tvm-metal-codegen-bug-repro/`](tvm-metal-codegen-bug-repro/README.md))
   with (a) a **174-node minimum subgraph** extracted via
   `onnx.utils.extract_model` — the shallowest prefix of the decoder
   that reproduces the divergence in a fresh Python subprocess
   (Metal cosine=0.802 vs LLVM 1.000000, byte-exact deterministic
   across N=5 fresh procs); (b) reclassification of the previously
   reported "compile-time non-determinism" as **in-process state
   carryover** — a strictly smaller 170-node subgraph produces
   correct Metal output on the first compile in a fresh process, then
   deterministically wrong output on subsequent Metal compiles within
   the same process; (c) a fresh-vs-full bisection table showing the
   bug appears at a WaveNet-style gated `Conv → Slice → Sigmoid ×
   Tanh → Conv` at the 4th stacked flow block (the same op pattern in
   any of the 3 preceding blocks agrees Metal ↔ LLVM byte-exactly),
   ruling out both single-op ConvTranspose1D (already known) and the
   gated-activation pattern in isolation. Impact estimate: if the
   Metal bug were fixed and cognition could quote a TVM-Metal native
   baseline, §8.2's "cognition adopt is 1.5-3.0× faster than native
   TVM CPU" story would flip to "**native TVM Metal is ~11× faster
   than cognition adopt**" on the same decoder (~70 ms Metal warm
   inference vs cognition's 805 ms) — a material correction to §8's
   cross-provider narrative that the fix would enable.
   **Filed upstream 2026-08-18** at
   [`apache/tvm#20157`](https://github.com/apache/tvm/issues/20157)
   using a synthetic-N(0, 0.1)-weight variant of the 174-node
   subgraph that reproduces the divergence at cosine=**0.7556** vs
   LLVM (max_abs_delta 4.05, RMS(delta)=76% of oracle RMS), byte-exact
   deterministic across 8+ fresh subprocesses. Companion repo
   [`zacharywhitley/tvm-metal-codegen-bug-repro`](https://github.com/zacharywhitley/tvm-metal-codegen-bug-repro)
   hosts the ONNX + LLVM oracle + `repro.py`; trained-weight
   originals stay cognition-internal. Landing summary in
   [`docs/tvm-metal-upstream-filed.md`](tvm-metal-upstream-filed.md).
2. **Second baseline pass at matched load-avg.** The 2408 ms median
   was captured at load 81.5 while cognition's 805 ms baseline was
   at load 11.76 — a ~7× load-avg gap. A follow-up pass at load
   12 would tighten the §8.2 ratio range from 1.5-3.0× to a single
   number ±10%.
3. **Add in-process warm mode to cognition's wasi:nn TVM smoke
   driver.** Same follow-up as §7.4 item 1 — extending
   `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs` to hold the
   graph across N iterations and report cold-of-subprocess vs
   warm-inference-median separately would let the §8.2 ratio be
   computed against a warm-vs-warm baseline instead of
   warm-vs-first-of-subprocess.
4. **Consider TVM Vulkan via MoltenVK on Apple Silicon.** The
   Vulkan-through-MoltenVK path is TVM's other GPU option that
   might work for this decoder (bypasses the Metal codegen bug
   above). Not currently in the Homebrew/pip TVM wheel; would
   require a full-source TVM build. If it works and matches
   cognition's WebGPU output within tolerance, that would give
   a real second native-GPU number for the ratio — potentially
   revealing that cognition's ~800 ms is close to the native-GPU
   floor for this workload rather than paying a large stack tax.
   **Attempted 2026-08-13 as part of §8.5 item 1**: the
   `apache-tvm==0.25.0.post1` pip wheel does **not** include
   `target.build.vulkan` (compiling anything to `Target("vulkan")`
   raises `Cannot find global function target.build.vulkan`),
   and `molten-vk` was not installed on the host. Testing this
   lane would require both a from-source TVM build with
   `USE_VULKAN=ON` and a `brew install molten-vk` + Vulkan loader.
   Deferred — bounded next-step, but out of scope for the bug-
   repro pass.
   **Partially superseded 2026-08-13 by §8.6 TVMjs baseline** — TVMjs
   drives the same WGSL-codegen kernels via `webgpu@0.4.0` at
   85 ms warm median, so we now have a real GPU-side number to
   compare against without needing Vulkan/MoltenVK. That number
   shows cognition's wasm+JSPI+wasm-cm stack costs 3.3-4.6× above
   the GPU-driver floor, not "cognition IS the GPU floor" — so the
   Vulkan pass would confirm the finding but not change its shape.
5. **TVMjs JS-baseline landed (2026-08-13).** [`§8.6`](#86-tvmjs--the-js-equivalent-baseline-completing-the-matrix)
   completed the JS-equivalent matrix started by §7's ORT Web row.
   Same webgpu-native binding, matched methodology (subproc + in-process
   warm), correctness gates PASS on 40/40 iters. Result: cognition
   is 3.3-4.6× slower than TVMjs per steady inference, 5.5× slower
   on session_load (with the eager encoder+decoder-load caveat).
   Scripts + logs in `scratchpad/tvmjs-bench/` — see §8.7.

### 8.6 TVMjs — the JS-equivalent baseline (completing the matrix)

§8.1 covers the native-TVM baseline. This subsection adds the
**JS-runtime baseline** parallel to §7's ORT Web row — Apache TVM's
own JavaScript runtime (`@mlc-ai/web-runtime` 0.26.0-dev0, the
maintained fork of the historical `tvmjs` package). Answers "how
does cognition's wasm+JSPI+wasm-cm+Dawn stack compare to the JS
ecosystem's own WebGPU-backed TVM runtime on the exact same model?"

Both runtimes ultimately drive the same WebGPU device — TVMjs uses
the `webgpu` npm package (webgpu-native / Dawn / Metal), which is the
**identical** package cognition consumes via `web/node_modules/webgpu`
(verified `webgpu@^0.4.0` in both `package.json`s). So the GPU driver
side is byte-identical; the gap here is purely runtime-shell
overhead: cognition's wasm+JSPI+wasm-cm marshal path vs TVMjs's
direct JS→emscripten→wgpu path.

#### 8.6.1 The TVMjs baseline

Measurement captured 2026-08-13 at 1-min load 55-119 (peer
VTK-wasi-p2 workload elevated — see load-caveat below). Full
`BENCH:`/`SUMMARY:` lines archived in
`scratchpad/tvmjs-bench/{subproc_10x.log,inproc_3x10.log}`.

| Baseline | Runtime | subprocess-per-iter *(matches cognition's discipline)* | in-process warm *(industry deployment pattern)* | Load-avg | Correctness |
|---|---|---|---|---|---|
| **TVMjs WebGPU (Node)** | `@mlc-ai/web-runtime` 0.26.0-dev0 (Apache TVM JS/WebGPU runtime, current maintained fork of `tvmjs`) | wall median **1510.8 ms** / min **964.2 ms** (10 iters); session_load median **179 ms** / min **113 ms**; first-of-subprocess inference median **1332.7 ms** / min **843.1 ms** (includes WGSL first-run compile) | steady_median **85 ms** (median of 3 subprocesses × 9 warm iters = 27 samples; range 78-87 ms across the three subproc medians) / steady_min **77.8 ms**; session_load median **114 ms**; first-of-process (WGSL compile) median **851 ms** | 55.6 (1m) subproc / 64.1 (1m) inproc | cosine=**0.99999947**, max_abs_delta=**0.00503**, SNR=**59.76 dB** on all 30 in-process iters + all 10 subproc iters (byte-identical to cognition's `d8e3a20e…` MD5 tail-flake branch — 40/40 iters, 0 drift) |

Reads:

- **session_load** ~114-179 ms — TVMjs parses one self-contained
  wasm bundle (~21.7 MB) + inits WebGPU + creates the Relax VM.
  Cognition's split-methodology `session_load_ms` is 627 ms (§8.1
  row of §1 table) — dominated by cognition's **eager encoder + decoder**
  load per M16.9.2, versus TVMjs loading the decoder alone. A more
  apples-to-apples read (decoder-only session load in cognition)
  would need a follow-up cognition-side mode; today's honest ratio
  is 5.5× (cognition slower on session_load) with the caveat that
  cognition loads 2 modules to TVMjs's 1.
- **first-of-process** ~851 ms — TVMjs pays a large WGSL kernel
  first-compile tail (~750 ms above steady). Cognition's
  `steady_first_ms` is 330 ms — only ~35 ms above its 297 ms steady
  median. Cognition's tvm-rt-wasm shell precompiles WGSL kernels
  during `graph::load`; TVMjs does lazy kernel compile on first
  invocation. **Cognition's session-load absorbs work TVMjs defers
  to first-inference.** Together they land at approximately the same
  first-shot wall (cognition ~957 ms, TVMjs ~1030 ms combining
  session_load + first_ms).
- **steady_median** 85 ms — TVMjs's per-inference cost once WGSL
  kernels are cached. Same WebGPU device, same 200-kernel graph,
  same ~2600 GPU crossings.

#### 8.6.2 Cognition adopt vs TVMjs — the ratio

Same shape as §8.2's native-TVM ratio, computed against the same
cognition post-split-methodology numbers.

**Cognition's number to compare against:** post-split-methodology
`session_load_ms` 627 ms + `steady_inference_ms_median` 297 ms
(2026-08-13 at load 13.8, from
[`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md)
"Split methodology" section and §8.2 above).

**Steady-state ratio table:**

| Reading | TVMjs | Cognition adopt `steady_inference_ms` | Ratio (cognition slower by) |
|---|---:|---:|---:|
| Raw, load-uncorrected — median | 85 ms @ load 64 | 297 ms @ load 13.8 | **3.5×** |
| Raw, load-uncorrected — min | 78 ms @ load 64 | 259 ms @ load 13.8 | **3.3×** |
| Load-corrected lower bound (TVMjs at load 12 — conservative flat, WebGPU largely GPU-bound so multiplier small) | ~85 ms | 297 ms | **3.5×** |
| Load-corrected upper bound (TVMjs at load 12 — assume 1.3× JS runtime load multiplier from 64 → 12) | ~65 ms | 297 ms | **4.6×** |

**Session-load ratio (with the eager-encoder-load caveat):**

| Reading | TVMjs | Cognition adopt `session_load_ms` | Ratio (cognition slower by) |
|---|---:|---:|---:|
| Raw session_load median | 114 ms | 627 ms | **5.5×** *(cognition loads encoder+decoder eagerly; TVMjs decoder-only)* |

**Directional conclusion.** Cognition's TVM adopt is **3.3-4.6×
slower per-inference than TVMjs** on the same model bytes, same GPU
driver, on Apple Silicon. This is a **material gap** and reverses
§8.2's "cognition beats native TVM CPU by 4-8×" story: cognition
wins vs native-CPU because the CPU path lacks a fast GPU option
(§8.3), but the **JS ecosystem's own WebGPU-TVM path is 3-5× faster
per steady inference** than cognition's wasm+JSPI+wasm-cm+Dawn
stack — because it skips the wasm-cm marshal and JSPI unwind on
every WebGPU crossing.

**Wall (single-shot cold) is close** — cognition ~957 ms vs TVMjs
~1030 ms (session+first_inference). Cognition's shell absorbs WGSL
compile into session_load; TVMjs defers it to first inference. If
the target workload is one inference per subprocess (no session
reuse), the two are approximately equivalent. If the target workload
runs many inferences per session (a browser page synthesizing
multiple utterances, a Node backend), TVMjs's 3-5× steady advantage
dominates.

**Cross-provider context — TVM lane now mirrors the ORT lane's
finding.** §7.3 sized ORT adopt's tax vs ORT Web WebGPU at ~50×
under matched steady-state methodology (§7.2.2 with post-split
numbers). The TVM lane's tax vs TVMjs lands at 3.3-4.6× — an order
of magnitude smaller than the ORT lane's ratio. Two things drive
that smaller ratio:

1. **Per-inference GPU work is larger** on VITS decoder (~200
   kernels, ~2600 crossings, ~85 ms of raw GPU compute) than on
   MobileNetV2 (~101 kernels, ~2600 crossings, ~7.6 ms of raw
   GPU compute). The wasm-cm marshal floor is per-crossing, so
   the same absolute floor divides into a bigger denominator on
   the TVM lane.
2. **TVM's WGSL kernel dispatch pattern** has fewer host-side
   pack/unpack operations per crossing than ORT's jsep-bridge
   pattern (jsep needs to serialize/reify multiple typed-array
   views per compute; TVM's Relax VM emits direct dispatch calls).

Both hypotheses would need CPU profiling on both lanes at the
per-crossing granularity to confirm; both are consistent with the
attribution in
[`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md)
top-9 (51% `(program)` native GPU + ~35% wasm-cm/JSPI/SHA-256 floor
on the TVM lane).

#### 8.6.3 Load-avg caveat

TVMjs measurements were captured at load 55-119; cognition's split
baseline at load 13.8. Per `perf-mitigation-plan.md` top-of-doc
"~25× at load 30-50" note, load-inflation is meaningful — but a
JS-only runtime is less sensitive than the wasm+JSPI stack to V8
scheduler contention (no JSPI stack unwinds per WebGPU crossing;
the same observation §7.1 makes for ORT Web). At matched load 12,
TVMjs would be somewhere in the 65-85 ms band, tightening the ratio
to **3.5-4.6× cognition-slower** rather than exactly 3.5×.

The wall_ms distributions confirm this asymmetry: at load 111-119
(the noisier subproc pass), TVMjs's steady inference held at 82-99 ms
per iter — a ~15% inflation from the load 64 baseline — while
cognition's wasm+JSPI stack was documented at 3.6× inflation from
load 22 → 100 on the ORT lane (§7.1 second sample). Directionally
cognition's stack loses less headroom under load-normalization
than TVMjs gains, so the tight-load ratio is a lower bound.

#### 8.6.4 What TVMjs uses under the hood

Verified alignment with cognition:

- **WebGPU binding:** TVMjs's Node driver hoists `webgpu.globals`
  onto `globalThis` before importing `@mlc-ai/web-runtime`, exactly
  the same pattern §7's ORT Web driver uses. The `webgpu` npm
  package (`webgpu@0.4.0`) exposes both `create` and `globals`,
  wrapping Dawn's `dawn.node` binary (`darwin-universal.dawn.node`).
  Cognition's `web/package.json` pins the same `webgpu@^0.4.0` —
  **byte-identical Dawn/Metal binding on both lanes.**
- **WASI polyfill:** TVMjs's compiled bundle depends on emscripten's
  WASI shim; the runtime's `createPolyfillWASI()` provides it. No
  Node native `wasi` module needed (parity with cognition, which
  runs its wasm-cm in a wasmtime-embedder that also does not need
  system WASI).
- **wasm bundle format:** TVMjs consumes a single self-contained
  `.wasm` produced by `tvm.contrib.tvmjs.create_tvmjs_wasm`, which
  links the compiled `.o` (from `Target("webgpu", host="wasm32-unknown-unknown-wasm")`)
  with prebuilt `wasm_runtime.bc + tvmjs_support.bc + webgpu_runtime.bc`
  via `emcc`. This is a **different packaging** than cognition's
  `.tar` bundle (wasm32-wasi `.o` pair for the tvm-rt-wasm C runtime).
  Same underlying WGSL kernel blob + Relax VM bytecode, different
  runtime shell.

### 8.7 Provenance

- **Fixtures:** `~/git/inflect-tts/inference-nodejs/models/nano/decoder.onnx`
  (12.5 MB, nano VITS decoder ONNX, source model for cognition's
  own `nano-tvm` compile artifact); pre-tuned artifact at
  `~/git/cognition-models/inflect-tvm/nano/arm64-apple-darwin/decoder.so`
  (13 MB, `tvm_version=0.25.0.post1`, LLVM arm64-apple-darwin24.5.0,
  300-trial evolutionary xgb tuning per
  `nano-tvm-tp16/.tune-cache/decoder`). Sine z_p + all-ones y_mask
  generated in-Python (native baseline) and in-JS (TVMjs baseline)
  matching `wasi-nn-vits-smoke::build_z_p` byte layout exactly
  (row-major `[1, 128, 1024]` fp32, `sin(2π · (ch·3 + f) / 128) · 0.5`).
- **Reference waveform:** `web/test/fixtures/vits-reference-waveform.f32`
  (262 144 f32 samples = 256 hop × 1024 frames × 4 bytes = 1 MB,
  captured from cognition's wasi-nn-tvm-webgpu-hybrid stack on the
  same sine input per the sidecar `.json`'s `generated_from` block).
  Correctness tolerance: cosine ≥ 0.9999, max_abs_delta ≤ 1e-2,
  SNR ≥ 40 dB — same gate cognition's own bench applies.
- **Environment (native):** Python 3.13 + `apache-tvm==0.25.0.post1`
  (pip-installed wheel — LLVM+Metal codegen enabled; Vulkan/CUDA
  disabled). `onnx==1.16.x`, `onnxsim`. macOS 15.5, arm64,
  Apple Silicon 12 cores. Same host as §7's ORT native baseline
  (both benches use `os.getloadavg()` for the stamp, both drop the
  same peer VTK-wasi-p2 background workload into the 1-min window).
- **Environment (TVMjs):** Node v26.5.0, `@mlc-ai/web-runtime@0.26.0-dev0`
  (npm-installed as a scratchpad devDependency —
  `scratchpad/tvmjs-bench/node_modules/@mlc-ai/web-runtime`; NOT
  installed to cognition's own node_modules), `webgpu@0.4.0`
  (webgpu-native / Dawn / Metal — same package cognition pins in
  `web/package.json`). Apache TVM 0.25.0 source cloned to
  `scratchpad/apache-tvm-src` (with `3rdparty/tvm-ffi` +
  `3rdparty/compiler-rt` submodules) to build the tvmjs wasm-runtime
  BC files (`web/dist/wasm/{wasm_runtime.bc,tvmjs_support.bc,webgpu_runtime.bc}`)
  that `tvm.contrib.tvmjs.create_tvmjs_wasm` needs — the pip wheel
  ships the `.py` helpers and `emcc/*.cc` sources but not the built
  `.bc` files. Homebrew `emcc` (Emscripten 6.0.4-git).
- **Bench scripts:** `bench_native_tvm_prebuilt.py` (pre-tuned .so
  Python driver — the shipped baseline row's source) and
  `bench_native_tvm_vits.py` (ONNX → freshly compiled Relax path
  — the LLVM-untuned and Metal-codegen negative results in §8.1);
  `sanity_native_vs_oracle.py` (cross-check native vs fork LLVM
  oracle); `compile_decoder_tvmjs.py` (ONNX → tvmjs wasm bundle
  driver — produces `decoder-tvmjs.wasm` 21.7 MB via
  `Target("webgpu", host="wasm32-unknown-unknown-wasm")` +
  `create_tvmjs_wasm`); `bench-tvmjs-iter.mjs` (single-iteration
  Node driver — subproc / inproc modes selected via
  `INFLECT_TVMJS_MODE`). Live in scratchpad only — not committed to
  cognition, same discipline as §7's ORT baseline scripts. Full
  BENCH: / SUMMARY: lines archived in scratchpad log files
  (`pretuned_sine_10x.log`, `metal_bench.log`, `sanity_metal_fork.log`,
  `subproc_10x.log`, `inproc_3x10.log`).


