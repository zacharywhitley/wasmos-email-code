# ORT-fork Node+JSPI variance floor — diagnosis

Perf sequence D writeup, 2026-09-22.

Companion to memory notes
`ort_fork_static_uniform_cache`, `ort_fork_allocator_pool`,
`ort_fork_fused_dispatch_verb`, and
`batched_dispatch_stage_a_stage_b_attempt`.  Consolidates
what we know, names the noise source with evidence, and
lists levers that would actually shift Node+JSPI wall time
rather than more wire-savings that vanish in variance.

## Observation

Two independent perf landings on the ORT WebGPU EP fork
land measurable native wins that do NOT show up on Node+JSPI:

| Landing | Native median | Node+JSPI median | Node+JSPI min |
|---|---|---|---|
| static-uniform cache (`46333cb` → `1aae58a` → `709dea1`) | 101 → 96.4 ms | flat | flat |
| allocator pool (`40c56f7`, on top of uniform cache)     | 104 → 95 ms   | 154.8 → 166.5 ms | 144 → 144 ms |

Combined instrumentation trace (`ORT_WEBGPU_INSTRUMENT_DISPATCH=1`):

    Run 0 (cold):  CreateBuffer=196 WriteBuffer=156 DestroyBuffer=2
    Run 1 (warm):  CreateBuffer=  2 WriteBuffer=  1 DestroyBuffer=2
    Run 2 (warm):  CreateBuffer=  2 WriteBuffer=  1 DestroyBuffer=2

**349 fewer wire crossings per warm Session.Run**, at
~31 µs each = ~10.8 ms of JSPI overhead theoretically
eliminated.  Native realizes ~9 ms of that.  Node+JSPI
median moves by less than variance (± 20 %).

Related: the `dispatch-configured` fused verb (memory
`ort_fork_fused_dispatch_verb`) cut native warm-p50 from
111 → 22.3 ms.  Browser path was **flat within noise**
(201 → 208 ms).  Same shape: wire savings exist, JSPI
median doesn't move.

## Hypothesis: microtask scheduling, not wire count

The wall-time gap between native (95 ms) and Node+JSPI
(144 ms min) is ~49 ms even at the min.  That's the
irreducible cost of running the same wgpu calls through
JSPI on Node vs. native.  Median at 166 ms is that ~49 ms
plus variance.  The variance itself:

1. **JSPI suspend/resume via microtasks.**  Every WebGPU
   call that would asynchronously fulfill on the browser
   path (`queue.submit`, buffer map, fence poll) rides a
   JS Promise.  On the wasm→JS side, JSPI suspends the
   wasm frame and puts a continuation on the microtask
   queue.  Under Node, other microtasks (GC, timers,
   libuv poll) interleave non-deterministically —
   Chrome's tighter scheduling doesn't apply.
2. **wgpu-JS backpressure.**  The Node+JSPI `wgpu-js`
   binding buffers submits internally; a slow flush
   backs up subsequent submits and turns per-call latency
   into batched-latency spikes.
3. **libuv thread pool.**  Some wgpu operations get
   deferred to libuv workers.  Their scheduling latency
   is on the order of milliseconds under load, which
   dominates any per-dispatch µs improvement.

The falsifier: **if wire count drove Node+JSPI median, both
E.c fused-dispatch (huge wire cut) AND the uniform+pool
combo (huge wire cut) would show measurable Node+JSPI
median wins.  Neither did.**  Wire count is not the
variance driver.

The min-preservation is the load-bearing evidence: min
tracks the "no-microtask-interleaving" run.  If wire
count mattered on the JSPI path, min would drop with the
savings.  Min is flat.

## What has already been tried (do not re-run)

Retired levers:

- **Batched dispatch attempts #1-9** (memory
  `batched_dispatch_stage_a_stage_b_attempt`) — best
  attempt (shared-encoder hijack at WebGpuContext boundary,
  with BindGroup + StaticUniform + allocator caches on top)
  passed 57/57 + 8/8 correctness but measurement showed
  native 111 → 183 ms (65% slower).  wgpu-native's per-pass
  barriers cost roughly as much as separate submits.
- **Fused dispatch verb** (memory `ort_fork_fused_dispatch_verb`)
  — 5× native win, flat Node+JSPI.
- **Tiled Conv WGSL** (memory `tiled_conv_wgsl_design`) —
  workgroup-shared W: -30 %; elements-per-thread × 4: -5 %.
  Apple Metal saturates the naive @workgroup_size(64) kernel.
