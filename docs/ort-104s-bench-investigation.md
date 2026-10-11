# wasi-nn-ORT adopt-mode bench — phase attribution of the ~62-104 s wall

**Date:** 2026-08-10 (late evening, after `thirty-second-gap-investigation.md`
§10.7.2)
**Scope:** wasi-nn-ORT adopt-mode Node+JSPI bench
(`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`), post-§10.7.2 baseline.
Attributes the median inference wall — 60% of which lives inside a
single `session.run` call — where the earlier §10.7.2 baseline had no
per-phase view. Sibling to
[`docs/guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
(TVM equivalent).

## Current status (2026-08-11) — mitigation ranking updated

**Ranking has moved on since the initial attribution.** Concretely:

- **ORT-EP-SUBMIT-BATCH — REJECTED (commit `8f4fa4f`).** The
  §"Prototype outcome (REJECTED)" write-up below documents the A/B
  run — zero measurable warm-state save. The 5-15 s prediction was
  based on cold-start numbers where the real dominant cost was WGSL
  compile (see the reframe at the end of that section). No upstream
  commit landed; the prototype was reverted.
- **FS-READ-CHUNK-SIZE — SHIPPED** (wasi-rs `a6bd241` + `10226d9`,
  cognition `33d02d9`). Chunk cap 8 KiB → 1 MiB; 14 MB `.ort` load
  now takes 14 crossings instead of 1792. Measured ~20% wall save
  on the re-baselined bench. See §FS-READ-CHUNK-SIZE "Measured
  outcome" below.
- **GRAPH-LOAD-BYTES-VIEW-SEAM — SHIPPED (partial)** (wasm-cm
  `507d063`, cognition `b015ba1`). ADR-018 marshal-layer bulk-memcpy
  fast path landed; expected ~2-3 s save on cold graph::load.
  `ComponentValue::Bytes` variant deferred behind a follow-on ADR
  pending measurement.
- **WGSL-COMPILE-CACHE — REJECTED 2026-08-11 (target collapsed).** The
  §"Cold-of-day measurement (2026-08-11)" write-up below documents the
  A/B run — with Apple's Metal shader binary cache aggressively evicted
  between bench invocations (via the new `INFLECT_BENCH_COLD_OF_DAY=1`
  pre-flight in `scripts/bench-wasi-nn-ort-webgpu.sh`), the cold-of-day
  cold_inference median is ~2.3 s (vs the warm baseline's ~2.0 s
  cold_inference). Total cold-of-day penalty is ~300-400 ms — mostly
  attributable to first-of-day OS page cache miss on the 14 MB `.ort`
  model + initial per-pipeline Metal shader compilation. **Not ~28 s.**
  The historical 28 s WGSL-compile share of the pre-mitigation 37 s
  cold session.run collapsed along with the rest of the arc, and is no
  longer a top-tier lever. Metal cache size grew by only ~1-3 MiB per
  5-iter bench (vs the 26 MiB backup captured before eviction — which
  had accumulated across 3 days of Node/webgpu use), suggesting each
  MobileNetV2 pipeline compilation is milliseconds, not hundreds.
- **Dual-baseline reconciliation for the 62 vs 104 s "regression"** —
  §"Baseline methodology" below reconciled these as **cold vs steady**
  (OS/GPU driver cache warming persists across subprocesses; not a code
  regression). That methodology now lives in
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §11.1 and is the
  recommended default for future bench passes. The ORT bench's
  post-mitigation baseline is **cold ~2.6 s / steady ~2.1 s** (see the
  top-of-doc "Current baselines" table in `perf-mitigation-plan.md`).

**All §§Bottom-line / Method / Phase-attribution numbers below are
historical (62-104 s baseline).** They are the reference against
which the mitigation deltas are measured; the current cold and
steady numbers live in the top-of-doc reframe in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md).

**Cross-provider context.** How this ORT-lane investigation slots
into the broader same-hardware picture (ORT adopt MobileNetV2 vs
TVM adopt VITS vs ExecuTorch native-rust MobileNetV2) is written
up in [`cross-provider-shootout.md`](cross-provider-shootout.md) —
§3 is the same-model MobileNetV2 comparison (ORT adopt vs
ExecuTorch native-rust) with the mandatory stack-axis caveat, and
§4 is the same-stack wasm+JSPI comparison (ORT vs TVM adopt) with
the mandatory model-axis caveat.

## Bottom line

**The wasi-nn-ORT adopt-mode inference wall is dominated by ONE call —
`ort::Session::run` on the ORT-wasm-produced runtime component, measured
at ~30-72 s per inference (median 37.5 s, 60% of the 62 s median wall).**
~99% of `session.run` is guest-side (ORT-wasm C++ code executing under
V8 wasm with WebGPU as an offload target) — JS-side WebGPU handler wall
across the 3108 crossings totals only ~430 ms (~1% of session.run).

The remaining ~40% of wall splits four ways, all in `graph::load`:

- `fs::read` of the 14 MB `.ort` model — 9.9 s median (16%)
- wit-bindgen `list<u8>` crossing carrying the 14 MB bytes from the
  smoke consumer into the wasi:nn-ORT satisfier — 6.8 s median (11%)
- `ort::Session::load` on the ORT-wasm runtime component (ONNX parse +
  WebGPU EP setup + WGSL compile per op) — 6.3 s median (10%)
- everything else (init_execution_context, Tensor::new + input marshal,
  return path) — < 250 ms combined (< 1%)

**The 3108 WebGPU crossings per inference decompose as** 522
create-buffer + 522 buffer.destroy (5 buffer alloc/free per op), 319
queue-write-buffer (~3 uniform uploads per op), 101 on-submitted-work-done
(sync GPU fence AFTER EVERY submit), 101 map-async + 101 mapped-range.read
+ 101 buffer.unmap (one readback path per op), 57 create-shader-module +
57 create-compute-pipeline (single-item, not batched), and small
compute-pass-encoder / bind-group / command-encoder chains. **The 101
on-submitted-work-done crossings are the highest-suspicion pattern**
— they imply the ORT WebGPU EP synchronously awaits queue completion
after every submit, forcing 101 JSPI stack unwinds per inference.

## Baseline methodology — cold-wall vs steady-inference (reconciliation)

**Two medians float around this bench, and they measure different
warm states of the same box, not different code:**

- **§10.7.2 baseline pass (uninstrumented, first N=3 of the day):**
  inference 127.7 / 103.7 / 92.5 s — **wall_med 103,968 ms,
  inference_med 103,673 ms**.
- **§10.7.3 attribution pass (instrumented, later same day, same
  harness):** inference 104.0 / 62.4 / 51.9 s — **inference_med
  62,426 ms** (the number this doc's Bottom Line quotes).

Both passes: identical harness (byte-for-byte — only intervening
commits since §10.7.2's baseline commit `8a99b8d` are docs-only, per
`git log 8a99b8d..HEAD -- scripts/bench-wasi-nn-ort-webgpu.sh
web/test/bench-runtime-wasi-nn-ort-webgpu.mjs web/src/runtime/`), same
Node version, same fixture, same argmax=470, same live-external-load
box, N=3 subprocess-per-iteration, no in-process warmup.

**Root cause of the 42 s gap: OS/GPU-driver cache warming persists
across subprocesses.** The bench discipline is "one inference per
subprocess" — V8 heap is cold every subprocess — but the caches that
dominate WGSL→Metal shader compilation live below V8:

- **Metal shader binary cache** (kernel-level, per-user, persistent)
- **wgpu-native's per-process pipeline cache** — resets between
  subprocesses, but is repopulated cheaply once Metal has the
  compiled binary
- **OS page cache** for the 14 MB `.ort` model + 588 KB input
- Filesystem read-ahead on the fixture directory

Position each run along the day's warming trajectory:

| Position on the day's warmup curve | inference_ms |
|---|---:|
| Uninstrumented Run 1 (closest to true cold-of-day) | 127.7 s |
| Uninstrumented Run 2 (§10.7.2 reported MEDIAN) | 103.7 s |
| Uninstrumented Run 3 | 92.5 s |
| Instrumented Run 1 (§10.7.3 first, ~drift-decayed since prior session) | 104.0 s |
| Instrumented Run 2 (§10.7.3 reported MEDIAN) | 62.4 s |
| Instrumented Run 3 (warmest) | 51.9 s |

Every phase in the instrumented set shows the same monotonic decline
across runs (see phase-attribution table below) — `session.run`
72.5 s → 37.6 s → 30.3 s, `session.load` 10.1 s → 6.3 s → 5.2 s,
`fs::read(model)` 9.7 s → 11.1 s → 9.9 s (mostly cache-hit
regardless). WGSL→Metal binary caching dominates the shape;
external load is the residual jitter.

**Neither number is wrong.** They are the same window (`inference_ms`
around `boot.driver.callExport` on `tester#run` — see
`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs:236-241`) measured at
different points on the warmup curve.

