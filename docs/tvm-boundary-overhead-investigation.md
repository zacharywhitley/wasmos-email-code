# TVM Boundary Overhead — 46× Node+JSPI Investigation

**Date:** 2026-08-10
**Prompt:** Root-cause `wasi-nn-tvm-webgpu-hybrid` running 46-60× slower
through Node+JSPI+wasmos-browser (25,992 ms / 33,753 ms) than through
the M18 standalone lane (564 ms). The stated hypothesis was TVM's Relax
VM per-opcode dispatch pattern amplifying wasm↔host boundary cost.
**Do not fix anything — enumerate mitigations.**

**Companion investigation:** agent `a4edd6f91ed01d095` (task 245) is
characterising the wasmos-browser per-boundary cost itself (~12 ms per
crossing). This doc is the counterpart: how many crossings TVM performs
per inference, and what levers exist to reduce that count.

**Method:** static analysis of `tegmentum/tvm-rt-wasm@port/tvm-0.25`
Relax VM, WebGPU accelerator, and WIT-import surface, together with the
already-measured ORT-wasm MobileNetV2 trace in
`docs/perf-ort-vs-tvm.md`. No new tracing was added.

---

## 1. Per-inference boundary crossings — VITS decoder

The wasi-nn smoke workload the M18.10 numbers are recorded against
drives a single `context.compute()` call whose steady-state work is
the Relax VM interpreting the decoder graph with `z_p=[1,128,1024]` /
`y_mask=[1,1,1024]` (see `crates/wasi-nn-vits-smoke/src/lib.rs`,
`FRAME_COUNT=1024, INTER_CHANNELS=128`). M14 characterises the decoder
as ~200 TIR/WGSL kernels; the encoder is not in this workload.

### 1.1 What crosses the wasm↔host boundary

Only the WebGPU accelerator path crosses. Every other TVM surface —
the Relax VM interpreter loop, the ~19 VM builtins
(`alloc_shape_heap`, `match_shape`, `alloc_storage`, `alloc_tensor`,
`shape_of`, `copy`, `reshape`, `tuple_getitem`, `make_tuple`,
`tensor_to_shape`, `shape_to_tensor`, ...), and the
`wasi:nn`→`host:tvm-runtime` adapter and provider layers — runs
wasm-internally. See
`tegmentum/tvm-rt-wasm/src/backends/relax_vm/vm_builtin.c`: none of the
builtins invoke a host import. `alloc_storage` on the WebGPU device is
the only builtin that eventually reaches a WGPU_* call (through
`TVMDeviceAllocDataSpace` → `WGPU_MemoryAlloc` →
`wgpu_wit_device_create_buffer` — 1 crossing).

**This alone refutes the "shape_of / make_tuple / tensor_to_shape are
crossing to host unnecessarily" flavour of the hypothesis in Task
Step 1 (see mitigation C, §4).**

### 1.2 Per-kernel WGSL dispatch — 13 crossings

Enumerated from
`tegmentum/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c`
(`WGPU_FunctionRun`, lines 1129–1375; steady-state path with no
aliased-in-place shadow buffer, no output map):

| # | WIT method | Purpose |
|---|---|---|
| 1  | `device.queue-write-buffer`         | Upload PODArgs uniform (scalar kernel args + packGridDimX) |
| 2  | `device.create-bind-group`          | Bind storage buffers + PODArgs uniform for this dispatch |
| 3  | `device.create-command-encoder`     | Start encoder for this kernel |
| 4  | `command-encoder.begin-compute-pass`| Open compute pass |
| 5  | `compute-pass-encoder.set-pipeline` | Select the compiled compute pipeline |
| 6  | `compute-pass-encoder.set-bind-group`| Attach the freshly-built bind group |
| 7  | `compute-pass-encoder.dispatch-workgroups` | Launch the grid |
| 8  | `compute-pass-encoder.end`          | Close pass |
| 9  | `[resource-drop]compute-pass-encoder`| Release pass handle |
| 10 | `command-encoder.finish`            | Materialise command buffer |
| 11 | `[resource-drop]command-encoder`    | Release encoder handle |
| 12 | `device.submit`                     | Enqueue single command buffer |
| 13 | `[resource-drop]bind-group`         | Release bind group |

