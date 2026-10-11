# Guest-wasm bottleneck — attribution of the residual ~5 s

**Date:** 2026-08-10 (evening, after `thirty-second-gap-investigation.md` §9)
**Scope:** `wasi-nn-tvm-webgpu-hybrid` on Node+JSPI, post-FS-READ-U8-VIEW +
skip-tar landings. Attributes the remaining ~5 s wall — 85% of which lives
inside the guest wasm — where the earlier router-hook instrumentation was
blind. Companion / follow-on to
[`docs/thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md)
§9.5 ("New bottleneck picture").

## Current status (2026-08-11) — attribution SUPERSEDED for the 2666 ms row

This doc's phase-attribution table pins the residual to a 3316 ms
"Decoder VMCreate" giant and sub-decomposes it as ~650 ms JS-side
WGPU + **~2666 ms "guest-side C runtime + wit-bindings + wait
between crossings"**. That 2666 ms row was a subtraction, not a
measurement, and the guess it advanced (V8 Liftoff overhead on the
TVM C runtime's kernel/pipeline setup loops) turned out to be
wrong.

**The actual attribution of the 2666 ms landed in
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md).**
The 2340 ms residual (after subtracting the ~326 ms wider-kernel-batch
lever, [`wider-kernel-batch-investigation.md`](wider-kernel-batch-investigation.md)
§6.6) lives in the **Relax VM constants copy loop**
(`relax_vm.c:167` — 235 DLTensor constants × 2 WebGPU crossings
each = 470 crossings, dominated by JSPI-wait per crossing under
load). Under low load the same loop takes ~103 ms; the 2666 ms
figure is the load-inflated shape.

**Practical consequence.** GUEST-VMCREATE-DECODER-TIERUP was
correctly rejected in-doc as "compile-tier isn't the bottleneck";
the tiered mitigation stack should now point at
**GUEST-CONSTANTS-BULK-UPLOAD** (see
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
§5 Option 1) as the P0 lever. Everything else in the ranked catalog
below stands as-is.

**Baseline drift caveat.** The 3316 / 4712 ms figures in the
phase-attribution table were measured under sustained background
load (load-avg 30-50). Uninstrumented current baseline under
quiet load (load-avg ~5) is **~780 ms inference / ~985 ms wall**
— see the top-of-doc "Current baselines" table in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md). Every "wall
X ms" figure below should be read with a corresponding load-avg,
not treated as a physics-constant.

## Bottom line

**The residual 5.0 s wall on the composed `wasi-nn-smoke-hybrid.runtime.wasm`
is dominated by ONE call — `TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix`
for the WebGPU decoder session, measured at ~3316 ms median (70% of
inference wall).** Everything else on the critical path is single-digit
percent: WebGPU tensor readback ~207 ms (4.4%), smoke's post-compute
return + md5 tail ~711 ms (15.1%), CPU→GPU input copies ~113 ms (2.4%),
cross-component wit-bindings crossings ~150 ms (3.2%), the actual TVM
Relax VM decoder inference ~43 ms (0.9%).

**The actual decoder inference is 43 ms.** All the wall clock lives in
setup and marshalling, not in compute.

## Method

Added an in-crate profiler (`profile::mark(label)` recording
`(elapsed_ms, label)` into a thread-local Vec, `profile::flush()` writing
the whole batch as one `eprint!` at the end of a phase) to both
`crates/tvm-runtime-component/src/lib.rs` and
`crates/wasi-nn-tvm-component/src/lib.rs`. ~35 mark points cover
`GraphGuest::load` entry → `dispatch_autodetect` → `load_json_envelope` →
each per-graph `File::open` probe + `tvm::Session::load(&[])` call, then
`init_execution_context`, then `compute_inner` (input marshal, cross into
`session.run`, output marshal). Inside `tvm-runtime-component`,
`session::load` marks around `ensure_kernels_init` + `VMCreate`, and
`session::run` marks around `SetInput` + `VMRun` + `GetOutput`.

Batched-flush shape was load-bearing — an earlier unbatched `eprintln!`
per mark added ~6 s wall (each print becomes a `stream-stderr-write`
cross-component crossing under `wasi_stack.wasm`; 40 marks × ~150 ms per
crossing when each crosses through the wasm-cm interpreter). With
batching (2 flushes total — one from `nn-tvm` at end of `compute_inner`,
one from `tvm-rt` at end of `session::run` / `session::load`), the
profiler overhead is negligible; instrumented runs measured the same
wall (4.7-4.9 s) as uninstrumented baseline (4.7-5.0 s).

Rebuild pipeline (documented in §9.6-followups of the companion doc,
executed here for reproducibility):

1. `bash crates/tvm-runtime-component/scripts/build-vits-variant-webgpu.sh`
2. `bash crates/wasi-nn-tvm-component/scripts/build-vits-variant-hybrid.sh`
3. `WASMCM_TRANSPILE=~/git/wasm-cm/target/debug/wasmcm-transpile bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu`
4. `WASMCM_TRANSPILE=~/git/wasm-cm/target/debug/wasmcm-transpile bash scripts/compose-wasi-nn-smoke.sh --variant=hybrid`
5. `node web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs 2>&1 | grep PHASE`

Uninstrumented baseline reproduces MD5 `b6d81b360a5672d80c27430f39153e2c`
identical to `§9.1`.

One incidental fix was required to see the output. The JS-side
`stream-stdout-write` / `stream-stderr-write` handlers in
`web/src/runtime/speech.js:149-165` do `items.map((v) => v.val & 0xff)`,
which silently produces all-NUL bytes when the underlying `list<u8>`
arrives as a `Uint8Array` (which it now always does — see
`web/src/runtime/codec.js:346` `TAG_LIST_U8_VIEW` decode + line 333 auto-
collapse of slow-path `TAG_LIST + TAG_U8*N` to `Uint8Array`). Every
Rust `eprintln!` through the `wasi_stack` shim was producing NUL noise
on the tty; this hadn't been observed before because no cognition code
prints from inside the guest under the composed lane. Session-local
patch was reverted before shipping. Documented as GUEST-STDIO-BUG below.

## Phase-attribution table

Median of 3 runs (`bench-runtime-wasi-nn-tvm-webgpu.mjs` under
`node web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs`, arm64 Apple, Node
26.5). Wall is `inference_ms` from the RUN: line; phases below sum to
that. Two anchors are recorded — `nn-tvm` (first `profile::mark` in
`wasi-nn-tvm-component`, at `GraphGuest::load` entry) and `tvm-rt`
(first `profile::mark` in `tvm-runtime-component`, at encoder
`session::load` entry, ~9 ms into `nn-tvm` time). All times below are
in `nn-tvm` timeline unless noted.

```
run 1: wall=4919 inference=4712 phases-sum=4712 md5=b6d81b36...
run 2: wall=5004 inference=4797 phases-sum=4797 md5=b6d81b36...
run 3: wall=4913 inference=4707 phases-sum=4707 md5=b6d81b36...
median: wall=4919 inference=4712
```

| Phase | Wall (ms) | % of inference | Where it lives | Owner |
|---|---:|---:|---|---|
| **Decoder VMCreate** (`TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix` prefix=`dec_`) | **3316** | **70.4** | Inside `tvm::Session::load(&[])` on the decoder load | `tvm-rt` guest + WebGPU driver |
| Smoke post-compute tail (SmokeResult return + md5 + waveform locate + tester return) | ~711 | 15.1 | Between `compute_inner` return and bench harness receipt | `wasi-nn-vits-smoke` + wasi:nn tensor + wasm-cm return path |
| `session::run` GetOutput loop (WebGPU output readback) | 207 | 4.4 | Inside `tvm-rt.session::run`, after `VMRun` | `tvm-rt` + WebGPU mapAsync |
| Smoke pre-compute + `ctx.compute` cross-component | ~193 | 4.1 | Between `init_execution_context` exit and `compute_inner` enter | wasi:nn tensor + wasm-cm cross |
| `session::run` SetInput loop (CPU→GPU input copies) | 113 | 2.4 | Inside `tvm-rt.session::run`, before `VMRun` | `tvm-rt` + WebGPU queue.writeBuffer |
| `session::run` exit cross-component | 107 | 2.3 | wit-bindings marshal of `Vec<Tensor>` return (1 MB `list<u8>`) | wasm-cm + wit-bindings |
| `session::run` VMRun (actual TVM Relax VM decoder inference) | 43 | 0.9 | Inside `tvm-rt.session::run`, between SetInput and GetOutput | `tvm-rt` C runtime |
| `session::run` enter cross-component | 42 | 0.9 | wit-bindings marshal of `Vec<Tensor>` args | wasm-cm + wit-bindings |
| Encoder VMCreate + init_execution_context + graph-io + File::open probes | ~20 | 0.4 | Setup lane, both graphs | `tvm-rt` + `nn-tvm` |
| **Total identified** | **4752** | **100** | | |

**Follow-up 2026-08-10 late evening.** The "2666 ms guest-side gap"
row below was reframed away by
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md).
The 2666 ms is not "C runtime + wit-bindings wait between crossings"
in the loose sense — it is a specific loop: the Relax VM constants
copy loop (`relax_vm.c:167`) uploading 235 DLTensor weight constants
CPU→WebGPU as 470 create-buffer + queue-write-buffer crossings.
Under low system load the same loop takes ~103 ms; the 2666 ms figure
is the load-inflated shape. WebGPUModuleCreate itself is ~362 ms
regardless of load. See the sibling doc for the full attribution +
mitigation catalog (GUEST-CONSTANTS-BULK-UPLOAD is the P0 lever).

Sub-decomposition of the decoder VMCreate giant (using §9.2's WGPU-handler
attribution as an upper bound, since those handlers fire mostly during
VMCreate on the WebGPU device):

| Sub-phase (inside VMCreate 3316 ms) | Wall (ms) | Where measured |
|---|---:|---|
| JS-side WebGPU handler work (native WGSL compile + pipeline create + device buffer setup) | ~650 | §9.2 measured WGPU handler total post-fix |
| Guest-side C runtime + wit-bindings + wait between crossings | ~2666 | subtraction |

At 75 kernels compiled/setup during decoder VMCreate, this works out to
~35 ms/kernel on the guest side beyond the JS-handler wait. Comparable
work on M18 standalone completes in ~250-400 ms (the whole VMCreate),
suggesting a **~6-10× guest-execution overhead** for the C runtime code
under V8 wasm (Liftoff at cold start, tier-up to TurboFan async) vs
wasmtime AOT.

**How much of the 5 s residual is unavoidable ("shared with M18
standalone") vs unique to Node+JSPI?**

| Layer | M18 standalone (ms, ref) | Node+JSPI (ms, measured) | Shared / Unique |
|---|---:|---:|:---:|
| WGSL native compile + pipeline create (Dawn, host-side) | ~350-500 | ~650 | shared (both use wgpu-native / Metal) |
| TVM Relax VM decoder inference | ~150-200 | 43 (measured) | shared; standalone likely does more (full VITS not decoder-only) |
| Guest-code VMCreate (C-runtime setup between WGPU calls) | ~50-150 | ~2666 | mostly unique — V8 wasm perf gap |
| Cross-component `session::run` marshalling (wit-bindings + wasm-cm) | ~0 (no cross-component seam standalone) | ~150 | unique |
| Smoke post-compute return + tester wrap | ~50 (native md5, direct return) | ~711 | unique — cross-component + wasm-cm codec |
| SetInput + GetOutput WebGPU I/O | ~100-200 (native N-API to Dawn) | 320 | mostly shared |
| **Total (rough)** | ~600-800 | ~4700 | |

Shared vs unique split: roughly **~1.2 s shared** (WGSL compile,
inference, GPU I/O) vs **~3.5 s unique to the Node+JSPI + wasm-cm +
cross-component stack** (guest-code overhead + cross-component
marshalling + return-path codec). The unique portion is where the
mitigation levers live.

## Ranked mitigation catalog

Confidence tiers same as `thirty-second-gap-investigation.md` §2 —
**HIGH** = measured directly (this session), **MEDIUM** = extrapolated
from a related measurement, **LOW** = reasoned from architecture. Given
the prior-investigation calibration point (individual predictions
were correct in isolation, combined ceilings ~2× optimistic — see §9.3
of the companion doc), lean toward the pessimistic end of each range.

### GUEST-VMCREATE-DECODER-TIERUP — Force V8 TurboFan tier-up (REJECTED — tier-up isn't the bottleneck)

**Status: REJECTED after empirical test.** Tested 2026-08-10, session
after the P0 investigation above. See "Tier-up flag experiment"
subsection below. Bottom line: no V8 flag combo moved the wall in the
right direction. `--no-liftoff` (skip Liftoff, direct to TurboFan)
made the wall ~15% *worse* — TurboFan's per-function compile cost
isn't amortized on this workload because the ~75 kernel setup functions
each execute exactly once during VMCreate. `--wasm-sync-tier-up`
(force-sync tier-up) made it ~2× worse — the tier-up compile time
lands on the critical path instead of running async. `--no-wasm-lazy-
compilation` (eager compile whole module up front) causes the driver
to silently exit with no output — unknown incompatibility with the
JSPI + wasm-cm-interpreter + composed-artifact stack; not investigated
further because the direction was already wrong.

**Reframed hypothesis (revised, replacing the "V8 Liftoff overhead"
guess above).** The ~2666 ms guest-code sub-phase inside decoder
VMCreate is *not* slow wasm code execution — it's the C runtime
issuing a large *number* of small WebGPU handler crossings + typed
buffer allocations while setting up 75 compute pipelines. Function
runtime doesn't dominate; per-crossing shim + per-allocation cost
dominates. That maps onto the GUEST-VMCREATE-DECODER-PIPELINE-BATCH
lever below (batching pipeline creation collapses N crossings into 1)
and to any lever that reduces the number of setup-time WebGPU
allocations. It does NOT map onto compile-tier levers.

#### Tier-up flag experiment (2026-08-10)

Ran `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs` on Node 26.5 arm64
under a range of V8 wasm compile-tier flags. Each combo, 3-5 iterations,
one Node subprocess per iteration (matching the permanent bench
harness's one-shot discipline). All values in milliseconds.

The system was under heavy background load during this session
(sustained load-avg 40-50 from an unrelated `bfs` + admission-
smoke workload sharing the box), which inflated both baseline and
flag-variant walls and produced substantial per-run variance. The
`min` column is the most directly comparable across combos, taken
close in time under similar load; medians are dominated by outliers
when a background spike hit mid-run. **The qualitative ordering is
clear even under noise — none of the flag combos moved the wall
toward the ~100 ms M18-standalone ceiling; all combos were at least
neutral or worse than baseline.**

| Combo | inference_min (ms) | wall_min (ms) | Notes |
|---|---:|---:|---|
| Baseline (Node 26 defaults: `--liftoff --wasm-tier-up` async lazy) | 4826 | 5063 | Reference. |
| `--no-liftoff` (skip Liftoff, direct TurboFan, still lazy) | 5544 | 6374 | ~+15% wall. TurboFan compile cost not amortized. |
| `--wasm-tier-up --no-liftoff-only` (explicit defaults) | 6345 | 6578 | Should match baseline; noise-bound. |
| `--wasm-sync-tier-up` (block on tier-up completion) | 9074 | 9451 | ~+87% wall. Tier-up now on critical path. |
| `--no-wasm-lazy-compilation` (eager compile whole module) | — | — | Driver silently exits with no `RUN:` line, exit 0. Something in the JSPI + wasm-cm + composed-wasm stack doesn't tolerate eager compile. Not diagnosed further. |
| `--no-liftoff --no-wasm-lazy-compilation` (eager TurboFan) | — | — | Same silent-exit as above. |

**Interpretation.** V8's default schedule (Liftoff on cold-start,
async tier-up to TurboFan) is already the right shape for this
workload. Forcing TurboFan-only moves compile latency onto the
critical path without a runtime win — because the C-runtime setup
functions are one-shot per VMCreate (each kernel initialization
function runs once), not a hot loop where TurboFan's steady-state
throughput would pay for the compile. This is the opposite of the
usual "V8 wasm needs help" story, which assumes a hot loop.

**What this rules in / out for the "26× overhead vs M18 standalone"
gap.** It rules OUT compile-tier as the root cause. The 26× gap is
consistent with the *number* of WebGPU/wit-bindings crossings the
C runtime issues per kernel — each crossing pays a fixed shim cost
that doesn't exist in the standalone lane (which calls into wgpu-
native directly through N-API, no wit-bindings, no wasm-cm codec, no
router table indirection). Ceiling for the guest-code sub-phase is
bounded not by wasm execution speed but by the crossing count and
per-crossing floor. That's the shape GUEST-VMCREATE-DECODER-PIPELINE-
BATCH attacks directly.

**Correctness note discovered during this experiment.** The output MD5
is **not stable** across runs on the current tree. Two distinct MD5s
alternate: `d8e3a20ecc462fded21429e294eb33f9` (majority) and
`a01edbe913e6486a75134ebe6998ff5f` (minority). Neither matches the
`b6d81b360a5672d80c27430f39153e2c` recorded in the phase-attribution
table above. The prior MD5 was measured against the pre-GUEST-STDIO-
BUG-fix tree where the `stream-stdout-write` / `stream-stderr-write`
handlers in `web/src/runtime/speech.js` corrupted `list<u8>` payloads
to all-NULs — the "stable" MD5 was actually the deterministic output
of feeding all-NUL input tensors through the decoder. After the fix
landed (see the shared `coerceListU8` helper in `speech.js:129-164`
extending to `webgpu` `queue-write-buffer` at line ~955), real bytes
now flow through to `queueWriteBuffer`, so the output MD5 has
changed. The two-way alternation between `d8e3...` and `a01e...`
across otherwise-identical runs suggests either (a) a race in
WebGPU pipeline setup ordering or (b) numerical nondeterminism in
the compute pipeline itself. **Follow-up owner: whoever owns the
adopt WebGPU seam — track down why identical inputs produce two
different outputs. Blocks any regression-guarding on MD5.** Not a
tier-up-experiment finding, just uncovered by running the bench 20+
times back-to-back today.

**Diagnosed 2026-08-10** — see
[`docs/tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md).
Root cause is the M14.6e-tracked Dawn/Metal ConvTranspose reduction
race (`docs/milestone-14-plan.md` §14.6e). The bimodal MD5 is a
single-sample tail flip (index 262143, delta `5.03e-3`, cosine
`0.9999995`, SNR 59.77 dB — perceptually inaudible). The pre-fix
"stable" MD5 was the deterministic all-NUL-input pass that bypasses
ConvTranspose reductions entirely. Recommended correctness gate:
cosine-similarity + peak-abs-delta vs captured reference; MD5 becomes
advisory. See the sibling doc for the byte-level diff and the
strategy write-up. Follow-up owner discharged; #267 pipeline batching
does not need to coordinate (independent axes).