**Reconciled baselines for mitigation impact measurement:**

- **Cold-start baseline: ~104 s inference_med / ~104 s wall_med.**
  Representative of the first inference after a driver reset. Use for
  mitigations that live in the cold-start path — `graph::load`,
  `fs::read(model)`, `list<u8>` cross-component crossing,
  `Session::load` — because those phases either don't recur (session
  is reused) or are dominated by cold-cache effects that a warm-cache
  bench understates.
- **Steady-state baseline: ~62 s inference_med.** Representative of
  the second-and-later inference in a warm session (or the second-
  and-later N=3 iteration of the bench). Use for mitigations that
  live in the hot path — `session.run` per-op behavior
  (SUBMIT-BATCH, BUFFER-POOL, COMPUTE-PIPELINE-BATCH) — because
  those touch inner-loop work that runs on every inference, and the
  warm baseline is more stable (lower variance) for detecting
  small deltas.

**Per-mitigation baseline recommendation:**

| Mitigation | Which phase | Which baseline |
|---|---|---|
| ORT-EP-SUBMIT-BATCH | session.run (hot path) | steady-state 62 s |
| ORT-EP-BUFFER-POOL | session.run (hot path) | steady-state 62 s |
| ORT-EP-COMPUTE-PIPELINE-BATCH | session.run (hot path) | steady-state 62 s |
| FS-READ-CHUNK-SIZE | graph::load fs::read (cold-start) | cold 104 s |
| GRAPH-LOAD-BYTES-VIEW-SEAM | graph::load cross-component (cold-start) | cold 104 s |
| ORT-SESSION-LOAD-CACHE | Session::load on second-and-later cold starts | separate — measure per-inference cold on a serialized session |

**Recommendations for future measurement passes.**

- Report BOTH cold and steady-state; do NOT conflate the two
  medians into a single "the ORT bench is X seconds" statement.
- One clean pattern: run N=5 in a single sh invocation; report Run 1
  wall (cold) + median of Runs 2-5 (steady). Cheap, produces both
  numbers.
- Optionally, for a truly cold cold-start number, quiesce the
  driver caches between passes (`sudo purge` on macOS drops the
  filesystem page cache; there is no user-facing way to flush the
  Metal shader binary cache without a reboot).
- Do NOT change the harness in the middle of a mitigation
  measurement pass — a mitigation should be measured against a
  before/after pair produced by the SAME harness on the SAME box in
  the SAME warmup state, or the delta is uninterpretable.
- Log the current harness commit hash + `git status` of the
  harness files in the BENCH: line so future readers can spot code-
  drift-vs-warm-state ambiguity without reading git logs.

## Method