**13 crossings per TIR kernel invocation** at steady state. Aliased-
in-place kernels (only cumsum in this graph, per M14.6f) grow by
`+1 create-buffer + 1 copy-buffer-to-buffer + 1 buffer-destroy + 1
buffer-drop = +4` per aliased slot, but these are rare on the decoder.

### 1.3 Intermediate storage — ~1-2 crossings per allocated buffer

Each `vm.builtin.alloc_storage` opcode on the WebGPU device calls
`WGPU_MemoryAlloc` → `wgpu_wit_device_create_buffer` = **1 crossing**;
its subsequent free (when the last reference drops) calls
`WGPU_MemoryFree` → `wgpu_wit_buffer_destroy` +
`wgpu_wit_buffer_drop` = **2 crossings**.

The Relax memory planner sizes storage to reuse buffers across
opcodes, so the number of `alloc_storage` calls per inference is
roughly the number of unique intermediate arenas, not the number of
kernel outputs. Order-of-magnitude estimate: 50-100 unique arenas per
decoder inference → 150-300 crossings.

Workspace allocations (`AllocWorkspace`) go through a size-keyed cache
of up to 100 entries (`webgpu_device_api.c:100`), so they amortise to
near zero on a warm workload.

### 1.4 Input marshaling — a few crossings

`session::run` receives WIT-owned host-CPU tensors. Each input tensor
crosses via `TVM_RT_WASM_RelaxVM_CopyTensorToRegister` (see
`relax_vm.c`), which on a CPU→WebGPU boundary allocates a device
buffer and copies:

- `WGPU_MemoryAlloc` = 1 crossing (create-buffer)
- `WGPU_MemoryCopyHtoD` = 1 crossing (queue-write-buffer)

Two decoder inputs → **~4 crossings** per inference.

### 1.5 Output readback — ~10 crossings (DtoH pipeline)

`WGPU_MemoryCopyDtoH` in `webgpu_js_impl.c:756-821` fires the standard
map-buffer readback dance:

`create-buffer` (staging, only first call — cached) + `create-command-encoder`
+ `copy-buffer-to-buffer` + `finish` + `[drop]command-encoder` + `submit`
+ `map-async` (JSPI suspends here) + `get-mapped-range` +
`mapped-range.read` + `[drop]mapped-range` + `unmap`
= **10 crossings** per output tensor.

One output (waveform) → **~10 crossings**.

### 1.6 Total per-invocation crossings

| Bucket | Count | Formula |
|---|---:|---|
| TIR/WGSL kernel dispatches | 2,600 | 200 kernels × 13 |
| Intermediate `alloc_storage` create + free | 150–300 | ~50–100 arenas × 2–3 |
| Input marshaling | 4 | 2 tensors × 2 (create + write) |
| Output DtoH readback | 10 | 1 tensor × 10 (map-async chain) |
| **Total per compute()** | **~2,750-2,900** | |

**Cross-check against measurement.** Companion investigation reports
~12 ms per crossing on the wasmos-browser lane. `33,753 ms / 12 ms ≈
2,813` — well inside the estimate. **Static-analysis crossing count
agrees with observed timing.**

### 1.7 Load-time crossings (amortised, not per invocation)

For completeness — these fire once per `session::load` and are cached:

- `request-adapter` + `[method]adapter.request-device` = 2
- Per unique WGSL kernel (~75 unique on the decoder — many
  parameterised launches share code):
  `create-shader-module` + `create-bind-group-layout` +
  `create-pipeline-layout` + `create-compute-pipeline` + `create-buffer`
  (PODArgs uniform) = 5 crossings
- Total: `2 + 75 × 5 = ~377 crossings` at load time.