**Session artifacts (scratchpad, not committed).**
- `scratchpad/tierup-run.sh` — session-local wrapper that invokes the
  bench driver directly with `$EXTRA_NODE_FLAGS` (V8 flags can't
  travel through `NODE_OPTIONS`; the permanent bench script's
  `NODE_FLAGS` array is hardcoded).

### GUEST-VMCREATE-DECODER-PIPELINE-BATCH — Parallelize WebGPU pipeline compilation (P1, ~1-2 days, MEDIUM confidence)

**Estimated wall save: 200-400 ms.** Confidence MEDIUM — pipeline
compile is serialized today, and `createComputePipelineAsync` is a
first-class WebGPU API for parallel compile.

**What.** The 75 `createComputePipeline` calls during decoder VMCreate
each cost ~4.8 ms JS-side (§9.2). If they were batched through a
`create-compute-pipelines-async(list<descriptor>)` WIT method that
kicks off all 75 in parallel via `createComputePipelineAsync` and
awaits them together, wall drops from 75 × 4.8 ms = 360 ms serial to
roughly max(individual) + coord = ~50-80 ms.

**Blast radius.** Requires WIT spec change to `browser:webgpu@0.8.0`
(add async batched pipeline create), coordinated with browser-wit
(tegmentum-owned). C runtime side (`webgpu_device_api.c` /
`webgpu_module.c`) needs to defer per-kernel pipeline create until a
batch flush point — same shape as BATCH-TVM's compute-pass
accumulation. Wall save is modest (a few hundred ms).