- **Dims_buf pool** (memory `ort_fork_dims_buf_pool_negative`)
  — pooling per-kernel uniform buffers regressed 40 %.

The pattern: every "cut wire crossings" lever has landed;
every "restructure kernel dispatch" lever has been either
retired or landed with no Node+JSPI wall-time effect.

## Concrete next levers (ordered by likely impact)

### Level 1 — measure the JSPI scheduling floor directly

Confirm-or-refute the microtask hypothesis before spending
further engineering on it.  One experiment:

- Add a `PROF_JSPI_HOPS` counter that increments on every
  suspend point in the `wgpu-js` bindings the fork uses.
- Run one warm MobileNetV2 Session.Run under Node with
  the counter, then under Chrome (same wgpu-js binding
  ideally, else browser wgpu binding).
- If Node shows > 10× the microtask hops of Chrome per
  Session.Run, the hypothesis is confirmed.

This is `~1 session` of instrumentation work in the ORT
fork's `webgpu_bridge` layer.  Doesn't move wall time —
just tells us where the variance lives.

### Level 2 — collapse suspend points at the binding layer

If Level 1 confirms microtask floor:

- Every `wgpu-js` call that returns a `Promise` becomes a
  JSPI suspend.  Many of them (e.g. `getBindGroupLayout`,
  `createShaderModule` for a synchronous compile path)
  don't need to be `Promise`-shaped from the wasm side.
- Refactor the fork's `webgpu_bridge.h` to route these
  through a **synchronous-shape** wrapper that only
  suspends on truly async operations (`mapAsync`,
  fence poll, `createComputePipelineAsync`).
- Estimated impact: 30-50 fewer suspends per Session.Run
  on the ORT-fork MobileNetV2 path.  At ~1-5 ms per Node
  microtask hop under load, that's ~30-250 ms of variance
  reduction — likely lands the median at or below native.

Scope: `~2-3 sessions` of ORT-fork binding refactor.  Risk:
the wgpu spec formally declares these methods async; a
sync-wrapper is only safe when the underlying JS
implementation currently resolves synchronously.  Test
gate: Chrome path must still pass 8/8 real models.

### Level 3 — bypass JSPI for hot calls

If Level 2 stalls: pin the fork to a wgpu binding that
supports `WebAssembly.Suspending` selectively per import.
Import `queue.submit` / `queue.write_buffer` / `pipeline.setup`
without suspending (they don't need to for the
allocator-pool + uniform-cache configuration), leaving
only fence/map operations suspending.

Scope: `~2-3 sessions`.  Overlaps with `wit-js-bindgen`'s
`--async-imports` flag (see memory
`wit_js_bindgen_no_pr_flow`) — the same mechanism the
Cognition adopt-mode pipeline already uses.

### Level 4 — accept the variance, chase native

If Level 2 & 3 don't move the median: accept that Node
is a debug harness, not a prod target, and gate perf
regression tests to the native path only.  Continue
shipping wire-reduction levers (they land as native
wins).  Ship a `perf-report` script that surfaces the
min-of-N Node number as the "best case" so downstream
consumers don't panic when the median flaps.

Scope: `~1 session` of tooling.  Zero perf risk.

## Handoff

- Memory keys to load before restarting this thread:
  `ort_fork_static_uniform_cache`, `ort_fork_allocator_pool`,
  `ort_fork_fused_dispatch_verb`, `batched_dispatch_stage_a_stage_b_attempt`,
  `tiled_conv_wgsl_design`.
- ORT-fork checkout: `~/git/onnxruntime-wasm`.
- Bench harness scripts: workspace `scripts/bench-*` — the
  `ORT_WEBGPU_INSTRUMENT_DISPATCH=1` env is the only
  instrumentation switch currently.

## What this DID NOT do

- No code changes to the ORT fork.  This is a diagnosis
  writeup — Level 1 is the smallest actionable next step.
- No new instrumentation in cognition.  The workspace
  itself does not host the ORT WebGPU EP; that lives at
  `~/git/onnxruntime-wasm`.
- No wall-time bench re-run.  The numbers cited above are
  from the memory notes and the fork's `40c56f7` commit
  body.  Re-running the bench (workstation-env gated)
  would confirm the picture hasn't drifted, but the
  hypothesis to test lives at Level 1.