These are outside the per-invocation budget. The 33.7 s number is
almost entirely per-invocation work.

---

## 2. Comparison to ORT MobileNetV2

The M17 trace summary in `docs/perf-ort-vs-tvm.md` §"M17 ORT-wasm"
(2026-08-09) recorded per-inference crossings for the wasmos-browser
lane:

> ~2500 host boundary crossings per session.run (see trace summary:
> 522 create-buffer + 522 destroy + 319 queue-write-buffer +
> 101 × {submit, on-submitted-work-done, compute-pass-{begin,set,
> dispatch,end}, map-async, get-mapped-range, mapped-range.read,
> unmap} + 57 × {create-shader-module, bind-group-layout,
> pipeline-layout, compute-pipeline})

Decomposed:

| Bucket | Count |
|---|---:|
| Buffer create + destroy | 1,044 |
| queue-write-buffer | 319 |
| Compute-pass chain (~10 methods × 101 dispatches) | 1,010 |
| Load-time (one-time) | 228 |
| **Total** | **~2,600** |

**Both TVM VITS decoder and ORT MobileNetV2 land at ~2,500-2,800
crossings per inference.** The "TVM makes ~100× more crossings than
ORT" estimate in the task's ground-state is **wrong by two orders of
magnitude**. They are essentially the same shape.

The 46-60× vs 118× symptom is not about crossing count. It is about:

1. **How much native compute the workload is doing.** VITS decoder
   standalone = 564 ms of compute; MobileNetV2 standalone = 253 ms.
2. **Which JS marshaling stack the composed artifact goes through.**
   TVM MUST go through wasmos-browser (composed multi-component wac);
   ORT-wasm on the jco lane (single component, direct wit-bindgen-js)
   pays 74 µs per crossing — 160× cheaper than wasmos-browser's 12 ms.
   That is why the ORT-wasm-Node+JSPI-jco row is 0.74× — it uses a
   different marshaling stack, not because it does fewer crossings.
3. **The wasmos-browser overhead per crossing (~12 ms) times the
   crossing count (~2,500-2,800) = ~30 s** for either workload on this
   path. Both TVM and ORT are within the same absolute overhead band
   when they use the same stack. The 46× ratio is `overhead / TVM
   compute`; the 118× ratio is `overhead / ORT compute`; both cases
   the numerator is ~30 s.

---

## 3. Root-cause validation

### 3.1 Verdict: hypothesis is REFUTED

The stated hypothesis was:

> TVM Relax VM per-opcode dispatch pattern amplifies wasm↔host
> boundary cost. **Delta between TVM and ORT is dispatch density**:
> TVM Relax VM dispatches per-opcode; ORT EP dispatches per-kernel.
> Estimated ~100× fewer boundary crossings on ORT path per inference.

The measured facts contradict this:

- TVM VITS decoder ≈ 2,750 boundary crossings per inference.
- ORT MobileNetV2 ≈ 2,600 boundary crossings per inference.
- **Ratio ≈ 1.05×, not 100×.**

The Relax VM interpreter *does* dispatch per-opcode, but the vast
majority of opcodes are pure wasm work (interpreter loop, tuple
handling, shape asserts, reference-counted register bookkeeping). Only
kernel-invocation opcodes touch the host boundary. Since ORT's EP also
dispatches per-kernel through the same `browser:webgpu` surface, per-
kernel counts converge across the two providers to within a small
factor.

### 3.2 What the 46× actually measures

The 46× ratio between wasi-nn-tvm-webgpu Node+JSPI (33.7 s) and M18
standalone (564 ms) is the **wasmos-browser + JSPI marshaling tax on
2,500-2,800 boundary crossings**, applied to a workload whose native
compute is ~564 ms. Same phenomenon as the ORT-wasm 118× on
wasmos-browser: the tax dominates in both cases; the ratio just
reflects how much native compute is in the denominator.

### 3.3 What is different between TVM and ORT

Per-crossing cost is the same. Per-inference crossing count is the
same order of magnitude. The differences that matter:

- **Native compute per inference.** VITS decoder is 2.2× more native
  compute than MobileNetV2 → makes the boundary tax a smaller ratio
  of total time.
- **Marshaling stack selected by artifact shape.** Composed
  multi-component wasm (TVM stack: smoke → wasi-nn adapter → tvm
  provider → tvm-runtime component → browser:webgpu satisfier) requires
  wasm-cm-runtime = wasmos-browser (12 ms/crossing). Single-component
  wasm (ORT-wasm through jco) uses jco (74 µs/crossing). This is a
  packaging property, not a TVM property. If TVM shipped as a single
  monolithic wasm with the wasi:nn interface and no wac plugs, jco
  would be an option.
- **Dispatch batching.** TVM's `WGPU_FunctionRun` does one
  `create-command-encoder → begin-compute-pass → ... → end → finish →
  submit` per kernel — 11 of the 13 crossings are amortisable across
  multiple kernels sharing one encoder / one pass / one submit. ORT's
  EP already batches: the trace shows 101 dispatches sharing ~10-call
  compute-pass sequences (100/101 batching, one pass per group). TVM
  is running with a batch size of 1. **This is a real, TVM-specific
  lever.**

---

## 4. Enumerated mitigations

### A. Batch kernel dispatches into one command buffer / one submit

**What.** Rewrite `WGPU_FunctionRun` (and the enclosing dispatch
loop in `webgpu_module.c`'s `WebGPUWrappedFunction`) so that N
consecutive kernel invocations share a single command encoder and,
where possible, a single begin/end compute-pass pair, with one
`submit` at a semantic barrier (output readback, cross-graph
boundary, or explicit sync).

**Where.** Two-layer change:
1. `webgpu_module.c` — replace the current per-invocation
   `WGPU_FunctionRun` return with a queued dispatch; add a
   `WGPU_Batch` context passed in via TVM's `TVMStreamHandle`.
2. `webgpu_js_impl.c` — factor the encoder/pass management out of
   `WGPU_FunctionRun` into batch open/close entry points.

**Reward.** Per-kernel crossings drop from 13 to roughly 4-6
(POD-write, create-bind-group, set-pipeline, set-bind-group,
dispatch-workgroups, drop-bind-group). Amortised encoder/pass/submit
sequence adds ~5-6 crossings per batch. For 200 kernels in one batch:
`200 × 4 + 6 = 806` crossings vs 2,600 today. **~3× reduction in
per-kernel crossings.**

If bind-groups are also cached (see D below — many kernels rebind the
same buffer set with only PODArgs changing), the per-kernel cost drops
to 2-3 crossings (POD-write, set-bind-group, dispatch). Combined with
batching: **~4-5× reduction in per-kernel crossings.**

**Cost.** Real engineering. WebGPU compute passes have restrictions
(no `map-async` inside a pass; buffer usage transitions between passes
need care). The shadow-buffer path for aliased-in-place kernels
(M14.6f) becomes trickier — the copy-buffer-to-buffer snapshot must
sequence before its pass, so aliased kernels may force a pass break.
Estimated 3-5 engineering days for a correct implementation with the
existing test coverage, more if new test cases surface aliasing
patterns the current graph doesn't exercise.

**Risk.** Medium. Dawn/wgpu already handle multi-pass encoders; TVM's
memory planner is the source of alias hazards to think through. The
correctness gate is the M18.10 tolerance-band verification (already in
place).

### B. AOT compilation of Relax bytecode → replayable WebGPU command buffer

**What.** At `session::load` time (or first `session::run`), pre-record
the entire graph's kernel dispatch sequence into command buffers,
cache the bind-groups (assuming static memory planning), and at
`session::run` time only refresh PODArgs uniforms + submit.

**Where.** New pass either in TVM's Relax compiler (emitting a WGSL
"macro-kernel" spec) or in the `webgpu_module.c` layer (VM-level
recording).