### GUEST-VMCREATE-DECODER-LAZY — Defer per-kernel pipeline compile to first use (P2, ~2 days, LOW-MEDIUM confidence)

**Estimated wall save on cold start: 200-500 ms** (moves work out of
graph::load into the first compute call — net wall neutral, UX
positive if graph::load latency matters more than first-inference
latency). **On steady-state repeated compute: 0.** Confidence LOW-
MEDIUM.

**What.** `webgpu_module.c:WebGPUModuleCreate` currently instantiates
every kernel's compute pipeline at load time. Change to lazy — only
compile on the first invocation that uses the kernel. Since Relax
graph inference is deterministic (same kernels fire every run for a
fixed graph shape), all 75 kernels get compiled during first inference
anyway. Wall save is zero on second-and-later inferences.

**Rejected as P0.** Real save only benefits UX perception (faster
graph::load, delayed inference-1 latency).

### RUN-CROSS-COMPONENT-CODEC-F32-VIEW — Extend TAG_LIST_U8_VIEW to list&lt;f32&gt; / list&lt;u32&gt; on the tvm-rt seam (P1, ~1 day, MEDIUM confidence)

**Estimated wall save: 100-200 ms.** Confidence MEDIUM — the mechanism
is identical to FS-READ-U8-VIEW (H1 shape), just wider. Depends on the
wasm-cm runtime-guest supporting the wider fast paths, and on cognition
adding the fast-path emission on the guest producer side for the tvm
seam.

