# Wider kernel-batch primitive — ADR-style investigation

**Date:** 2026-08-10 (evening; follow-on to
[`guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
and
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) § "GUEST-VMCREATE-
DECODER-PIPELINE-BATCH — landed, measurement inconclusive under load").

## Current status (2026-08-11) — VERDICT: REJECT + reframe (final)

**Decision recorded and PAUSE + follow-up have both landed.** No wider
kernel-batch primitive is being pursued. Concretely:

- **PAUSE landed at commit `1239a70`** (`docs(perf): scope wider
  kernel-batch primitive, recommend PAUSE + measure first`) — instrumented
  the two cheap measurements the doc called for before committing to
  2-3 weeks of WIT work.
- **Verdict update landed at commit `2ba2393`** (`docs(perf):
  wider-kernel-batch verdict update from instrumented data`) — the
  measurements refuted the "wider batch is the next big lever" hypothesis:
  the 4 per-kernel setup crossings sum to only ~326 ms across all 75
  kernels (12% of the 2666 ms unexplained guest-side gap), and BGL/PL
  de-dup captures ~12 ms wall (below noise). Not worth 2-3 weeks of
  cross-repo WIT work.
- **Follow-up attribution shipped at commit `47dc9cf`** —
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  pins the actual residual to the Relax VM constants copy loop
  (`relax_vm.c:167`), which uploads 235 DLTensor constants CPU→WebGPU
  during VMCreate as 470 crossings.

The next lever on the TVM side is **GUEST-CONSTANTS-BULK-UPLOAD**
(Option 1 in that doc, in-crate scope, HIGH-confidence ceiling — see
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) mitigation status
ledger for the pending row). Wider kernel-batch is retained here as
reference for a future consumer that has a different workload shape.

The full REJECT reasoning + design catalog (Options A/B/C) is preserved
below.

**Status.** Design + scope + Experiments A and B (see §6.6, added
2026-08-10 evening). **Decision: REJECT + reframe.** Both experiments
completed; the 4 per-kernel setup crossings account for only ~326 ms
across all 75 kernels (12% of the 2666 ms unexplained guest-side gap
in `guest-wasm-bottleneck-investigation.md`). BGL/PL de-dup captures
~12 ms wall (91% cache hit rate on 7 unique shapes) — below the bench
noise floor. Wider batching's ceiling is ~326 ms wall save on a 4700
ms workload; not worth 2-3 weeks of cross-repo WIT work. **The 2666 ms
guest-side gap is elsewhere** — the reframed hypothesis is now
between-crossings guest-side work in the setup loop OR the
`WebGPUModuleCreate` wire-format parse phase (see §6.6.3). Next lever:
`guest-vmcreate-parse-timer` — attribute the remaining 2340 ms.

**Follow-up landed 2026-08-10 late evening: neither hypothesis in
§6.6.3 was right.** See
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md).
The 2340 ms lives in the **Relax VM constants copy loop**
(`relax_vm.c:167`), which uploads 235 DLTensor constants CPU→WebGPU
during VMCreate — 2 crossings each = 470 crossings. Parse and Stage 1
body work are both trivial (<1 ms combined). Next lever:
GUEST-CONSTANTS-BULK-UPLOAD.

## 1. Motivation and scope

### 1.1 What PIPELINE-BATCH already did

PIPELINE-BATCH (shipped 2026-08-10; browser-wit `1d9b01f`, tvm-rt-wasm
`b62615b`, cognition `acf994f`) added `browser:webgpu@0.8.0`'s
`device.create-compute-pipelines-async` — a batched-async sibling of
`create-compute-pipeline` that takes N descriptors and returns N
per-item results. The tvm-rt-wasm caller (`TVM_RT_WASM_WebGPUModuleCreate`
in `src/accelerators/webgpu/webgpu_module.c`) now:

1. Iterates all N kernels once, calling the per-kernel setup helper
   `wgpu_kernel_setup_pre_pipeline` (in `webgpu_js_impl.c:1322`) — this
   still issues 4 WIT crossings per kernel (shader-module, BGL, PL,
   POD-buffer).
2. Issues **one** batched `WGPU_FunctionCreateBatch` that packs all N
   descriptors into a single `create-compute-pipelines-async` crossing.

Total WIT crossings during a 75-kernel VMCreate went from **~375** (75×5)
to **~301** (75×4 + 1). The batched pipeline call also drives
`createComputePipelineAsync` + `Promise.all(...)` on the host so WGSL
compilation runs in parallel.

### 1.2 What this doc scopes

The "next lever" note in the PIPELINE-BATCH landing section flags that
the 4 remaining per-kernel crossings could themselves be folded into a
wider batched primitive that hands the host one call carrying **N × 4**
descriptors' worth of setup work. This doc scopes that primitive: crossing
enumeration, candidate shapes, an impact estimate that is honest about
what is *not* known, a cost estimate, and a verdict.

**Out of scope.** POD-buffer *packing* + `queue-write-buffer` (per-run,
not per-VMCreate); bind-group *creation* (per-run, not per-VMCreate);
readback batching (already tracked as RUN-READBACK-BATCH in
`perf-mitigation-plan.md`); the dispatch-side BATCH-TVM (already shipped
opt-in). This doc is only about VMCreate-time setup crossings.

## 2. Crossing enumeration — TVM VITS decoder VMCreate

Static analysis of `wgpu_kernel_setup_pre_pipeline`
(`webgpu_js_impl.c:1322-1450`) as it stands today, post-PIPELINE-BATCH.
Per kernel, in order:

| # | WIT crossing                                     | Data shape                                                   |
|---|--------------------------------------------------|--------------------------------------------------------------|
| 1 | `device.create-shader-module(wgsl: string)`      | 1 string (WGSL source), ~1-20 KB each                        |
| 2 | `device.create-bind-group-layout(desc)`          | 1 record + `list<bind-group-layout-entry>` (N+1 storage/uniform entries, 40 B/entry) |
| 3 | `device.create-pipeline-layout(layouts)`         | 1 `list<borrow<bind-group-layout>>` of length 1              |
| 4 | `device.create-buffer(desc)` (POD uniform)       | 1 record (size ~16 B, usage flags)                           |
| — | *(batched)* `device.create-compute-pipelines-async(descs)` | 1 crossing per whole batch, N descriptors packed inline (20 B each) |

For the 75-kernel decoder VMCreate:

| Phase                | Crossings |
|----------------------|----------:|
| shader-module (75×1) |        75 |
| BGL (75×1)           |        75 |
| PL (75×1)            |        75 |
| POD-buffer (75×1)    |        75 |
| pipeline (batched)   |         1 |
| **Total**            |   **301** |

**Confirmation of prior-doc figures.** `guest-wasm-bottleneck-investigation.md`
recorded "300-450 guest-side crossings across 75 kernels; per-kernel dropped
from ~6 to ~5 after PIPELINE-BATCH." The 6 figure evidently pre-dated the
current 5-primitive shape (perhaps counted create-compute-pipeline as
two crossings for the result-area dance, or included a `submit`/`drop`
that fires on error paths). Direct count of the source today gives 5
pre-batch (module + BGL + PL + pipeline + POD-buffer) → 4 post-batch,
so per-kernel is now 4 (not 5). The absolute figure — 75 × 4 + 1 = 301
crossings — is what matters for the impact estimate below.

**Non-VMCreate setup crossings** (not affected by wider batching):
`WGPU_DeviceGet` fires ~2 crossings (`request-adapter`, `request-device`);
`WGPU_MemoryAlloc` fires 1 crossing per tensor allocation. These are
counted in the ~150-300 setup+I/O figure in
`tvm-boundary-overhead-investigation.md` §1.2 but do not participate in
the per-kernel loop.

### 2.1 Are any of the 4 already collapsible without batching?

Worth flagging: on TVM's shape, **all N BGLs are actually the same shape**
for kernels with the same (num_handle_args, per-handle write-access
vector). If the C runtime cached BGLs by (N, write-access-tuple), some
of the 75 BGL crossings would collapse without any WIT change. Rough
inspection of decoder kernels suggests write-access patterns cluster —
many kernels have shape (1 rw, 1 uniform) or (2 ro + 1 rw + 1 uniform).
A pre-batching de-duplication pass could turn 75 BGL crossings into
maybe 10-20, and 75 PL crossings likewise. **Same argument holds for
POD-buffer** — every kernel gets a fresh uniform buffer of ~16 B, but
they are per-kernel-live for the module's lifetime, so pooling would
need per-module retention.

**Implication.** A well-placed guest-side de-dup could recover
30-60% of the reducible crossings *without* a wider batched WIT primitive.
Same effect as a batched primitive with `dedup` semantics baked in.
That's a cheaper path if de-duplication turns out to matter. Worth
prototyping in-crate before committing to a WIT spec change.

## 3. Design shapes

### 3.1 Option A — mega-batch (single WIT method)

New method on `device` in `browser:webgpu@0.9.0` (additive):

```
create-kernels-batch: func(descs: list<kernel-descriptor>)
    -> list<result<kernel, gpu-error>>;

record kernel-descriptor {
    shader-source: string,
    entry-point: string,
    bgl-entries: list<bind-group-layout-entry>,
    pod-buffer-size: u64,      // 0 = omit POD uniform buffer
    pod-buffer-usage: buffer-usage,
}

resource kernel {
    // Composite: shader-module + BGL + PL + POD-uniform-buffer + pipeline.
    // Individual sub-resources accessible via kernel.shader-module(), etc.
    shader-module: func() -> borrow<shader-module>;
    bind-group-layout: func() -> borrow<bind-group-layout>;
    pipeline-layout: func() -> borrow<pipeline-layout>;
    pod-buffer: func() -> borrow<buffer>;
    pipeline: func() -> borrow<compute-pipeline>;
}
```

**Pros.**
- Collapses all 4×N + 1 crossings into **1** batched crossing.
- Symmetric shape with PIPELINE-BATCH: caller knows all kernels upfront.
- Per-item `result<>` preserves partial-batch salvage semantics.
- Host can parallelise the WGSL compile phase (already done via
  `createComputePipelineAsync` + `Promise.all(...)`) AND the resource
  creation phase (queued back-to-back on the JS side).

**Cons.**
- Introduces a `kernel` composite resource. Sub-resource accessors are
  needed for the fork's bind-group build path (`WGPU_FunctionRun` needs
  the BGL handle to call `create-bind-group`). Alternative: return
  `list<record { shader-module, bgl, pl, pod-buffer, pipeline }>` — no
  new resource, but exposes 5 handles per kernel on the wire.
- Every future addition to the per-kernel setup surface (e.g. a
  cache-hint field) requires bumping the descriptor shape.
- Descriptor packing on the wire is non-trivial — nested variants +
  `list<>` inside a `list<>`. Canonical ABI serialization is
  well-defined but the wire size grows fast (75 WGSL sources × ~5-20 KB
  each = ~400-1500 KB of `string` payloads in the args frame).

### 3.2 Option B — per-primitive batches (four separate methods)

```
create-shader-modules-batch: func(sources: list<string>)
    -> list<result<shader-module, gpu-error>>;

create-bind-group-layouts-batch: func(descs: list<bind-group-layout-descriptor>)
    -> list<result<bind-group-layout, gpu-error>>;

create-pipeline-layouts-batch: func(descs: list<pipeline-layout-descriptor>)
    -> list<result<pipeline-layout, gpu-error>>;

create-buffers-batch: func(descs: list<buffer-descriptor>)
    -> list<result<buffer, gpu-error>>;
```

**Pros.**
- Each primitive stands alone; other consumers (VTK's render pipeline
  path, e.g.) can adopt one at a time.
- Simpler to spec and implement — every method is a straight N-way
  loop over its existing single-item sibling on the host side.
- Descriptor shapes are unchanged; only wraparound plumbing.

**Cons.**
- Still 4 crossings per module load (one per primitive type) — down from
  4×N, but not 1.
- Caller has to sequence the 4 batched calls in order + reassemble the
  results into per-kernel `Function` structs. More code than Option A.
- Doesn't compose naturally: `create-pipeline-layouts-batch` needs the
  BGL handles from `create-bind-group-layouts-batch`; each batched
  call is data-dependent on the previous one, so parallelism is
  serial-across-primitive-types even if parallel-within-type.

### 3.3 Option C — streamed builder

```
resource kernel-batch {
    add-shader-module: func(source: string) -> u32;   // returns slot index
    add-bind-group-layout: func(desc: ...) -> u32;
    add-pipeline-layout: func(desc: ...) -> u32;
    add-buffer: func(desc: ...) -> u32;
    finish: func() -> list<...>;
}

create-kernel-batch: func() -> kernel-batch;
```

**Pros.**
- Descriptor shape stays incremental; caller doesn't need to buffer
  everything before starting.
- Fits IDE / hot-swap use cases where kernels arrive over time.

**Cons.**
- **Doesn't reduce crossings at all** in the naive shape — every `add-*`
  is its own WIT call. Only helps if `add-*` is implemented as a
  scratch accumulator on the host side and `finish` does all the real
  driver work in bulk, which is a lot of implementation weight for a
  shape that doesn't match the caller's actual pattern.
- The caller (TVM `WebGPUModuleCreate`) already knows every kernel
  upfront — the streaming API is a mismatch.

### 3.4 Recommendation shape (conditional on PROCEED)

**Option A** is the only shape that meaningfully collapses the crossing
count. If a wider batch is worth doing at all, it's worth doing this
one. Option B halves the theoretical savings (4 crossings vs 1) for
maybe 40% of the implementation cost — not a good ratio when Option A's
extra spec work is measured in days not weeks. Option C is a fit for a
different problem than this one.

## 4. Impact estimate (honest, with wide confidence bands)

### 4.1 The number itself

**Crossings eliminated:** 4×75 = **300 crossings**, dropping to 1
crossing (with N-descriptor payload). Net: ~300 fewer boundary
transitions per decoder VMCreate.

### 4.2 The naive lower bound

Per-crossing floor from `perf-mitigation-plan.md` §1.1:
- ~1.5-1.7 µs per-crossing floor (post-H1, on Node 26 / arm64)
- ~15 µs fixed callExport overhead — but this is amortised across the
  crossings in one `session.load` call, not per-crossing.

300 crossings × 1.7 µs = **~500 µs = ~0.5 ms saved**. That's the pure
boundary-marshaling floor.

**On a 3316 ms VMCreate wall, 0.5 ms is 0.015%. Below any bench's noise
floor.** This is the pessimistic bound.

### 4.3 The 2666 ms elephant

`guest-wasm-bottleneck-investigation.md` §"GUEST-VMCREATE-DECODER-TIERUP"
attributed 2666 ms of the 3316 ms decoder VMCreate to guest-side
execution *between* WebGPU handler calls, with 650 ms in the JS-side
handlers themselves. Tier-up experiments refuted "V8 Liftoff overhead"
as the cause. The reframed hypothesis in that doc reads:

> The ~2666 ms guest-code sub-phase inside decoder VMCreate is *not*
> slow wasm code execution — it's the C runtime issuing a large *number*
> of small WebGPU handler crossings + typed buffer allocations while
> setting up 75 compute pipelines. Function runtime doesn't dominate;
> per-crossing shim + per-allocation cost dominates.

**If that hypothesis is right**, wider batching should collapse a large
fraction of the 2666 ms — the reasoning being that the "per-crossing
shim" costs (which the floor number above says are ~500 ns of Rust
codec + JSPI + guest-side wit-bindings marshaling per crossing) may
actually be much higher in the current guest-side path, or that a
different overhead lives *between* crossings that only wider batching
addresses.

**But the arithmetic doesn't quite work.** At 2666 ms guest-side / 300
crossings = **~9 ms per crossing** of pure guest-side work, versus the
~1.5-1.7 µs floor the wasm-cm per-crossing investigation nailed down
on isolated micro-benches. The ratio is ~5000×. Two options:

1. **The guest-side setup does real compute** — WGSL string copy,
   binding-descriptor construction, canonical-ABI encoding of
   ~1-20 KB WGSL sources 75 times, dlmalloc pressure. This work
   happens *between* crossings but is *not* per-crossing overhead in
   the wasm-cm sense — it's the caller's own code. Wider batching
   moves the work into one call but doesn't eliminate it.

2. **The per-crossing floor is much higher in this particular caller
   than the micro-bench measured**, perhaps because 75 shader-module
   creates each carry a ~5-20 KB WGSL string that pays codec
   encode/decode cost proportional to size. At ~3.1 µs/KB codec cost
   (§1.1 of the mitigation plan), 75 × 10 KB × 3.1 µs = ~2.3 ms —
   still nowhere near 2666 ms.

Neither hypothesis fully accounts for 2666 ms. **The most honest
conclusion is: we don't actually know what accounts for the 2666 ms
guest-side gap**, and wider batching may not help much of it.

### 4.4 What PIPELINE-BATCH's own measurement tells us

PIPELINE-BATCH collapsed 75 pipeline crossings into 1 — that's 74
crossings eliminated, ~24% of the total 301, plus the parallel WGSL
compile win on the JS side. Its measurement (`perf-mitigation-plan.md`
§ "GUEST-VMCREATE-DECODER-PIPELINE-BATCH — landed, measurement
inconclusive under load"):

| Pass         | inference_med | Δ vs 4712 baseline |
|--------------|--------------:|-------------------:|
| pre-batch    |          4712 |                  — |
| post-batch 1 |          5625 |               +913 |
| post-batch 2 |          4609 |               -103 |
| post-batch 3 |         12205 |              +7493 |

Two of three passes bracket the baseline; the third is wildly noisy
from background load. The mitigation plan says "the bench cannot
distinguish a 100-400 ms shift, which is the range the attribution
predicted." **PIPELINE-BATCH has not been shown to move the wall.**

If a 74-crossing collapse with parallel WGSL compile *hasn't shown a
measurable win yet*, extrapolating that a 300-crossing collapse without
extra parallelism will show a bigger win is optimistic. Realistic
priors:

- If PIPELINE-BATCH's clean re-measurement (#271) shows ~300-400 ms
  save, wider batch might save an additional ~500-800 ms (linear scale
  by crossing count, ignoring the JS-side compile-parallelism component
  that only PIPELINE-BATCH gets).
- If PIPELINE-BATCH shows ~0-100 ms save, wider batch will probably
  show a similar shape — small savings, comfortably under 500 ms.
- If PIPELINE-BATCH shows regression (there's a scenario where the
  batched JS `Promise.all` parallelism costs more than serial compile
  saves on Dawn/Metal), wider batch shouldn't be expected to escape
  that.

### 4.5 Point estimate with confidence interval

**Best case (optimistic):** 500-1000 ms wall save. Assumes the reframed
"per-crossing shim dominates guest-side gap" hypothesis is largely
right and wider batching collapses most of what PIPELINE-BATCH couldn't.

**Base case (median):** 100-300 ms wall save. Same shape as
PIPELINE-BATCH's ceiling estimate — a similar order of magnitude
because the underlying phenomenon (300 crossings' worth of shim
overhead) is similar to what PIPELINE-BATCH targeted (75 crossings +
parallel compile).

**Worst case (pessimistic):** <50 ms wall save. If most of the 2666 ms
is guest-side C runtime compute (WGSL copy, descriptor build, dlmalloc)
that batching won't move.

**Prior weighting.** Given the calibration point in
`guest-wasm-bottleneck-investigation.md` §Ranked mitigation catalog —
"individual predictions were correct in isolation, combined ceilings
~2× optimistic" — lean toward the base case, discounted a further ~2×
for the calibration adjustment. **Working estimate: 50-200 ms.** That
is 1-4% of the current 4700 ms wall; on a bench with 200-500 ms
run-to-run variance, this is within noise most of the time.

### 4.6 ORT-lane applicability

The ORT wasi-nn stack does not decompose inference into ~75 pre-built
kernels the way TVM's Relax VM does — ORT's WebGPU EP compiles pipelines
lazily per Op node inside the compute graph, and MobileNetV2's ~101 Ops
mostly reuse ~20 unique pipeline shapes. Even if a wider kernel-batch
primitive existed, ORT wouldn't have 75 kernels to hand it at load
time. ORT-side impact of this lever: **near zero**. If a wider setup
primitive is worth adding, it's for TVM alone.

## 5. Cost estimate

Assumes an experienced engineer already familiar with `browser-wit`,
`tvm-rt-wasm`, and the cognition adopt-webgpu-host-impl stack. Wide
bands because ~half the risk is downstream — coordination with
tegmentum-owned repos and Dawn/Metal driver behavior under batched
creation.

| Phase                                            | Lower | Upper |
|--------------------------------------------------|------:|------:|
| Design + ADR (this doc plus follow-on)           |  1 d  |  2 d  |
| `browser-wit` spec change (Option A)             |  1 d  |  2 d  |
| tvm-rt-wasm C caller refactor                    |  3 d  |  5 d  |
| JS host handler (`adopt/webgpu-host-impl.js`)    |  1 d  |  2 d  |
| Cognition integration + bench measurement        |  1 d  |  2 d  |
| **Total (working days)**                         | **7 d** | **13 d** |
| **Total (calendar, with coordination + review)** | **~2 wk** | **~3 wk** |

**Risk factors that could inflate estimates:**

1. **Composite-resource semantics** for the returned `kernel` type
   need careful sub-resource-borrow lifetime rules — none of
   `browser:webgpu`'s existing resources return composite handles.
   May force an ADR-scale discussion with the browser-wit owner.
2. **Dawn/Metal behavior** under bulk resource creation is uncharacterised.
   Creating 75 shader-modules + 75 BGLs + 75 PLs + 75 buffers
   back-to-back in one JS turn may trip driver validation limits
   (`maxBindGroups`, staging-buffer pressure) that the interleaved
   serial path avoids. Debugging this class of failure costs unknown
   time.
3. **Wire size**: a 75-kernel batch carries ~400-1500 KB of WGSL source
   inline. TAG_LIST_U8_VIEW helps but only if each `string` gets the
   fast path; if the encoder falls back to slow-path per-string
   overhead, the args frame itself costs more than 1 ms to serialize
   — eating a good chunk of the estimated savings.
4. **Correctness testing**: the tail-nondeterminism issue on the
   decoder path (`tvm-webgpu-tail-nondeterminism-investigation.md`)
   means MD5 is no longer a safe correctness gate. Any new setup path
   needs cosine-similarity + peak-abs-delta gates set up alongside
   — infrastructure work that isn't in the 7-13 d estimate.

## 6. Verdict

### 6.1 Recommendation: **PAUSE + measure first**

Two blocking-shape concerns keep this from being a clean PROCEED:

1. **PIPELINE-BATCH itself is inconclusive.** #271 is doing the clean
   re-measurement. Its result directly informs the impact estimate for
   the wider batch — if PIPELINE-BATCH's 74-crossing collapse (+
   parallel compile) shows ~0-100 ms save, wider batch's 300-crossing
   collapse (no extra parallelism) will show a similar or slightly
   larger shape and comfortably fits in the <200 ms noise band. If
   PIPELINE-BATCH shows ~300+ ms save, the multiplier tilts toward
   PROCEED.

2. **The 2666 ms guest-side attribution is unexplained.** Neither the
   per-crossing floor nor the codec encode/decode cost accounts for
   more than ~1% of the 2666 ms gap. Committing 2-3 weeks of work
   without knowing whether that 2666 ms is (a) crossing shim
   overhead — which batching addresses — or (b) guest-side C compute
   — which batching does not address — is speculative.

### 6.2 What "pause + measure first" means concretely

Two ~1-day experiments that would decide PROCEED vs REJECT with
much higher confidence:

**Experiment A — inline crossing timer.** Add a `profile::mark` in the
tvm-rt-wasm C runtime around each of the 4 per-kernel setup crossings
(shader-module, BGL, PL, POD-buffer) and one aggregate mark around the
whole setup loop. Run 5× on an unloaded box. Compute:
- Total wall attributable to each of the 4 crossing types
- Wall attributable to the guest-side gaps *between* crossings
- Compare against the current 2666 ms attribution

If the 4×75 setup crossings sum to ~1500-2500 ms, wider batching's
ceiling is that sum minus 4-5 crossings' worth of amortised cost →
~1000-2000 ms best case. PROCEED becomes viable.

If they sum to <500 ms, the guest-side gaps *are* the real 2666 ms
consumer — wider batching won't help, and the doc should REJECT and
reframe toward whatever the guest-side gap actually is.

**Experiment B — BGL/PL deduplication prototype.** In the C runtime,
add a keyed cache: hash `(num_handle_args, write_access_tuple)` →
existing BGL handle. Skip `create-bind-group-layout` /
`create-pipeline-layout` on cache hit. No WIT change; local
optimisation only. Measure the crossing-count drop and wall-time
delta.

If de-dup collapses 75+75 crossings to 20+20 with a measurable wall
win of, say, 200-400 ms, that's evidence that per-crossing shim is
the real story AND that a cheaper mitigation exists that captures a
big chunk of the wider-batch ceiling without the WIT change. The
verdict might then reframe to "REJECT wider batch; do BGL/PL
de-dup instead."

If de-dup collapses the crossings but the wall doesn't move, that's
evidence that per-crossing shim is *not* dominant here, and wider
batching is chasing the wrong bottleneck.

Both experiments together cost ~2 engineering days and would completely
retire the uncertainty around this decision. That is dramatically
better ROI than committing 2-3 weeks to implementation on a hypothesis
that current evidence only weakly supports.

### 6.3 What would flip this to PROCEED

Any one of:

- #271's clean PIPELINE-BATCH re-measurement showing >300 ms wall save
  on the same code path (evidence that batching *does* move this wall
  when noise clears).
- Experiment A above showing the 4×75 setup crossings account for
  >1500 ms of wall.
- A consumer pain-point that isn't the smoke bench: e.g. a production
  scenario where 4700 ms → 3500 ms is the difference between "shipped"
  and "not shipped."

### 6.4 What would flip this to REJECT

- #271 showing PIPELINE-BATCH is neutral-to-negative.
- Experiment A showing 4×75 setup crossings sum to <500 ms.
- Higher-leverage lever surfacing (see §6.5).

### 6.5 Alternative levers to weigh against wider batch

If the 2666 ms is guest-side compute (not crossings), the ordered list
of alternative levers, best-first:

1. **PIPELINE (WebGPU pipeline pre-warming at load — already scoped in
   perf-mitigation-plan.md §Phase 3).** Doesn't help wall on repeat
   inference, but moves the ~600 ms shader-compile out of decoder
   VMCreate into a warmable path. UX win, not perf win, but it changes
   which numbers matter.

2. **BGL / PL / POD-buffer deduplication inside the C runtime**
   (Experiment B above). No WIT change, no cross-repo coordination.
   Captures maybe 50% of wider-batch's ceiling for 5% of the cost.

3. **Precompiled per-model kernel cache** (large architectural work,
   probably weeks). Cache compiled pipelines + host resource handles
   keyed by model-id + device-id. First-load pays; subsequent loads
   skip the entire VMCreate. Fits a "long-lived server" consumer
   shape; overkill for the current smoke bench.

4. **Move kernel setup to a Web Worker** to parallelise wall time with
   whatever else the main thread could be doing. Doesn't reduce
   setup cost, just hides it. Consumer-story dependent.

## 6.6 Experiments A + B — landed 2026-08-10 evening

Ran both experiments from §6.2 together in one instrumented tvm-rt-wasm
build (session-local; reverted before shipping). One `TVM_RT_WEBGPU_PROFILE`
env probe wraps each of the 4 setup crossings with
`clock_gettime(CLOCK_MONOTONIC)`; a companion `TVM_RT_WEBGPU_DEDUP` env
probe threads a per-device (fingerprint → BGL+PL) cache into
`wgpu_kernel_setup_pre_pipeline` and marks borrower Functions with a
`borrowed_bgl_pl` flag so teardown skips the drop. Fingerprint is
`(num_handle_args << 56) | write_access_bitmap` — exact for the
practical N ≤ 8 the decoder actually uses. Cache lives on
`WGPU_Device_st`; entries dropped in `WGPU_DeviceFree`.

Bench: `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs`, Node 26.5 arm64,
one subprocess per iteration. Emit line is a single `write(2, buf, n)`
of the batch-scoped counters — one crossing per VMCreate, no per-mark
fragmentation of the kind that inflated the phase-attribution pass
in `guest-wasm-bottleneck-investigation.md`.

### 6.6.1 Experiment A — per-crossing timing

**Dedup off (crossing-attribution baseline), `TVM_RT_WEBGPU_PROFILE=1`:**

```
TVM_RT_WEBGPU_PROFILE: kernels=75 dedup=0
  shader_ms=300.990   bgl_ms=13.394   pl_ms=3.101   pod_ms=4.693
  pipeline_ms=118.132 setup_total_ms=326.291
  bgl_unique=0 bgl_hits=0 pl_unique=0 pl_hits=0
```

Breakdown of the 75-kernel setup loop (`WGPU_FunctionCreateBatch`
Stage 1) plus the batched pipeline call (Stage 2):

| Crossing            | Wall (ms) | % of setup | Notes                                        |
|---------------------|----------:|-----------:|----------------------------------------------|
| shader-module (×75) |     301.0 |       92.2 | Dominates. WGSL 5-20 KB × 75 = codec + Dawn shader-module create. |
| bgl (×75)           |      13.4 |        4.1 | Small descriptor, ~40 B/entry × (N+1) entries. |
| pl (×75)            |       3.1 |        0.9 | 1-element `list<borrow<bgl>>`. |
| pod-buffer (×75)    |       4.7 |        1.4 | 16-B uniform buffer alloc. |
| pipeline (batched)  |     118.1 |          — | Already collapsed by PIPELINE-BATCH. |
| **Setup loop total**|   **326.3**|          — | Sum of the 4 per-kernel crossings. |

**Key finding.** The 4 per-kernel setup crossings sum to **~326 ms
across all 75 kernels**, and the batched pipeline call adds another
118 ms. `WGPU_FunctionCreateBatch` wall total ≈ **444 ms**.

`guest-wasm-bottleneck-investigation.md` attributes 2666 ms of decoder
VMCreate to guest-side gaps *between* JS-side WGPU handlers. The 4
crossings account for only **326 / 2666 ≈ 12%** of that gap. Even a
perfect wider batch that reduced the setup loop to zero would save
at most ~326 ms — which lands in the pessimistic band of §4.5 and,
crucially, tells us **the 2666 ms unexplained guest-side gap is NOT
the per-crossing shim + WGSL-copy hypothesis at the top of the range**.

`shader_ms=301` dominates. Every kernel pays roughly 4.0 ms for its
create-shader-module call, of which ~2.3 ms is bounded above by codec
cost (10 KB × 3.1 µs/KB × 75 ≈ 2.3 ms) — meaning the remainder is
Dawn's synchronous validation + SPIRV-Cross transform + wgpu-native
per-module overhead, not marshalling. A wider WIT batch would collapse
the crossings but each host handler still pays that ~4 ms internally.

### 6.6.2 Experiment B — BGL/PL de-duplication

**Dedup on, `TVM_RT_WEBGPU_DEDUP=1 TVM_RT_WEBGPU_PROFILE=1`:**

```
TVM_RT_WEBGPU_PROFILE: kernels=75 dedup=1
  shader_ms=324.210 bgl_ms=3.997 pl_ms=0.459 pod_ms=6.019
  pipeline_ms=80.035 setup_total_ms=336.495
  bgl_unique=7 bgl_hits=68 pl_unique=7 pl_hits=68
```

**Cache uniqueness on the 75-kernel decoder:**

- **7 unique BGL shapes** (num_handle_args × write-access-tuple)
- **68 cache hits** — 90.7% hit rate
- PL cache mirrors BGL 1:1 (same key — 7 unique / 68 hits).

**Wall save from de-dup:**

| Path                   | Sum of bgl+pl_ms (ms) | Δ from dedup off |
|------------------------|---------------------:|-----------------:|
| Dedup off (baseline)   | 13.4 + 3.1 = 16.5    | —               |
| Dedup on               |  4.0 + 0.5 =  4.5    | **-12.0 ms**    |

Twelve milliseconds of setup wall on a bench with 200-500 ms
run-to-run variance is below the noise floor. `wall_med`
comparisons across dedup-off / dedup-on / clean-reverted-baseline
runs stayed within the noise envelope in this session (system was
under variable background load; noise range 4700-9100 ms per
iteration).

**Confirmation of §2.1's fingerprint conjecture.** The 75-kernel
decoder does cluster into a small set of shape equivalence classes
(7 unique, ~90% hit rate) — exactly the prediction "kernels have
shape (1 rw, 1 uniform) or (2 ro + 1 rw + 1 uniform) etc." But
the wall savings the dedup captures are trivial (~12 ms) because
BGL + PL together only cost ~16 ms in the first place. The
prediction that dedup captures 30-60% of "reducible crossings"
was arithmetically correct (68/75 = 91% of the BGL+PL crossings
skipped) but wall-irrelevant because those crossings were cheap.

### 6.6.3 Verdict update

Both experiments completed. Neither one lands in the "PROCEED" band
per §6.3:

- **§6.3 flip-to-PROCEED (Experiment A ≥ 1500 ms).** Actual sum:
  ~326 ms. **Fails by 4.5×.** REJECT.
- **§6.4 flip-to-REJECT (Experiment A < 500 ms).** Actual sum:
  ~326 ms. **Confirms REJECT.**
- **§6.5.2 dedup-instead alternative.** Dedup captures ~12 ms.
  Not worth landing as a permanent change — the added
  cache-lifetime code (borrowed-handle flag on WGPU_Function_st,
  device-scoped BGL/PL cache with drop-at-device-teardown) is
  more surface area than the wall win justifies.

**Reframed verdict: REJECT + reframe.**

Wider kernel-batch would save at most ~326 ms wall (delete the
setup loop entirely) on a workload where wall is ~4700 ms. That
is below the 200-500 ms bench noise band. Not worth 2-3 weeks of
cross-repo WIT work.

BGL/PL dedup captures ~12 ms wall for 90% cache hit rate. Not
worth landing as a permanent change on wall alone; **if the code
ever revisits the setup-crossing surface for other reasons**
(e.g. a wider primitive lands for an unrelated consumer), dedup
is a natural add-on but is not a standalone perf ship.

**The 2666 ms unexplained guest-side gap is elsewhere.** The 4
setup crossings total 326 ms. Subtracting: `2666 - 326 = 2340 ms`
of guest-side wall remains unattributed to the per-kernel setup
crossings. Ranked next-lever candidates:

1. **The 75-kernel Stage 1 loop itself is guest-side code** — every
   iteration does `calloc(1, sizeof(WGPU_Function_st))`, memcpy of
   the write-access + POD-dtype arrays, and descriptor-struct
   assembly. Direct instrumentation of the loop body (excluding
   the 4 timed crossings) would attribute this.
2. **wasm-cm codec on the tvm-runtime import boundary** — every
   WGPU_* import call marshals its args through the runtime-guest
   codec. `shader_ms=301` already timed as guest-visible wall
   ≥ 4 ms/kernel; a slice-view fast path (TAG_LIST_U8_VIEW-like)
   for the WGSL string arg specifically may already be in effect
   but should be verified.
3. **The library_bin decode itself** — `WGPU_ModuleCreate` parses
   the fmap + smap wire format (see webgpu_module.c) BEFORE the
   batch runs. The 3316 ms decoder VMCreate covers that parse
   too; only the 444 ms `WGPU_FunctionCreateBatch` wall is
   accounted for in this experiment. The remaining 2872 ms lives
   in one of: dlmalloc pressure on many small allocs (fmap
   iteration allocates handle_write_access + arg_class per
   kernel), the trie insert (`TVM_RT_WASM_TrieInsertWithLen`),
   or the launch_param_tags string parse loop.

Recommended next agent: `guest-vmcreate-parse-timer` — instrument
the fmap-parse loop and pre-Stage-1 phase in `webgpu_module.c` with
the same wall-clock timer this session used. Two possibilities for
where the 2340 ms lives: the wire-format parse (parse-loop lever)
or between-crossings guest-side work in Stage 1 (Stage-1-body lever).
Either way the answer changes what the next perf mitigation actually
looks like.

## 7. Summary

- Post-PIPELINE-BATCH, decoder VMCreate has 301 WIT crossings across 75
  kernels: 4 per-kernel setup (shader-module + BGL + PL + POD-buffer)
  plus 1 batched pipeline-async.
- Wider kernel-batch primitive would collapse the 300 per-kernel
  crossings into ~1. Implementation: 2-3 weeks; three shape options
  (mega-batch, per-primitive-batches, streamed builder); Option A
  (mega-batch) is the only shape that materially collapses crossings.
- Impact estimate: 50-200 ms base case, 500-1000 ms optimistic case,
  <50 ms pessimistic. Wide band because the 2666 ms guest-side gap
  attribution is unexplained by any characterised overhead.
- **Verdict (updated 2026-08-10 evening after Experiments A + B —
  see §6.6): REJECT + reframe.** Setup crossings sum to only ~326 ms
  (12% of the guest-side gap); BGL/PL dedup captures ~12 ms wall
  (below noise). Neither wider batch nor dedup ships. The 2666 ms
  guest-side gap is not in the 4 setup crossings — reframe to
  parse-loop or between-crossings work in `WebGPUModuleCreate`.
- **If PROCEED had held**: Option A (mega-batch `create-kernels-batch`)
  would have been the recommended shape. Retained here for future
  reference in case a wider primitive is worth adding for a different
  consumer.

## 8. Cross-links

- [`guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
  — motivating attribution: decoder VMCreate = 3316 ms, guest-side gap
  = 2666 ms unexplained.
- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) § GUEST-VMCREATE-
  DECODER-PIPELINE-BATCH — measurements-so-far on the sibling PIPELINE-
  BATCH mitigation this doc's proposal extends.
- [`tvm-boundary-overhead-investigation.md`](tvm-boundary-overhead-investigation.md)
  §4.A — original BATCH-TVM lever this shares design DNA with.
- [`tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md)
  — correctness gate for any new VMCreate-time WebGPU work.
- `tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_c_api.h` — public
  C surface where `WGPU_FunctionCreateBatch` was added; any wider
  primitive would extend it.
- `tvm-rt-wasm/src/accelerators/webgpu/webgpu_module.c:TVM_RT_WASM_WebGPUModuleCreate`
  — the caller loop that runs the per-kernel setup today; wider
  batching's caller-side refactor lives here.
- `cognition/wit-packages/browser-webgpu/wit/webgpu.wit:541` — the
  existing `create-compute-pipelines-async` method that a wider
  primitive would sit alongside (or subsume).
