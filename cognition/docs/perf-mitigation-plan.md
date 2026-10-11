# Perf mitigation plan — wasmos-browser + TVM boundary overhead

**Date:** 2026-08-10, top-of-doc reframe 2026-08-11.
**Status:** Doc-only. Not tied to a specific milestone.
**Scope:** Unified follow-on from two independent boundary-overhead
investigations (wasmos-browser side + TVM crossings-per-inference
side). Enumerates every candidate mitigation across both, prioritises
them by reward-per-cost, and defines measurement discipline for each
phase.

---

## Current baselines (as of 2026-08-12, post-Option-B clean re-measure; load-inflated 41-131 during measurement)

Post-mitigation reality. Both lanes now sit **1–2 orders of
magnitude below their pre-mitigation wall.** Every prior "~33 s TVM"
or "~62-104 s ORT" claim in §§0-11 is historical (see "Note on
historical baselines" below) unless explicitly re-dated.

**Cross-provider view.** This table is the same-lane authoritative
baseline. For the cross-lane side-by-side view (TVM vs ORT vs
ExecuTorch, with the mandatory model / stack / load-avg
comparability caveats), see
[`cross-provider-shootout.md`](cross-provider-shootout.md).

| Path | Cold wall (one-shot) | Steady wall | Cold inference | Steady inference | Correctness gate |
|---|---:|---:|---:|---:|---|
| TVM adopt VITS decoder (`wasi-nn-tvm-webgpu-hybrid`) *(pre-Option-B baseline, historical)* | ~1018 ms | ~980 ms | ~811 ms | ~760 ms | cosine ≥ 0.9999 + `max_abs_delta` ≤ 1e-2 (~2× headroom over observed 5.03e-3 flake) + SNR ≥ 40 dB vs reference waveform; MD5 advisory (bimodal per M14.6e tail flake) |
| TVM adopt VITS decoder *(post-Option-B, 2026-08-12 Pass 3 dip-window)* | ~1012 ms | ~991 ms | ~742 ms | **~761 ms** | same gates, all passed on 30/30 iters |
| ORT adopt MobileNetV2 (`wasi-nn-ort-webgpu`) *(pre-Option-B baseline, historical)* | ~2.6 s | ~2.1 s | ~2.5 s | ~1.94 s | argmax == 470, argmax_value == 15205.5 |
| ORT adopt MobileNetV2 *(post-Option-B, 2026-08-12, load-inflated 41-92)* | Pass 1 min 731 ms; median-of-medians 1484 ms | ~1484 ms | Pass 1 cold 862 ms | **~1079 ms** median-of-medians; Pass 1 min 497 ms (load-dip floor) | argmax == 470, argmax_value == 15205.5 (30/30 iters) |
| ExecuTorch MobileNetV2 CPU (XNNPACK) **native-rust** (`bench-wasi-nn-executorch-cpu.sh --legs=cpu`) | — | — | — | ~4.48 ms (warm median, N=20) | argmax == 904 |
| ExecuTorch MobileNetV2 GPU (CoreML) **native-rust** (`bench-wasi-nn-executorch-cpu.sh --legs=gpu`) | — | — | — | ~0.47 ms (warm median, N=20) | argmax == 904 |
| ExecuTorch MobileNetV2 **adopt (wasm+JSPI)** (`bench-wasi-nn-executorch-adopt.sh`) | **pending #301** | **pending** | **pending** | **pending** | **pending** |

**ExecuTorch rows — native-rust bench, NOT directly comparable to
TVM/ORT wasm+JSPI adopt rows above.** The two ExecuTorch rows above
exercise `executorch-rs` directly with no wasm boundary and no JSPI
trampoline, so their per-inference floor is at the raw runtime cost
(XNNPACK CPU kernels or CoreML GPU delegate) rather than at the
adopt-crossing floor that dominates the TVM/ORT rows. Reading the
0.47 ms CoreML number against the ~1.94 ms ORT steady inference
would double-count what the adopt path pays that native rust does
not. Peer commit `5170bef` (`feat(executorch): v0.2 bench + smoke —
first working end-to-end inference`) landed the bench + smoke
harness; 20 warm iterations on Apple Silicon per leg. See
[`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
§5.3 (local verify recipe) and §7 (test plan) for the fixture/build
prerequisites, and the same doc top for context on the ExecuTorch
primitive family. The **adopt** row is pending peer PR #301
(`crates/executorch-native-host/`), which lands the
wasi-nn-executorch adopt path and a matched-methodology
`bench-wasi-nn-executorch-adopt.sh`; once it ships, the pending row
is populated with numbers directly comparable to the TVM/ORT rows.

Baseline provenance (all measurements on Apple arm64 / Node 26.5,
subprocess-per-iteration bench discipline):

- **TVM row:** low-load numbers from
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §3.1 (5-iteration median at load-avg ~5, uninstrumented,
  `scripts/bench-wasi-nn-tvm-webgpu.sh`). Anchored at commit
  `47dc9cf` (docs — instrumented pass reverted; vendor submodule ref
  stays at `b62615b`). **Re-confirmed 2026-08-11 late afternoon on
  the post-fix tree (vendor submodule @`89e1606`) — see
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §13 for the reconciliation pass that resolved the §3.1 BATCH-TVM
  "4886 ms gate-OFF" discrepancy to load contamination.** 3-iteration
  median at 1-min load-avg 6.00 (5-min 13.41, 15-min 31.98 — recent
  peer-executorch-build residue on the 5m/15m averages, but the
  in-window 1m was well within the historical low-load band):
  wall_median 1018.4 ms, inference_median 811.7 ms, warm_wall_med
  1019.3 ms, cosine 0.99999947 across all iterations. Same MD5 as
  historical baseline (`d8e3a20e…`, the M14.6e tail-flake stable
  branch). Confirms neither `89e1606` (WGPU_MemoryFree fix, bounded
  to `batch.active`) nor any other change since `b62615b` regresses
  the gate-OFF baseline. **Re-re-confirmed 2026-08-11 (later) on the
  default-ON tree (vendor submodule @`cb1ecba`):** 3 alternating
  5-run passes at load-avg 6-13, default (BATCH-TVM ON) wall_med
  1051 ms vs force-OFF (`BATCH_TVM_ENABLE=0`) wall_med 1029 ms. Delta
  is noise-bounded; the ~985 ms band above remains the operative
  baseline for both configs. BATCH-TVM ships default-ON per §3.1
  promotion block. Same tail-flake MD5 pattern.
- **ORT row:** post-FS-READ-CHUNK-SIZE numbers from
  [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  §FS-READ-CHUNK-SIZE ("Measured outcome (2026-08-10 late)"), 3-run
  median (argmax=470 held across all 6 runs,
  `scripts/bench-wasi-nn-ort-webgpu.sh`, wasi-rs
  `perf/file-read-chunk-1m` branch consumed via
  `dist/wasi_p2_io.component.wasm`). Anchored at commit `33d02d9`.

**Load-avg normalization is load-bearing.** Under sustained
load-avg 30-50 (matching prior investigation era), the same
uninstrumented TVM baseline measures ~3-5 s wall — the constants
copy loop pays ~25× more per crossing when V8's task scheduler
contends with other processes (see
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
§3.3). Any mitigation claim ("wall improved by X ms") is
uninterpretable without the load-avg it was measured at. **Report
`uptime` load-avg with every bench summary.** The cheap pattern is
to prefix a bench with `uptime | tee -a bench-log` so the reading
lands in the same file as the numbers.

**Historical scale of the mitigation arc:**

| Path | Original (pre-mitigation) | Current (post-mitigation) | Reduction |
|---|---:|---:|---:|
| TVM adopt wall (median) | ~37 s | ~985 ms | ~37× |
| ORT adopt wall (steady) | ~62 s | ~2.1 s | ~30× |
| ORT adopt wall (cold) | ~104 s | ~2.6 s | ~40× |

The 30-40× collapse is compound: FS-READ-U8-VIEW + skip-tar closed
the TVM `fs-read` giant, PIPELINE-BATCH nudged the residual, H1
runtime-guest + ADR-017 trampoline-inline reduced per-crossing
floor, FS-READ-CHUNK-SIZE + GRAPH-LOAD-BYTES-VIEW-SEAM closed the
ORT graph-load giant. See "Mitigation status ledger" for the full
audit trail.

---

## Mitigation status ledger

Every mitigation named in §§2, 9, 10, 11 with its shipped/rejected
status and the anchoring commit. `wasm-cm` / `wit-js-bindgen` /
`wasi-rs` refs are upstream; unqualified hashes are `cognition`.

**Shipped (order of landing):**

| ID | Repo | Commit(s) | Wall save (as measured) | Notes |
|---|---|---|---:|---|
| FS-READ-U8-VIEW | cognition | `bd6845b` | ~15.7 s (37 → 21.3 s alone) | JS `TAG_LIST_U8_VIEW` fast path for `fs-read` handler |
| SKIP-TAR (wasi-nn-tvm-component) | cognition | `0585956` + `10bfa99` (File::open fix) | combined with U8-VIEW: 37 → 5.6 s | discards `.so` tar bytes that Layer-1 primitive throws away |
| SKIP-TAR (inference-provider-tvm siblings) | cognition | `0d1eac9` | additive | same shape at sibling callsites |
| U8-VIEW sweep (4 callsites) | cognition | `af4502e` | see FS-READ-U8-VIEW | extends fast path to random-get-bytes + tensor + webgpu handlers |
| H1 runtime-guest ship | wasm-cm | `41c6b05` → `8c724cb` (cognition vendor) | matched estimate | producer for TAG_LIST_U8_VIEW; opt-in via `trampoline-inline` feature |
| ADR-017 TRAMPOLINE-INLINE PC-1 | wasm-cm `16c418a` + `8c724cb`, wit-js-bindgen `714f216`, cognition `11b0733` | ~0 measurable on TVM | ORT bench blocked at land-time; ORT save unmeasured but predicted ≪ 1 ms |
| PIPELINE-BATCH (compute-pipelines-async) | browser-wit `1d9b01f`, tvm-rt-wasm `b62615b`, cognition `acf994f` | tepid: -233 ms floor, median inside noise | 75 → 1 pipeline crossings on TVM decoder VMCreate |
| POOL-TVM (AllocDataSpace pool) | tegmentum/tvm-rt-wasm (fork `11fb531`, later `f373716`) | 0 on cold one-shot bench | prerequisite for bind-group caching |
| STDIO regression fix + queue-write-buffer sibling | cognition | `56d0cab` | unmasks correctness; not a perf save | Uint8Array preserving handler + coerceListU8 helper |
| Runtime-guest vendor manifest + copy-runtime-assets | cognition | `802d72a` | operational | fresh checkouts re-vendor via manifest |
| Stale-variant srcsha guard | cognition | `c102ca2` | operational | refuses to bench a stale hybrid variant |
| Correctness plumbing (cosine + max_abs_delta) | cognition | `c7f95df` + `2ee33fa` + `b617c46` | bench-hygiene | replaces MD5 gate; symmetric ORT argmax gate |
| Bench correctness gate MD5 → advisory | cognition | fits with above | bench-hygiene | MD5 logged, not asserted |
| FS-READ-CHUNK-SIZE (8 KiB → 1 MiB) | wasi-rs `a6bd241` + `10226d9`, cognition `33d02d9` | -508 ms inference (~20% on re-baselined ORT) | 1792 → 14 crossings on 14 MB `.ort` |
| GRAPH-LOAD-BYTES-VIEW-SEAM marshal fast path | wasm-cm `507d063`, cognition `b015ba1` | ~2-3 s (ADR-018 partial: memcpy fast path landed; ComponentValue::Bytes variant deferred) | attacks the 6.8 s smoke→satisfier cross for `list<u8>` |
| GRAPH-LOAD-BYTES-VIEW-SEAM Option B (ComponentValue::Bytes) | wasm-cm `af8c53e` (pushed origin/main), cognition `26b5ac9` (Option B landing) + `e7b7a6b` (vendor SHA `e23307c1…`) | **Clean re-measure 2026-08-12 evening:** ORT adopt warm median 1907 ms → 1079 ms median-of-medians across 3× 10-iter passes (**-828 ms, -43%** at load-inflated 41-92); Pass 1 min 497 ms in a load-dip (**-1411 ms, -74%**). TVM adopt warm median 812 ms → Pass 3 dip window 761 ms (**-51 ms, -6%** — Pass 3 iters 1-6 held 733-760 ms; Passes 1/2 medians 1663-1722 ms reflect load 131-131 multiplier). Prediction was 400-900 ms; MEASURED save exceeds top end at dip window; median-of-medians lands inside the band even under noisy neighbour. **G16 pass:** argmax=470 on 30/30 ORT iters; TVM cosine ≥ 0.99999947, SNR ≥ 59.77 dB on 30/30 iters (both MD5 branches perceptually equivalent). **G7 pass:** post-ship symbolicated re-attribution ([`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md) §"Post-Option-B re-attribution") shows the marshal/codec/drop triad collapsed from 55.4% → ~1% (~55× collapse); the projected 55% × 1907 ms = ~1050 ms save reconciles with the measured 828 ms wall delta inside 15%. Prior post-ship notes (1211 ms 5-iter warm median at load 45-64; 423 ms 3-iter first pass) are historical — the 30-iter clean pass supersedes them. | Follow-on to Option A. Adds a flat `ComponentValue::Bytes(Vec<u8>)` variant so `load_list_dyn`, `store_value_at_dyn`, `encode_value`, `decode_value` and the implicit `drop_glue<ComponentValue>` skip the per-byte enum boxing. Wire ABI unchanged (TAG_LIST_U8_VIEW=25 stays byte-identical). |
| ORT bench unblock (tester export + terminal-null-shim + compose + driver + shell) | cognition | `95ac3e5` + `d85c275` + `365523b` + `b48786e`, and `168e175` for NUM_FUNCS/router-name fix | enables the bench itself | wasi-nn-ORT adopt bench now exists end-to-end |
| GUEST-CONSTANTS-BULK-UPLOAD | tegmentum/tvm-rt-wasm `0e74392` + `4f7dfdc`, cognition (env-var passthrough for the shipped gate) | -660 ms median at load-avg 42-95 (verified); +49 ms warm-median regression at load-avg 7-10 (re-verified with fixed passthrough); lifetime audit + BATCH-TVM interaction test verified clean (2026-08-11 evening) | ships gated OFF via `TVM_BULK_UPLOAD_ENABLE=1`; operational lever for known-high-load deployments; G16 audit closed with no hidden bug — see [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md) §10 + §11 + §12 + §14 |
| Adopt-router env-var passthrough (allowlisted) | cognition | (this landing) | bench-hygiene | `web/src/runtime/speech.js`: `env-count` / `env-get-at` handlers pass `TVM_*` / `BATCH_TVM*` / `RUST_LOG` / `BULK_UPLOAD_*` from `process.env` to the guest so `getenv`-gated runtime primitives can be flipped from the bench shell |
| COMPONENT-FROM-FILE-CACHE (wasmtime code cache) | browser-wit `browser-webgpu-host`, cognition `executorch-native-host` | (this landing) | ~613 ms → ~64 ms per cold subprocess on 15 MB composed wasm (13.8× on cache hit; measured at load-avg ~11-19, arm64-apple-darwin) | Opt-in via `--cache-dir PATH` CLI or `BROWSER_WEBGPU_HOST_CACHE_DIR` / `EXECUTORCH_NATIVE_HOST_CACHE_DIR` env; wraps wasmtime's built-in content-addressed code cache. Cache key is SHA(wasm) + hash(compile settings) via wasmtime's `HashedEngineCompileEnv` — a wasmtime upgrade or `Config` change invalidates entries automatically, no stale-code hazard. Off by default → byte-identical to pre-mitigation hosts. Attacks the ~613 ms `Component::from_file` cold-start that dominates cold subprocess-per-iteration wall for every wasmtime consumer (see `browser-webgpu-host/README.md` "Cold-start mitigation" section for the full measurement + invalidation notes). See `bench-wasi-nn-executorch-adopt.sh` for opt-in bench wiring: `EXECUTORCH_NATIVE_HOST_CACHE_DIR=$(mktemp -d) scripts/bench-wasi-nn-executorch-adopt.sh` reruns iter 2..N with a warm cache while iter 1 preserves the cold measurement. |
| R3-LOWER (MarshalPlan on canon-lower trampolines, B1.1-B1.4) | wasm-cm `165ad91` (helpers) + `277b5b5` (with_local wire) + `e89133d` (memfull wire) + `fb14902` (A/B externs); cognition (this landing) — vendored `5ebe500b2352…` (1540533 B, trampoline-inline) | **A/B measured 2026-08-13 at load-avg 14-75 (4 passes × 5 subproc × 10-iter steady-window):** ORT (MobileNetV2) `steady_inference_ms_median` **297.9 ms** plan-on vs **322.55 ms** plan-off = **-7.6% median** (mid-band of 5-15% prediction), min-of-mins -1.4% (neutral). TVM (VITS decoder) `steady_inference_ms_median` **269.55 ms** plan-on vs **263.35 ms** plan-off = **+2.4% median regression** (below the 3-10% prediction band; min-of-mins -2.5% within the band's lower edge). Contradictory per-pass results + load-band drift → noise-dominated at ambient load 15-75. **Below-band / noise-dominated verdict.** G13 verified: `plan_used_delta=69` per ORT subproc + `=34` per TVM subproc, deterministic across all 20 iters per config, plan hit rate 0.22% ORT / 0.31% TVM. **G16 pass:** ORT argmax=470 on 200/200 iters (both configs); TVM cosine ≥ 0.99999947 on 200/200 iters (both configs, both MD5 branches). See [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md) §5.5.1 for the ship report + G7 attribution. | **G7 mechanistic finding: plan coverage is the bottleneck, not plan speed.** Prediction band (5-15% ORT / 3-10% TVM) assumed "every browser:webgpu callback hits the plan path" (§5.5 of the interpreter plan). Empirically only 0.22-0.31% of trampolines are on the R3 covered surface (scalar/record/tuple/enum/flags/own/borrow/variant/option/result); 99.7-99.8% still walk the interpreter fallback. The plan wire itself is honest + correct — the shape coverage doesn't match cognition's WebGPU + wasi-nn hot path. Next R-step wins live in either (a) widening R3's covered-shape surface to include the `list<u32>` / `list<f32>` / `list<u8>` layouts browser:webgpu@0.8.0 uses, or (b) landing R4 fused lift-then-lower (already emitted by `wasmcm-adapter-gen::generate_fused_lift_adapter`; unwired in runtime — see the R-step ledger in the interpreter plan §2.4). Bench harness now exposes A/B knob via `INFLECT_MARSHAL_PLAN_DISABLED=1` + `RUN:` line carries `plan_used_delta` / `plan_fallback_delta` / `marshal_plan_enabled` fields so downstream aggregators can attribute post-R3-Lower deltas cleanly. |
| R3-LOWER + R4 + G7 + R4.N Phase 1 COMBINED (plan-coverage-widening arc) | wasm-cm `2ab76cd` on `perf/r4-g7-r4n-combined` (R4 memfull `0b2b474` + R4+G7 combined `6efc51c` + R4.N Phase 1 variant/option/result payload memfull); cognition (this landing) — vendored `0824e047d1a2…` (1552436 B, trampoline-inline) | **A/B measured 2026-08-13 at load-avg 17-25 (5 subproc × 2 configs, warm-mode bench):** ORT (MobileNetV2) `warm_inference_ms_median` **480.2 ms** plan-on vs **488.1 ms** plan-off = **-1.6% median / -5.3% min** (min-of-runs at the 5-15% prediction band edge). TVM (VITS decoder) `warm_inference_ms_median` **950.4 ms** plan-on vs **907.0 ms** plan-off = **+4.8% median / +1.1% min** (regression persists from R3-Lower B1.4 baseline; combined coverage lift did NOT flip it to a win). Wall deltas noise-dominated at load-avg 17-25 (>3× the ≤5 target; `sudo purge` unavailable). **Hit-rate lift is the unambiguous signal**: **89.9% ORT (2824/3141) and 80.6% TVM (1453/1802)** — 409× / 260× vs the R3-Lower B1.4 baseline, at or above the §5.5.3 prediction band (80-95% / 50-80%). **G13 verified:** deterministic per subprocess; `INFLECT_MARSHAL_PLAN_DISABLED=1` zeros `plan_used_delta` and shifts the exact same 2824/1453 crossings to `plan_fallback_delta`. **G16 pass:** ORT argmax=470 on 10/10 iters; TVM cosine ≥ 0.99999947 on 10/10 iters, `pass=true` on 10/10 (2 iters carried the known M13.7 GPU-schedule tail-flake, not a combined-plan regression). See [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md) §5.5.5 for the combined ship report. | **The R3-Lower coverage widening arc is now at its ceiling.** R4.N Phase 1's variant/option/result payload memfull acceptance lifted both providers into the "near-total" plan coverage band predicted at §5.5.3. Remaining fallback (10% ORT / 19% TVM) lives in R4.N Phase 2+ territory (`list<own<T>>`, `list<string>`, `list<list<_>>`). The TVM +2-5% wall regression that appeared at R3-Lower B1.4 baseline (§5.5.1) persists under combined coverage — consistent with the §5.5.3 hypothesis that TVM lane is GPU-latency-dominated, so a large coverage lift on a small per-crossing cost share produces a numerator dominated by GPU dispatch noise. Follow-on: (a) R4.N Phase 2 (`list<own<T>>` — WebGPU `queue.submit` frame-rate shape) to close residual on the WebGPU-heavy TVM lane; (b) controlled-load re-measurement at load-avg ≤ 5 with `sudo purge` + cold-of-day pre-flight to isolate TVM regression from GPU noise; (c) §6 Option E jco spike as the parallel wall-delta accelerator — combined R3-Lower is now the asymptote of the plan approach. |
| R4.N Phase 2 (`list<own<T>>` coverage extension) | wasm-cm `3399ff9` on `feat/r4n-phase-2-list-own` (extends `2ab76cd`); cognition (this landing) — vendored `e59ab4d376a1…` (1554512 B, trampoline-inline) | **N=1 verify pass 2026-08-14 (hit-rate delta + correctness only; wall-clock DEFERRED to next quiet-window pass per §5.5.5.1):** ORT `plan_used_delta` **2824 → 2925** (+101 crossings shifted from fallback to fast-path); `plan_fallback_delta` **317 → 216**; hit-rate **89.9% → 93.1% (+3.2pp)**; total crossings unchanged at 3141 (G13 preserved). TVM `plan_used_delta` **1453 → 1455** (+2 crossings); `plan_fallback_delta` **349 → 347**; hit-rate **80.6% → 80.7% (+0.1pp)**; total crossings unchanged at 1802. **G16 pass:** ORT argmax=470 + argmax_value=15205.5009765625 (byte-identical to §5.5.5 anchor). TVM cosine=0.99999947, max_abs_delta=0.005, snr=59.77 dB, pass=true — same M13.7 GPU-schedule tail-flake pattern §5.5.5 documented; not a Phase 2 correctness regression. Load-avg at pass: 1m=10.54, 5m=33.61 → wall-clock reading would be noise-dominated at this load; deferred to quiet-window per the §5.5.5.1 discipline. See [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md) §5.5.6 for the ship report. | **Phase 2 lifts hit-rate a further 3.3pp (ORT+TVM combined average) on top of the §5.5.5 near-total ceiling.** ORT's +101-crossing shift is the dominant lift (likely `session::load(builder: list<graph-builder>)` cold-init taking the plan fast path); TVM's +2-crossing shift is smaller (webgpu `queue.submit(list<command-buffer>)` fires infrequently per subprocess in the hybrid lane's batching pattern). Remaining fallback (6.9% ORT / 19.3% TVM) lives in Phase 2b territory (`list<borrow<T>>` — webgpu render-pipeline `layouts` + `execute-bundles`), Phase 3 (`list<string>` — adapter-gen already emits `CopyPlan::ListString`), and Phase 3+ (`list<record>` / `list<list>`). Wall-clock re-measurement of the combined R3-Lower + R4.N Phase 1 + R4.N Phase 2 stack at load-avg ≤ 5 with `sudo purge` remains the determining measurement — Phase 2's hit-rate lift is unambiguous but its wall-clock contribution is still bounded by the ORT-lane architectural floor (58% non-wasm bucket per `ort-session-run-1.94s-investigation.md`). |
| R4.N Phase 2b (`list<borrow<T>>` coverage extension) | wasm-cm `eaee02f` on `feat/r4n-phase-2b-list-borrow` (extends `3399ff9`); cognition (this landing) — vendored `7fe56061b3eb…` (1556526 B, trampoline-inline) | **N=1 verify pass 2026-08-14 (hit-rate delta + correctness only; wall-clock DEFERRED to next quiet-window pass per §5.5.5.1):** ORT `plan_used_delta` **2925 → 2982** (+57 crossings shifted from fallback to fast-path); `plan_fallback_delta` **216 → 159**; hit-rate **93.1% → 94.9% (+1.8pp)**; total crossings unchanged at 3141 (G13 preserved). TVM `plan_used_delta` **1455 → 1530** (+75 crossings); `plan_fallback_delta` **347 → 272**; hit-rate **80.7% → 84.9% (+4.2pp)**; total crossings unchanged at 1802 (G13 preserved). **G16 pass:** ORT argmax=470 + argmax_value=15205.5009765625 (byte-identical to §5.5.5/§5.5.6 anchor). TVM cosine=1.0000000, max_abs_delta=0.0000000, snr_db=+Infinity, pass=true, md5 EXACTLY matches reference `a01edbe913e6486a75134ebe6998ff5f` — better-than-baseline (no M13.7 tail-flake on this iteration; not a Phase 2b improvement, just the clean-tail side of the non-deterministic GPU-timing distribution). Load-avg at pass: 1m=51.07, 5m=28.92 → wall-clock reading would be noise-dominated at this load; deferred to quiet-window per the §5.5.5.1 discipline. See [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md) §5.5.7 for the ship report. Round-trip identity for borrow handles verified — dispatch handler asserts every element wraps as `ComponentValue::Borrow(_)` (not `::Own(_)`) and raw bits are byte-identical across the callback, so any Borrow→Own confusion or byte-flip in the `wire_of_by_id_pub(_, _, WireKind::Borrow)` / `memory_write` / `memory_read` / `adopt_wire_handle_by_id_pub` chain surfaces as a test failure. | **Phase 2b lifts hit-rate a further 3.0pp (ORT+TVM combined average) on top of Phase 2, with TVM getting the bigger share (+4.2pp) as predicted.** The `list<borrow<T>>` shape is much more common on the WebGPU-heavy TVM lane (webgpu render-pipeline `layouts:list<borrow<bind-group-layout>>` + `execute-bundles(list<borrow<render-bundle>>)`) than on ORT (which uses `queue.writeBuffer`/`queue.submit` predominantly). Remaining fallback (5.1% ORT / 15.1% TVM) lives in Phase 3 territory (`list<string>` — adapter-gen already emits `CopyPlan::ListString`) + Phase 3+ (`list<record>` / `list<list>` / `list<option>`). Adapter-gen fused-adapter path unchanged — `classify_fused_param` still refuses both `list<own>` and `list<borrow>` under the same "handle_remap primitive missing" reason; Phase 2b hits the direct trampoline path exclusively. Wall-clock re-measurement of the full stack at load-avg ≤ 5 with `sudo purge` remains the determining measurement per §5.5.5.1. |

**Rejected (with reason):**

| ID | Repo | Commit(s) | Reason |
|---|---|---|---|
| ORT-EP-SUBMIT-BATCH | cognition (docs) | `8f4fa4f` | Prototype delivered zero measurable warm-state save; JSPI-unwind cost the theory attacked was already overlapped with GPU work the next-op wait would need. Full A/B in [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md) §"Prototype outcome (REJECTED)". |
| Wider kernel-batch primitive | cognition (docs) | scoped `1239a70`, verdict `2ba2393` | The 4 per-kernel setup crossings sum to only ~326 ms across 75 kernels (12% of the guest-side gap). Actual bottleneck was elsewhere — see GUEST-CONSTANTS-BULK-UPLOAD. |
| Guest-VMCreate tier-up flags | cognition (docs) | `d9cd602` | `--no-liftoff` +15%, `--wasm-sync-tier-up` +87%, `--no-wasm-lazy-compilation` breaks driver. Compile-tier is not the root cause. |
| WGSL-COMPILE-CACHE (ORT) | cognition (docs) | (this doc; see [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md) §"Cold-of-day measurement (2026-08-11)") | Cold-of-day measurement via new `INFLECT_BENCH_COLD_OF_DAY=1` pre-flight (Apple Metal shader binary cache aggressively evicted) shows cold_inference median only ~300 ms above warm cold_inference — not the ~28 s the pre-mitigation attribution predicted. Target collapsed with the rest of the 30-40× mitigation arc. |

**Pending / scoped (P0 recommendations for follow-on):**

| ID | Repo | Doc ref | Expected save |
|---|---|---|---:|
| Dual-baseline bench reporting | cognition | [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md) §"Baseline methodology" | operational — separates cold-vs-warm signal from code drift |
| Cold-of-day bench pre-flight (`INFLECT_BENCH_COLD_OF_DAY=1`) | cognition | [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md) §"Cold-of-day measurement (2026-08-11)" | operational — evicts OS page cache + Apple Metal shader binary cache so cold-first-of-day is reproducible without a reboot |
| SHA-256 SKIP-OR-MEMOIZE (wasm-cm hot path) — **P1, new post-Option-B** | wasm-cm | [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md) §"Post-Option-B re-attribution" → §"Ranked next-mitigation catalog" P1 row; **TVM lane cross-verify** in [`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md) §"Side-by-side" (SHA-256 triad 10.34% on TVM vs 9.24% on ORT — same lever, same wasm-cm crate rev lands both) | 50-100 ms off 1079 ms warm median on ORT (5-10% of wall); 60-120 ms off 806 ms warm median on TVM (8-15% of wall). MEDIUM confidence. Three sha2 monomorphs (`sha256_digest_round_x2` 4.80% ORT / 5.65% TVM + `compress256` 2.62% ORT / 2.16% TVM + `schedule` 1.82% ORT / 2.53% TVM) totaling ~9-10% of profile on both lanes post-Option-B (was ~2.5% pre-ship because the marshal denominator was ~55× larger). Needs a walk-to-source to confirm the call site (content-address hash of ComponentValue handles or module bytes); memoize per handle if the hash is used for equality/lookup. 1-2 days scope. |
| SIMD-BUILD-FLAG (cognition Rust wasm crates) — **P3, from SIMD sweep** | cognition | [`simd-opportunity-sweep.md`](simd-opportunity-sweep.md) §3.1 | ~0-5 ms per inference (LOW confidence; inside bench noise at MobileNetV2/VITS tensor sizes). Full ranked catalog of every wasm-side SIMD candidate examined: [`simd-opportunity-sweep.md`](simd-opportunity-sweep.md) §2. **Verdict: no P0/P1.** The mitigation arc's collapse of the marshal/codec/drop-glue triad (55.4% → ~1%) also collapsed the SIMD-shaped residual; SHA-256 was the only sub-P3 candidate and it's already closed for cognition by `wasm-cm@3edc46f` empty-registry skip (vendored `f445ae6`). Cost ~1 hour for the build-flag flip alone — no code change. Only worth landing paired with a specific loop A/B (see §3.1 "Why P3 not P2" for the G13/G16 discipline note). |

**Architectural floor confirmed (2026-08-12 post-Option-B) — both
adopt lanes.** No P0 next-mitigation exists on the current ORT or
TVM baseline. Top-9 functions post-Option-B are all sub-6% on both
lanes; the residual is dominated by `(program)` non-wasm
Node/Dawn/Metal (35.29% ORT / 51.55% TVM) and `(idle)` JSPI unwind
(14.58% ORT / 13.58% TVM) — outside the wasm-cm optimization axis.
The TVM lane's higher `(program)` share is intrinsic model cost
(VITS decoder is a bigger GPU workload than MobileNetV2), not
adopt-layer overhead. Further material wins would require attacking
the interpreter-under-V8 stack itself — promoted 2026-08-13 from
P3 hand-wave to P2 with a scoped plan in
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
(Option B — AOT `plan.wasm` via ADR-009 completion, 5-8 months
upstream in wasm-cm; Option E — cognition-opt-in jco-style
transpile, 3-4 months, ~1.9-7.5× warm-inference reduction; ship
both in parallel). Motivation: the honest gap vs the JS ecosystem
is 71-133× (in-process warm), not 50× — see
[`cross-provider-shootout.md`](cross-provider-shootout.md) §7.
See
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Post-Option-B re-attribution" → §"Verdict — architectural floor confirmed"
for the ORT mechanism, and
[`tvm-adopt-post-optionb-attribution.md`](tvm-adopt-post-optionb-attribution.md)
§"Verdict" for the TVM cross-verify (same top-9 shape reordered by
workload; pre-Option-B TVM bottlenecks `RelaxVirtualMachineCreateWithPrefix`
and WGSL compile all sub-0.15% — absorbed into `(program)` as
native GPU work). **No TVM-lane-specific P0**; the next-mitigation
catalog is shared with ORT verbatim.

---

## Superseded predictions — the calibration ledger

**Meta-pattern lessons:** [`perf-prediction-patterns.md`](perf-prediction-patterns.md)
— cross-mitigation pattern extraction across five false predictions
in this arc (four false-large-predictions + one wrong-layer flag
experiment), plus one prediction (GUEST-CONSTANTS-BULK-UPLOAD) that
over-shot by ~4× and still delivered a real ~660 ms high-load win.
New guardrail **G13 (§4.5)** — verify the mitigation actually took
effect before trusting any before/after measurement — added
2026-08-11 after a silently-broken env-var passthrough was found to
have invalidated the initial BULK-UPLOAD low-load regression
measurement.
New guardrail **G16 (§4.6)** — fix correctness bugs BEFORE trusting
any perf measurement of the same mitigation — added 2026-08-11
after the BATCH-TVM compound-false-negative story surfaced: a Dawn
"buffer used in submit while destroyed" correctness FAIL on the
mitigation path + the same 24-hour env-var passthrough phantom
window overlapped and mutually reinforced a "small win /
correctness-blocked" reject verdict that hid a real -44%/-15% wall
win. See [`perf-prediction-patterns.md`](perf-prediction-patterns.md)
§5 for the worked case study and §4.7 for the false-negative ×
guardrail cross-reference table.
New guardrail **G19 (§4.7c)** — post-ship attribution
reconciliation: verify absolute time before proposing a "grew"
phase as new top mitigation — added 2026-08-12 after the
post-Option-B ORT `session.run` re-profile showed SHA-256's
proportional share jumping from 2.5% to 9.24% while its absolute
time stayed near-flat at ~100 ms (the denominator collapsed
55.4% → ~1.0% under the marshal fast-path landing, so every
non-target phase's *proportional* share moved even though its
*absolute* wall didn't). See
[`perf-prediction-patterns.md`](perf-prediction-patterns.md) §6
for the SHA-256 worked example and §4.7 for the updated
cross-reference table (new row: "phase-share grew due to
denominator collapse, not phase growth" — catches G17 + G19
together).

Four separate mitigations were predicted to deliver a large win and
measured near-zero. Recorded here so the pattern is auditable and
the calibration point survives past the individual investigations.

| Prediction | Predicted save | Measured save | Refutation |
|---|---:|---:|---|
| **H1 codec** (drop `list<u8>` from tagged wire) | 2× MobileNetV2 wall (~15 s of ~30 s) | ~0 wall on `bench-ort-wasm-mobilenetv2-node` (bench noise ±1 s) | Codec was a real lever but the workload it targeted (queue-write-buffer, ~830 ms handler cost) wasn't the giant on that bench. See §3 "H1 landing status (2026-08-10)". |
| **BATCH-TVM** (dispatch batching, 13 → 5 crossings/kernel) | 3× on decoder crossings, ~15% wall pre-fix | **Real major win, hidden by compound false-negatives, reclassified after correctness + passthrough fixes; promoted to default-ON `cb1ecba` 2026-08-11.** Post-fix, correctness-verified: -44% wall reduction at low load (~5-7) and -15% at high load (~100) at the executorch-contaminated 4886 ms baseline (see §3.1 load-swept table). Effectively noise-bounded (Δ ≤ 22 ms wall_med) at the clean-box ~1 s baseline the shipping tree now runs at. **Default-ON as of `tvm-rt-wasm@cb1ecba`** with `BATCH_TVM_ENABLE=0` escape hatch — see §3.1 promotion verification block. | Prediction sized the axis correctly and, once **both** false-negatives were cleared — the correctness-blocker Dawn "buffer used in submit while destroyed" bug (`tvm-rt-wasm@89e1606`, 2026-08-11) AND the env-var passthrough (`cognition@8aa0312`, 2026-08-11) — delivered a real -44%/-15% wall win. Re-measurement 2026-08-11 later on the post-fix tree at both low load (~5-7) and high load (~100) shows the ceiling is HIGHER than the pre-fix ~15% figure suggested, because at high load the crossing-reduction dividend compounds with reduced JSPI thrash. **Compound false-negative caveat (2026-08-11 audit):** the "~15% pre-fix" figure was measured pre-`f373716` when the runner hook was active without an env-var gate — trustworthy on the gate axis but measured against a decoder path that was ALSO hitting the Dawn "buffer used in submit while destroyed" bug (correctness FAIL, cosine=NaN). Any bench with `BATCH_TVM_ENABLE=1` between 2026-08-10 07:13 and 2026-08-11 07:08 was PHANTOM (gate silently OFF pre-`8aa0312` env-var passthrough). The correctness FAIL (G16 shape) + phantom-passthrough (G13 shape) reinforced each other — each false-negative alone might have been caught by a careful eye, but two simultaneously created a stable-looking "small win, correctness-blocked" narrative that survived multiple review rounds. See [`env-var-gate-audit.md`](env-var-gate-audit.md) §2.2 + §3 and [`perf-prediction-patterns.md`](perf-prediction-patterns.md) §5 for the compound-false-negative case study and G16 (§4.6) — fix correctness bugs before trusting perf. |
| **ORT-EP-SUBMIT-BATCH** (coalesce 101 sync fences/inference) | 5-15 s of session.run (of 37.5 s) | 0 measurable warm-state save; commit `8f4fa4f` REJECTED | Bench baseline was cold (WGSL compile ~28 s of 37 s); warm-state session.run is only ~1.9 s. The 101 fences aren't wasted wall — each is a synchronisation the next op needed anyway. See [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md) §"Prototype outcome". |
| **WGSL-COMPILE-CACHE** (persist Dawn shader cache / pre-compile pipelines / serialize session) | ~28 s cold-first-subprocess | ~300 ms delta on cold-of-day vs warm baseline (2026-08-11, `INFLECT_BENCH_COLD_OF_DAY=1` with Metal cache evicted); target collapsed. REJECTED | The 28 s figure was derived from the pre-mitigation 37 s cold session.run baseline. That baseline shrank ~15× via the mitigation arc (FS-READ-CHUNK-SIZE, GRAPH-LOAD-BYTES-VIEW-SEAM, H1, ADR-017, …); the WGSL share shrank with it. The Metal shader cache eviction test grew the cache by only ~1-3 MiB per bench (vs 26 MiB accumulated across 3 days of unrelated Node/webgpu use), consistent with milliseconds of compile per pipeline. See [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md) §"Cold-of-day measurement (2026-08-11)". |

**One prediction over-shot ~4× but delivered a real high-load win**
— not filed in the false-prediction table because the mitigation
did ship a measurable win under its target regime:

| Prediction | Predicted save | Measured save | Notes |
|---|---:|---:|---|
| **GUEST-CONSTANTS-BULK-UPLOAD** (collapse 470 crossings → 2 via aliasing) | ~103 ms low-load / ~2635 ms high-load | -660 ms median at load-avg 42-95 (verified 2026-08-11); +49 ms warm-median regression at load-avg 7-10 (re-verified 2026-08-11 later — see §12 in [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)) | Prediction over-shot by ~4× on the high-load ceiling (28% of extrapolated 2360 ms). Root cause: (a) per-crossing cost saturates at ~1.4 ms rather than the 5.6 ms extrapolated from a small low-load window; (b) aliased-binding tax also scales with load, eating ~120 ms at load-avg 60. Ships gated OFF via `TVM_BULK_UPLOAD_ENABLE=1`; operational lever for known-high-load deployments (server-side TTS batch pipelines at load-avg > 30 sustained). See [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md) §11 + §12. The prior "-42 ms regression at low load" report attributed to this mitigation was a phantom measurement — a silently-broken env-var passthrough (adopt-router `env-count` / `env-get-at` returning 0) meant `getenv("TVM_BULK_UPLOAD_ENABLE")` in the guest always returned NULL, so both "gate ON" and "gate OFF" bench passes measured the OFF path. Fix: allowlisted passthrough in `web/src/runtime/speech.js`; motivated new guardrail G13 in the meta-pattern doc. Fixed-passthrough re-measurement at low load (2026-08-11 later, §12) recorded +49 ms warm-median regression — real, close in magnitude to the phantom-era +42 ms by coincidence, not because the phantom reading was correct. |

**One prediction shipped strictly in-band — the first strict
counter-example to the false-prediction pattern in this arc.**
Recorded here as a positive-calibration data point balancing the
four rows above; the post-ship attribution is what motivated
[`perf-prediction-patterns.md`](perf-prediction-patterns.md) G19
(§4.7c) and its worked example (§6):

| Prediction | Predicted save | Measured save | Notes |
|---|---:|---:|---|
| **GRAPH-LOAD-BYTES-VIEW-SEAM Option B** (`ComponentValue::Bytes(Vec<u8>)` variant, wasm-cm `af8c53e`, cognition `26b5ac9` + `e7b7a6b`) | 400-900 ms on ORT `session.run` warm median | 828 ms median-of-medians (3 × 10-iter passes, load-inflated 41-92); Pass 1 min 497 ms in a load-dip (**-1411 ms, -74%**); ORT warm median 1907 ms → 1078 ms. Post-ship symbolicated re-attribution: marshal/codec/drop-glue triad collapsed 55.4% → ~1.0% of profile (~55× per-function). Correctness gate green: argmax=470 on 30/30 iters. | **Strictly in-band at the top of the prediction band.** First prediction of this arc where mechanistic attribution was sized correctly on both axis and magnitude, and post-ship reconciliation confirmed the mechanism claim (55% × 1907 ms = ~1050 ms projected vs 829 ms measured, inside 15%). The post-ship profile then generated a false-positive-in-waiting: SHA-256's proportional share tripled (2.5% → 9.24%) while its absolute time stayed near-flat (~48 → ~100 ms, mostly load-inflated). Ranking off proportional-only would have promoted SHA-256 to P0; absolute-time cross-check keeps it at P1. Motivated [`perf-prediction-patterns.md`](perf-prediction-patterns.md) G19 (§4.7c) and the §6 SHA-256 case study. See [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md) §"P0 measured outcome — Option B SHIPPED 2026-08-12" and §"Post-Option-B re-attribution". |

**Root cause identified.** Each prediction was correct in isolation
about the mechanism it targeted, but the profile methodology it was
derived from conflated cold-cache and warm-state phases (or, in
BATCH-TVM's case, sized the wrong lever's share of the wall).
Individual mitigations were sized against a wall figure that
included dominant-elsewhere terms — the mitigation's own axis
turned out to be a smaller share of the total than the wall figure
suggested. See [`thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md)
§9.3 "Prediction accuracy" for the earliest write-up of this
pattern.

**Now mitigated by four changes to bench methodology:**

1. **Correctness plumbing** (`c7f95df` + `2ee33fa` + `b617c46`) —
   the cosine-similarity + max_abs_delta gate replaces the MD5
   correctness gate for benches that flow through the M14.6e
   Dawn/Metal ConvTranspose flake path. Any bench with real
   perceptually-meaningful output can now assert real correctness
   without being tripped by GPU-reduction-race tail noise. See
   [`tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md).
2. **Dual-report bench harnesses** (methodology set out in
   [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
   §"Baseline methodology") — report BOTH cold (Run 1) AND
   steady-state (median of Runs 2..N) numbers, never conflate them
   into a single "the bench is X seconds" statement. Route each
   mitigation to the appropriate baseline for the phase it touches.
3. **Cold-of-day pre-flight** (`INFLECT_BENCH_COLD_OF_DAY=1` in
   `scripts/bench-wasi-nn-ort-webgpu.sh`, 2026-08-11) — reproducibly
   evicts the caches that persist across subprocesses (OS page cache
   via `sudo purge`; Apple Metal shader binary cache via
   rename-to-backup of the recently-written `com.apple.metal/*`
   subdirectories) BEFORE iteration 1, so cold-first-of-day
   measurements no longer benefit from silent day-long cache
   accumulation. Stamped on the BENCH: line as
   `bench_mode=cold-of-day cod_purge_ok=… cod_metal_ok=…` so partial-
   cold (e.g. sudo unavailable) is distinguishable from full cold.
   Used to REJECT the WGSL-COMPILE-CACHE prediction — see the row
   above.
4. **Adopt-router env-var passthrough** (`web/src/runtime/speech.js`,
   2026-08-11) — allowlisted `TVM_*`, `BATCH_TVM*`, `RUST_LOG`,
   `BULK_UPLOAD_*` prefixes flow from `process.env` through the
   `wasip2:host/primitives#env-count` / `env-get-at` handlers to the
   guest's `getenv`. Prior handlers hard-coded 0 environment
   variables, so runtime gates set from the bench shell never
   reached the guest — every prior gate-flip measurement in this
   session was measuring the OFF path on both sides. Motivated the
   new G13 guardrail (verify mitigation is live before trusting
   the A/B) in [`perf-prediction-patterns.md`](perf-prediction-patterns.md)
   §4.5. Enabled the corrected BULK-UPLOAD high-load measurement
   in the row above.

Prediction-vs-measurement fields on any new mitigation added to
§§9-11 should now cite BOTH baselines explicitly. See the
per-mitigation baseline table in
[`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
§"Per-mitigation baseline recommendation" for the ORT-lane worked
example.

---

## Note on historical baselines

**Everything below (§§0-11) preserves the pre-mitigation baselines
as they were originally recorded.** A figure like "37 s wall" or
"104 s inference" in a section dated 2026-08-10 or earlier is the
historical reference against which that section's mitigation delta
was measured — it is NOT a claim about current cost. Any active
"as of today" figure lives in the top-of-doc "Current baselines"
table above.

Sections dated 2026-08-11 or later are current. Sections that
appear to make a current claim from a pre-2026-08-11 baseline
have been annotated with an inline "→ superseded" pointer to the
current baselines section, but the historical text is retained.

---

**⚠️ REFRAMED 2026-08-10 — the 30-second gap lives in `fs-read`, not
per-crossing overhead.** A layered attribution investigation
([`thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md))
pinned 75-90% of the wasi-nn-tvm-webgpu-hybrid Node+JSPI wall on
model-file loading through the tagged `list<u8>` codec. The
per-crossing floor (subject of the earlier wasm-cm deep dive) is
~7-8 ms out of 37 000 ms — a rounding error. The reframed priority
order is now: **FS-READ-U8-VIEW + FS-READ-BULK** (P0, ~1.5 days
combined), then JS-CODEC-FAST-PATHS (P1), then BATCH-TVM decoder-gate
removal (P1), then the earlier per-crossing mitigations (PC-1, PC-2,
etc.) as floor cleanups. See §9 below for the reframed sequence.

**✅ SHIPPED 2026-08-10 (later same day) — all three P0 mitigations
landed and measured. Wall dropped 37 s → 5.6 s (84% reduction, MD5
stable).** See §10 for the measured outcome. Skip-tar replaced
FS-READ-BULK as the winning shape (eliminates the reads entirely
rather than batching them). One operational bug was found and fixed
during measurement (`try_metadata` traps in the wasi_stack shim's
`stat-at` path — swapped for a `File::open`-based existence probe).

**ORT-lane parity audit 2026-08-10 — no cognition-local mitigations
warranted for the ORT path today.** After the TVM P0 mitigations
landed, an audit of the ORT lanes (default `inflect.runtime.wasm` via
`onnxruntime-web/wasm`; standalone `bench-ort-wasm-mobilenetv2-node`
via `@tegmentum/onnxruntime-wasm-js`; wasi-nn-ORT provider stack via
the M17.7 satisfier) found: (1) cognition's JS-side `list<u8>`
producer/consumer sites already run through TAG_LIST_U8_VIEW —
`grep -nE "Array\\.from\\([^,]*u8\\("` on `web/src/runtime/*.js` returns
zero hits; (2) skip-tar is categorically inapplicable to ORT — ORT's
`session::load` actually parses the bytes into an ONNX graph rather
than discarding them like TVM's system-library-linked primitive;
(3) the existing `bench-ort-wasm-mobilenetv2-node` bench never
exercises WASI fs-read (bytes come from Node's `readFile()`; the
ORT-wasm loader's wasi-shim registers descriptor.read as
*trap-if-called* and it never fires) — its 30 s inference median
is per-crossing overhead on ~2,600 WebGPU crossings, not fs-read;
(4) a wasi-nn-ORT adopt-mode Node+JSPI bench (analog of
`bench-wasi-nn-tvm-webgpu.sh`) does not exist yet, so the direct
skip-tar-analog measurement is deferred. See the 30s-gap doc's §10
for the parity table + follow-up sequencing.

**2026-08-10 follow-up pass on (4) — still deferred, blockers
identified.** A dedicated attempt to author the wasi-nn-ORT
adopt-mode bench surfaced two upstream-of-bench blockers, neither
resolvable inside the bench-authoring scope: (a) the
`wasi-nn-ort-mobilenet-smoke` crate exports only `wasi:cli/run`,
lacking a `tester` custom-frame ABI export the Node+JSPI harness
needs for `callExport`; (b) the upstream ORT-wasm producer imports
`wasi:cli/terminal-*@0.2.6` which persists through `wac plug` and
cannot be satisfied by cognition's @0.2.3 wasi-shim stack, and
`web/src/runtime/speech.js` hardcodes @0.2.3 terminal null-routers.
Detailed sizing + concrete follow-up sequence in the 30s-gap doc
§10.7.1. PC-* mitigation attribution on the wasi-nn-ORT adopt path
remains un-measurable until those blockers land.

**2026-08-10 update — wasi-nn-ORT adopt bench UNBLOCKED, baseline
recorded.** Both §10.7.1 blockers landed (commits `95ac3e5` for the
`tester` export; `d85c275` + `365523b` for the terminal-null-shim
crate + compose plumbing) and a third — a `browser:webgpu/gpu@0.9.0`
wire-order mismatch between the TVM-batched and ORT composed guests
— was diagnosed and fixed by refactoring
`web/src/runtime/speech.js::makeWebGpuRuntimeRouter` to dispatch on
canonical method NAME rather than wire slot, with a
`webgpuVariant: 'tvm-batched' | 'ort'` selector on
`configureRuntimePipeline`. The ORT composed guest has 24 method
slots (vs 23 in tvm-batched) because it keeps single-item
`create-compute-pipeline` + `on-submitted-work-done` live where the
TVM guest LTO-strips them. Full diagnosis + code changes in
`docs/thirty-second-gap-investigation.md` §10.7.2.

Baseline on Apple arm64 / Node 26.5, N=3 via
`scripts/bench-wasi-nn-ort-webgpu.sh`:

| Provider              | inference_med | inference_min | wall_med | wall_min | argmax |
| --------------------- | ------------: | ------------: | -------: | -------: | -----: |
| wasi-nn-ort-webgpu    |    103,673 ms |     92,531 ms | 103,968 ms | 92,717 ms |    470 |

Argmax=470 correctness gate passed on every run. Wall_med is
~410× the M18 native wasmtime standalone (~253 ms MobileNetV2)
and ~3.5× the ORT-wasm standalone Node bench (30 s median). PC-1's
predicted ~2 ms/inference win at ~2,600 crossings is <0.002% of
the observed wall — confirms §10.6 row 4 for the ORT adopt lane
(PC-* per-crossing floor is marginal here too). Next lever is
layered attribution on the ORT lane (per-stage timers around
`graph::load` / `init_execution_context` / `compute` + WebGPU-
crossing counter), analog of §7-9's TVM pass.

**Companion investigations:**
- **30-second gap on wasi-nn-tvm-webgpu-hybrid (the reframing):** [`docs/thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md) (this repo). Layered attribution: fs-read handler 8-17 s, fs-read wasm-side gap 12-27 s, WebGPU handlers 1.5-3.5 s, actual TVM decoder inference 1-2 s, per-crossing overhead 8 ms. Isolated micro-bench shows JS-side fs-read encoding at 38.7 s for 82 MB payload; TAG_LIST_U8_VIEW fast path collapses to 30 ms (1290×).
- Per-crossing cost: [`~/git/onnxruntime-wasm/docs/boundary-overhead-investigation.md`](../../onnxruntime-wasm/docs/boundary-overhead-investigation.md) (wit-js-bindgen commit `f45eb20`)
- Per-inference crossing count on TVM: [`docs/tvm-boundary-overhead-investigation.md`](tvm-boundary-overhead-investigation.md) (cognition commit `3b01f77`)
- **wasm-cm dispatch layer decomposition (deep dive):** [`~/git/wasm-cm/docs/per-crossing-overhead-investigation.md`](../../wasm-cm/docs/per-crossing-overhead-investigation.md) (wasm-cm commit `6a8f1f1`). Partitions the ~15 µs (pre-H1) into ~4–5 µs fixed callExport overhead + ~1.5–1.7 µs per-crossing floor (post-H1 on Node 26/arm64); enumerates 9 mitigations with concrete `wasmcm-runtime-guest/src/exports.rs` code-path targets and ranks the top 3 by reward/day (PC-1 TRAMPOLINE-INLINE, PC-3+PC-2 codec cleanups, PC-4 SKIP-CODEC-EMPTY). **Priority reduced post-reframing — see §9 and the 30s-gap doc.**

---

## 0. Executive summary

The wasmos-browser Node+JSPI lane runs **46–118× slower than the M18
standalone reference** across every provider we ship: 46× on
`wasi-nn-tvm-webgpu-hybrid` (25,992 ms vs 564 ms), 60× on
`wasi-nn-tvm-webgpu-full` (33,753 ms), 118× on `wasi-nn-ort MobileNetV2`
(29,884 ms vs 253 ms). The stated cause in earlier notes — JSPI
suspend/resume overhead, or Relax VM's per-opcode dispatch density —
is **refuted by micro-benchmarking**. JSPI costs ~65 ns per suspend
(a rounding error at 2,500 crossings), and TVM and ORT make an
essentially identical number of host crossings per inference
(2,750–2,900 for VITS, ~2,600 for MobileNetV2).

Two co-located issues in the wasmos-browser dispatch stack account
for the observed cost:

1. **Tagged-value wire codec on every crossing.** wasmos-browser
   routes every WIT import through a single `ComponentValue` tagged
   wire that scales linearly with payload — 5 wire bytes per data
   byte for `list<u8>`. jco (the alternative marshaller used by
   single-component ORT-wasm) emits a specialised trampoline per
   import with no wire codec, ~160× cheaper per crossing.
2. **Per-kernel dispatch bloat on the TVM WebGPU accelerator.**
   `WGPU_FunctionRun` issues 13 host crossings per kernel invocation
   with no batching. ORT's WebGPU EP already batches (compute-pass
   groups of ~10), so TVM pays ~3× the per-kernel crossings for
   equivalent work.

The two levers are **multiplicative**: reducing per-crossing cost
compounds with reducing crossing count. With the top-tier mitigations
landed, `wasi-nn-tvm-webgpu-hybrid` on Node+JSPI is projected to drop
from ~33 s to ~1–3 s — within an order of magnitude of standalone's
564 ms.

**Not blocking any current milestone.** M18 standalone already gives
consumers a low-overhead path when they need it. This plan sequences
optional performance work in whichever repo owns the affected code.
Wasmos-browser lives outside cognition (wit-js-bindgen); the TVM fork
lives at `tegmentum/tvm-rt-wasm@port/tvm-0.25` (cognition-owned).
Two of the highest-value items can be landed unilaterally by the
respective maintainers; two require cross-org coordination through
`tegmentum/browser-wit`.

---

## 1. Findings summary

### 1.1 Per-crossing cost — attribution (from wit-js-bindgen bench)

| Layer                                                                                    | Per-crossing cost |
|------------------------------------------------------------------------------------------|------------------:|
| Raw V8 wasm-import call (no JSPI)                                                        |             ~5 ns |
| JSPI `Suspending` + `promising` suspend/resume                                           |            ~65 ns |
| Guest-side CM interpreter (canon-lower, scratch alloc, hostCall trampoline, decode-frame) |           ~200 ns |
| JS-side codec on empty frame (encode + decode)                                           |           ~770 ns |
| JS-side router dispatch (24-slot switch, handle lookup, val.borrow decode)               |           ~900 ns |
| **Empty-payload wasmos crossing floor (amortised)**                                      |         **~2.5 µs** |
| Codec `list<u8>` scaling                                                                 | ~3.1 µs per KB, both directions |
| Fixed callExport overhead (JSPI promising, `wasmcm_call_export_v2` entry, err-slot alloc/free) | ~15 µs / callExport |

**Reading:** JSPI is ~2 orders of magnitude cheaper than the codec at
any realistic payload size. The dominant contributors on a
tensor-heavy workload are the `list<u8>` encode/decode passes on
`queue-write-buffer` (upload) and `mapped-range.read` (readback).

### 1.2 Per-inference crossing count — both providers

Static analysis (TVM: `WGPU_FunctionRun` + Relax VM builtins + input
marshal + DtoH readback; ORT: recorded trace from
`docs/perf-ort-vs-tvm.md`):

| Workload             | Kernels | Per-kernel crossings | Kernel dispatches | Setup + I/O | Total |
|----------------------|--------:|---------------------:|------------------:|------------:|------:|
| VITS decoder (TVM)   | ~200    | 13                   | 2,600             | 150–300     | 2,750–2,900 |
| MobileNetV2 (ORT-wasm) | 101   | 10 (compute-pass batched) | 1,010         | ~1,600      | ~2,600 |

Both providers land in the same 2,500–2,900-per-inference band. The
ORT numbers hide 101 × 10 = 1,010 compute-pass crossings inside
batched groups; TVM does not batch at all, so its 13 per kernel
includes create-encoder / finish / submit / drop noise on every
call.

**Cross-check.** `33,753 ms wall / 12 ms per crossing ≈ 2,813
crossings` — inside the estimate range. Static count agrees with
measured timing.

### 1.3 What the 12 ms/crossing figure actually contains

The `12 ms/crossing` number popularly quoted is a **wall-time
average** — MobileNetV2 wall time / MobileNetV2 crossing count. It
mixes real GPU work (`writeBuffer`, `submit`, `mapAsync` fence wait,
WGSL first-compile) with codec cost. Pure wasmos-browser overhead on
that workload works out to ~100 ms out of the 30 s wall, dominated by
the two `list<u8>` lanes (see wasmos investigation §1 table). Every
other slot carries the ~2.5 µs floor overhead only.

### 1.4 Latent bug found during investigation

`~/git/wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs`
has 7 unconditional `console.error(...)` calls (lines 901, 946, 947,
950, 1157, 1167, 1169) on host-call trampoline paths. These do not
fire on the `embedder-callbacks::host-call` route that
`browser:webgpu/gpu` uses (so they don't contribute to the
MobileNetV2 12 ms/crossing figure), but they fire on every CM
interpreter transport-lane crossing and cost ~5–10 µs per callExport
on any workload that touches those paths. Fixable in a 5-minute PR.

---

## 2. Mitigation catalog

All candidates from both investigations, in one place, ranked by
reward-per-day. Priority column: **QW** = quick win (<1 day),
**P0** = highest reward-per-cost, **P1** = strong reward but
requires coordination or measurement gate, **P2** = additive,
opportunistic, **P3** = high ceiling but weeks of work.

| ID          | Description                                          | Repo                                   | Reward                                  | Cost (days) | Priority |
|-------------|------------------------------------------------------|----------------------------------------|-----------------------------------------|------------:|----------|
| **QW-GATE** | Gate `console.error` in transport-impl.mjs           | wit-js-bindgen                         | 5–10 µs per callExport on CM lanes      |        0.25| **QW**   |
| **H1**      | Drop `list<u8>` from tagged wire; pass by (ptr, len) view | wasm-cm + wit-js-bindgen         | ~60% of wasmos-vs-jco gap; ~2× wall on MobileNetV2 |    2–3     | **P0**   |
| **BATCH-TVM** | Dispatch batching in `WGPU_FunctionRun`            | tegmentum/tvm-rt-wasm@port/tvm-0.25    | 13 → 5 crossings/kernel; **LANDED (default-ON as of `cb1ecba`, 2026-08-11), CORRECTNESS-VERIFIED** — 15-44% wall reduction at #293's baseline; effectively noise-bounded at the current ~1 s baseline (ON wall_med 1051 ms vs OFF wall_med 1029 ms across 3 alternating 5-run passes, load-avg 7-13). Escape hatch: `BATCH_TVM_ENABLE=0`. See §3.1 | 3–5 | **P0**   |
| **A**       | WIT-level batch ops on `browser:webgpu` (`create-buffers`, `queue-write-buffers`, `destroy-many`) | tegmentum/browser-wit + consumers | 15–25% of wasmos gap; reduces crossing count on both providers |    5–7 | **P1**   |
| **POOL-TVM** | AllocDataSpace buffer pool ✅ **LANDED** (fork `11fb531`) | tegmentum/tvm-rt-wasm@port/tvm-0.25    | Neutral-to-slight on one-shot bench (pool cold each subprocess); prerequisite for bind-group caching intact |         0.5 | **P1**   |
| **F**       | Codec fast paths beyond `list<u8>` (record, `list<f32/u32>`, variant) | wit-js-bindgen                | 5–15% of wasmos gap                     |        3–4 | **P2**   |
| **PIPELINE** | WebGPU pipeline pre-warming at load time            | onnxruntime-wasm + tvm-rt-wasm         | Modest; first-invocation latency only   |        1–2 | **P2**   |
| **B-TVM**   | AOT command-buffer record for TVM                    | tegmentum/tvm-rt-wasm@port/tvm-0.25    | 10–15× per-inference crossing reduction |      15–20 | **P3**   |
| **WORKER**  | Move wasm to worker + SharedArrayBuffer + postMessage | wit-js-bindgen                         | Large but wrong-axis; wall-clock unclear |     15–30 | Aspirational |
| **H2**      | Codegen per-import trampolines from parsed WIT       | wasm-cm + wit-js-bindgen               | 80–95% of wasmos-vs-jco gap; violates ADR-009 as default | 15–20 | Aspirational |
| **C**       | Router-side transparent batching                     | wit-js-bindgen                         | 20–30% but correctness-fragile          |        3–4 | Rejected |
| **JSPI-AVOID** | Sync-slot mask to skip JSPI wrappers              | wit-js-bindgen                         | Zero on this profile (JSPI is ~65 ns)   |          2 | Rejected |
| **D-decode** | Per-slot decoded-descriptor memoisation             | wit-js-bindgen                         | 2–5%; fragile; performance cliffs       |        1–2 | Rejected |
| **INTERP-F** | Relax VM interpreter loop optimisation              | tegmentum/tvm-rt-wasm@port/tvm-0.25    | Helps standalone but not boundary-cost problem | 3–5  | Deferred |
| **CONSUMER-H** | Combine `invoke("encoder", ...)` + `invoke("decoder", ...)` | cognition inflect-component        | Saves ONE `context.compute()` — negligible | 1     | Rejected |
| **PC-1** (TRAMPOLINE-INLINE) | Bypass wit-bindings shim on canon-lower hot path — mint per-import Suspending trampolines at `instantiate_with_imports_v2` | wasm-cm + wit-js-bindgen | ~40-50 % per-crossing floor reduction (~800 ns/crossing → ~2 ms/inference at 2500 crossings) | 5-7 | **P0-follow-up** — see wasm-cm `docs/per-crossing-overhead-investigation.md` §3.1 |
| **PC-2** (FRAME-COALESCE) | Collapse 4 `dispatch_alloc` in `host_callback_dispatch` into one 24-byte scratch region | wasm-cm | ~30-50 ns/crossing, ~100 µs/inference | 0.5 | **P2** — wasm-cm-internal, no ABI change |
| **PC-3** (ENCODE-INTO-SCRATCH) | Fuse `codec::encode_frame` to write directly into pre-allocated scratch, eliminate intermediate Vec | wasm-cm | ~50-100 ns/crossing, ~250 µs/inference | 1-2 | **P2** — wasm-cm-internal |
| **PC-4** (SKIP-CODEC-EMPTY) | Short-circuit `host_callback_dispatch` for empty args/results | wasm-cm | ~100-200 ns/empty crossing, biggest on TVM's per-kernel dispatch shape | 0.5 | **P1** — wasm-cm-internal, targets TVM |
| **FIX-1** (NAME-INTERN) | Intern export names on runtime-guest; JS side caches `name → name_id` | wasm-cm + wit-js-bindgen | ~350 ns per callExport (compounds on many-inference server workloads) | 1-2 | **P2** |
| **FIX-2** (ERR-SLOT-REUSE) | Reuse a single 16-byte err slot on driver rather than realloc per callExport | wit-js-bindgen | ~120 ns per callExport | 0.5 | **QW** — loader-only |
| **RAD-1b** (DIRECT-IMPORT-BINDING) | Per-component transpile of imports directly to JS trampolines (jco-style), fully bypassing runtime-guest | wasm-cm + wit-js-bindgen | Drops per-crossing to ~200-400 ns (~4-5× reduction on top of PC-1); ~3 ms extra save at 2500 crossings | 15-20 | Aspirational — violates ADR-009 as default; opt-in only |

**Count.** 23 candidates enumerated (15 original + 8 from the wasm-cm
per-crossing deep dive). **2 at P0** (+ PC-1 as P0-follow-up), 3 at
P1, 5 at P2, 1 at P3, 3 QW, 3 aspirational. 6 explicitly rejected
or deferred.

---

## 3. Prioritised implementation plan

Phases are additive. Each is designed so its exit criteria can be
measured before the next phase starts.

### Phase 1 — Quick wins + P0 mitigations (~1–2 weeks)

**QW-GATE — Gate the debug prints.**
Change the 7 `console.error` calls in
`~/git/wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs`
to be gated behind a `DEBUG_TRANSPORT` env / feature flag. 5-minute
PR upstream. Immediate 5–10 µs/call recovery on any CM-transport-lane
workload; test/CI-visible even where hot-path perf is unchanged.

**H1 — `list<u8>` view codec.**
Add a `TAG_LIST_U8_VIEW` (or reuse `TAG_LIST` with a "primitive fast
path" flag) that writes `(ptr, len)` into the args frame instead of
an expanded tagged byte-per-byte sequence. JS side reads
`new Uint8Array(memory.buffer, ptr, len)` — zero-copy view.

Coordinated across two repos, one PR each:
- `wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs` — producer.
- `wit-js-bindgen/js/src/wasmos-loader/codec.js` — consumer.

Correctness invariant: JS must not retain the view past the host-call
return (guest memory may grow and invalidate the buffer). All current
consumers already copy at the point of retention
(`queue.writeBuffer` copies immediately; `mappedRange.read` returns
its own fresh view backed by mapped GPU memory) — audit is a few
hours across `wit-js-bindgen/examples/*` and cognition's
`web/src/runtime/webgpu-host-impl.js`.

Biggest single lever. **~2× wall-time reduction on MobileNetV2 alone**
(from ~30 s to ~15 s per inference); comparable on VITS decoder.

**H1 landing status (2026-08-10).** Landed as an **inline** fast path
(bytes packed inline in the frame after the tag+len header) rather
than the true (ptr, len) view — cuts the wire from `8 + 5*N` down to
`8 + N` and eliminates per-byte encoder writes / boxed decoder
allocations, but the frame still carries the payload rather than
pointing at a separately allocated region. Bench measurement on
`bench-ort-wasm-mobilenetv2-node` shows inference median unchanged at
~29.7 s across 3 runs (argmax=470 preserved) — the wall savings from
inline are order-of-magnitude ~60–100 ms per the boundary-overhead
investigation's own attribution table, invisible in bench noise on a
30-second wall. Follow-up "true view" (guest exposes a ptr into its
own memory that stays valid for the host-call duration; frame carries
just tag+memory_id+ptr+len = 16 bytes) is the remaining lever if a
larger perf gain is required. Commits: wasm-cm `3f2606d`, wit-js-
bindgen `071dea2`, onnxruntime-wasm `2d1cd84`.

**Post-Phase-1 finding — the real bottleneck is the wasm-cm dispatch
layer itself, not the codec.** Post-H1 measurement of `session.run`-
class workloads showed H1 saved ~0 wall time (bench noise; predicted
~2× from codec cost) and BATCH-TVM saved ~15 % (predicted 3× from
crossing count). Neither prediction was wrong about what it was
targeting; both were wrong about what dominates on real workloads.
The [wasm-cm per-crossing overhead investigation](../../wasm-cm/docs/per-crossing-overhead-investigation.md)
partitions the remaining cost:

- **Fixed callExport overhead ~4-5 µs** — hits once per `session.run`.
  Dominated by wasm-side interpreter setup + MAY_ENTER reentry guard
  + `with_state` RefCell borrow ceremony + result-frame encode.
- **Per-crossing floor ~1.5-1.7 µs** — hits N times per `session.run`.
  Dominated by two Rust codec passes (`encode_frame` for args,
  `decode_frame` for result), the generic wit-bindings shim to
  `wasmos:host/embedder-callbacks.host-call`, and one JSPI
  suspend/resume pair.

Cheap crossings (~half of TVM's per-kernel dispatch) contribute
~1.5 µs each × 2500 crossings = **~4 ms per inference** of pure
wasm-cm dispatch overhead. Even after PC-1 (best per-crossing
mitigation) cuts that ~40 %, the floor is architectural — the
uniform tagged wire and generic wit-bindings shim exist to serve
ADR-009 (one runtime binary for every component on every embedder).
The **actionable next step** is PC-1 TRAMPOLINE-INLINE — see
Section 2 above for the entry in the mitigation catalog, and the
wasm-cm investigation §3.1 for the code-path targets and §6.3 for
the Wall-27 JSPI re-entry safety guard-rail.

**BATCH-TVM — Dispatch batching in `WGPU_FunctionRun`. ✅ LANDED,
CORRECTNESS-VERIFIED, DEFAULT-ON as of 2026-08-11 (fork `e0f5acd` +
`9dd0eac` + `f373716` + `89e1606` root-cause fix + `cb1ecba` gate
polarity flip).**

Public API in `webgpu_c_api.h`: `WGPU_BeginKernelBatch(device)` /
`WGPU_FlushKernelBatch(device)` / `WGPU_EndKernelBatch(device)`.
Between Begin and End, `WGPU_FunctionRun` accumulates its dispatches
into a shared command encoder + compute pass. At flush time the
encoder is finished, the resulting command buffer submitted, and
per-dispatch bind-groups / shadow buffers dropped in bulk. Copy
paths (`WGPU_MemoryCopyHtoD` / `WGPU_MemoryCopyDtoH` /
`WGPU_MemoryCopyDtoD`) implicitly flush before proceeding so callers
never need explicit flush hooks.

Runner-side wiring in `TVM_RT_WASM_RelaxVMRunFunction` opens a batch
at VM run entry and closes at exit (Approach C — batch per
`session::run`). **Default-ON** as of `tvm-rt-wasm@cb1ecba`
(2026-08-11) — the polarity of the existing `BATCH_TVM_ENABLE` env
var is inverted:

- unset (default) or any value not in the disable set  → BATCH-TVM ON
- `BATCH_TVM_ENABLE=0` / `=false` / `=no` (case-insensitive)  → OFF

The escape hatch reuses the existing knob (natural inverse of the
prior polarity) rather than minting a new env-var namespace. It
remains for regression debugging on any downstream decoder graph that
trips a fresh Dawn buffer-lifetime invariant. The single-shot
`BATCH_TVM_DIAG: batch open` line (per-subprocess) proves the fast
path armed; verified 2026-08-11 that default runs emit exactly one
line per subprocess and `BATCH_TVM_ENABLE=0` runs emit zero.

**Root cause of the pre-fix "buffer used in submit while destroyed"
trap.** POOL-TVM's `AllocDataSpace` / `AllocWorkspace` pools cap at
128 / 100 entries. On the 200-kernel VITS decoder, peak-live buffer
count exceeded the cap; subsequent `WGPU_MemoryAlloc` returned
UNTRACKED buffers, and the paired `FreeDataSpace` / `FreeWorkspace`
fell through to `WGPU_MemoryFree → wgpu_wit_buffer_destroy`. That
destroy fired mid-batch — while the shared compute pass's retained
bind-groups still referenced the buffer's handle. At batch-flush
`device.submit()` Dawn detected the destroyed buffer in the pending
command list → validation error → tail-flake correctness FAIL
(cosine=NaN, max_abs_delta=0.094 on the tail-flake MD5 branch).

**Fix** (`tvm-rt-wasm@89e1606`, 2026-08-11): Approach (B) — defer
`WGPU_MemoryFree` during an open batch. `struct WGPU_Batch_st` grew a
`pending_frees` queue. While `batch.active == 1`, `WGPU_MemoryFree`
enqueues the record instead of destroying it. `WGPU_FlushKernelBatch`
drains the queue via a private `wgpu_memory_free_immediate` helper
AFTER the compute pass ends, encoder finishes, and command buffer
submits — every borrow released, buffer.destroy() safe. Semantics
outside a batch are unchanged (immediate free). POOL-cached buffers
never touch `WGPU_MemoryFree` (the pool's `is_free` flip short-
circuits before the fallback), so POOL benefits stay intact on
batched paths for the sub-cap buffer set. Also lands a G13 diag print
on `WGPU_BeginKernelBatch` (single `BATCH_TVM_DIAG: batch open` per
subprocess) so future re-measurements can prove the fast path fired
at least once — addressing the phantom window the audit doc caught.
See [`env-var-gate-audit.md`](env-var-gate-audit.md) §3 for the
audit trail.

The 40-kernel encoder graph passes bit-clean under batching
(`encoder_webgpu_test` matches oracle at `m_p_expanded=1.55e-6 /
logs_p_expanded=7.15e-7 / y_mask=0.0`); the 200-kernel decoder graph
now passes with batching enabled (`wasi-nn-tvm-webgpu-hybrid` bench:
cosine >= 0.99999947, max_abs_delta <= 5.03e-3, snr_db >= 59.8 dB
across 3-5 iterations at load-avg 5-100). Both the reference-md5
(`a01edbe9…`) and stable tail-flake branch (`d8e3a20e…`) MD5s
appear across iterations — same M14.6e tolerance-band behavior as
the unbatched path.

**Re-measurement (2026-08-11, `wasi-nn-tvm-webgpu-hybrid`,
`INFLECT_BENCH_RUNS=3-5`, post-fix tree at
`tvm-rt-wasm@89e1606`):**

| Load avg | Gate OFF wall_med / inference_med | Gate ON wall_med / inference_med | wall improvement | wall_min improvement (cleaner) |
|:---:|---:|---:|---:|---:|
| ~5-7 (first pass) | 4885.9 ms / 3421.4 ms | **2740.9 ms** / 2134.5 ms | **-44%** | (both min captured cold; -35% wall_min: 3211 → 2496) |
| ~100 (second pass) | 4654.9 ms / 3551.2 ms | 3970.0 ms / 3068.4 ms | -15% | -21% wall_min: 3211 → 2550 |

Both passes show BATCH-TVM as a real net win, correctness-clean, at
both low and high load. The pre-fix "~15%" ceiling figure (measured
against the same phantom-window / correctness-failing decoder path)
undersized the win at low load: the actual ceiling is closer to 20-
40% wall depending on which mitigation-noise floor is dominant.

**Load-contamination caveat on the "~5-7 (first pass)" row (added
2026-08-11 late afternoon reconciliation, see
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
§13).** The absolute Gate OFF figure (4885.9 ms wall / 3421.4 ms
inference) sits ~5× above the historical low-load gate-OFF baseline
(~985 ms wall / ~780 ms inference at load-avg 5-10, and 1018.4 ms /
811.7 ms re-measured at 1m load-avg 6.00 on this exact `@89e1606`
tree 2026-08-11 late afternoon). Investigation traced the outlier to
a peer executorch C++ compile (upstream commit `7f64b7c`, landed 13
minutes after `259d195`) sustaining background CPU load during the
bench window — the 1-min `uptime` load-avg snapshot at pass start
under-represented the sustained contention. No code change since
`b62615b` regresses the gate-OFF path; the `89e1606` fix is bounded
to `mem->device->batch.active` control flow (verified by inspection
— unchanged code path outside a batch). The **Δ figures ("-44%"
first pass, "-15%" second pass) may still reflect a real BATCH-TVM
lift** because both configs were measured back-to-back under the
same contamination window, but **the ceiling should be re-measured
on a clean box** before promotion of gate default-ON (concurrent
work; not in scope of this reconciliation). Retain the row as
recorded but treat the absolute numbers as an upper bound driven by
the load environment, not the code path.

**Default-ON promotion (2026-08-11 later, `tvm-rt-wasm@cb1ecba`).**
`INFLECT_BENCH_RUNS=5` × 3 alternating passes at load-avg 6-13 on the
clean-box re-measurement tree the caveat above called for:

| Config | wall_med (across-pass median) | wall_min | inference_med | inference_min | correctness |
|:---:|---:|---:|---:|---:|---|
| Default (BATCH-TVM ON, `BATCH_TVM_ENABLE` unset) | 1051.1 ms | 992.1 ms | 839.5 ms | 788.5 ms | cosine ≥ 0.99999947 |
| Force OFF (`BATCH_TVM_ENABLE=0`) | 1028.8 ms | 977.1 ms | 811.9 ms | 775.0 ms | cosine = 1.0 on reference-md5 iterations |

At the clean-box baseline (~1 s wall_med rather than the 4886 ms
executorch-contaminated baseline the previous section used), the
ON-vs-OFF delta is bounded by noise (~22 ms median, ~15 ms min —
well below the 5-run pass-to-pass variance visible across the three
passes). BATCH-TVM does not visibly regress the current-baseline
wall, and correctness stays green in every iteration
(`max_abs_delta` ≤ 5.03e-3, snr_db ≥ 59.8 dB); both the reference-md5
(`a01edbe9…`) and tail-flake (`d8e3a20e…`) branches appear across
iterations in both configs — unchanged M14.6e tolerance-band
behavior.

Diag print `BATCH_TVM_DIAG: batch open` fires once per subprocess
on default runs, zero times on `BATCH_TVM_ENABLE=0` runs — verified
2026-08-11 via per-iteration stderr capture. The G13 discipline
introduced with `89e1606` is now the shipping default-on observability
signal.

Ship rationale: the shipped baseline no longer benefits from an
observable win from the flip (the promised 15-44% ceiling lived at
the executorch-contaminated 4886 ms baseline; the mitigation arc has
since dropped the floor 5× underneath it), but promoting default-ON
removes the "phantom gate" failure mode — the very same one that
motivated G13. Every future contributor now measures the batched path
without needing to set an env var or verify a passthrough is wired.
The escape hatch (`BATCH_TVM_ENABLE=0`) keeps regression debugging
cheap on the two-line inverse gate. Bind-group caching (the BATCH-TVM
follow-up POOL-TVM unblocks) remains open — expected to close another
100-200 ms at the pre-mitigation baseline; at the current ~1 s floor
the absolute save is much smaller so priority stays low.

Per-kernel crossings drop 13 → 5. On 200-kernel VITS decoder,
per-inference crossings on the kernel portion drop 2,600 → 1,203.
Expected `wasi-nn-tvm-webgpu-hybrid` reduction once the gate is
removed: ~15% wall (33,753 ms → ~28,600 ms, measured during the
runner-hook-active window before the env-var gate landed). Smaller
than the 3× headline number because per-crossing cost on the
removed steps (drops, ends, dispatches) is much lower than the
list<u8>-heavy queue-write-buffer and mapped-range.read the H1 codec
work targets. The H1 + BATCH-TVM combined ceiling still stands at
Phase 1's `~10–15 s`, but decomposition suggests H1 contributes
most of it.

Cognition owns the fork; landed unilaterally on `port/tvm-0.25`
without cross-repo coordination.

Correctness gate: `encoder_webgpu_test` + `decoder_webgpu_test`
tolerance-band pass unchanged. `wasi-nn-tvm-webgpu-hybrid` bench MD5
non-zero (`d8e3a20e...`) with the gate in place.

**Phase 1 predicted result:** `wasi-nn-tvm-webgpu-hybrid` Node+JSPI
drops from ~33 s to **~10–15 s**. H1 alone gives ~2× on the codec
lanes; BATCH-TVM gives ~3× on the crossing count; multiplicative
factor ~2× overall because per-crossing floor (2.5 µs) is dominated
by the reduced crossing count, not the codec.

### Phase 2 — P1 mitigations (~1–2 weeks after Phase 1 measurement)

**A — WIT-level batch ops on `browser:webgpu`.**
Spec change in `tegmentum/browser-wit`: add `create-buffers`,
`queue-write-buffers`, `destroy-many`, `submit-many` variants that
take `list<record>` args. Backward-compatible if legacy singleton
methods stay. Consumers opt in on hot paths.

Producer-side work:
- browser-wit v0.9 spec change (VTK team owns cadence).
- Router-side decoders for batched arg shapes in
  `wit-js-bindgen` webgpu router.
- ORT WebGPU EP rewrite (C++) — accumulate batchable calls per
  Compute node instead of firing them one-shot. Week of C++.
- TVM `webgpu_module.c` — emit batched variants where BATCH-TVM
  from Phase 1 already accumulates.

Reward is additive on top of BATCH-TVM: BATCH-TVM cuts crossings by
collapsing per-kernel encoder/submit noise; A cuts crossings by
collapsing across kernels' create-buffer / write-buffer / destroy
lanes. Combined, targets ~500–800 crossings per inference on the
composed path.

**POOL-TVM — AllocDataSpace buffer pool. ✅ LANDED (fork `11fb531`).**
Cache `WGPU_MemoryAlloc` results in a size-keyed pool inside
`webgpu_device_api.c`, mirroring the existing `AllocWorkspace` cache
(same shape, 50–100 lines of C). Cuts ~80–160 create+destroy
crossings per inference for warm allocators. Same repo as
BATCH-TVM, fires alongside it or immediately after.

Also unblocks bind-group caching (a follow-up inside BATCH-TVM):
stable buffer handles across invocations are the prerequisite for
reusing bind-groups.

**Measurement (2026-08-10, POOL-TVM alone, submodule `11fb531`):**
`wasi-nn-tvm-webgpu-hybrid` (`INFLECT_BENCH_RUNS=5`): median
27,578 ms (min 26,852 ms). Baseline pre-POOL-TVM on same tree, same
bench, same run count: median 27,702 ms (min 27,029 ms). Delta is
inside single-digit-percent noise — bench harness re-launches the
subprocess per iteration, so the pool starts cold and only amortises
within a single inference's ~50-100 intermediate alloc/free pairs.
The predicted ~5% reward assumed warm allocators across successive
inferences; that lands in a long-lived server process (real
consumer shape), not this one-shot bench.

Regression: fork test drivers pass — `encoder_webgpu_test.wasm`
bit-clean (M14.6d/6f baseline), `decoder_webgpu_test.wasm` within
`max_abs_diff < 2e-3` tolerance (M14.6e ConvTranspose flake).
Wasi-nn hybrid smoke md5 shifts from `d8e3a20e…` (M16 documented
4/5 stable) to `b6d81b36…` (new stable branch); pool changes buffer
identity → different Dawn/Metal workgroup racing pattern → different
ConvTranspose reduction ordering → same flake magnitude, different
branch. Consistent with M14.6e "bit-identical WebGPU commands,
non-deterministic reduction ordering in Dawn/Metal"; decoder
tolerance-band gate (2e-3) still holds.

The prerequisite value stands: `AllocDataSpace` now returns stable
buffer handles across the pool's lifetime, which is what bind-group
caching (a BATCH-TVM follow-up) needs to key on.

**Phase 2 predicted result:** `wasi-nn-tvm-webgpu-hybrid` drops from
~10–15 s to **~3–5 s**. A brings the crossing count down another
2–3×; POOL-TVM shaves 5% and enables further work.

### Phase 3 — P2 mitigations (opportunistic, no dependency on 1/2)

**F — Codec fast paths beyond `list<u8>`.**
Producer + consumer symmetry between
`wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs` and
`wit-js-bindgen/js/src/wasmos-loader/codec.js`. Land one at a time,
using the same "peek first tag, if uniform take fast path" pattern
established by H1:
- `record` fast path — helps `buffer-descriptor`,
  `bind-group-entries`, `compute-pipeline-descriptor` (heavy on every
  buffer/pipeline call).
- `list<f32>` / `list<u32>` fast path — helps tvm-webgpu's
  typed-tensor lanes.
- `variant` fast path — skip case-name string in favour of
  index-only wire.

**PIPELINE — WebGPU pipeline pre-warming at load time.**
Change `webgpu_module.c:WebGPUModuleCreate` (and ORT-wasm's
equivalent) to instantiate every kernel's compute pipeline during
`session::load` rather than the lazy path. Small — first-invocation
latency only, since M15/M18 caching already stashes pipelines after
first use.

**Phase 3 predicted result:** `wasi-nn-tvm-webgpu-hybrid` drops from
~3–5 s to **~1–3 s** — within ~5× of standalone's 564 ms.

### Phase 4 — P3 / aspirational (only if Phases 1–3 don't reach acceptable perf)

**B-TVM — AOT command-buffer record.**
Pre-record the graph's kernel dispatch sequence into command buffers
at `session::load` (or first `session::run`), cache bind-groups
(prereq: POOL-TVM stable handles), and at `session::run` only refresh
PODArgs uniforms + submit. WebGPU command buffers are single-use per
spec — re-record per invocation, but without re-doing bind-group /
pipeline plumbing.

Ceiling: per-invocation crossings drop to O(inputs + outputs + N ×
POD writes) — ~200 crossings for 200 kernels. 10–15× reduction vs
Phase 3.

2–4 engineering weeks. High correctness risk (memory planning
invariants must hold across the recording). May push into fork-of-tvm
compiler-side work depending on how memory planning surfaces. Only
justified if Phase 3 numbers still don't clear the acceptable
threshold.

**WORKER — SharedArrayBuffer + worker rewrite.**
Move wasm to a worker thread; host calls become `postMessage`. Avoids
JSPI entirely. Big architectural rewrite: CORS/CORP for SAB,
worker-lifecycle management, GPU context locus (main vs worker),
teardown story. Estimated 3–4 weeks.

**Wrong-axis warning.** JSPI is ~65 ns per crossing (Test 2 vs Test 1
in the micro-bench). At 2,500 crossings that is ~160 µs — a rounding
error against the 100 ms codec total. `postMessage` marshals args
across threads through structured clone or SharedArrayBuffer at
comparable cost to the current codec, plus a full event-loop turn
per crossing (~50–500 µs). May **worsen** the wall time on
fine-grained crossings. Only pursue after Phase 1–3 measurements
confirm codec + count is not the remaining bottleneck.

**H2 — Codegen per-import trampolines.**
Emit specialised JS trampoline functions per component's WIT-import
type at parse time, register directly with V8's wasm-import
machinery. Would close 80–95% of the wasmos-vs-jco gap. But
architecturally against ADR-009's "no per-component transpile step"
principle. Compatible only as an opt-in fast path — consumers with
perf-sensitive components enable it; consumers on
Cloudflare-Workers-style embedders that ban `new Function` /
`WebAssembly.Module` at runtime cannot take it. Tabled unless the
default codec optimisations plateau below the acceptable threshold.

---

## 4. Measurement discipline

Each phase has explicit entry and exit criteria. Numbers below are
predictions; actual gates come from the recorded rows in
`docs/perf-ort-vs-tvm.md`.

### 4.1 Harnesses

Reference rows before/after every phase using these existing
scripts:

| Harness                                                          | What it measures                                    |
|------------------------------------------------------------------|-----------------------------------------------------|
| `scripts/bench-wasi-nn-tvm-webgpu.sh`                            | `wasi-nn-tvm-webgpu-hybrid` on Node+JSPI (VITS decoder) |
| `scripts/bench-wasi-nn-tvm-webgpu-full.sh`                       | `wasi-nn-tvm-webgpu-full` on Node+JSPI (full graph) |
| `scripts/bench-ort-wasm-mobilenetv2-node.sh`                     | ORT-wasm MobileNetV2 through wasmos-browser         |
| `~/git/onnxruntime-wasm/js/tests/perf-per-crossing.mjs`          | Micro-bench: 6 timed layers + codec-scaling curve   |

Reproduce with the same Node version (26 / arm64-apple-darwin) as the
recorded baselines in `docs/perf-ort-vs-tvm.md`. The
micro-bench is deterministic to within a few percent on M-series;
scripts vary more.

### 4.2 Entry and exit criteria per phase

**Phase 1 entry:** All three shell harnesses show current baseline
numbers reproducing within 15% of `docs/perf-ort-vs-tvm.md`'s
last recorded row. `perf-per-crossing.mjs` shows the 2.5 µs
amortised floor and the codec-scaling curve.

**Phase 1 exit:**
- `perf-per-crossing.mjs` codec 256 KB row: **~5 µs** (was 802 µs).
- `bench-wasi-nn-tvm-webgpu.sh` Node+JSPI wall: **~10–15 s** (was
  ~33 s).
- `bench-ort-wasm-mobilenetv2-node.sh` wall: **~15 s** (was ~30 s).
- No M18.10 tolerance-band regression on VITS decoder golden.

**Phase 2 entry:** Phase 1 exit numbers hold across two clean
re-runs. browser-wit v0.9 spec merged in tegmentum/browser-wit.

**Phase 2 exit:**
- `bench-wasi-nn-tvm-webgpu.sh` Node+JSPI wall: **~3–5 s**.
- Crossings per inference (measured via router trace, not just wall):
  **~500–800** on VITS decoder.
- No regression on M18 standalone (Phase 2 doesn't touch that path,
  but confirms no accidental impact).

**Phase 3 entry:** Phase 2 exit numbers hold. Phase 2 or 3 does not
gate the other — F and PIPELINE are additive.

**Phase 3 exit:**
- `bench-wasi-nn-tvm-webgpu.sh` Node+JSPI wall: **~1–3 s** — within
  ~5× of M18 standalone's 564 ms.
- `perf-per-crossing.mjs` router-only dispatch row: down from
  1653 ns to <1 µs (record fast path removes ~800 ns of decode work).

**Phase 4 entry:** Only enter if Phase 3 exit is not clearing an
acceptable threshold for the consumer story (defined as: within order
of magnitude of standalone, or user-visible latency below the
consumer's SLA). If Phase 3 exit lands at ~1 s, Phase 4 is not
justified.

### 4.3 Non-goal: beat standalone

M18 standalone remains the perf ceiling for these workloads. Node+JSPI
has irreducible overhead vs bare wasmtime — the JSPI suspend/resume
mechanism is real per-crossing work, and the tagged codec has
minimum-effort cost even in the H2 endgame. "Within order of
magnitude" is the realistic ceiling.

---

## 5. Cross-repo ownership and coordination

| Change              | Repo                                         | Maintainer         | Branch                | Notes |
|---------------------|----------------------------------------------|--------------------|-----------------------|-------|
| QW-GATE             | wit-js-bindgen                               | tegmentum          | @main                 | 5-min PR; no coordination |
| H1 codec (producer) | wasm-cm                                      | tegmentum          | @main                 | Ship first |
| H1 codec (consumer) | wit-js-bindgen                               | tegmentum          | @main                 | Lockstep with producer |
| BATCH-TVM           | tegmentum/tvm-rt-wasm                        | cognition-owned fork | port/tvm-0.25       | Unilateral; no cross-repo dep |
| A: browser:webgpu batch ops (spec) | tegmentum/browser-wit         | tegmentum (VTK-adjacent) | @main           | v0.9 spec bump |
| A: consumer (ORT-wasm) | onnxruntime-wasm                          | tegmentum          | @main                 | Rebuild against browser-wit v0.9 |
| A: consumer (TVM)   | tegmentum/tvm-rt-wasm                        | fork               | port/tvm-0.25         | Rebuild against browser-wit v0.9 |
| A: consumer (cognition) | cognition (adopt-*)                      | cognition          | @main                 | Rebuild + WIT deps re-sync |
| POOL-TVM            | tegmentum/tvm-rt-wasm                        | fork               | port/tvm-0.25         | Unilateral |
| F: codec fast paths | wasm-cm + wit-js-bindgen                     | tegmentum          | @main                 | Producer + consumer symmetry |
| PIPELINE            | onnxruntime-wasm + tvm-rt-wasm               | tegmentum + fork   | @main + port/tvm-0.25 | Independent; small |
| B-TVM               | tegmentum/tvm-rt-wasm                        | fork               | port/tvm-0.25         | Weeks of work; last resort |
| WORKER              | wit-js-bindgen                               | tegmentum          | @main                 | Aspirational; not scheduled |
| H2                  | wasm-cm + wit-js-bindgen                     | tegmentum          | @main                 | Opt-in only per ADR-009 |

**Coordination hotspots:**

- **H1 wire compatibility.** wasm-cm ships the producer side; every
  wit-js-bindgen consumer downstream must upgrade in lockstep or fall
  back to the legacy tag. Recommend versioned handshake at
  `wasmcm_call_export_v2` entry.
- **A: browser:webgpu spec bump.** VTK is the other listed consumer
  of browser-wit; the spec bump implies a VTK-side re-sync as well.
  Coordinate the release window.
- **Fork tension.** `tegmentum/tvm-rt-wasm@port/tvm-0.25` is
  cognition-owned; BATCH-TVM / POOL-TVM / B-TVM ship independently
  of any upstream TVM cadence. Rebasing onto a later upstream `main`
  is a separate migration cost, not part of this plan.

---

## 6. Risks and non-goals

### Non-goals

- **Not a goal: beat M18 standalone.** Node+JSPI has irreducible
  overhead vs bare wasmtime; realistic ceiling is "within an order
  of magnitude". Standalone remains the fast path for latency-
  critical consumers.
- **Not a goal: change the `wasi:nn` seam.** Both providers keep the
  same public contract. All optimisations are below the wasi:nn
  layer.
- **Not a goal: rewrite the WebGPU EP or Relax VM interpreter.**
  Optimisations are surgical (batch entry points on TVM; fast-path
  codec tags on wasmos-browser). No architectural rewrites.
- **Not a goal: unify jco and wasmos-browser lanes.** They embody
  different bets (per-component transpile vs one-runtime-for-all —
  see wasmos investigation §2). Cognition's ecosystem story
  (composed multi-component) requires wasmos-browser; that constraint
  is the perf setting, not something to fix.

### Risks

- **H1 wire-format mid-flight incompatibility.** Producer + consumer
  must upgrade in lockstep or the tagged wire mis-decodes. Mitigation:
  new tag rather than replacing `TAG_LIST` semantics; guest + JS
  codec fall back to current path when the flag isn't set. Version
  negotiation at handshake.
- **BATCH-TVM correctness on aliased-in-place kernels.** M14.6f's
  shadow-buffer path must sequence its copy-buffer-to-buffer before
  the enclosing pass — aliased kernels (cumsum on the decoder) may
  force a pass break. Correctness gate is the existing M18.10
  tolerance-band bench.
- **A: WIT spec change coordination.** browser-wit has its own
  release cadence driven by VTK's `Rendering/WebGPU` needs. Slower
  to land than fork-internal changes. Sequence so Phase 1 (which
  needs no spec change) can be measured independently before Phase
  2 blocks on spec merge.
- **BATCH-TVM fork drift.** Fork lives at
  `tegmentum/tvm-rt-wasm@port/tvm-0.25`; upstream rebase (any
  future port to `port/tvm-0.26` or later) will need to carry these
  changes forward. Documented in the fork's changelog.
- **B-TVM memory-planning fragility.** WebGPU command buffers are
  single-use per spec; correct re-record semantics depend on stable
  memory planning across invocations. Regression risk is high; this
  is why B-TVM is Phase 4 not Phase 2.
- **WORKER wall-time regression.** postMessage per-crossing overhead
  may exceed the tagged-codec cost. Only pursue after Phase 3
  measurement isolates the remaining bottleneck.

---

## 7. Follow-ups and open questions

- **How does this compose with cognition's
  `tegmentum:ai/inference` seam?** M17.4–6 audit established that
  the current cognition consumer abstraction is
  `tegmentum:ai/inference`, not `wasi:nn` directly (which is the
  provider-side seam). This plan optimises below both — no impact
  on either interface. Confirm the M18.9 host abstraction absorbs
  batch ops from Phase 2 cleanly, or plan a follow-up.
- **Does M18 standalone benefit from any of these?** Standalone
  bypasses wasmos-browser entirely (no codec, no JSPI, no
  transport-impl). BATCH-TVM, POOL-TVM, PIPELINE, B-TVM all live in
  the TVM fork below the boundary — they benefit standalone
  proportionally. QW-GATE / H1 / A / F / H2 all live in the
  wasmos-browser stack — no impact on standalone.
- **Should there be a "wasmos-perf" milestone that groups Phase 1–2
  as tegmentum-org work?** Wasmos-browser lives outside cognition;
  the QW-GATE / H1 / A / F work streams could reasonably be a
  cross-repo epic tracked in tegmentum/wit-js-bindgen or
  tegmentum/wasm-cm with cognition + onnxruntime-wasm + VTK as
  consumer stakeholders. Discuss with tegmentum leadership.
- **Consumer-side "wasmos-browser 2.0" story.** If both Phase 1 and
  Phase 2 land, wasmos-browser's cost model shifts from "codec-
  dominated" to "count-dominated". Does that unlock any workloads
  that were previously infeasible on the composed lane (e.g.
  batched-inference sidecars, larger models)? Worth benchmarking
  after Phase 2 exit.
- **Cognition's "when to recommend Node+JSPI vs standalone" doc.**
  Today the honest guidance is "standalone always, unless the wasm
  must run in-browser". Phase 3 exit likely doesn't change that
  ordering, but the size of the gap changes the calculus for
  batch-heavy server workloads.

---

## 8. Cross-links

**Companion investigations (the source material for this plan):**
- [`~/git/onnxruntime-wasm/docs/boundary-overhead-investigation.md`](../../onnxruntime-wasm/docs/boundary-overhead-investigation.md)
  — per-crossing cost attribution, mitigation ranking on the
  wasmos-browser side.
- [`docs/tvm-boundary-overhead-investigation.md`](tvm-boundary-overhead-investigation.md)
  — per-inference crossing count on TVM, mitigation ranking on the
  provider side.

**Perf story:**
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — recorded rows
  for every provider/lane combination, including the M18 standalone
  reference. §"M17 ORT-wasm" through §"Follow-up: wasmos-browser
  per-crossing overhead investigation (2026-08-10)".

**Architecture context:**
- [`docs/architecture.md`](architecture.md) — ADR-0004 (second-
  provider claim, wasi:nn generalisation) referenced throughout
  perf-ort-vs-tvm.md.
- [`docs/milestone-17-completion.md`](milestone-17-completion.md)
  — M17.4–6 audit of `tegmentum:ai/inference` vs `wasi:nn` seams.
- [`docs/milestone-18-completion.md`](milestone-18-completion.md) —
  M18 standalone reference: what the perf ceiling looks like when
  the JS marshalling stack is bypassed entirely.

**Reference implementations:**
- `tegmentum/tvm-rt-wasm@port/tvm-0.25` — cognition-owned TVM
  runtime fork. Owner of BATCH-TVM, POOL-TVM, B-TVM, INTERP-F,
  PIPELINE.
- `~/git/wit-js-bindgen/examples/wasmos-browser/` — reference
  wasmos-browser implementation. Owner of QW-GATE, H1 (consumer),
  A (router-side), F, WORKER, H2.
- `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs` — CM
  interpreter codec producer. Owner of H1 (producer), F (producer),
  H2 (producer).
- `~/git/onnxruntime-wasm/js/tests/perf-per-crossing.mjs` —
  micro-bench harness. Owner of measurement discipline for Phase
  1–3 exit criteria.

**WIT surfaces affected:**
- `tegmentum/browser-wit` — `browser:webgpu@0.8.0` (current) →
  `@0.9.0` (Phase 2 target with batch ops).
- `tegmentum/wasm-cm` — wire-format flags (Phase 1 H1, Phase 3 F,
  Phase 4 H2). No public WIT change; internal codec ABI change.

---

## 9. Reframed sequence (2026-08-10, post-30s-gap investigation)

The layered attribution in
[`thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md)
found that on wasi-nn-tvm-webgpu-hybrid the ~33 s Node+JSPI wall
breaks down as:

| Root cause | Wall (s) | % of gap |
|---|---:|---:|
| **fs-read tagged list<u8> codec (JS-side + wasm-side)** | **25 – 44** | **75–90** |
| WebGPU handler overhead | 1.5 – 3.5 | 5–10 |
| TVM VM steady-state kernel dispatch | 1 – 2 | 3–6 |
| Wasm-cm per-crossing floor | 0.008 – 0.010 | <0.1 |
| JSPI suspend/resume | 0.001 – 0.002 | <0.1 |
| Other (post-load setup, readback, wrapup) | 3 – 5 | 10 |

This refutes the previous framing that "H1 for `queue-write-buffer`
+ BATCH-TVM per-kernel dispatch" would drop the wall by 2×; on this
workload the dominant `list<u8>` is `fs-read`'s model-file load, not
`queue-write-buffer`. Two-lever framing survives (tagged codec is
still the giant; per-kernel dispatch bloat is still real), but the
per-workload weighting was wrong.

### 9.1 New P0: attack fs-read first

| ID | Description | Est. wall save | Cost | Confidence |
|---|---|---:|---:|:---:|
| **FS-READ-U8-VIEW** ✅ SHIPPED (`bd6845b` + runtime-guest H1 vendored) | Add JS-side TAG_LIST_U8_VIEW to `web/src/runtime/codec.js`; update `fs-read` handler to use `val.listU8(bytes)`. **MEASURED: ~15.7 s saved (37 s → 21.3 s) when landed alone.** | 15.7 s (measured) | shipped | HIGH — matched estimate |
| **~~FS-READ-BULK~~ → SKIP-TAR** ✅ SHIPPED (`0585956` + `File::open` fix) | Superseded by a better shape: `session::load(&per_graph_bytes)` → `session::load(&[])` at both callsites in `crates/wasi-nn-tvm-component/src/lib.rs`, since the Layer-1 primitive discards `module_bytes`. **MEASURED: eliminates fs-read entirely (2 112 → 2 calls, 82 MB → 727 bytes) — combined with FS-READ-U8-VIEW gives 37 s → 5.6 s.** | 31.4 s combined (measured) | shipped | HIGH |
| **~~`ComponentValue::ListU8`~~** — deferred | Was a P0-follow-up for the guest-side codec. Skip-tar removed the fs-read pressure entirely, so this no longer moves the needle on wasi-nn-tvm. Retain for other workloads (cross-component tensor uploads, ONNX bundle passthrough) where real `list<u8>` payloads still flow. | ~0 on wasi-nn-tvm | 1-2 days | superseded |

### 9.2 P1 reshuffle — smaller absolute impact once fs-read is fixed

| ID | Est. wall save (post-FS-READ-fix) | Notes |
|---|---:|---|
| JS-CODEC-FAST-PATHS (list<f32>, list<u32>, record) | ~1.5 s | Same shape as H1; covers queue-write-buffer + mapped-range.read |
| BATCH-TVM (default-ON, `cb1ecba`) | LANDED — noise-bounded at ~1 s baseline | Default-ON gate flip; 15-44% ceiling stays available if any downstream regression re-inflates baseline. Escape hatch: `BATCH_TVM_ENABLE=0`. |
| A (batch WIT ops on browser:webgpu) | 100-300 ms | Only useful if BATCH-TVM ceiling is reached |
| POOL-TVM ✅ landed | 0 (bench cold-start) | Prerequisite for bind-group caching |

### 9.3 P2 reshuffle — per-crossing floor cleanups (now truly floor cleanups)

| ID | Est. wall save (post-FS-READ-fix) | Notes |
|---|---:|---|
| PC-1 TRAMPOLINE-INLINE | ~4 ms | Per-crossing 1.5 µs × 4957 crossings; floor cleanup only |
| PC-2 FRAME-COALESCE | ~100 µs | Rounding error |
| PC-3 ENCODE-INTO-SCRATCH | ~250 µs | Rounding error |
| PC-4 SKIP-CODEC-EMPTY | ~500 µs | Rounding error |
| FIX-1 NAME-INTERN | ~350 ns/call | Amortized over server workloads, not one-shot bench |
| FIX-2 ERR-SLOT-REUSE | ~120 ns/call | Rounding error |
| QW-GATE (debug prints) | 5-10 µs/call | Rounding error |

Retain PC-1 and PC-3 as good architectural fixes for the many-crossing
workloads (streaming inference, browser sidecar patterns) where
per-crossing floor matters. They are NOT critical-path for one-shot
inference like wasi-nn-tvm.

### 9.4 Ceiling estimate — combined fix

Combining FS-READ-U8-VIEW + FS-READ-BULK + `ComponentValue::ListU8` +
JS-CODEC-FAST-PATHS + BATCH-TVM decoder gate:

| Layer | Predicted wall | Delta |
|---|---:|---:|
| Model load | 200-500 ms | –25-35 s |
| WGPU setup | 500-800 ms | –2 s |
| TVM decoder | 500-1000 ms | –500 ms |
| Readback + wrapup | 100-300 ms | –700 ms |
| **Total** | **1.3-2.6 s** | **~34 s saved** |

Lands within **2-5× of M18 standalone's 564 ms** — defensible ceiling
given the ADR-009 one-runtime-binary bet + JSPI + node-webgpu N-API
marshalling floor. Confidence: individual mitigations HIGH-MEDIUM,
combined ceiling MEDIUM (V8 GC pressure changes + wasm.memory grow
patterns shift after fs-read stops dominating).

**Measured 2026-08-10 (SHIPPED): wall_median = 5 604 ms across 3 runs
(MD5 `b6d81b360a5672d80c27430f39153e2c`, stable).** ~2× worse than
optimistic ceiling, ~2× better than pessimistic. The prediction that
"Readback + wrapup" would drop to 100-300 ms was over-optimistic —
TVM's own runtime setup (RelaxVirtualMachineCreateWithPrefix, kernel
registration, device-buffer allocation, memory grow) held at ~4-5 s and
became the new bottleneck. See `docs/thirty-second-gap-investigation.md`
§9.5 for the residual attribution and §9.7 for the revised ranking.

### 9.5 What the reframing does NOT change

- The wasm-cm per-crossing investigation is still accurate about the
  floor (~1.5-1.7 µs). Its priority ordering (PC-1 > PC-3 > PC-4) is
  still correct RELATIVE to itself. The delta is that the whole floor
  is one order of magnitude smaller than the fs-read giant, so
  PC-mitigations move from P0-follow-up to P2 floor-cleanup on this
  workload.
- BATCH-TVM's crossing-count reduction (13 → 5 per kernel) is still
  real and worth 15% of decoder-phase wall at the pre-mitigation
  baseline. Post-fix that's small in absolute ms; **the correctness
  cleanup landed** — `tvm-rt-wasm@cb1ecba` (2026-08-11) inverts the
  gate polarity so BATCH-TVM is default-ON with a `BATCH_TVM_ENABLE=0`
  escape hatch. The Dawn-buffer-lifetime bug that motivated the
  original opt-in gate was fixed in `89e1606` (defer WGPU_MemoryFree
  during open batch); the flip closes the phantom-gate audit loop.
- H1 (TAG_LIST_U8_VIEW on the Rust producer side) is still the right
  shape. Only the JS-side consumer had not shipped it — this
  investigation adds JS-side consumer + updates `fs-read` handler as
  FS-READ-U8-VIEW.
- The "within order of magnitude of standalone" ceiling in §6.5
  Non-goals is unchanged. Realistic post-fix Node+JSPI wall lands in
  the 1-3 s range on the current smoke; standalone at 564 ms remains
  the reference.

---

## 10. Measured outcome — SHIPPED 2026-08-10

All three P0 mitigations from §9.1 landed the same day. Details in
`docs/thirty-second-gap-investigation.md` §9. Summary:

| | Baseline | Post-fix | Delta |
|---|---:|---:|---:|
| wall_median_ms | 37 000 | **5 604** | –31 400 (84%) |
| inference_median_ms | 37 211 | 5 407 | –31 800 (85%) |
| md5 | `d8e3a20e / a01edbe9` | `b6d81b36` | POOL-TVM branch, stable |
| fs-read calls | 2 112 | 2 | -99.9% |
| fs-read bytes | 82 MB | 727 B | -99.9999% |

**Ranking as of shipped state:**

**P0 — SHIPPED**
- FS-READ-U8-VIEW (`bd6845b`) — JS codec fast path for `list<u8>`
- H1 runtime-guest binary (vendored from wasm-cm, SHA `e8905ecc…`,
  untracked at `web/public/runtime/wasmcm_runtime_guest.wasm`)
- SKIP-TAR (`0585956` + File::open follow-up fix) — supersedes the
  planned FS-READ-BULK mitigation, eliminates fs-read entirely rather
  than batching

**Still valuable, but no longer P0 (wasi-nn-tvm workload):**
- BATCH-TVM decoder-gate removal — **LANDED** as a default-ON flip
  (`tvm-rt-wasm@cb1ecba`, 2026-08-11). The Dawn `submit while
  destroyed` trap was root-caused and fixed by `89e1606` (defer
  WGPU_MemoryFree during open batch); the gate polarity was then
  inverted so BATCH-TVM ships default-ON with `BATCH_TVM_ENABLE=0`
  as escape hatch. Absolute wall save at the current clean-box
  baseline: noise-bounded (~20 ms); at the pre-mitigation baseline
  (or any downstream regression that re-inflates it): 15-44% wall.
- JS-CODEC-FAST-PATHS (list<f32>, list<u32>, record) — targets
  queue-write-buffer + mapped-range.read. Measured combined WGPU
  handler cost post-fix: ~650 ms (native WGSL compile dominates,
  codec ~30 ms). Fast paths would save the codec portion — probably
  ~500 ms in aggregate, ~10% of post-fix wall.
- PIPELINE (WebGPU pipeline pre-warming at load) — moves the ~600 ms
  of shader compile out of inference into load. Wall-neutral for
  bench (which counts both under `inference_ms`), UX-positive.

**Deprioritised as post-fix rounding errors on THIS workload:**
- `ComponentValue::ListU8` guest-side variant — skip-tar removed the
  fs-read payloads, so the guest codec has nothing to optimise. Still
  relevant for OTHER workloads with real `list<u8>` cross-component
  payloads.
- All PC-* mitigations (PC-1 TRAMPOLINE-INLINE, PC-2, PC-3, PC-4),
  FIX-1, FIX-2, QW-GATE — per-crossing floor is ~8 ms out of 5 600 ms
  (0.14%). Retain as good architectural work for many-crossing
  workloads (streaming inference, sidecar patterns) but not on the
  wasi-nn-tvm critical path.

**New bottleneck — inside the guest wasm.** 4-5 s of the remaining
5.6 s wall lives inside the guest wasm and is invisible to the
router-hook instrumentation. Most likely candidates: TVM runtime
setup (`RelaxVirtualMachineCreateWithPrefix`, kernel registration,
device-buffer allocation), wasm.memory grow storms in dlmalloc,
wit-bindings tensor extract passes. Attribution would need a wasm-side
sampling profiler; deferred pending a decision on whether 5.6 s
is acceptable for the consumer story.

**Post-hoc: attributed by in-crate profiler
([`docs/guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)).**
The ~5 s residual is dominated by ONE call — decoder
`TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix` at 3316 ms (70% of
inference wall). ~80% of that (~2666 ms) is guest-code execution
between WebGPU handler calls, strongly implicating V8 Liftoff overhead
on the TVM C runtime's kernel/pipeline setup loops. Actual TVM Relax
VM decoder inference is only ~43 ms; SetInput ~113 ms; GetOutput
~207 ms; cross-component + smoke tail ~1 s combined. The ranked
mitigation catalog names GUEST-VMCREATE-DECODER-TIERUP (Node V8
--liftoff-only=false) as the P0 low-cost first lever with a
500-1500 ms ceiling save; refuted the wasm.memory-grow-storms
hypothesis; downgraded the wit-bindings-tensor-extract hypothesis to
&lt;2 ms.

**Operational followups (not yet scheduled):**

- **Vendored runtime-guest binary is untracked.** `web/public/runtime/*.wasm`
  is `.gitignore`'d. Fresh checkouts need to re-vendor from
  `wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`.
  The current `web/scripts/copy-runtime-assets.mjs` reads from that
  path but only if the sibling wasm-cm checkout has been built.
  Consider fetching a pinned release binary or hash-vendoring in the
  copy-runtime-assets manifest.
- **`wasmcm-transpile` release-vs-debug fallback.** `scripts/compose-runtime.sh`
  and `scripts/compose-wasi-nn-smoke.sh` default to
  `~/git/wasm-cm/target/release/wasmcm-transpile`. If only the debug
  binary is present, the scripts error out and require the
  `WASMCM_TRANSPILE=…` env var to point at the debug binary. Consider
  a fall-through with a warning.
- **`try_metadata` shim bug.** The `File::open` workaround in
  `crates/wasi-nn-tvm-component/src/lib.rs::load_json_envelope` is
  in place because `std::fs::metadata` traps at `unreachable` inside
  `wasi_stack.wasm`'s `stat-at` codepath. Real fix: diagnose whether
  wasi-rs, wasi_stack, or the JS-side `fsStat` shim is the offender,
  and unbreak `stat-at` so the intended `try_metadata`-based presence
  probe can replace `File::open` (marginally cheaper — no JS-side
  eager readFileSync on open).
- **`wasi-nn-tvm-hybrid.wasm` variant is not rebuilt on `cargo build
  -p wasi-nn-tvm-component`.** The variant artifact only regenerates
  under `crates/wasi-nn-tvm-component/scripts/build-vits-variant-hybrid.sh`
  (which sets `WASI_NN_TVM_VARIANT=hybrid`). Ordinary cargo rebuilds
  leave the variant stale — this session's initial 21.3 s measurement
  was silently against the pre-skip-tar variant. Consider making
  compose-runtime.sh detect the crate-source-newer-than-variant case
  and auto-run the variant build script.

## Correctness-check strategy for benches with nondeterministic pipelines

**Context.** After `56d0cab` unmasked real bytes flowing through
`browser:webgpu/queue-write-buffer`, the `wasi-nn-tvm-webgpu-hybrid`
bench MD5 became bimodal (see the SHIPPED row in §10 —
`d8e3a20e / a01edbe9`, alternating). Diagnosed 2026-08-10 as the
M14.6e Dawn/Metal ConvTranspose driver flake resurfacing on real
partial-sum inputs; full diagnosis in
[`docs/tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md).
Blast radius: 1 sample out of 262 144, always the last one, cosine
similarity `0.9999995` between the two branches — perceptually
inaudible but hash-diverging by definition.

**MD5 is no longer a safe correctness gate** for this bench (or for
any future bench whose payloads flow through the same WebGPU
ConvTranspose reduction path). MD5 catches "did *any* byte move" and
tail-flake makes that trivially and legitimately-true on every 3rd-4th
run.

**Recommended replacement (this bench, applicable to future
GPU-reduction-flake-adjacent benches):**

1. **Ship a captured reference waveform** in the bench-driver
   directory (~1 MB for the 262 144-sample smoke; comparable for VITS
   full-pipeline). Capture protocol: run 20× on a known-good tree,
   pick the majority-hash's raw bytes.
2. **Assert cosine-similarity ≥ 0.9999** against reference. Detects
   any regression that touches more than a handful of samples; loose
   enough to survive the single-sample tail flake with 10× headroom.
3. **Assert peak `max_abs_delta` ≤ 1e-2** against reference (~2×
   headroom over the observed 5.03e-3 flake magnitude — enough to
   admit both stable branches plus minor driver-noise drift, while
   still ~100× below any perceptually-audible single-sample impulse).
   M14.6e's own decoder-oracle gate is 2e-3; ours is GPU-vs-GPU so
   pair-max can be 2× oracle-to-single-run, and the shipped
   `web/test/fixtures/vits-reference-waveform.json` sidecar records
   this rationale as the load-bearing tolerance value.
4. **Report but do not fail on MD5 mismatch.** Log current + reference
   MD5 in the `BENCH:` summary line so drift is visible; downgrade to
   an advisory field. Alternatively an allowlist of known-good MD5s
   for the current build tree can co-exist during transition.
5. **SNR ≥ 40 dB** as a belt-and-suspenders perceptual-audio check
   for audio-shaped benches. Below CD-quality by a margin, but well
   above any perceptually-detectable impulse threshold on speech
   waveforms.

**Applicability.** All benches that:

- exercise a ConvTranspose (WebGPU) or any op whose WGSL kernel does
  a workgroup-level float reduction, AND
- run through the wasi-nn-tvm or tvm-webgpu-direct path on the
  Dawn/Metal backend.

That covers: `bench-wasi-nn-tvm-webgpu.sh`,
`bench-wasi-nn-tvm-webgpu-full.sh`, `bench-tvm-webgpu.sh`,
`bench-tvm-webgpu-full.sh`. Does NOT cover the wasm-only lanes
(`bench-tvm-wasm.sh`, `bench-ort-vs-tvm.sh` on the CPU rows) — those
stay bit-stable and their MD5 gate is safe.

**Non-recommendation: quantize-then-MD5.** Rounding f32 → int16
before hashing was considered as a swallow-the-noise trick, but the
observed `5e-3` normalized delta maps to ~164 int16 units — bigger
than 1 LSB → the quantized hash still flips. Rejected.

**Coordination.** #267 (GUEST-VMCREATE-DECODER-PIPELINE-BATCH) is
independent of this correctness axis — it changes JS-side pipeline
compile ordering, not kernel-execution partial-sum ordering. The
strategy above ships without a #267 dependency; #267 ships without a
correctness-check dependency.

## ADR-017 TRAMPOLINE-INLINE — landed, TVM-neutral, ORT bench blocked

**Date.** 2026-08-10.

**What landed.** PC-1 Option C per
[`wasm-cm docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`](https://github.com/tegmentum/wasm-cm/blob/main/docs/decisions/ADR-017-trampoline-inline-per-import-seam.md):
raw `env.wasmcm_host_call_v2` extern feature-gated behind
`trampoline-inline`, wired into `host_callback_dispatch` as the
JSPI-suspend host-callback fast path in place of the wit-bindings
shim. Zero wire change; zero snapshot re-blessing; Wall-27
leaf-invariant preserved (audit test in
`wasm-cm crates/wasmcm-runtime-guest/tests/jspi_reentry_direct_extern.rs`
mechanically enforces it — no `with_state` / `GLOBAL` / `borrow*` in
the dispatch body).

Producer commits:

- `16c418a` — `docs(adr): ADR-017 trampoline-inline per-import raw extern seam`
- `8c724cb` — `feat(runtime-guest): ADR-017 trampoline-inline raw-extern fast path`

Consumer commits:

- `wit-js-bindgen 714f216` — `feat(wasmos-loaders): bind env.wasmcm_host_call_v2 ADR-017 fast path`

Vendored binary bumped in
[`web/scripts/vendored-binaries.json`](../web/scripts/vendored-binaries.json)
from wasm-cm ref `41c6b05` (fallback shim path) to `8c724cb`
(fast-path opt-in via `--features trampoline-inline`). The manifest's
`build_cmd` now names the feature — reverting to the fallback shim is
a rebuild without the feature and a `--accept-source` bump.

### TVM-webgpu-hybrid measurements

3-run passes, `INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-tvm-webgpu.sh`
on Apple arm64 / Node 26:

| Run                          | Guest build                                           | `inference_median_ms` | `inference_min_ms` |
| ---------------------------- | ----------------------------------------------------- | --------------------: | -----------------: |
| Baseline (shim path)         | wasm-cm `8c724cb` **without** `trampoline-inline`     |               11397.7 |            10145.9 |
| ADR-017 (fast path opt-in)   | wasm-cm `8c724cb` **with** `trampoline-inline`        |               11429.9 |            11219.4 |

Delta on median: **+32 ms** (0.28 %) — inside the 3-run noise band on
this bench (the min swung by 1074 ms across otherwise-identical
subprocesses, so anything under ~1 s is noise here). The ADR predicted
"~2 ms per prior analysis; TVM path is boundary-cheap now" and that is
what we measured — the fast path is not visible on TVM at this run
count. No regression; no observable win. Consistent with ADR §Reward
and with the reference doc's §3.1 note that PC-1's leverage is on the
per-crossing-dominated ORT path, not on TVM's compute-dominated
inference wall.

MD5 divergence between runs (`d8e3a20e` vs `a01edbe9`) is the
tail-nondeterminism issue tracked in the section above and in
[`docs/tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md).
Unrelated to ADR-017.

### ORT-webgpu measurements — BLOCKED (pre-existing, not ADR-017)

`scripts/bench-wasi-nn-ort-webgpu.sh` fails at instantiate with:

```
wasmcm_instantiate_with_imports_v2: guest err tag=2 trap=0
msg=unsupported feature at this milestone:
    canon-lower target func_idx=23 exceeds the HostCallback's
    declared num_funcs=23
```

Reproduces **identically** with the fallback shim binary
(`5fcb0962…`) — this is not ADR-017 regression, it is the
independently-tracked ORT-adopt bench blocker Agent #268 is
unblocking. Cannot measure the ADR-017 win on the ORT path from this
session; the fast path is nonetheless SHIPPED under the opt-in and
ready to measure the moment #268 lands.

The ADR's expected impact on ORT was
`~200–500 ns × ~2600 crossings = ~0.7–1.3 ms per inference`. Against
the audit's ~30 s ORT inference wall, that's `~0.003 %` — orders of
magnitude below the audit's other bottlenecks. The ADR is still
worth landing because (a) it makes the two hot-path host bindings
(JVM Endive and JS JSPI) speak the same raw-extern wire, simplifying
future cross-host reasoning; (b) it unblocks Option B (funcref-table
per-import specialisation) as a layered follow-on when the ORT bench
becomes measurable; (c) the Wall-27 audit test now mechanically
guards the leaf invariant.

### Ship posture

- **Cognition local:** vendored binary uses the fast path.
- **wasm-cm upstream:** feature stays default-off. Consumers that
  care opt in by rebuilding.
- **Follow-up (deferred):** re-measure on ORT bench once Agent #268
  unblocks. If the measured win holds at ~1 ms/inference on ORT,
  consider promoting `trampoline-inline` to default-on. If it holds
  and the ~200 ns residual (JS-side `Map<providerHandle>` dispatch)
  is worth chasing, spec Option B in a follow-on ADR.
- **JSPI stress test:** the wasm-cm-side audit
  (`tests/jspi_reentry_direct_extern.rs`) verifies the compile-time
  leaf invariant on every `cargo test -p wasmcm-runtime-guest`. The
  wire-level Node-driven JSPI re-entry stress harness the ADR calls
  for is naturally-hosted in this repo (cognition) next to the
  existing `web/test/adopt-*.test.mjs` — a follow-up on this
  perf-mitigation-plan will scope the specific re-entry shape. The
  current TVM adopt bench already re-enters through the host-callback
  path under load with no observed trap on 3-run passes with the fast
  path enabled, which is evidence but not proof.

## GUEST-VMCREATE-DECODER-PIPELINE-BATCH — landed, re-measurement narrows the win to a tepid floor shift

**Date.** 2026-08-10 (continuation from
[`guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
§ "GUEST-VMCREATE-DECODER-PIPELINE-BATCH").

**What landed.** Added `browser:webgpu@0.8.0`'s
`device.create-compute-pipelines-async` — a batched-async sibling of
`create-compute-pipeline` that takes N descriptors and returns N
per-item results. Host drives `createComputePipelineAsync` +
`Promise.all(...)` under the covers so WGSL compilation for the N
kernels progresses in parallel where the WebGPU implementation
supports it. Guest-side, `TVM_RT_WASM_WebGPUModuleCreate` collects
every kernel's shader-module + BGL + PL upfront, then issues ONE
batched compute-pipelines call in place of the previous per-kernel
`create-compute-pipeline` loop.

- Per-kernel WIT crossings on the compute-pipeline stage: `N → 1`
  (75 → 1 on TVM's decoder VMCreate).
- Per-kernel shader-module + bind-group-layout + pipeline-layout +
  POD-buffer crossings: unchanged (4N — the follow-up would be a
  wider "kernel batch" primitive that collapses these too).

Producer commits:

- `browser-wit 1d9b01f` — `feat(webgpu): device.create-compute-pipelines-async (v0.8 additive)`
- `tvm-rt-wasm b62615b` — `feat(port/webgpu): batched pipeline create via device.create-compute-pipelines-async`

Consumer / wire changes:

- `wit-packages/browser-webgpu/wit/webgpu.wit` — synced.
- `crates/tvm-runtime-component/vendor/tvm-rt-wasm` — bumped to `b62615b`.
- `web/src/runtime/speech.js` — router NAMES slot 9 flipped from
  `[method]device.create-compute-pipeline` → `[method]device.
  create-compute-pipelines-async`. Slot count STAYS 23. Rationale:
  LTO stripped the single-item import (no C caller after the
  batched refactor); wit-bindgen slotted the batched method in its
  place. No other slot's wire order moved.
- `web/src/runtime/webgpu-host-impl.js` — added
  `createComputePipelinesAsync(device, descriptors)` returning
  `Promise<Array<{tag:'ok'|'err', val:...}>>` via `Promise.all(...)`.

**Correctness.** MD5 alternates between the two previously-documented
values (`d8e3a20e...` / `a01edbe9...`) — same shape as pre-batch,
consistent with the tail-nondeterminism section above. Pipeline
compilation ordering is now non-deterministic across runs (batched
`Promise.all` doesn't guarantee an order in which native compile
threads finish), which was the a-priori risk called out in the
GUEST-STDIO-BUG session; the observed alternation is unchanged in
distribution, so batching does not appear to have introduced a new
correctness axis on this bench.

### TVM-webgpu-hybrid measurements — noise-bound

Measured on Apple arm64 / Node 26.5, 5-run passes via
`scripts/bench-wasi-nn-tvm-webgpu.sh`, under the same heavy
background load noted in the tier-up experiment above (sustained
load-avg 40-50 from unrelated workloads sharing the box). All values
in milliseconds.

| Run pass                              | inference_min | inference_med | wall_min | wall_med |
| ------------------------------------- | ------------: | ------------: | -------: | -------: |
| Baseline (pre-batch, from investigation doc §Phase-attribution)                             |             — |          4712 |        — |     4919 |
| PIPELINE-BATCH (5-run pass 1)         |          5260 |          5625 |     5517 |     5948 |
| PIPELINE-BATCH (5-run pass 2)         |          4503 |          4609 |     4706 |     4841 |
| PIPELINE-BATCH (5-run pass 3)         |          6983 |         12205 |     7207 |    12492 |

**Interpretation.** Two of three 5-run passes straddle the baseline
median (one below at 4609 med, one above at 5625 med, one wildly
noisy at 12205). Under this level of background load the bench cannot
distinguish a 100-400 ms shift, which is the range the
attribution predicted for this mitigation (200-400 ms on the JS-
handler side per §GUEST-VMCREATE-DECODER-PIPELINE-BATCH in
`guest-wasm-bottleneck-investigation.md`). **Follow-up:** re-run on
an unloaded box with `INFLECT_BENCH_RUNS=20+` per pass to get a
tighter estimate. If the win holds around the predicted floor, this
is the cleanest of the P0 mitigations to ship as default-on. If it
comes back neutral, the P0 promotion in the investigation doc should
be revisited — the C-runtime overhead attribution
(~2666 ms in the 3316 ms decoder VMCreate) may be misattributed and
the wider "kernel batch" collapse (module + BGL + PL + POD buffer in
one crossing) is the fallback follow-on.

### TVM-webgpu-hybrid re-measurement — N=20 per pass, quieter box

Second measurement pass on Apple arm64 / Node 26.5, same
`scripts/bench-wasi-nn-tvm-webgpu.sh`, this time at
`INFLECT_BENCH_RUNS=20` per pass to shrink the median's error bars.
Box was quieter than the first pass above (load-avg drifted 7-20
across the session, vs 40-50 in the first pass) but not truly idle;
this is called out as a caveat below.

All values in milliseconds. Baseline row unchanged from the
investigation doc §Phase-attribution.

| Run pass                                            | inference_min | inference_med | wall_min | wall_med |
| --------------------------------------------------- | ------------: | ------------: | -------: | -------: |
| Baseline (pre-batch, N=3, from investigation doc)   |             — |          4712 |     4913 |     4919 |
| PIPELINE-BATCH pass 1 (N=20)                        |          4502 |          4653 |     4713 |     4854 |
| PIPELINE-BATCH pass 2 (N=20)                        |          4515 |          4773 |     4715 |     4985 |
| PIPELINE-BATCH pass 3 (N=18)                        |          4478 |          4544 |     4680 |     4746 |
| PIPELINE-BATCH combined (N=58)                      |          4478 |          4646 |     4680 |     4847 |

Pass 3 was interrupted at iteration 19/20 by a concurrent edit to
`web/src/runtime/speech.js` from a co-landing agent (unrelated
`WEBGPU_NUM_FUNCS` refactor in flight — Node re-imported the mid-flight
module and hit a `ReferenceError`). 18 iterations had already completed
against the pre-edit source; their numbers are consistent with passes
1-2 and are kept in the table with `N=18` called out. No pass 3 iteration
after the edit is included in the aggregate.

Combined per-run distribution (N=58 successful runs):

- wall min = 4680, p10 = 4698, med = 4847, p90 = 5620, max = 8781,
  mean = 5108, sd = 673.
- inference min = 4478, med = 4646, mean = 4890, sd = 653.

**Interpretation.**

- **Median shift is inside the noise band.** wall_med moved from 4919
  (baseline N=3) to 4847 (post-batch N=58) — delta -72 ms (-1.5%). Well
  under one standard deviation of the per-run distribution (sd=673) and
  smaller than the per-pass median swing (4746-4985, a 240 ms spread
  across three passes). Cannot claim a median win.
- **Floor shift IS visible and IS in the predicted 200-400 ms range.**
  wall_min moved from 4913 (baseline) to 4680 (post-batch) — delta
  -233 ms. All three post-batch passes cluster tightly on the floor
  (wall_min = 4713 / 4715 / 4680; 35 ms spread across passes). This is
  the shape of a fixed per-crossing overhead being removed: when nothing
  else is competing for the CPU or GPU compile pipeline, the batched
  call saves ~230 ms that shows up at the floor even though load-driven
  tail noise submerges it in the median.
- **inference (wall minus JSPI boot) mirrors wall.** inference_med
  4646 vs baseline 4712 = -66 ms (noise); inference_min 4478 vs
  baseline `—` (not recorded in baseline doc, but inference is bounded
  above by wall so the floor moved at least as far as wall's did).

**Verdict.** TEPID. Real but small — the floor moved in the predicted
direction by the predicted magnitude, the median did not shift beyond
noise. Consistent with the wider "kernel batch" hypothesis in the
investigation doc: batching *just* the compute-pipeline crossing takes
1 of the 4N per-kernel crossings out of hot path; the remaining 3N
(shader-module + BGL + PL + POD-buffer) dominate what's left.

**Correctness sanity-check.** MD5 distribution over 58 runs:
`a01edbe9...` × 37, `d8e3a20e...` × 23. Same two-value alternation the
pre-batch bench emitted (documented in the tail-nondeterminism
investigation doc). No new value appeared. Batching does not appear to
have introduced a new correctness axis on this bench, as the initial
measurement above already observed on the smaller sample.

**Caveats.**

- Baseline N=3 median has its own ±150-200 ms error bar; the -72 ms
  median delta is on the same order as that error bar even before the
  post-batch noise floor is considered.
- Baseline was measured with a different MD5 (`b6d81b36...` in the
  investigation doc phase-attribution table) than the alternating pair
  the current bench emits. The tail-nondeterminism section discusses
  why the emitted MD5 shifts across sessions; wall-time-wise these MD5
  values are believed equal-cost, but a strict apples-to-apples check
  would require re-benching pre-batch code on this session's box under
  matched load. Skipped this session — the git-checkout dance to
  regenerate the pre-batch variant (submodule downgrade + variant
  rebuild + router revert + recompose) was scoped out because a
  concurrent agent was editing `web/src/runtime/speech.js` during the
  measurement window, making a matched pre-batch rebuild unsafe.
- Load was not truly idle. p90 wall (5620) is 940 ms above the floor
  (4680), which is the same load-driven tail the first measurement
  pass showed, just less extreme. A truly-idle box would likely tighten
  sd further and might reveal whether the median delta is truly zero
  or truly ~-72 ms.

**Ship posture (unchanged from initial measurement).** No change to
the ship recommendation: cognition-local vendored `tvm-rt-wasm` stays
at `b62615b`; browser-wit / tvm-rt-wasm upstream shape unchanged;
router NAMES slot 9 remains `create-compute-pipelines-async`.
Promoting to a default-on P0 win in the investigation doc is now
weakly supported by the floor shift, but the median did not move enough
to justify a strong "clean win" claim. Follow-on
`wider-kernel-batch-investigation.md` remains the next lever if
median-level shift is wanted.

**Ship posture.**

- **Cognition local:** vendored tvm-rt-wasm at `b62615b`; router
  wired; bench functionally OK.
- **browser-wit upstream:** pushed as additive @0.8.0 method. No
  version bump — existing consumers unaffected until they opt into
  the new method.
- **tvm-rt-wasm upstream:** pushed on `port/tvm-0.25`. The batched
  path is unconditional; no CMake gate. Hosts that don't provide
  `create-compute-pipelines-async` will fail at composition time.
- **wit-js-bindgen:** no changes required — the wasmcm-runtime-guest
  wasm is data-driven from the composed component's declared
  interface type. Any host that provides the routing layer just
  needs its router NAMES updated.

**Design note — batched-only vs coexistence.** The tvm-rt-wasm C
runtime removed the WGPU_FunctionCreate single-item path from the
compute module-load loop; LTO then stripped the single-item WIT
import from the composed guest binary. This means the composed
guest imports ONE pipeline method (the batched one) rather than
BOTH. Router NAMES slot 9 accordingly flipped from
`create-compute-pipeline` → `create-compute-pipelines-async`.
Alternative design (keep both paths, gate via env var) was
rejected: the router side would need to keep both slots wired, and
the guest's slot ordering depends on which methods LTO retains —
neither is worth the complexity for a targeted perf lever. Callers
that need the single-item path can re-introduce a reference to
`WGPU_FunctionCreate` in their guest to keep the import alive
(shift-tolerant router NAMES would then need to be provided by the
host).

## Wider kernel-batch primitive — scoped, verdict PAUSE + measure first

**Date.** 2026-08-10 (companion to PIPELINE-BATCH section above).

**Doc.** [`docs/wider-kernel-batch-investigation.md`](wider-kernel-batch-investigation.md).

**Question.** After PIPELINE-BATCH collapsed 75 per-kernel pipeline-
create crossings into 1, the "next lever" would be a wider batched
primitive that also collapses the four remaining per-kernel setup
crossings (shader-module + BGL + PL + POD-buffer) — i.e. 4×75 = 300
crossings into ~1. Is that worth 2-3 weeks of implementation?

**Findings (crossing enumeration).** Post-PIPELINE-BATCH, decoder
VMCreate issues **301** WIT crossings on the 75-kernel loop: 4 per
kernel setup (module + BGL + PL + POD-buffer) plus 1 batched pipeline
call. Confirms the "~300-450 pre-batch, ~5 per kernel" figures in
`guest-wasm-bottleneck-investigation.md` — actual count is 4 per
kernel post-batch (not 5). Detailed enumeration in the investigation
doc §2.

**Findings (impact).** Naive lower bound is ~500 µs (300 × 1.7 µs
per-crossing floor) — invisible on a 3316 ms wall. Optimistic upper
bound is ~500-1000 ms *if* the reframed "per-crossing shim
dominates guest-side gap" hypothesis in
`guest-wasm-bottleneck-investigation.md` is right. Base case with
prior-calibration adjustment: **50-200 ms** — inside the current
bench noise band. The 2666 ms guest-side attribution is unexplained
by any characterised per-crossing overhead (arithmetic doesn't work
either way; see investigation doc §4.3).

**Findings (cost).** 2-3 weeks calendar: 1-2 d browser-wit spec
(Option A mega-batch `create-kernels-batch`), 3-5 d tvm-rt-wasm
caller refactor, 1-2 d JS handler, 1-2 d cognition integration +
bench + correctness gates. Risk: composite-resource lifetime rules,
Dawn/Metal behavior under bulk creation, TAG_LIST_U8_VIEW coverage
on nested `list<string>`, cosine-similarity correctness gate
infrastructure.

**Verdict: PAUSE + measure first.** Two blocking-shape concerns:
(1) PIPELINE-BATCH's own measurement is inconclusive under load
(#271 doing clean re-measure); its result directly informs the wider-
batch impact estimate. (2) The 2666 ms guest-side gap is unattributed
— committing 2-3 weeks without knowing whether that gap is per-
crossing shim overhead (batching addresses) or guest-side C compute
(batching does not address) is speculative.

**Cheaper next step.** Two ~1-day experiments would retire the
uncertainty:
- **Inline crossing timer** in tvm-rt-wasm C runtime around each of
  the 4 per-kernel setup crossings. If the 4×75 setup crossings
  account for >1500 ms of wall, PROCEED becomes viable. If <500 ms,
  REJECT and reframe.
- **BGL/PL de-duplication prototype** inside the C runtime (no WIT
  change) — cache by `(num_handle_args, write_access_tuple)`. Would
  collapse maybe 75+75 crossings to ~20+20 with no cross-repo
  coordination. If it captures a big chunk of the wider-batch
  ceiling for 5% of the cost, wider batch is REJECTED in favour of
  this local optimisation.

**If PROCEED after measurements:** recommended shape is Option A
(single `create-kernels-batch` returning `list<result<kernel, gpu-
error>>`) — Option B (per-primitive batches) halves the theoretical
savings for maybe 40% of the cost; Option C (streamed builder)
doesn't reduce crossings.

**ORT-lane applicability.** ~zero. ORT's WebGPU EP doesn't have
75 pre-built kernels to hand a batched primitive; wider batching is
a TVM-only lever.

## GUEST-CONSTANTS-BULK-UPLOAD — attributed to the residual 2340 ms guest-side gap

**Date.** 2026-08-10 late evening (follow-on to the wider-kernel-batch
REJECT + reframe verdict above).

**Doc.** [`docs/tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md).

**Question.** After wider-kernel-batch was REJECTED (setup crossings sum
to only 326 ms of the 2666 ms unexplained guest-side gap), where does
the residual 2340 ms live?

**Finding.** The **Relax VM constants copy loop** in
`vendor/tvm-rt-wasm/src/backends/relax_vm/relax_vm.c:167`. The 75-kernel
VITS decoder has **235 DLTensor constants** (12,434,752 bytes total)
that get uploaded CPU→WebGPU during VMCreate via
`RelaxVM_CopyTensorToRegister`. Each constant triggers **2 WebGPU
crossings** (`create-buffer` + `queue-write-buffer`), so **470
crossings** drop into VMCreate.

Under low system load (load-avg 5): ~103 ms wall (0.22 ms/crossing).
Under high load (load-avg 30-50, matching prior investigation era):
~2635 ms wall (5.6 ms/crossing). The 25× load-sensitivity multiplier
is what made this loop invisible in prior investigations, which
weren't instrumenting `RelaxVirtualMachineCreateImpl`.

Neither the wire-format parse (fmap+smap; measured 0.17 ms combined)
nor Stage 1 between-crossings body work (calloc+memcpy+bgl_entries
build; ~1 ms across 75 kernels) explains any measurable share of
the gap.

**Baseline drift caveat.** Uninstrumented current baseline measures
~780 ms inference at load-avg 5 — dramatically lower than the ~4700
ms figures in prior sections. Any published "wall improved by X ms"
mitigation claim needs to be normalised against the load regime the
measurement was taken under.

**Mitigation shapes** (from investigation doc §5):

- **GUEST-CONSTANTS-BULK-UPLOAD Option 1** — coalesce all 235 constants
  into one big buffer with one `create-buffer` + one `queue-write-
  buffer` crossing. Ceiling: 470 crossings → 2. In-crate only; requires
  `WGPU_Memory_st` gain a `parent_buffer_h` + `offset` for aliasing
  sub-allocations. **P0, ~1-2 weeks, HIGH-confidence ceiling.**
- **GUEST-CONSTANTS-BULK-UPLOAD Option 2** — `create-and-write-buffers-
  batch` primitive in `browser:webgpu@0.9.0`. Cross-repo WIT change;
  same ceiling as Option 1. Cleaner but more coordination cost.
- **GUEST-CONSTANTS-CACHE** — cross-inference cache of uploaded
  constants (P1, ~3-5 days). Zero benefit on cold first VMCreate; big
  save on second-and-later. Needs a persistent-session bench to measure.
- **GUEST-WGSL-COMPILE-CACHE** — cache `shader_module_h` by hash of
  WGSL source (P1, ~1 week). Attacks the load-insensitive 265 ms
  shader-module cost. Only helps repeated VMCreates unless TVM emits
  duplicate WGSL across kernels (unmeasured).

**Verdict.** Recommend firing GUEST-CONSTANTS-BULK-UPLOAD Option 1
next. Ceiling wins under load are the biggest lever remaining on the
TVM lane; the in-crate scope keeps the blast radius manageable; the
correctness gate (cosine-similarity per
`tvm-webgpu-tail-nondeterminism-investigation.md`) is already
established.

**Update 2026-08-11 — Landed, gated OFF by default.** Plumbing
LANDED. Upstream commits on `port/tvm-0.25`: `0e74392` (bulk primitive
+ aliasing sub-buffers, 470 crossings → 2) + `4f7dfdc` (env-var gate).
Vendor bumped to `4f7dfdc`.

Measurement on this box (Node 26 + Dawn/Metal, load-avg 12-22):
`inference_median` **796.3 ms** default vs **838.6 ms** with
`TVM_BULK_UPLOAD_ENABLE=1` — a **~40 ms net regression at this load
regime**, driven by the aliased-binding tax across ~200 kernel
dispatches per inference (Dawn's per-dispatch resource-usage tracker
does more work for many-bindings-from-same-underlying-buffer than
for N distinct small buffers). Correctness gate green with gate on
AND off (cosine=1.0000, max_abs_delta=0.0, SNR=+Inf, pass=true).

**Update 2026-08-11 (later) — High-load ceiling VERIFIED, partial
materialisation.** Under sustained high load (`yes > /dev/null &`
× 40 background procs, 5-min load-avg 42-95), 24 iterations per
config, alternating passes:
- Gate OFF median `inference_ms` = **3632 ms**
- Gate ON  median `inference_ms` = **2972 ms**
- **Gate ON is 660 ms faster (median) at high load — 18 % reduction.**
- Correctness gate green across all 48 iterations, both configs.

The predicted **~2360 ms save** at load-avg 30-50 (§10 "Ceiling under
high load") materialised at **~28 %** of the extrapolated ceiling.
Over-shoot attributed to (a) per-crossing cost saturating rather than
scaling linearly with load-avg, and (b) the aliased-binding tax
itself scaling with load (~40 ms at load 12-22 → ~120 ms at load 42-95).
See `docs/tvm-vmcreate-parse-investigation.md` §11 for the full
method + attribution.

**Verdict:** KEEP gate default OFF. Env var stays as an operational
lever for known-sustained-high-load deployments (server-side TTS
batch pipelines under multi-worker inference contention). Do not
flip default ON — the low-load regression (~40-115 ms per inference)
would degrade the common desktop/edge case.

**Env-var passthrough prerequisite.** `web/src/runtime/speech.js`
`env-count` / `env-get-at` handlers previously returned 0 envs — the
adopt bench harness silently swallowed any `TVM_*` / `BATCH_TVM*`
shell env. Fixed with a small allowlisted passthrough so bench-time
gate flips work from the shell without a code change. Required for
any future bench that touches a `getenv`-gated primitive in the
tvm-rt-wasm C runtime.

**Update 2026-08-11 (later still) — Low-load re-measurement with
fixed passthrough.** Re-ran the low-load bench (`INFLECT_BENCH_RUNS=10`,
6 passes alternating OFF / ON, no background-load induction, 5-min
load-avg drifted 6.76 → 10.04 across the sweep) with the env-var
passthrough independently proven end-to-end (JS-side probe + guest
`RUNTIME_TRACE=1` shows the guest actually calls
`wasip2:host/primitives.env-count` / `env-get-at`, see
`tvm-vmcreate-parse-investigation.md` §12.1):

- Warm-only aggregate (iters 2-10 × 3 passes, n=27 per config):
  - Gate OFF warm-median `inference_ms` = **785.0 ms**
  - Gate ON  warm-median `inference_ms` = **834.2 ms**
  - **Gate ON is 49 ms slower (warm-median) at low load — +6.3 %
    regression.**
- Load-bucketed pairs: +52 ms delta at load-avg ~7, +45 ms at ~7.5,
  +17 ms at ~10 — the regression fades monotonically as load rises,
  consistent with §11's finding that gate ON becomes a win once
  load-avg passes ~30.
- Correctness gate green across all 60 iterations, both configs.
  Same two Dawn/Metal ConvTranspose branches
  (`tvm-webgpu-tail-nondeterminism-investigation.md`) appear at
  similar rates in both configs — gate is not attributable.

The low-load regression is **REAL, not phantom.** The phantom-era
+42 ms measurement (gate-OFF-vs-gate-OFF) happened to closely match
the true +49 ms regression by coincidence; the underlying method
was still broken and any similar-magnitude phantom-era finding must
be re-run before it can be trusted (guardrail G13).

**Verdict unchanged — KEEP gate default OFF.** Both regimes are now
measured with the passthrough proven end-to-end: -660 ms warm-median
win at load-avg 42-95, +49 ms warm-median regression at load-avg
7-10. If default-ON were ever considered on the strength of the
high-load win, the +49 ms low-load regression would need to be
re-weighted against the fraction of the deployment footprint running
at load-avg > 30 sustained; absent that population data, default-OFF
minimises worst-case regret for the common case.

**ORT-lane applicability.** Unknown. ORT's constants sit inside the
ONNX GraphProto — its own weight-upload path lives in the WebGPU EP
kernel launcher, not a VM-create loop. Analogous investigation on
the ORT provider would need its own instrumented pass; not scoped
here.

## 11. ORT-side deep profile — attribution of the 62-104 s wasi-nn-ORT bench (2026-08-10)

**Date.** 2026-08-10 (evening, after `thirty-second-gap-investigation.md`
§10.7.2 recorded the baseline).

**Doc.** [`docs/ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md).

**Question.** With §10.7.2's baseline of 62-104 s wasi-nn-ORT adopt-mode
inference wall pinned but unattributed, where does the time actually go?
Direct analog of the TVM-side `guest-wasm-bottleneck-investigation.md`
pass that decomposed the 5.6 s TVM residual into 70% VMCreate.

**Method.** Same profile-mod + batched-flush pattern as the TVM pass —
14 marks in the smoke consumer + 10 in the wasi-nn-ort-component
satisfier + a JS-side per-canonical-index WebGPU crossing counter in
`speech.js`. Reverted before commit. N=3, argmax=470 held.

**Findings (phase attribution, median run).** Phases sum to within 1%
of measured `inference_ms`:

| Phase | Wall (ms) | % |
|---|---:|---:|
| smoke: `fs::read(model.ort)` (14 MB) | 9874 | 15.8 |
| smoke: `fs::read(input.bin)` (588 KB) | 365 | 0.6 |
| graph::load: 14 MB `list<u8>` cross-component crossing (smoke → satisfier) | 6836 | 10.9 |
| nn-ort-comp: `ort::Session::load` (ONNX parse + WGSL compile + EP setup) | 6304 | 10.1 |
| init_execution_context + Tensor::new + compute cross | 240 | 0.4 |
| **`session.run` (ORT inference)** | **37561** | **60.2** |
| return path | 4 | ~0 |
| **Total** | 62184 | 100 |

**Findings (WebGPU crossings).** 3108 per inference, dominated by 522
create-buffer + 522 buffer.destroy (5 buffer alloc/free per op), 319
queue-write-buffer (~3 uniform uploads per op), 101 on-submitted-work-
done (sync GPU fence after EVERY submit), 101 map-async + mapped-range.read
+ buffer.unmap (readback path per op), 57 create-shader-module + 57
create-compute-pipeline (single-item, not batched), 101 dispatch-workgroups.
**JS-side WebGPU handler wall totals ~430 ms** (sync + async) — only
~1% of `session.run`. **~99% of session.run is guest-side** (ORT-wasm
C++ under V8 wasm + 101 JSPI stack unwinds for the sync fences).

**Findings (comparison to reference lanes).** Cognition's adopt-path
`session.run` = 37.5 s vs upstream Node+JSPI direct `INFERENCE_MS` =
29.7 s (~26% gap, inside run-noise). Cognition's `inference_ms` = 62 s
vs upstream direct `wall_ms` = 33 s (25 s cognition overhead lives in
fs::read + list<u8> cross + Session::load + adapter tail — all
attackable).

**Ranked mitigations** (impact bands are pessimistic, per calibration —
see doc for confidence + blast-radius detail):

1. **ORT-EP-SUBMIT-BATCH** — **REJECTED 2026-08-10 late** — coalesce
   ORT-wasm's per-op submit + fence loop; 101 sync fences → ~5-15
   batches. Original estimate 5-15 s save of session.run (of 37.5 s).
   Prototype landed as a build-time-flagged early-return in
   `WebGpuContext::WaitSubmittedWorkDone()` on the ORT-wasm side
   (`ORT_WEBGPU_SKIP_PER_OP_FENCE`, with a `used` static anchor keeping
   the extern reachable so wasm-ld doesn't strip the import). Warm-
   state 5-iteration A/B (argmax=470 held across all runs) showed
   **zero measurable save**: baseline inference_ms 1858-1979 ms vs
   fix 1953-1977 ms, with baseline-vs-baseline pass variance (+115 ms
   on min) larger than the baseline-vs-fix delta. The 214 ms JSPI
   async wall the doc measured on the fences was not "waste" — it
   overlapped with GPU work that subsequent map-async / next-Submit
   would have to wait for anyway. Fully reverted; no upstream
   onnxruntime-wasm commit. See
   `docs/ort-104s-bench-investigation.md` §"Prototype outcome
   (REJECTED)" for the full A/B table + why-the-prediction-failed
   reasoning. **New top-tier levers**: WGSL-compile cold-start
   (~28 s of the 37 s cold session.run, best attacked by shader /
   pipeline caching) + the remaining cold-start attribution table
   items.
2. **FS-READ-CHUNK-SIZE** (P1, ~1-2 d, MEDIUM-HIGH confidence) — bump
   wasi_stack's fs::read chunk size (currently probably 4-8 KB → 200-
   3500 crossings for 14 MB); 1 MB chunks would collapse to ~14
   crossings. Save 3-8 s of fs::read (of 9.9 s). Fix in vendored
   `~/git/wasi-rs/wasi-p2-filesystem-cm/`.
   **SHIPPED 2026-08-10 late — wasi-rs `perf/file-read-chunk-1m`
   branch (`a6bd241` on `origin/perf/file-read-chunk-1m`).** Measured
   delta on the local re-baselined box (post-ADR-017 the wall shrank
   30x from the §11 baseline, so absolute save is proportionally
   smaller): 3-run inference median 2452.2 ms → 1944.0 ms
   (−508 ms, ~20 % reduction), argmax=470 held across all 6
   runs, TVM smoke unaffected (773.2 → 781.1 ms, md5 reference
   match). Full reconciliation in
   `docs/ort-104s-bench-investigation.md` §FS-READ-CHUNK-SIZE update.
3. **GRAPH-LOAD-BYTES-VIEW-SEAM** (P1, ~2-4 d wasm-cm, MEDIUM
   confidence) — extend TAG_LIST_U8_VIEW-shaped fast path to the
   guest→guest cross-component crossing between smoke and satisfier.
   Save 4-6 s of graph::load (of 6.8 s wit-bindgen cross).
4. **ORT-EP-BUFFER-POOL** (P2, ~2-5 d upstream, MEDIUM confidence) —
   per-session WebGPU buffer pool inside the browser-webgpu EP; 522
   alloc/free → near-zero after warm-up. Save 1-3 s of session.run.
5. **ORT-SESSION-LOAD-CACHE** (P2, ~3-7 d upstream, LOW-MEDIUM
   confidence) — cache compiled session + WGSL on disk; second-and-
   later cold starts skip 3-5 s of session.load. Requires ORT-wasm
   feature investigation first.
6. **ORT-EP-COMPUTE-PIPELINE-BATCH** (P3, ~1 d upstream, LOW
   confidence) — batch the 57 in-session-run pipeline compiles.
   Save ~100-300 ms; cheap but small ceiling.

**Refutes.** §10.7's "the ORT lane is per-crossing dominated"
prediction — refuted. Per-crossing floor across 3108 crossings ≈
30 ms, < 5% of wall. The ORT lane is **guest-CPU dominated**
(ORT-wasm C++ execution under V8 wasm), not per-crossing dominated.

**Next agent.** ORT-EP-SUBMIT-BATCH is the highest-leverage lever;
upstream at `~/git/onnxruntime-wasm`. FS-READ-CHUNK-SIZE is a
cognition-adjacent fallback with tighter scope + higher confidence.

### 11.1 Reconciled baselines — 62 s vs 104 s is NOT a regression, it's cold-vs-warm (2026-08-10 late)

**Two medians float around this bench and they measure different
warm states of the same box, not different code:**

- §10.7.2 pass (uninstrumented, first N=3 of the day): inference
  127.7 / 103.7 / 92.5 s — **wall_med 103,968 ms, inference_med
  103,673 ms**.
- §11 attribution pass (instrumented, later same day, byte-identical
  harness — only intervening commits are docs): inference 104.0 /
  62.4 / 51.9 s — **inference_med 62,426 ms** (the number the
  attribution table above sums to).

**Root cause of the 42 s gap: OS/GPU-driver cache warming persists
across subprocesses.** The bench discipline is one inference per
subprocess (V8 heap cold every subprocess), but Metal shader binary
cache (kernel-level, persistent) + OS page cache for the 14 MB
`.ort` fixture do not reset between subprocesses. Every phase in
the instrumented set shows the same monotonic decline
(`session.run` 72.5 → 37.6 → 30.3 s; `session.load` 10.1 → 6.3
→ 5.2 s), the shape you get when WGSL→Metal compilation is
benefiting from cache hits that grow across the day.

**Reconciled baselines for mitigation impact measurement:**

- **Cold-start baseline: ~104 s inference_med / ~104 s wall_med.**
  Use for mitigations that touch the cold-start path — fs::read,
  Session::load, cross-component list<u8> — because a warm-cache
  bench understates cold-start cost.
- **Steady-state baseline: ~62 s inference_med.** Use for
  mitigations that touch the hot path (per-op session.run
  behavior) — SUBMIT-BATCH, BUFFER-POOL, COMPUTE-PIPELINE-BATCH —
  because warm baseline has lower variance for detecting inner-
  loop deltas.

**Per-mitigation baseline routing:**

| Mitigation (this §) | Phase touched | Baseline to measure against |
|---|---|---|
| ORT-EP-SUBMIT-BATCH (§11 #1) | session.run per-op fence loop | steady-state ~62 s |
| ORT-EP-BUFFER-POOL (§11 #4) | session.run per-op buffer churn | steady-state ~62 s |
| ORT-EP-COMPUTE-PIPELINE-BATCH (§11 #6) | session.run lazy pipeline compile | steady-state ~62 s |
| FS-READ-CHUNK-SIZE (§11 #2) | graph::load fs::read | cold ~104 s |
| GRAPH-LOAD-BYTES-VIEW-SEAM (§11 #3) | graph::load cross-component | cold ~104 s |
| ORT-SESSION-LOAD-CACHE (§11 #5) | Session::load on second-and-later cold starts | per-inference cold on a serialized session (separate methodology) |

**Guidance for future measurement passes** (see
`docs/ort-104s-bench-investigation.md` §"Baseline methodology" for
full text):

- Report BOTH cold-wall AND steady-inference numbers. Do NOT
  conflate them into a single "the ORT bench is X seconds"
  statement.
- Cheap pattern: run N=5 in one sh invocation; report Run 1 wall
  (cold) + median of Runs 2-5 (steady).
- Do NOT modify the harness in the middle of a mitigation
  measurement pass — before/after must share a harness commit
  hash.
- Log the current harness commit hash in the BENCH: line so future
  readers can distinguish code-drift from warm-state drift.

**No code changes recommended in this pass.** Reconciliation is
methodology only; the harness stays byte-stable so §11's already-
scoped mitigations produce comparable before/after numbers.

## 12. Future work — girder actor-parallelism integration for inference providers

**Status:** Future work; not sequenced against any current sprint. Filed 2026-08-11 after user question during the ExecuTorch wasm-build arc.

**Substrate:** `~/git/girder/` — actor-structured multicore Wasm execution runtime, BEAM-influenced. Explicit design position (README ¶1): *"a working alternative to the wasi-threads / shared-memory threading model — parallelism the way the substrate actually supports it well: independent instances, each single-threaded internally, run concurrently on a multi-threaded async runtime."* Past MVP + hardened; M0-M4 and A1-A4 shipped; distributed + browser planes gated. Wasmtime 45.x + Component Model + Tokio.

**What girder is NOT good for IN PRINCIPLE:** replacing wasi-threads for op-internal parallelism (e.g., XNNPACK's per-op matmul-tile-column parallelism, ExecuTorch's peer-session Lane 3 target). XNNPACK's pthreadpool needs shared-memory + tight barriers; girder isolates instances and coordinates via message-passing. Removing shared memory would require rewriting XNNPACK (rearchitecting a mature library) OR paying per-op serialization cost that would swamp the gain. **On paper, wasi-threads is the right substrate for that class of latency target.**

**Reframe 2026-08-11 late (from peer's Lane 3 landing):** wasi-threads doesn't currently run on any tested wasm runtime. Peer's Lane 3 built real threaded pthreadpool cleanly (libpthreadpool 17→66 KB, `wasi:thread-spawn` import + `wasi_thread_start` export wired), but every runtime tested fails to spawn workers:
- wasmtime 47: removed `wasi:thread-spawn` entirely
- wasmtime 33/26/25 + wasmer 7.2.1: worker traps at `call_indirect table[1] uninitialized element`; reproduces on hand-written hello_thread.c
- wasmedge 0.17.1: no impl
- WAMR 2.4.5: not built with SHARED_MEMORY on this box

Diagnosis: wasm-ld emits `worker` into an active element segment at table index 1; runtimes create the child instance without re-executing active element sections against the fresh table. Spec-vs-implementation interop bug across the ecosystem. Multi-thread payload is dark until upstream runtime work catches up.

**Practical consequence:** girder is not just "complementary future work" — it is currently **the only actor/thread-adjacent parallelism story that runs today on wasm**. Op-internal parallelism via wasi-threads is dark until runtime interop settles. Actor-per-request via girder + throughput-scaling via message-passing works today (T1 milestone shipped).

**Where girder DOES fit for cognition's inference providers:**

1. **Concurrent-request throughput** — actor-per-request; each single-threaded internally. Server deployment throughput. Girder's supervisor + typed mailbox + registry are exactly this shape.
2. **Pipeline parallelism** — split a model graph across actors that stream results. Natural fit for encoder+decoder (TVM VITS, seq2seq models) or layer-group pipelining (LLM). Girder already exercises this via `girder-wasmtime`'s `tvm` / `raw-tvm` / `imported-tvm` actor flavors (T1 milestone: ✅ tvm-wasm data plane — spill/load, region-to-region, S6-B raw, S6-C imported zero-copy, ≥4 GiB).
3. **Model-ensemble** — different models running concurrently (detect + inflect + embed). Actor-per-model with supervision.

**Precedent to pattern-copy for ExecuTorch:** girder's TVM integration is proven and shipped. The `wit-tvm/` interface + actor-flavor variants are the shape ExecuTorch would follow (`wit-executorch/` + new actor flavors `executorch` / `raw-executorch` / `imported-executorch`). Would need the T1-equivalent zero-copy tensor-region story for ExecuTorch's `.pte` model bytes + intermediate activations.

**Sequencing note:** natural to fire AFTER the current ExecuTorch wasm-build arc (peer's Lanes 1-4 + WebGPU delegate landing) stabilizes. Doing girder integration before the wasm build lands would be premature — you'd be integrating a shape that hasn't yet been proven end-to-end. Peer's Lanes 1/2/4 landed clean; Lane 3 is blocked at runtime level not build level (see reframe above), so the wasi-threads work IS effectively frozen anyway.

**Related follow-ups from peer's Lane cycle:**
- ~~`limits` field-set gap in browser-wit~~ — **LANDED** (browser-wit `3d05984`): the `limits` record widened from the v0.7 13-field VTK subset to full 31-field `GPUSupportedLimits` parity (adds `max-compute-invocations-per-workgroup` load-bearing for `WebGPUUtils::clamp_workgroup_size` SwiftShader-vs-real-GPU discrimination, plus 17 other spec fields). Cognition re-vendored via `8d5f895`. Adopt-mode JS router-satisfier catch-up landed the next bullet.
- **Adopt-mode JS router-satisfier v0.8 catch-up — LANDED** (cognition `065baaf`). `web/src/runtime/speech.js::makeWebGpuRuntimeRouter` + `webgpu-host-impl.js` picked up the 6 v0.8 additive methods (`adapter.get-limits`, `adapter.get-features`, `adapter.has-feature`, `device.get-limits`, `device.create-query-set`, `command-encoder.resolve-query-set`) + the 3 `query-set` resource methods (`%type`, `count`, `destroy`). Canonical-index entries 25-33 in `WEBGPU_CANONICAL_INDEX`; wire-order NAMES tables for TVM-batched (23) + ORT (24) unchanged because today's consumers don't import the new methods — the additions are proactive for future adopt-mode consumers (ExecuTorch's `wasi-dawn-shim`, VTK-adjacent workloads that read adapter limits). TVM adopt bench + ORT adopt bench correctness verified unchanged (cosine ≥ 0.99999947 / argmax=470 stable across 3 runs each). `device.submit` borrow-vs-own change from browser-wit `47ec095` is source-compatible on the JS router side — the router never deletes command-buffer handles after submit, so borrow vs own is a no-op here.
- Compute-pass timestamp write side (begin-timestamp-writes / end-of-pass-write-timestamp) still deferred (noted at `589b777` commit).

**No scoping/measurement in this pass.** This entry captures the design frame + fit assessment. Actual scoping (crate design, WIT surface, actor-flavor decisions, T1-analog data plane) is a separate work stream when it becomes prioritizable.

## 13. Future work — Tiered Virtual Memory (TVM) for >4 GiB model support

**Status:** Future work; not sequenced against any current sprint. Filed 2026-08-11 after user question about model size limits.

**Concrete integration plan lives in
[`tvm-tiered-vm-integration-plan.md`](tvm-tiered-vm-integration-plan.md)
(filed 2026-08-12).** That doc expands this §13 stub into: primary target
recommendation (ExecuTorch, new `-tiered` crate variant), the specific
WIT + host-binding shape (§6), sequenced phases with LOC estimates
(~500-800 LOC + ~250-350 LOC test/bench across 4-6 weeks once Phase 0
prerequisites clear), risks + open questions (§8), and observable
promotion triggers (§9). The stub below stays as the frame; the linked
doc is the plan.

### ⚠️ Naming disambiguation

**Cognition has two things named "TVM"** — this section is about the second one:

| Name | Repo | What it is | Cognition usage |
|---|---|---|---|
| **Apache TVM** | `~/git/tegmentum/tvm-rt-wasm` (port), upstream Apache | ML compiler framework (Relax VM, WebGPU codegen) | `tvm-rt-wasm` submodule → `tvm-runtime-component` → `wasi-nn-tvm-component` → VITS decoder inference lane |
| **TVM (Tiered Virtual Memory)** | `~/git/tvm-wasm/` | Composable memory substrate: directory of coordinated 32-bit memories with generation-checked handles | Girder T1 milestone (`girder-wasmtime` actor flavors `tvm` / `raw-tvm` / `imported-tvm`), integrated into `~/git/wasmos/` |

**Every "TVM" reference in this session's prior perf work has been Apache TVM.** The girder-T1 reference in §12 is the exception — that "tvm" is the Tiered Virtual Memory substrate. Future readers: watch the context.

### Motivating problem

Wasm32's linear memory is capped at 4 GiB by the address-space width. Current cognition inference lanes fit comfortably:
- MobileNetV2: ~14 MiB (ORT), ~13 MiB (ExecuTorch)
- VITS decoder constants: 12.4 MiB
- Nothing today approaches the limit

**But near-future workloads will exceed it:**
- Llama-13B (Q4-quantized): ~7 GiB → doesn't fit in a single wasm32 memory
- Llama-70B (Q4-quantized): ~35 GiB → nowhere near fitting
- Llama-7B (Q4-quantized): ~4 GiB — borderline, would break under any real allocator overhead
- Any transformer past ~3B parameters at Q4-ish quantization needs > 4 GiB

Since ExecuTorch's WebGPU delegate covers the transformer-LLM op set (rms_norm, sdpa_with_kv_cache, linear_q4gsw, rope, softmax, embedding_q4gsw), LLM inference on-device is a plausible cognition target — and would immediately hit the 4 GiB ceiling.

### The substrate (`~/git/tvm-wasm/`, README ¶1)

> *"A composable memory substrate that replaces a single monolithic 64-bit linear memory with a directory of coordinated 32-bit memories. Each region is typed (heap, arena, blob, page-store, etc.), policy-driven (pinnable, spillable, initial tier), and accessed through a generation-checked handle — never a raw cross-region pointer."*

Design pitch (README table):

| Why | What you get |
|---|---|
| Lower runtime overhead | 32-bit linear memories, no memory64 cost |
| Better locality | Hot data stays hot; cold regions spill to disk |
| Explicit lifecycle | `pin`, `demote`, `compact`, `spill` are first-class |
| **Beyond 4 GB** | **Compose multiple 4 GB regions instead of one giant one** |
| Capability-style isolation | Handles cross thread and FFI boundaries safely |

Two deployment models:
- **`tvm-wasmtime`** — server runtime host-side. WIT host impl + raw fast-path linker + imported-memory regions + multi-store sharing. Spill-to-disk + host-side observability available.
- **`tvm-guest-mm`** — guest-side self-contained. Wasm modules with N internal memory pools, no host imports. For browser / sandboxed platforms.

### Precedent to pattern-copy

Girder already integrates TVM (Tiered Virtual Memory) as its T1 milestone ("tvm-wasm data plane (spill/load, region-to-region, S6-B raw, S6-C imported zero-copy, ≥4 GiB)"). `wasmos` also integrates it (per user note). ExecuTorch or Apache TVM lanes would follow the same integration shape when >4 GiB models arrive.

### Sequencing

Not urgent today — no current model exceeds 4 GiB, all shipped lanes fit within wasm32's ceiling. Trigger conditions to promote from future-work to active-work:
1. First LLM > 4 GiB target lands on cognition's roadmap
2. Any workload measurably suffering from OOM under wasm32 (constant reallocation, spill-thrash without a spill mechanism)
3. Multi-model deployment where total working set exceeds 4 GiB even though no single model does

When any of those fire, natural path: pick the right deployment model (host-side `tvm-wasmtime` for server, guest-side `tvm-guest-mm` for browser), pattern-copy girder's T1 crate structure into `inference-provider-<lane>-tvm-tiered/` (naming disambiguated from Apache TVM crates by explicit `-tiered` suffix).

### Interaction with other future work

- Girder integration (§12) is a natural pairing — girder's T1 shipping means the actor-per-inference model can already use Tiered Virtual Memory for cross-actor region-to-region zero-copy. Adopting the same in cognition's inference-lane crates is the fastest path.
- Wasm ExecuTorch runtime (peer's active work) — when it stabilizes, adding Tiered VM support in the ExecuTorch wasm runtime is the natural post-shakedown scoping call.

**No scoping/measurement in this pass.** Design frame + fit assessment + disambiguation only. Actual scoping (deployment-model decision, `-tiered` crate design, WIT boundary, wasm-load integration) is a separate work stream when the trigger conditions fire.