**What.** The `session::run` cross-component boundary between
`wasi-nn-tvm-component` (caller) and `tvm-runtime-component` (callee)
today marshals:
- Args: `list<tensor>` where each tensor's `data` is a typed variant
  (`list<f32>` for z_p 64 KB, `list<f32>` for y_mask 512 B).
- Return: `list<tensor>` where the waveform tensor's `data` is
  `list<u8>` (1 MB).

The return-side `list<u8>` should already flow via TAG_LIST_U8_VIEW
(the H1 shape) — measured cost 107 ms across the seam is likely
dominated by the wit-bindings shim scaffolding rather than by codec
inflation. The args-side `list<f32>` is 64 KB currently marshalled as
TAG_LIST + TAG_F32 * 16384 = 5 × 64 KB = 320 KB of wire. A
TAG_LIST_F32_VIEW fast path drops that to 64 KB.

**Estimated impact per-crossing** (using the FS-READ-U8-VIEW savings
proportion from §1.3, roughly 3.1 µs/KB codec vs ~0.014 µs/KB fast):
- Args side: 320 KB × 3.1 µs / 1000 - 64 KB × 0.014 µs / 1000 ≈ 0.99 ms
- Return side (already fast): probably 0
- **Per-run save: ~1 ms.** Rounding error at this workload size.