Mirrors the TVM investigation's methodology
([`docs/guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
§"Method") — batched profile marks with absolute wall timestamps flushed
as a single `eprint!` per phase boundary, so per-mark stderr crossings
don't distort the measurement.

Instrumentation landed in three places:

1. `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs` — a `profile` mod
   with `SystemTime::now()` timestamps (nanoseconds since UNIX epoch)
   accumulated into a `thread_local RefCell<Vec>`, flushed as one
   `eprint!` at the end of `TesterGuest::run`. 14 marks cover the
   consumer path — `tester#run` entry → fs::read model → fs::read
   input → smoke_impl entry → graph::load / init_execution_context /
   Tensor::new / ctx.compute / bytes_to_f32s / argmax / return.
2. `crates/wasi-nn-ort-component/src/lib.rs` — same `profile` mod
   shape, flushed at end of `load_onnx_bytes` (after
   `ort::Session::load`), end of `init_execution_context`, and end of
   `compute_inner` (after `ort::Session::run`). 10 marks total across
   the three flush points. Timestamps are directly comparable to the
   smoke crate's — both crates run in the same composed wasm process
   and read `SystemTime` from the same wasi-clocks wall-clock leaf.
3. `web/src/runtime/speech.js` — a per-canonical-index crossing counter
   wrapping `makeWebGpuRuntimeRouter`'s dispatch closure. Records
   `count`, sync `performance.now()` delta (time to return the frame
   or the Promise), and async delta (time until the returned Promise
   resolves). Stashed on `globalThis.__ADOPT_WEBGPU_ROUTER.__benchStats`.
   The bench driver
   (`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`) prints the whole
   table at bench-end as `WGX:` lines.

Rebuild pipeline for reproducibility:

1. `bash crates/wasi-nn-ort-component/scripts/build-variant-webgpu.sh`
2. `WASMCM_TRANSPILE=~/git/wasm-cm/target/debug/wasmcm-transpile bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu`
3. `WASMCM_TRANSPILE=~/git/wasm-cm/target/debug/wasmcm-transpile bash scripts/compose-wasi-nn-ort-smoke.sh`
4. `node web/test/bench-runtime-wasi-nn-ort-webgpu.mjs 2>&1 | grep -E 'PHASE|RUN|WGX|CORR'`

Instrumentation overhead: each of the four flushes emits between 3 and
14 marks in one `eprint!` call, so total added cross-component
`stream-stderr-write` crossings = 4 (vs. the pre-existing GUEST-STDIO-BUG-
fixed `coerceListU8` fast path — same shape TVM measured at ~150 ms/
crossing worst-case, so profile overhead is bounded at ~600 ms out of
30-72 s wall). Under the noise floor.

Argmax correctness gate held across all 3 runs (argmax=470,
argmax_value=15205.5009765625).

## Phase-attribution table

N=3 on arm64 Apple / Node 26.5, live external load (no explicit
quiescence — same conditions as §10.7.2 baseline). All values in
milliseconds. `%` column is over the run's `inference_ms`.

| Phase | Run 1 | Run 2 | Run 3 | median | % of median | Where it lives | Owner |
|---|---:|---:|---:|---:|---:|---|---|
| smoke: `fs::read(model.ort)` (14 MB) | 9740 | 11111 | 9874 | 9874 | 15.8 | `std::fs::read` → wasi-preview1 → wasi_stack.wasm → wasip2:host/primitives.fs-read → JS `createNodeFsProviderFromModule.fsRead` chunked reads | wasi_stack + wasi-fs-impl |
| smoke: `fs::read(input.bin)` (588 KB) | 846 | 365 | 329 | 365 | 0.6 | same chain | same |
| graph::load: 14 MB `list<u8>` cross-component crossing | 11603 | 6836 | 5982 | 6836 | 10.9 | `wasi:nn/graph.load(list<u8>)` — smoke → wasi-nn-ort-component wit-bindgen ABI + wasm-cm interpreter | wasm-cm + wit-bindings |
| nn-ort-comp: `ort::Session::load` | 10051 | 6304 | 5151 | 6304 | 10.1 | ORT-wasm session load: ONNX flatbuffer parse + WebGPU EP kernel registration + WGSL compile per op | ORT-wasm C++ runtime |
| init_execution_context (adapter) | 2 | 3 | 2 | 2 | ~0 | `AdapterGraph::init_execution_context` — allocates `AdapterExecContext` | wasi-nn-ort-component |
| Tensor::new + `ctx.compute` cross-component | 246 | 235 | 216 | 235 | 0.4 | 588 KB fp32 input tensor construction + `wasi:nn/inference.compute(list<named-tensor>)` cross | wit-bindings + wasm-cm |
| **`session.run` (ORT inference)** | **72462** | **37561** | **30317** | **37561** | **60.2** | `ort::Session::run` on the ORT-wasm runtime component; ORT-wasm C++ loop dispatching ~100 ops through the browser-webgpu EP | ORT-wasm C++ runtime + WebGPU (3108 handler crossings + guest-side C++ execution) |
| return path (bytes_to_f32s + argmax + WitSmokeResult) | 5 | 4 | 4 | 4 | ~0 | 4 KB `list<f32>` output tensor decoding + argmax + tester return frame | smoke crate |
| **Total identified** | 104955 | 62419 | 51875 | 62419 | 100 | — | — |
| Measured `inference_ms` | 104012 | 62426 | 51882 | 62426 | — | — | — |

Sum-to-measured agreement: < 1 s across all three runs.

**Run variance note.** Run 1 was ~1.7-2× slower than runs 2 and 3 on
nearly every phase — same declining pattern §10.7.2 recorded on the
uninstrumented baseline (127 / 104 / 93 s across its 3 runs). This is
consistent with a driver-side cache warming during run 1 (Metal shader
cache, wgpu-native pipeline cache) that persists across the
subprocess-per-iteration bench discipline, since those caches live in
the OS/GPU driver, not in V8. Ratios stay proportional across runs
(session.run is always ~60% of wall; fs::read model is always ~15-19%);
attribution is stable even when absolute wall moves. Median (run 2) is
representative of the steady-state; run 1 is representative of a cold
box.

## WebGPU crossing profile (from `WGX:` lines)

Median-run (Run 2) `session.run` = 37561 ms. WebGPU crossings across
that call:

| Canonical | Method | Count | Sync ms | Async ms | Notes |
|---:|---|---:|---:|---:|---|
| 23 | `[method]device.on-submitted-work-done` | 101 | 0.7 | 214.0 | **Sync GPU fence after every submit.** 214 ms of JSPI async wait across 101 waits. |
| 4 | `[method]device.create-buffer` | 522 | 39.6 | 0.0 | ~5 buffers allocated per op — no buffer pool. |
| 16 | `[method]buffer.destroy` | 522 | 8.9 | 0.0 | Matched destroys — no reuse. |
| 5 | `[method]device.queue-write-buffer` | 319 | 24.3 | 0.0 | ~3 CPU→GPU uploads per op (uniforms + occasional weight). |
| 13 | `[method]buffer.map-async` | 101 | 7.5 | 29.4 | Output-tensor readback path — one per op boundary. |
| 17 | `[method]mapped-range.read` | 101 | 22.3 | 0.0 | Same path — reads mapped memory. |
| 15 | `[method]buffer.unmap` | 101 | 2.5 | 0.0 | Same path. |
| 14 | `[method]buffer.get-mapped-range` | 101 | 3.0 | 0.0 | Same path. |
| 3 | `[method]device.submit` | 101 | 7.5 | 0.0 | 101 submits — one per op. |
| 1 | `[method]device.create-shader-module` | 57 | 10.4 | 0.0 | ~57 unique WGSL modules (some ops share). |
| 24 | `[method]device.create-compute-pipeline` | 57 | 10.0 | 0.0 | **Single-item, not batched** — ORT-wasm producer imports the single-item slot, unlike the TVM lane's PIPELINE-BATCH path. |
| 7 | `[method]device.create-bind-group` | 101 | 5.7 | 0.0 | One per op. |
| 6 | `[method]device.create-bind-group-layout` | 57 | 5.9 | 0.0 | Per unique pipeline. |
| 8 | `[method]device.create-pipeline-layout` | 57 | 1.2 | 0.0 | Same. |
| 2 | `[method]device.create-command-encoder` | 101 | 1.1 | 0.0 | One per op. |
| 10 | `[method]command-encoder.finish` | 101 | 0.9 | 0.0 | Same. |
| 11 | `[method]command-encoder.copy-buffer-to-buffer` | 101 | 0.7 | 0.0 | Same. |
| 12 | `[method]command-encoder.begin-compute-pass` | 101 | 0.9 | 0.0 | Same. |
| 18 | `[method]compute-pass-encoder.set-pipeline` | 101 | 0.5 | 0.0 | Same. |
| 19 | `[method]compute-pass-encoder.set-bind-group` | 101 | 0.7 | 0.0 | Same. |
| 20 | `[method]compute-pass-encoder.dispatch-workgroups` | 101 | 0.8 | 0.0 | Same. |
| 21 | `[method]compute-pass-encoder.end` | 101 | 0.4 | 0.0 | Same. |
| 22 | `request-adapter` | 1 | 27.6 | 0.1 | Once per subprocess. |
| 0 | `[method]adapter.request-device` | 1 | 3.3 | 0.0 | Once per subprocess. |
| **Total** | — | **3108** | **~186** | **~244** | ~430 ms JS-side handler wall |

**Interpretation.**

- ORT-wasm's browser-webgpu EP executes MobileNetV2 as ~100 discrete
  ops (matching the 101 count that appears in submit / begin-compute-
  pass / bind-group / etc.). One op → one command encoder → one submit
  → one on-submitted-work-done fence → one 1-buffer readback path.
- **JS-side WebGPU handler wall (~430 ms) is only ~1% of
  `session.run` (~37.5 s).** ~99% of session.run is guest-side — the
  ORT-wasm C++ runtime executing under V8 wasm plus the 3108
  wit-bindgen crossings (each with a ~5-30 µs guest-side shim floor,
  scaled — 3108 × ~10 µs ≈ 31 ms — small).
- **The 101 on-submitted-work-done fences are the highest-suspicion
  guest-side stall pattern.** Each fence is a JSPI stack unwind →
  await Promise → stack rewind. Even a 5-10 ms JSPI floor per unwind
  × 101 = 0.5-1 s of pure sync overhead on the guest side, on top of
  the 214 ms JS-side async wall. The reason the guest-side cost
  isn't in the WGX table is that JSPI unwind time is charged to
  wasm-cm interpreter time, not to any single handler.
- **522 create-buffer + 522 destroy = 5+5 alloc/free per op.** ORT
  WebGPU EP allocates fresh scratch buffers per op and drops them
  immediately. A per-session buffer pool would collapse this to ~5
  alloc for the whole inference. Save on JS side is only ~40 ms; on
  the guest side it's harder to predict but potentially several
  hundred ms of C++ allocator + wit-bindgen churn.
- **57 single-item `create-compute-pipeline` calls happen INSIDE
  session.run**, not in session.load. Suggests ORT-wasm compiles
  pipelines lazily on first-op-dispatch during Session.Run rather than
  eagerly at session::load. Interesting — it means Session.Load
  wouldn't get significantly slower even if pipelines were pre-built,
  which matters for cold-start latency framing.

## Comparison to native ORT + ORT-wasm-standalone

Reference numbers from `docs/perf-ort-vs-tvm.md` for MobileNetV2 on
the same M18 wasmtime standalone (`browser-webgpu-host`) + wgpu-native
Metal reference environment:

| Row | inference_ms | wall_ms | Ratio vs native |
|---|---:|---:|---:|
| M18 native wasmtime standalone | 253 | 1104 | 1× (baseline) |
| Node+JSPI direct (jco + Dawn) — DEPRECATED | 187 | 319 | 0.74× (Session.Run only) |
| Node+JSPI + wasmos-browser (post-codec-fix) | 29696 | 33206 | **118×** |
| **wasi-nn-ORT adopt-mode (this bench, median)** | **37561** *(session.run only)* / **62426** *(inference_ms)* | **62704** | **~148× (session.run) / ~247× (inference_ms)** |

The `session.run` measurement in this pass (37.5 s median) is directly
comparable to the Node+JSPI + wasmos-browser standalone row (29.7 s).
The ~26% gap between them isn't obviously accounted for in this pass —
could be run-noise (both are ±10 s on a loaded box), or could be the
wit-bindgen `list<named-tensor>` inbound/outbound marshaling that the
standalone Session.Run avoids.

The `inference_ms` measurement (62.4 s median) equals `session.run` +
`session.load` + fs::read + list<u8> cross + Tensor::new + everything
else — 25 s of overhead the standalone row doesn't measure because
its `INFERENCE_MS` is Session.Run only. That overhead is where the
cognition adopt-mode adds vs the direct-through-wasmos-browser lane,
and it's what the top-of-doc breakdown attributes.

**Shared vs unique split (rough):**

| Layer | M18 standalone (ms, ref) | Node+JSPI adopt (ms, measured) | Shared / Unique |
|---|---:|---:|:---:|
| WGSL native compile + pipeline setup (Dawn, host-side) | ~350-500 | ~430 (JS-side handler total) | shared |
| ORT Session.Run inference | ~253 | ~37,500 | mostly unique — V8 wasm perf gap + JSPI unwind on 101 fences |
| ORT Session.Load (ONNX parse + EP setup) | ~250-400 (est) | ~6,300 | mostly unique — V8 wasm perf gap |
| fs::read 14 MB model (WASI preopen chain) | ~15-30 (native fs) | ~9,900 | mostly unique — cognition wasi_stack chunked reads |
| wit-bindgen 14 MB list<u8> smoke→satisfier crossing | ~0 (no seam standalone) | ~6,800 | unique |
| tensor marshaling + init_execution_context + return | ~5 | ~250 | unique — wasi:nn wit-bindings + wasm-cm codec |
| **Total (rough)** | ~600-800 | ~62,000 | |

Shared vs unique split: roughly **~500 ms shared** (WGSL compile, GPU
kernel execution which is actually fast on-device) vs **~61.5 s unique
to the Node+JSPI + wasm-cm + wasi:nn-adapter stack** (guest-code
overhead + fs-read chunk chain + cross-component list<u8> marshaling
+ 101 sync GPU fences). The unique portion is where the mitigation
levers live.

## Ranked mitigation catalog

Confidence tiers same as `thirty-second-gap-investigation.md` §2 —
**HIGH** = measured directly (this pass), **MEDIUM** = extrapolated
from a related measurement, **LOW** = reasoned from architecture. Given
the calibration point across recent passes (predictions consistently
2× optimistic when combined), lean toward the pessimistic end of each
range.

### ORT-EP-SUBMIT-BATCH — Coalesce ORT-wasm's per-op submit + fence loop (**REJECTED 2026-08-10** — see §"Prototype outcome" below)

**Original estimated wall save: 5-15 s of session.run (of ~37.5 s).**
Confidence HIGH on the mechanism (measurement showed 101 sync fences per
inference), MEDIUM on the magnitude — the guest-side cost of each fence
under JSPI was not directly measured, only the JS-side 214 ms was.

**Prototype outcome (REJECTED).** A minimal prototype landed as a
build-time flag `ORT_WEBGPU_SKIP_PER_OP_FENCE` in the ORT-wasm
`WebGpuContext::WaitSubmittedWorkDone()` bridge (early-return before
the `wgpu_wit_device_on_submitted_work_done` wit call, with a `used`
static anchor to keep the extern reachable so wasm-ld doesn't strip the
import and shift the JS router's slot indices). Warm-state 5-iteration
A/B (all runs argmax=470 correct, matching baseline exactly):

| Condition | Steady inference_ms (min / median) | Steady wall_ms (min / median) |
|---|---:|---:|
| Baseline (fence enabled) — pass A | 1858 / 1979 | 2025 / 2173 |
| Fix (fence skipped)               | 1953 / 1968 | 2120 / 2134 |
| Baseline (fence enabled) — pass B | 1973 / 1981 | 2138 / 2152 |

All three passes land inference_ms in the 1858-1981 ms range; the fix's
1953 min is HIGHER than baseline pass A's 1858 min. The +5% "gap" is
inside pass-to-pass variance (baseline A vs baseline B is +115 ms on min
without any code change), so the fix delivers **zero measurable warm-
state save** — the 5-15 s prediction was wrong by ~two orders of
magnitude.

**Why the prediction was wrong.** The doc-baseline 37.5 s median
`session.run` was measured on cold-first-inference-per-subprocess runs;
that ~37 s is dominated by cold WGSL / Metal shader compilation of the
57 unique pipelines (~500 ms each × 57 ≈ 28.5 s cold-start cost that
lives in Dawn's driver-side cache and persists across subprocesses).
**Warm-state `session.run` is only ~1.9 s** — the true steady-state
inference cost that a per-op-fence removal could attack. Within that
1.9 s, the 101 fences aren't wasted wall — each fence is waiting for
GPU work that the subsequent map-async or next-op-submit would need to
wait for anyway. Removing the explicit fence just shifts the wait to
map-async / next-Submit rather than removing it.

**What this refutes.** The doc's "even a 5-10 ms JSPI floor × 101 =
0.5-1 s of pure sync overhead" reasoning was wrong for a subtle reason:
the JSPI unwind cost is real, but the wall it consumes is overlapped
with GPU compute that would happen synchronously otherwise. Removing
the fence collapses the two waits into one longer wait rather than
saving both.

**Cross-repo record.** The prototype was rebuilt through
`onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
and re-plugged through cognition's compose-runtime.sh chain; both
onnxruntime-wasm and cognition were reverted to true baseline after
measurement. No upstream commit landed; no cognition commit landed
outside the docs update recording this outcome.

**Reframe.** With ORT-EP-SUBMIT-BATCH off the table, the true P0-P1
levers are the cold-start-heavy phases the doc measured directly:
FS-READ-CHUNK-SIZE (9.9 s attackable) and GRAPH-LOAD-BYTES-VIEW-SEAM
(6.8 s attackable). WGSL-compile cold-start (~28 s of the 37 s cold
`session.run`) is a NEW top-tier lever the ORT-EP-SUBMIT-BATCH framing
missed — best addressed by shader / pipeline caching (either Dawn's
existing disk-cache or an ORT-side WGSL persistence). Warm-state
`session.run` at ~1.9 s is close enough to native (~250 ms) that
per-crossing / per-op mitigations there deliver small absolute wins.

### ORT-EP-SUBMIT-BATCH original framing (RETAINED FOR HISTORICAL CONTEXT)

**What.** ORT-wasm's browser-webgpu EP appears to submit one command
buffer per op and synchronously await queue completion via
`device.queue.onSubmittedWorkDone()` before starting the next op. This
forces 101 JSPI stack unwinds per MobileNetV2 inference. Each unwind
is: wasm frame unwind → JS async wait → GPU fence → JS resume → wasm
frame rewind. Even a 5-10 ms JSPI floor × 101 = 0.5-1 s of pure sync
overhead on top of the 214 ms JS-side async wall.

If the EP were changed to batch (submit N ops into one command
buffer, one fence per batch), guest-side JSPI unwinds drop by the
same factor. With N=10 batches, 101 → ~10 unwinds. If per-unwind
guest overhead is 100 ms (bounded above by the 37.5 s / 101 ≈ 370 ms
per-op average, minus non-fence work), save could be 5-9 s. With N=100
(one submit per whole inference), save approaches the full ~10-15 s
of fence-attributable overhead.

**Blast radius.** Upstream ORT-wasm C++ change to the browser-webgpu
EP (`~/git/onnxruntime-wasm`, WebGPUExecutionProvider). Coordinate
with the ORT-wasm-side owner. Requires the EP to buffer op outputs
across submits (they currently probably need to be read back after
each submit to feed the next op — see the 101 map-async count matching
101 submits). Alternative: batch only op subgraphs that don't cross
readback boundaries — those are common in ONNX (Conv → BN → Relu
sequences).

**Why P0.** Highest measured impact, direct mitigation target, upstream-
aligned change (benefits both wasi:nn-ORT adopt and Node+JSPI-direct
lanes). Applies to any WebGPU-through-JSPI workload, not just
MobileNetV2.

### FS-READ-CHUNK-SIZE — Reduce wasi_stack fs::read crossing count (P1, ~1-2 days, MEDIUM-HIGH confidence)

**SHIPPED 2026-08-10 late (perf/file-read-chunk-1m branch on
`~/git/wasi-rs`, commits `10226d9` + `a6bd241`, pushed to
`origin/perf/file-read-chunk-1m`).** Chunk cap raised 8 KiB → 1 MiB
in `crates/wasi-p2-io-cm/src/lib.rs::FILE_READ_CHUNK`. See "Measured
outcome" at the end of this section.

**Estimated wall save: 3-8 s of graph::load (of ~9.9 s fs::read
model).** Confidence MEDIUM on the mechanism, HIGH that fs::read is
much slower than raw read throughput implies.

**What.** `std::fs::read` on a 14 MB `.ort` model takes ~9.9 s median.
That's ~1.4 MB/s throughput, well below what a WASI preopen chain
should achieve (native disk read + memory copy is > 500 MB/s). The
chain is:

    smoke crate: std::fs::read
      → wasi-preview1: fd_read(fd, iovec, iovs_len, ...)
      → wasi_stack.wasm impl: wasi:filesystem/types.read
      → cross to wasip2:host/primitives.fs-read (leaf)
      → JS-side: createNodeFsProviderFromModule.fsRead(fd, maxLen)

The `fsRead(fd, maxLen)` handler in
`web/src/runtime/wasi-fs-impl.js:294` respects `maxLen`, so it returns
at most `maxLen` bytes per crossing. If wasi_stack.wasm defaults to a
small read buffer (e.g. 4 KB or 8 KB), a 14 MB read chunks into 1800-
3500 crossings. Each crossing is one wit-bindgen list<u8> return —
even with TAG_LIST_U8_VIEW fast path (H1 shape, § of the codec fix),
per-crossing shim overhead is ~1-5 ms under wasm-cm. That's 2-18 s of
crossings alone — the measured 9.9 s sits inside the predicted range.

Bumping the wasi_stack shim's read chunk size to e.g. 1 MB would drop
crossings to 14, effectively collapsing this phase to sub-second.

**Blast radius.** Touches vendored `wasi_stack.wasm` (built from the
`wasi-shim` workspace at
`~/git/wasi-rs/wasi-p2-filesystem-cm/`) — not owned by cognition. Fix
lives in the wasi-p2-filesystem-cm crate. Cognition-side, only the
composed artifact needs re-plugging.

**Why P1.** Larger absolute save than ORT-EP-SUBMIT-BATCH (~8s max),
but the max-case assumes chunk size is the only bottleneck (not
verified). Direction is right; magnitude is a fair range. Fix is
mechanical.

**Measured outcome (2026-08-10 late).** The `FILE_READ_CHUNK`
constant in `crates/wasi-p2-io-cm/src/lib.rs` was 8 KiB (not 4 KiB
as guessed above); confirmed by inspecting
`~/git/wasi-rs/crates/wasi-p2-io-cm/src/lib.rs`. Raised to 1 MiB;
14 MB model read now takes 14 crossings instead of 1792. Fix is
in wasi-rs (`perf/file-read-chunk-1m` branch, commits `10226d9`
`fix(wasi-p2-io): add missing HostError::WouldBlock arm` +
`a6bd241` `perf(wasi-p2-io-cm): raise FILE_READ_CHUNK`), pushed to
`origin/perf/file-read-chunk-1m`.

Bench re-run against a re-baselined box (post-ADR-017 the wall had
collapsed 30x from this doc's original 62-s baseline; see §11.1 of
`docs/perf-mitigation-plan.md`):

  Local re-baseline (wasi-nn-ort-webgpu, 3-run median, argmax=470
  held across all 6 runs, `bench-wasi-nn-ort-webgpu.sh`):

  FILE_READ_CHUNK    inference_ms median   wall_ms median
  8 * 1024           2452.2                2685.1
  1024 * 1024        1944.0                2114.0

  Delta: -508 ms inference / -571 ms wall (~20 % reduction).

The absolute save (~500 ms) is smaller than this doc's original
3-8 s prediction because that prediction was made against the
pre-ADR-017 62-s baseline; the fs-read *fractional* share of wall
stayed roughly the same (16 % → ~26 % post-ADR-017), so the
mitigation still targets the same fixed per-crossing crossing cost,
just against a shrunken wall. Crossing count reduction (1792 → 14)
matches the predicted mechanism.

TVM smoke bench (`bench-wasi-nn-tvm-webgpu.sh`) unaffected:
773.2 ms → 781.1 ms (noise), md5 reference match held. TVM lane
skips fs-read via skip-tar for the model bytes; only tiny reads
hit the chunker.

Runtime-guest scratch status: unchanged (128 MiB — well above the
1 MiB frame). Coordination with concurrent agent #278
(GRAPH-LOAD-BYTES-VIEW-SEAM at wasm-cm) not required; that agent
touches marshal.rs for a different code path.

Distribution note: cognition consumes wasi-rs via the pre-built
`~/git/wasi-rs/dist/wasi_p2_io.component.wasm` (per
`scripts/compose-runtime.sh` `WASI_RS_DIST`). The `just build-wasm`
recipe produced `dist/wasi_p2_io_cm.component.wasm` (with a `_cm`
suffix — a `just` 1.57 shell-escape quirk in the sed pattern),
so the artifact was copy-renamed to the non-suffixed name cognition
expects. Follow-up: fix the justfile sed escape (or update
cognition's compose script to consume the `_cm` name). Not
blocking.

### GRAPH-LOAD-BYTES-VIEW-SEAM — Reduce cross-component 14 MB list<u8> crossing cost (P1, ~2-4 days, MEDIUM confidence)

**Estimated wall save: 4-6 s of graph::load (of ~6.8 s cross-component
crossing).** Confidence MEDIUM.

**Landed (partial).** wasm-cm commit `507d063`
([ADR-018 MARSHAL-LIST-U8-BULK](https://github.com/tegmentum/wasm-cm/blob/main/docs/decisions/ADR-018-marshal-list-u8-bulk.md))
lands the marshal-layer bulk-memcpy fast path. Attribution walk of
`marshal.rs` pins the 6836 ms to (a) 14M single-byte
`memory_read_u8` on sender canon-lower and (b) 14M single-byte
`memory_write` on receiver canon-lift, plus a ~448-672 MB transient
`Vec<ComponentValue::U8>` on the runtime host. The fast path
collapses each side to one bulk `memory_read` / `memory_write` when
`elem_ty == PrimValType::U8`; wire-transparent, no ABI/WIT/consumer
change. **Expected save from Option A: ~2-3 s (30-45% of the 6836
ms).** Residual (~3 s) is the `Vec<ComponentValue>` heap footprint;
Option B in the ADR (`ComponentValue::Bytes(Vec<u8>)` variant)
would attack it and is deferred behind a follow-on ADR pending this
measurement.

**What.** The 14 MB model bytes cross from the smoke consumer to the
wasi-nn-ort-component satisfier through `wasi:nn/graph.load(list<u8>,
graph-encoding, execution-target)`. This crossing takes ~6.8 s median.
It's a guest→guest wit-bindgen crossing through wasm-cm's canonical-ABI
codec — same interpreter layer that the JS↔guest crossings go through,
but between two composed wasm components. The TAG_LIST_U8_VIEW fast
path landed for the JS↔guest boundary (see `web/src/runtime/codec.js`);
the wasm-cm interpreter's Vec<u8> serialization between two guests is a
different code path.

If wasm-cm supported a memory-view-passing shape for `list<u8>` between
two composed components (share the source component's linear memory
region for the length of the call, akin to WebAssembly canonical ABI's
`realloc`+borrow pattern), 14 MB drops from 6.8 s to ~10-30 ms
(measured JS↔guest cost after TAG_LIST_U8_VIEW landed).

**Blast radius.** wasm-cm runtime change — not cognition-owned. Coordinate
with wasm-cm's owner. Requires WIT support for a `borrow<list<u8>>`
shape or a similar zero-copy hint. Alternative cognition-side workaround:
have the smoke consumer pass a path or preopen-relative fd instead of
bytes, and let the satisfier open+read on its own — but that requires
plumbing preopens through the satisfier's WASI env.

**Why P1.** Second-largest attackable phase after session.run, cleanly
attributable, but the fix lives in wasm-cm not cognition.

### ORT-EP-BUFFER-POOL — Reuse WebGPU scratch buffers across ops (P2, ~2-5 days upstream, MEDIUM confidence)

**Estimated wall save: 1-3 s of session.run.** Confidence MEDIUM.

**What.** 522 create-buffer + 522 buffer.destroy per inference = ~10
buffer alloc/free per op. Upstream ORT WebGPU EP evidently allocates
fresh scratch buffers for each op's intermediate tensors and destroys
them immediately. A per-session buffer pool (reserve on first use,
recycle on subsequent inferences) would collapse alloc/free to near-
zero after session warm-up.

**JS-side handler wall** for create-buffer + destroy = ~48 ms combined
— not a big JS-side win. **Guest-side C++ overhead** is the target:
ORT-wasm's C++ tensor allocator does its own bookkeeping + issues the
wit-bindgen call. Bounded above by the ~40 ms JS-side; may be 5-10× on
the guest side under V8 wasm. So ~200-500 ms of realistic save per
inference; plus reduced GC pressure on the JS-side handle table (522
minted handles × N ops per inference).

**Blast radius.** Upstream ORT-wasm C++ change. Wider than ORT-EP-
SUBMIT-BATCH — touches the tensor lifetime + memory manager, not just
the submit loop. Historically these are more invasive changes.

**Why P2.** Smaller expected save than SUBMIT-BATCH; more invasive
upstream change; benefits both lanes if landed.

### ORT-SESSION-LOAD-CACHE — Cache the compiled session + shader set on disk (P2, ~3-7 days upstream, LOW-MEDIUM confidence)

**Estimated wall save: 3-5 s on second-and-later cold starts, 0 on
first.** Confidence LOW-MEDIUM — depends on whether ORT-wasm supports
this today.

**What.** `ort::Session::load` takes 6.3 s median — mostly ONNX parse
+ WGSL codegen + pipeline layout construction. If ORT-wasm supported
serializing the compiled session (ORT's `.optimized_model_filepath`
option + a WGSL-source cache), the second load could skip parse +
codegen. First cold start of a session is unchanged.

**Blast radius.** Upstream ORT feature. May exist for CPU EP; unclear
for the browser-webgpu EP. Requires investigation before scoping.

**Why P2.** Cold-start-latency-only win; second-and-later invocations
benefit but the first (single-inference bench) doesn't.

### ORT-EP-COMPUTE-PIPELINE-BATCH — Batch the 57 in-session-run pipeline compiles (P3, ~1 day upstream, LOW confidence)

**Estimated wall save: 100-300 ms of session.run.** Confidence LOW.

**What.** 57 single-item `create-compute-pipeline` calls during
session.run (not session.load — see interpretation above). If the EP
batched them at the top of session.run via
`create-compute-pipelines-async` (analogous to TVM's
GUEST-VMCREATE-DECODER-PIPELINE-BATCH), JS-side compile could parallelize.
JS-side handler cost is only 10 ms sync + no async today though — so
the win is small on the JS side. Guest-side may see a few hundred ms
from reduced wit-bindgen crossings (57 → 1).

**Blast radius.** Upstream ORT WebGPU EP change; also requires the
composed artifact to declare the batched slot instead of the single-
item one (currently the ORT-wasm producer imports the single-item slot
because it emits them one-at-a-time). Cognition-side wire-order
handling already tolerates both (see the WEBGPU_NAMES_ORT vs
WEBGPU_NAMES_TVM_BATCHED tables in `speech.js`).

**Why P3.** Smallest ceiling of the identified P0-P2 candidates.

## What this investigation refutes

- **§10.7's prediction that "the ORT lane is per-crossing dominated"**
  — refuted. Per-crossing floor across the 3108 WebGPU crossings is
  ~30 ms (3108 × 10 µs). Even with the 101 JSPI unwinds' upper bound
  of ~1 s of unwind cost, the per-crossing story is <5% of the wall.
  The ORT lane is guest-CPU dominated, not per-crossing dominated.
- **The M17.11 authoring note that "cognition wasi-nn-ORT is roughly
  comparable to Node+JSPI direct through wasmos-browser (~30 s
  Session.Run)"** — partially confirmed. This bench's session.run
  (37.5 s median) is ~1.26× the direct wasmos-browser row (29.7 s),
  which is inside run-noise for both. But adding the ~25 s of
  fs::read + list<u8> cross + Session::load overhead pushes total
  inference_ms to 62 s — 2× the direct row's 33 s wall.
- **The default framing "session.load is a big chunk of graph::load"**
  — measured as ~10 s of a ~23 s graph::load, so ~44%. The other ~56%
  of graph::load is fs::read + wit-bindgen crossing, both cognition-
  attackable. session.load is important but not the majority.

## What this investigation confirms

- **§10.7.2's "layered attribution needed"** framing — confirmed.
  The 62-104 s wall was not previously attributable; this pass now
  has phase-level attribution summing to within 1% of measured wall.
- **The TVM investigation's "guest-side C++ under V8 wasm is 6-10×
  slower than native" pattern applies to ORT too, but scaled by the
  fact that WebGPU offloads much of the compute:** JS-side WebGPU
  handler wall is ~1% of session.run, so ~99% of session.run is
  guest-side. Yet 3108 crossings × 10 µs guest-side shim = ~31 ms of
  crossing overhead. The remaining ~37 s is ORT-wasm C++ code
  running under V8 wasm — command encoder construction, uniform
  buffer packing, tensor lifetime management, per-op dispatch loops.
  This is the same shape TVM measured at ~35 ms/kernel guest
  overhead × 75 kernels ≈ 2.6 s — but scaled up ~14× because the ORT
  runtime does much more C++ work per op than the TVM runtime.
- **§9.2's "no memory grow storms" pattern for TVM** — likely holds
  for ORT too. Not directly measured in this pass, but the phase
  attribution doesn't leave gap for it.

## Session artifacts

Reverted before the doc commit:

- `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs` — profile mod + 14
  mark points across `TesterGuest::run` + `smoke_impl`
- `crates/wasi-nn-ort-component/src/lib.rs` — profile mod + 10 mark
  points across `load_onnx_bytes` + `init_execution_context` +
  `compute_inner`
- `web/src/runtime/speech.js` — per-canonical-index crossing counter
  wrapping `makeWebGpuRuntimeRouter`; `globalThis.__ADOPT_WEBGPU_ROUTER`
  stash in `buildImportSpec`'s makeRouter call
- `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` — `WGX:` output at
  bench end

Session-local captures (scratchpad, not committed):
- `scratchpad/run{1,2,3}.stderr` — full PHASE + WGX capture from the
  three instrumented runs
- `scratchpad/run{1,2,3}.stdout` — RUN + CORR + WGXTOTAL summary lines

Reverting the instrumentation and rebuilding the composed artifact
produces the same shape/size as the pre-instrumentation baseline. The
argmax=470 correctness gate held identically across all instrumented
runs.

## Cold-of-day measurement (2026-08-11)

**Result: WGSL-COMPILE-CACHE target is collapsed.** Cold-of-day
inference (Apple Metal shader binary cache evicted between bench
invocations) is only ~300-400 ms slower than warm inference, not
the ~28 s the doc's original "One-liner" section had promoted.

**Methodology.** `scripts/bench-wasi-nn-ort-webgpu.sh` now honors
`INFLECT_BENCH_COLD_OF_DAY=1`, which runs a pre-flight before
iteration 1 that evicts:

1. **OS filesystem page cache** via `sudo -n purge` (macOS) / `echo 3
   > /proc/sys/vm/drop_caches` (Linux). Non-interactive — degrades to
   a warning if sudo NOPASSWD isn't configured (run `sudo -v` first if
   full eviction is required). Evicts the 14 MB `.ort` model + 588 KB
   input from RAM.
2. **Apple Metal shader binary cache** — renames the recently-written
   family_id subdirectories under `$(getconf DARWIN_USER_CACHE_DIR)com.apple.metal/`
   to sibling `.cold-of-day-backup-<ts>-*` directories. Other apps'
   shader caches are preserved (they'll repopulate on demand) and the
   bench naturally repopulates a fresh cache. Backups are pruned on
   the next invocation past 7 days.
3. **Dawn BlobCache** if the JS wrapper wires one to disk. As of
   2026-08-11 the `webgpu` npm package (`web/node_modules/webgpu/index.js`)
   passes no cache descriptor, so this is a no-op today — the pre-flight
   probes for future-proofing (`~/Library/Caches/dawn`,
   `~/Library/Caches/com.google.dawn`, `~/.cache/dawn`, `web/.dawn-cache`).

The BENCH: line carries `bench_mode=cold-of-day cod_purge_ok=…
cod_metal_ok=… cod_dawn_ok=… loadavg=…` when the pre-flight ran, so
downstream consumers can distinguish full cold-of-day from
partial-cold (e.g. sudo missing).

**Measurement (this box, load-avg 13-77, sudo unavailable so
`cod_purge_ok=no-sudo`, Metal cache renamed = 2 subdirectories per
run):**

| Bench mode | Run | load-avg at start | cold_inference_ms (iter 1) | warm_inference_ms_median (iter 2-5) |
|---|---:|---:|---:|---:|
| warm baseline | 1 | 17.27 | 2517 | 2267 |
| warm baseline | 2 | 20.87 | 1965 | 1946 |
| warm baseline | 3 | 16.87 | 1984 | 1984 |
| **cold-of-day** | 1 | 13.22 | **2174** | 1986 |
| cold-of-day | 2 | 19.68 | 3655 | 9088 (load spike mid-run to 82) |
| **cold-of-day** | 3 | 77.58 | **2420** | 2201 |

Warm cold_inference median = **1984 ms**. Cold-of-day cold_inference
median (excluding the load-spike run) = **2297 ms**. Delta =
**~313 ms** — plausibly attributable to the 14 MB `.ort` file being
re-read from disk (no OS page cache eviction because sudo missing —
this bounds the load-avg-normalized delta) plus MobileNetV2's
first-of-day Metal shader compilation.

The Metal shader cache backups captured before each cold-of-day
pre-flight show:

- Original backup (~3 days of accumulated Metal compilation across
  all Node/webgpu workloads): **33 MiB** across `16777235_434` +
  `32024` subdirs
- After a single 5-iter bench script: **~1-3 MiB** written to a
  freshly-emptied cache

So the ORT bench itself only writes ~1-3 MiB of Metal shader
libraries per invocation — orders of magnitude less than the 28 s
of cold WGSL compile the pre-mitigation baseline attributed. Either
the WGSL→MSL compile is genuinely fast on this workload now, or the
57 pipelines shrank, or both.

**Limitations.**

- **OS page cache not evicted** on the current measurement run —
  sudo NOPASSWD isn't configured on this box. `cod_purge_ok=no-sudo`
  is stamped on the BENCH: line. A future re-run with `sudo -v`
  pre-consented would eliminate this residual (bounded to a few
  hundred ms since the file is small — 14 MB reads at 500 MB/s
  native = 28 ms).
- **Cognition + concurrent-agent load** during the measurement pass
  drove load-avg from 13 to 82 across the 6 script invocations, which
  swamped the cold-of-day signal on run 2 (iters 4-5 individually
  took 11 s). Load-avg is on every BENCH: line and any future
  re-measurement should try to snapshot at load-avg < 20 for stability.
- **Metal cache eviction is best-effort per bench invocation** — the
  first bench script sees an empty cache, but iter 2-5 within the
  same invocation share cache state with iter 1. That's the desired
  shape (first inference-of-day cold, subsequent inferences warm) but
  measuring N cold-of-day samples requires N separate `bash ….sh`
  invocations, each with its own pre-flight.
- **The measured cold penalty is small enough to be at load-noise
  scale.** Even a 300 ms delta is only 15% of the wall — at load-avg
  varying by ±20, that's inside noise. The claim isn't "cold-of-day
  is 300 ms slower ± 20 ms"; it's "cold-of-day is < 500 ms slower,
  not 28 s". That range is enough to reject the mitigation.

**Verdict on WGSL-COMPILE-CACHE: REJECT.** The original 28 s
attribution was against the pre-mitigation 62-104 s baseline; the
30-40× wall collapse that the mitigation arc already delivered
(FS-READ-U8-VIEW, SKIP-TAR, H1, ADR-017 trampoline-inline,
FS-READ-CHUNK-SIZE, GRAPH-LOAD-BYTES-VIEW-SEAM) took WGSL compile
along with it. Persisting a Dawn shader cache, pre-compiling
pipelines at session.load, or serializing ORT session state to disk
would each save at most a few hundred ms today — not worth the
upstream complexity. Ranking on `docs/perf-mitigation-plan.md`'s
"Pending / scoped" ledger updated accordingly.

## One-liner for the next agent

**Both ORT-EP-SUBMIT-BATCH (2026-08-10) and WGSL-COMPILE-CACHE
(2026-08-11) are now REJECTED** — the former for zero measurable
warm-state save (§"Prototype outcome"), the latter for a collapsed
target (§"Cold-of-day measurement" above). The ORT adopt-mode wall
sits at ~2.0-2.5 s cold-of-day / ~1.9-2.1 s steady, i.e. within one
order of magnitude of native ORT (~250 ms). Further ORT-side
mitigations should be scoped only against a warm-state deep profile
of the residual ~1.7-2.0 s — likely dominated by V8 wasm compile
throughput, wit-bindgen crossing overhead, and JSPI unwind cost —
not against cold-start artefacts. GRAPH-LOAD-BYTES-VIEW-SEAM
ComponentValue::Bytes variant (ADR-018 Option B) remains the top
cognition-side candidate for a small additional cold-start win.
ORT-EP-BUFFER-POOL and ORT-EP-COMPUTE-PIPELINE-BATCH stay in the
catalog for later warm-state deep dives. Use
`INFLECT_BENCH_COLD_OF_DAY=1` (see `scripts/bench-wasi-nn-ort-webgpu.sh`)
to gate against future cold-start regressions.

## Cross-links

- [`docs/thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md)
  §10.7.2 — baseline this pass attributes. §10.7.3 (this doc's parent
  update) records the attribution + top mitigation.
- [`docs/guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
  — TVM equivalent, used as method template.
- [`docs/perf-mitigation-plan.md`](perf-mitigation-plan.md) — added
  §11 "ORT-side deep profile" indexes this doc's mitigation catalog.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) §"M17 ORT-wasm —
  MobileNetV2 through M18 standalone" — reference numbers this pass
  compares against.