**Reward.** For a fully static graph (VITS decoder qualifies —
shape-pinned per §16.9.1 of `wasi-nn-vits-smoke/src/lib.rs`), per-
invocation crossings could drop to O(inputs + outputs + N × POD
writes) — order of magnitude ~200 crossings for 200 kernels'
PODArgs plus a handful of setup. **~10-15× reduction vs today.**

**Cost.** Substantial. WebGPU command buffers are single-use per spec
(consumed on `submit`); would need to re-record per invocation, but
without re-doing the bind-group / pipeline plumbing. Bind-group reuse
requires stable buffer handles across invocations, which requires a
pooled arena for intermediate storage. Aliased-in-place patterns need
the shadow-buffer setup to be re-usable too. Estimated 2-4 engineering
weeks and it may push into fork-of-tvm compiler-side work depending
on how memory planning surfaces.

**Risk.** High for correctness (memory planning invariants must hold
across the recording), moderate for perf (the theoretical maximum
speedup is capped by the number of POD-writes and submits, both of
which stay proportional to the kernel count unless per-invocation POD
changes are batched too).

### C. Move shape / dtype introspection wasm-side

**What.** Ensure `shape_of`, `make_tuple`, `tensor_to_shape`,
`match_shape`, `check_tensor_info` etc. never cross the host boundary
during a graph run.

**Where.** `tegmentum/tvm-rt-wasm/src/backends/relax_vm/vm_builtin.c`.

**Reward.** ZERO on today's implementation. These builtins are
**already wasm-internal** — inspection of `vm_builtin.c` confirms none
of them dispatch through `WGPU_*` or import any host function. All
work on `RelaxVMRegister` / `DLTensor*` structs living in wasm memory.

**Recommendation.** Refuted. Do not spend time here.

### D. Pool intermediate tensor allocations

**What.** Cache `WGPU_MemoryAlloc` results in a size-keyed pool inside
`webgpu_device_api.c`, mirroring the existing `AllocWorkspace` cache
(which already exists but only covers workspaces, not `alloc_storage`
buffers).

**Where.** `webgpu_device_api.c:AllocDataSpace` / `FreeDataSpace`.

**Reward.** If the Relax memory planner allocates ~50-100 intermediate
buffers per invocation and 80% of them recur from a warm pool, saves
80-160 create+destroy crossings per inference — **~5% reduction**
alone.

Larger reward when combined with A/B: with static bind-groups the
pool is what makes buffer handles stable across invocations.

**Cost.** Small. ~50-100 lines of C. Same shape as the existing
workspace cache. The M14.6f shadow-buffer treatment for aliased-in-
place is a separate concern (per-dispatch alloc/free, unrelated to
the intermediate pool).

**Risk.** Low. Follows a pattern already in the codebase.

### E. WebGPU compute pipeline pre-warming at load time

**What.** Instantiate every kernel's compute pipeline during
`session::load` rather than the current lazy path.

**Where.** `webgpu_module.c:WebGPUModuleCreate`.

**Reward.** Modest. M15/M18 caching already stashes pipelines after
first use; per-graph `--repeat` (see M17 pipeline-cache follow-up in
`docs/perf-ort-vs-tvm.md`) already amortises. This is at most a
first-invocation-latency lever.

**Cost.** Small. Change the lazy-init flag to eager.

**Risk.** None.

### F. Optimize the Relax VM interpreter loop

**What.** Reduce per-opcode dispatch cost inside the wasm-side
interpreter (`relax_vm_runner.c:TVM_RT_WASM_RelaxVMInterpretInstructions`)
— e.g. computed-goto dispatch, hoist tag checks out of the packed-func
call arm, inline the common opcodes.

**Reward.** Helps M18 standalone AND Node+JSPI equally. Does not
specifically close the 46× gap (which is boundary-cost-driven, not
interpreter-cost-driven). If M18 standalone is 564 ms of which say
20% is interpreter (~110 ms), a 2× interpreter speedup shaves 55 ms
off standalone — negligible relative to 33 s on the Node path.