**Priority reduction rationale.** Both the args and return payloads
on the tvm-rt seam are ~1 MB combined, small compared to fs-read's
82 MB. The codec is no longer the giant on this workload.

### RUN-SETINPUT-BATCH — Batch CPU→GPU input copies (P2, ~1-2 days, LOW-MEDIUM confidence)

**Estimated wall save: 50-80 ms.** Confidence LOW-MEDIUM.

**What.** SetInput loop takes 113 ms for 2 tensors (~65 KB total). Each
tensor probably triggers createBuffer + queue-write-buffer, each
crossing to the JS-side WebGPU driver. Batching (BATCH-TVM style — the
opt-in kernel-dispatch batching already landed in the fork) would
reduce crossings from ~4 to ~1.

**Rejected as P1.** 65 KB across 2 tensors is a small amount of wire.
Absolute ms savings marginal.

### RUN-READBACK-BATCH — Reduce WebGPU output readback overhead (P2, ~2-3 days, MEDIUM confidence)

**Estimated wall save: 100-150 ms.** Confidence MEDIUM.

**What.** GetOutput loop takes 207 ms for one 1 MB output tensor. That
includes GPU device → staging buffer copy, `mapAsync` (real await on
the GPU fence), `getMappedRange` read, `unmap`. Each is a WebGPU
handler crossing.

Options:
- **BATCH-TVM already helps** — if the DtoH copy is fused into the
  compute pass's command buffer submission, one less crossing.
- **Persistent staging buffer pool** — POOL-TVM style, cache the
  staging buffer to avoid re-allocation each inference.
- **Direct-view read** — return a `list<u8>` view of the mapped memory
  through wit-bindings without an intermediate copy. Requires
  browser-wit + wit-bindings coordination.

**Priority reduction rationale.** WebGPU readback is fundamentally
async (waiting for GPU fence). Some floor is unavoidable. Estimated
savings ~50% of the 207 ms.

### GUEST-SMOKE-TAIL — Rework smoke's post-compute return path (P2, ~4 hours, MEDIUM confidence)

**Estimated wall save: 200-500 ms.** Confidence MEDIUM.

**What.** After `compute_inner` returns (nn-tvm phase ends at ~4001 ms,
inference measured at ~4712 ms), the ~711 ms tail is spent in:
- Smoke crate locating `waveform` tensor by name, calling `.data()`,
  computing md5, calling `bytes_to_f32s`.
- Returning `SmokeResult` (containing 1 MB `waveform_bytes: list<u8>`)
  through the `tester` interface — crosses through wit-bindings + wasm-cm
  interpreter back to the bench harness.
- Bench harness decoding the SmokeResult frame.

The 1 MB `waveform_bytes` return traverses wit-bindings shim on the
wasm-cm producer side. If it emits TAG_LIST_U8_VIEW (fast path) —
which the shipped H1 runtime-guest supports on the guest→JS direction
too — the return codec is ~1 MB wire. If it falls back to slow-path
TAG_LIST + TAG_U8 * N = 5 MB wire, that's a big chunk of the 711 ms.

**Verification path.** Add router-hook attribution for the tester
return frame; measure the frame-encode wall on the tester return path.
Compare with vs without waveform payload.