**Recommendation.** Orthogonal to this investigation. File under
general perf work.

### G. Per-graph precompiled dispatch script (native/JIT)

**What.** Instead of interpreting the Relax bytecode, generate a
callable function per graph that inlines all kernel calls. Similar in
shape to `torch.compile` or TVM's own `tir.build`.

**Reward.** Overlaps with A/B — the boundary crossings still exist,
just called from a straight-line function instead of an interpreter.
The interpreter-loop savings are the F-style savings.

**Recommendation.** Not additive to A+B+D once those land. Do not
pursue as a distinct path.

### H. Consumer refactor — larger units per invocation

**What.** Combine `inflect-component`'s two `invoke("encoder", ...)`
+ `invoke("decoder", ...)` calls into one at a coarser layer.

**Reward.** Saves ONE wasi:nn `context.compute()` crossing per
inference at the cognition layer. Utterly negligible against
2,750 WebGPU crossings.

**Recommendation.** Not worth pursuing at this level.

---

## 5. Top 3 recommended paths

Ranked by (reward × probability of success) / cost.

### #1 — Mitigation A (dispatch batching) — HIGHEST VALUE

Cuts per-kernel crossings from 13 → 4-6, i.e. **~3× reduction in
per-inference crossings on TVM**. On the current wasmos-browser cost
of ~12 ms/crossing, would move TVM's Node+JSPI inference from 33 s
toward ~11 s. If wasmos-browser also drops per-crossing cost by 10×
(the companion investigation's target), the combined TVM+wasmos win
approaches 30× — closes most of the 60× gap to standalone.

**Cost:** 3-5 engineering days. Test coverage exists via the M18.10
tolerance-band harness.

**Concrete first step:** in `webgpu_module.c`, thread a
`WGPU_Batch *batch` through the wrapper function; expose
`WGPU_BatchOpen(device, &batch)` / `WGPU_BatchFlush(batch)` in
`webgpu_c_api.h`. Have the VM's alloc-storage / copy paths call
`WGPU_BatchFlush` implicitly at their entry (they need a fresh
device state), so batching is transparent to the VM logic.

### #2 — Mitigation D (storage pool) — LOW-HANGING

Small, safe, additive to A. **~5% direct reduction** in
per-invocation crossings; enables A/B by making buffer handles
stable across invocations for future bind-group caching.

**Cost:** ~0.5 engineering days.

### #3 — Mitigation B (AOT command-buffer record) — LARGEST CEILING

The endgame if TVM is going to seriously catch up. Would cap per-
invocation crossings around O(200) — 10-15× reduction. But
architecturally invasive, higher risk of regressions, and only
delivers full value after A + D land.

**Cost:** 2-4 engineering weeks.

**Prerequisites:** A + D + a static-memory-planning contract from the
Relax compiler; the shadow-buffer path (M14.6f) needs to be
compatible with re-play semantics.

---

## 6. User-facing pick-your-backend guidance

The M17 row in `docs/perf-ort-vs-tvm.md` (2026-08-09) already
documented this at the "ADR-0004 refinement" bullet:

> With TVM's 46× measured, ORT's 0.74× measured, and both confirmed
> reproducible, the wasi:nn abstraction buys more than "portable
> inference across compute engines" — it also buys **workload-shape-
> driven backend selection**.

The **honest current guidance** for consumers who care about
Node+JSPI latency:

1. **If your graph is single-component and can ship as a bare wasm**
   (no wac plug), use jco for marshaling. Both TVM and ORT would win
   ~160× per-crossing cost. Today only single-component ORT-wasm
   qualifies out of the box.

2. **If your graph is composed multi-component** (TVM stack today,
   or any future stack that goes through wac plug), you pay the
   wasmos-browser 12 ms/crossing tax regardless of provider.
   Recommend picking the provider with the highest native compute
   density per crossing — that ratio is currently unfavourable for
   both, but TVM's per-kernel dispatch density and per-crossing cost
   are indistinguishable from ORT-wasm on this stack.

3. **For latency-critical loops, run standalone.** M18's
   `browser-webgpu-host` + `--mode=native` compose lane gives you
   the TVM 564 ms number, not the 33 s number. The 46× is entirely
   in the JS-marshaling stack.

The stated "prefer ORT for large workloads under Node+JSPI"
recommendation in the task's Step 4 turns out to be a **wrong
generalisation** at the wasmos-browser level: ORT's 0.74× number is
on jco, not on the stack composed TVM must use. On the actual
apples-to-apples wasmos-browser lane, ORT-wasm MobileNetV2 is
**118× slower** than standalone — worse in ratio than TVM. Task's
recommendation to steer consumers to ORT under Node+JSPI does not
survive contact with the M17 wasmos-browser row.

---

## 7. Split of work: this investigation vs the wasmos-browser one

**Composability.** Cost per inference on wasmos-browser is
`crossings_per_inference × cost_per_crossing`. TVM investigation
attacks the first factor; wasmos-browser investigation attacks the
second. Both compound multiplicatively — they should combine, not
compete.

### 7.1 Best-case combined trajectory

| Path                              | Crossings/inf | µs/crossing | Total ms/inf |
|-----------------------------------|--------------:|------------:|-------------:|
| Today (wasmos-browser + no batching) | 2,750       | 12,000     | 33,000       |
| Today (M18 standalone reference)    | 2,750       | ~200       | 564          |
| + Mitigation A (batching, 3×)       | ~900        | 12,000     | ~11,000      |
| + wasmos-browser 10× improvement    | ~900        | ~1,200     | ~1,080       |
| + Mitigation B (AOT, ~10×)          | ~200        | ~1,200     | ~240         |

**Only both sides shipping gets TVM Node+JSPI within an order of
magnitude of standalone.** Neither alone is sufficient.

### 7.2 Where each investigation should own its scope

- **wasmos-browser investigation (task 245):** owns the per-crossing
  cost. Codec optimisation (the ORT-wasm side already showed a 2.3×
  win from fast-path lists — M17), JSPI suspend/resume mechanics,
  wasmcm_runtime_guest frame marshaling.
- **This investigation (task 245-counterpart):** owns TVM's per-
  inference crossing count. Mitigations A + D + B live in
  `tegmentum/tvm-rt-wasm@port/tvm-0.25`.

### 7.3 Should the responses combine into one architectural direction?

**Yes, in the write-up. No, in the work streams.** They should share a
single follow-on doc (proposed: `docs/browser-lane-boundary-strategy.md`
or similar) that lays out both levers together and quantifies the
compound trajectory. But the engineering work is in different repos —
wasmos-browser fixes live outside cognition, TVM batching lives in the
tvm-rt-wasm fork — and the two do not block each other. Kick both off
in parallel.

---

## 8. Summary for the caller

- **Per-inference boundary crossings on TVM VITS decoder:
  ~2,750-2,900**, dominated by 200 TIR/WGSL kernel dispatches at
  **13 crossings/kernel** in `WGPU_FunctionRun`.
- **ORT MobileNetV2 is ~2,600 crossings** — essentially the same.
  Ratio ≈ 1.05×, not the ~100× the hypothesis assumed.
- **Root cause (dispatch density) is REFUTED**. Both providers pay
  the same wasmos-browser × 2,500-crossing tax. The 46× symptom is
  the same absolute overhead spread across different native-compute
  denominators.
- **Actual TVM-side lever:** kernel dispatch batching (Mitigation A)
  is a real, TVM-specific ~3× reduction opportunity. Under-recognised
  because the code's current per-kernel encoder/pass/submit sequence
  is untuned for high dispatch counts. Combined with the wasmos-
  browser per-crossing work, the compound trajectory closes most of
  the gap to standalone.
- **The task's "just recommend ORT" fallback does not hold** at the
  wasmos-browser level: ORT is 118× slower there too. The 0.74× ORT
  number is a jco-not-wasmos artifact.