**Blast radius.** If the runtime-guest emits TAG_LIST_U8_VIEW on
outbound too, this is already optimal and the 711 ms is mostly md5 +
tensor lookup + wit-bindings scaffolding. If not, updating the
producer + verifying decoder is a small change.

**Priority reduction rationale.** The waveform payload is a smoke-crate
artifact — real cognition consumers (Inflect TTS's synthesize path)
return a much smaller struct + a streamed waveform through a different
seam. Optimizing the smoke tail doesn't directly benefit production.

### GUEST-STDIO-BUG — `stream-stdout-write` / `stream-stderr-write` handlers produce all-NUL bytes on Uint8Array inputs (P3, one-liner fix, HIGH confidence)

**Not a perf lever — a latent correctness bug** discovered while adding
instrumentation. Included here because it blocks *any* future in-guest
`println!` / `eprintln!` diagnostics.

`web/src/runtime/speech.js:149-165` has:
```js
const bytes = new Uint8Array(items.map((v) => v.val & 0xff));
```

After the FS-READ-U8-VIEW landing (§9.1), `items` for a `list<u8>`
handler arg is now always a `Uint8Array` (both the TAG_LIST_U8_VIEW
fast path and the auto-collapsed slow path at
`web/src/runtime/codec.js:333` return `{ tag: 'list', val: Uint8Array }`).
On a `Uint8Array`, `.map(v => v.val & 0xff)` sees `v` as a `Number`,
`v.val` is `undefined`, `undefined & 0xff = 0` — all bytes become
NUL. `[adopt stderr]` output on any guest `eprintln!` shows this
symptom.

**Fix (verified in session):**
```js
const bytes = items instanceof Uint8Array
  ? items
  : new Uint8Array(items.map((v) => v.val & 0xff));
```

Outside this investigation's file scope
(`web/src/runtime/speech.js`) — recommend landing in a follow-up commit
by whoever owns the adopt speech.js path. Zero perf impact under
current use (no cognition guest code prints today); high impact for
future debuggability.

## Where the remaining ~5 s lives — updated summary

| Bucket | Wall (ms) | % | Shared with M18 standalone? | Actionable? |
|---|---:|---:|:---:|:---:|
| Decoder VMCreate (guest-code portion) | ~2666 | 53 | mostly unique — V8 Liftoff overhead | yes — GUEST-VMCREATE-DECODER-TIERUP |
| Decoder VMCreate (JS-side WGPU handlers) | ~650 | 13 | shared — WGSL compile | partial — GUEST-VMCREATE-DECODER-PIPELINE-BATCH |
| Smoke post-compute return + md5 tail | ~711 | 14 | unique — smoke-only, cross-component + wasm-cm return codec | partial — GUEST-SMOKE-TAIL, but smoke is not production |
| session::run WebGPU output readback | ~207 | 4 | shared | partial — RUN-READBACK-BATCH |
| Smoke pre-compute + ctx.compute cross | ~193 | 4 | unique — wasi:nn tensor + wasm-cm cross | partial — same shape as GUEST-SMOKE-TAIL |
| session::run cross-component enter+exit | ~150 | 3 | unique — no cross-comp in standalone | small — RUN-CROSS-COMPONENT-CODEC-F32-VIEW is rounding error |
| session::run SetInput | ~113 | 2 | shared | small — RUN-SETINPUT-BATCH |
| session::run VMRun (actual TVM decoder) | ~43 | 1 | shared — this is the compute itself | not actionable — already fast |
| Setup + File::open + graph-io + init | ~20 | 0.4 | negligible | not actionable |

**Priority-ranked mitigations (post-tier-up-experiment 2026-08-10):**

1. **GUEST-VMCREATE-DECODER-PIPELINE-BATCH** (P0, ~1-2 days, MEDIUM impact, **promoted** from P1) — parallel `createComputePipelineAsync`, batched behind a new browser-wit method. Ceiling save: 200-400 ms just on the JS-handler side, but the per-kernel *guest-side* crossings collapse from ~4-6 per kernel × 75 = 300-450 crossings to ~1-2 batched calls — which is the shape of the 2666 ms guest-code overhead now that GUEST-VMCREATE-DECODER-TIERUP is out. Requires browser-wit spec change (coordinate with tegmentum-owned `browser:webgpu@0.8.0`).
2. ~~**GUEST-VMCREATE-DECODER-TIERUP**~~ — **REJECTED 2026-08-10.** V8 flag experiments showed no combo helps; `--no-liftoff` +15% worse; `--wasm-sync-tier-up` +87% worse; `--no-wasm-lazy-compilation` breaks the driver. See "Tier-up flag experiment" above. Retained here in strikethrough so a future agent doesn't re-run the same experiment.
3. **RUN-READBACK-BATCH** (P2, ~2-3 days) — staging buffer pool + batched DtoH via BATCH-TVM. Ceiling save: 100-150 ms.
4. **GUEST-SMOKE-TAIL** (P2, ~4 hours) — verify runtime-guest emits TAG_LIST_U8_VIEW on outbound; smoke-crate specific. Ceiling save: 200-500 ms if outbound fast path isn't wired.
5. **GUEST-STDIO-BUG** — landed in-session as `coerceListU8` in `web/src/runtime/speech.js`.
6. **OUTPUT-MD5-NONDETERMINISM** (new P?, correctness) — see the Correctness note in the "Tier-up flag experiment" subsection. Not perf, but blocks any MD5-guarded regression check on this bench.

**Ceiling estimate (all mitigations, HIGH-uncertainty):** 4700 ms → ~2200-3400 ms. Within
**4-6× of M18 standalone's 500-600 ms** — a defensible ceiling given the
ADR-009 one-runtime-binary bet, JSPI floor, and cross-component wasi:nn
seam that doesn't exist in standalone.

## What this investigation refutes

- **"~5 s of TVM setup"** was correct in aggregate; the *decoder* VMCreate
  alone is 3.3 s of it, and 80% of *that* is guest-code (not JS/WGPU
  handler) time.
- **"Wasm memory grow storms"** as a big residual (§9.5 candidate 2) —
  not corroborated. VMCreate doesn't fire many `memory.grow` on a warm
  dlmalloc; the phase attribution doesn't leave a gap for it.
- **"wit-bindings tensor extract passes for compute()"** (§9.5 candidate
  3) — real but small. Input marshal in `compute_inner` measures 0.45
  ms, output marshal 0.68 ms. Total <2 ms.
- **"Per-crossing floor as a critical-path bottleneck"** — already
  refuted in §9.7 of the companion doc (0.14% of wall); this
  investigation adds that even the wasi-nn-tvm cross-component crossings
  are ~150 ms combined, dominated by shim scaffolding (~40 ms each way
  for the small tensor args), not by per-crossing floor (which would be
  ~sub-µs).

## What this investigation confirms

- **§9.5's 4-5 s wasm-side attribution is right** — the phases sum to
  ~4750 ms.
- **The bottleneck is TVM runtime setup**, specifically the WebGPU
  decoder VMCreate. §9.5's ranked-candidates list identified
  `RelaxVirtualMachineCreateWithPrefix` at position 1 (~4 s of
  setup) — this measurement lands it at 3316 ms and confirms it as
  the ONE lever worth attacking.
- **The remaining 1400 ms** outside decoder VMCreate is spread across
  cross-component crossings + smoke's return-path codec + WebGPU I/O —
  small individually, additive.

## Session artifacts

- Instrumented builds (session-local, reverted before commit):
  - `crates/tvm-runtime-component/src/lib.rs` — profile mod + ~7 mark
    points in `session::load` + `session::run`
  - `crates/wasi-nn-tvm-component/src/lib.rs` — profile mod + ~15 mark
    points in `dispatch_autodetect` / `load_json_envelope` / per-graph
    load loop / `init_execution_context` / `compute_inner`
  - `web/src/runtime/speech.js` — Uint8Array support in
    `stream-stdout-write` / `stream-stderr-write` (see GUEST-STDIO-BUG),
    and a `process.stderr.write` swap so PHASE lines emerge unfragmented
- Bench-run captures (scratchpad): `scratchpad/batched-r1-stderr.log`,
  `scratchpad/batched-r2-stderr.log`, `scratchpad/batched-r3-stderr.log`

Reverting the instrumentation and rebuilding produces the uninstrumented
composed artifact at `web/public/runtime/wasi-nn-smoke-hybrid.runtime.wasm`
byte-shape identical to the shipped baseline; MD5 `b6d81b36...` stable.

## Cross-links

- [`docs/thirty-second-gap-investigation.md`](thirty-second-gap-investigation.md) §9.5 — "New bottleneck picture" that motivated this pass.
- [`docs/perf-mitigation-plan.md`](perf-mitigation-plan.md) — mitigation catalog; §10 (new) references this doc.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — recorded rows; the 5.6-s wasi-nn-tvm-webgpu-hybrid row this attributes.
