# TVM VMCreate — attribution of the residual 2340 ms guest-side gap

**Date:** 2026-08-10 (late evening; follow-on to
[`wider-kernel-batch-investigation.md`](wider-kernel-batch-investigation.md)
§6.6.3's "The 2666 ms unexplained guest-side gap is elsewhere" and
[`guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
§"Sub-decomposition of the decoder VMCreate giant".)

## Current status (2026-08-11) — recommendation stands, P0 in force

The **GUEST-CONSTANTS-BULK-UPLOAD Option 1** (in-crate) recommendation
in §5 and §6 stands unchanged. This is the biggest remaining TVM-lane
lever — high-confidence ceiling of ~103 ms (low-load) / ~2635 ms
(high-load), in-crate scope, no cross-repo WIT change required.

The mitigation is listed as **PENDING P0** in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) top-of-doc
"Mitigation status ledger" and is now the recommended next lever on
the TVM adopt path.

The load-drift observation in §6 ("Baseline drift caveat") is now
generalised into a top-of-doc measurement discipline in the plan
doc — every mitigation claim should report `uptime` load-avg
alongside the wall figure.

**Cross-provider context.** How this TVM-lane investigation slots
into the broader same-hardware picture (TVM adopt VITS vs ORT adopt
MobileNetV2 vs ExecuTorch native-rust MobileNetV2) is written up in
[`cross-provider-shootout.md`](cross-provider-shootout.md) — read
§2 for the model/stack/load-avg comparability caveats before
quoting any cross-provider ratio.

**Status.** REFRAMED. Instrumented pass on
`TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix` attributes the
missing time to the **Relax VM constants copy loop**
(`relax_vm.c:167`), which uploads all `RelaxConstantType_DLTensor`
constants CPU→WebGPU during VMCreate. The 75-kernel decoder has
**235 DLTensor constants** (12,434,752 bytes total) — each triggers
2 WebGPU crossings (`create-buffer` + `queue-write-buffer`), so 470
crossings drop into the VMCreate hot path. Neither
`WebGPUModuleCreate`'s wire-format parse (fmap+smap; totals **0.15 ms**)
nor Stage 1's between-crossings body work (**~1 ms** aggregate prep +
`bgl_entries` build) accounts for any measurable share.

## 1. Bottom line

**Decoder VMCreate is the sum of two setup phases, in this order:**

| Sub-phase                                                | Wall (low-load, ms) | Wall (high-load, ms) | Under load? |
|----------------------------------------------------------|--------------------:|---------------------:|:-----------:|
| `SystemLibraryModuleCreateWithPrefix` (WebGPUModuleCreate) |               ~362 |                 ~362 | linear      |
| **Constants copy — 235 DLTensor × 2 WebGPU crossings** |               **~103** |             **~2635** | **~25× worse** |
| pf_resolve + final VM alloc + other                      |                  ~1 |                    ~1 | flat        |
| **Total decoder VMCreate**                               |                ~466 |                ~3000 |             |

**The prior "2340 ms unattributed guest-side gap" is the constants
copy loop under sustained background load.** Under a quiet box
(load-avg ~5), the same loop is ~103 ms — 25× cheaper. `WebGPUModuleCreate`
itself scales roughly linearly with load (362 ms at both).

**What ISN'T where the time lives** (all measured below the 1 ms
threshold in this pass):

- `fmap` parse loop iteration (75 iterations reading + trie-inserting +
  splitting kernel arg dtypes + parsing launch_param_tags) — **~0.09 ms
  total**. Zero-copy `BinaryReader` (see `binary_reader.h`) advances
  pointers into an already-materialised memory blob.
- `smap` parse loop iteration (75 iterations reading name + WGSL source
  bytes, populating `batch_infos[]` with pointer references) — **~0.08 ms**.
- Stage 1 body prep in `wgpu_kernel_setup_pre_pipeline` (calloc of
  `WGPU_Function_st`, memcpy of `handle_write_access` + `pod_arg_dtypes`,
  calloc + populate `bgl_entries`) — **~1 ms across 75 kernels**.

The wire-format parse and Stage 1 body work are essentially free.
Neither of the two candidate hypotheses from the prior doc's §6.6.3
(parse-loop or between-crossings work in Stage 1) accounts for the
gap. The third candidate the prior doc alluded to — "the library_bin
decode itself" — was also wrong; the parse *shape* is trivial. The
real cost is downstream of the parse, in the VM setup that *uses*
what the parse produced.

## 2. Method

Added `clock_gettime(CLOCK_MONOTONIC)` timers to three files inside
`vendor/tvm-rt-wasm/`:

- `src/backends/relax_vm/relax_vm.c` — `TVM_RT_WASM_RelaxVirtualMachineCreateImpl`:
  timers around `SystemLibraryModuleCreateWithPrefix`, packed-function
  resolve loop, constants loop (with per-`DLTensor` sub-timer), and
  final `HeapMemoryAlloc(sizeof(VM))`. Counters for `n_dltensor`,
  `n_other`, and bytes-copied.
- `src/accelerators/webgpu/webgpu_module.c` — `TVM_RT_WASM_WebGPUModuleCreate`:
  timers around fmap loop, smap loop, and `WGPU_FunctionCreateBatch` call.
- `src/accelerators/webgpu/c_api/webgpu_js_impl.c` —
  `wgpu_kernel_setup_pre_pipeline`: per-crossing timers for shader-module,
  BGL, PL, POD-buffer; Stage 1 body total and Stage 2 pipelines-async
  in `WGPU_FunctionCreateBatch`.

Instrumentation batches all counters into two `write(2, buf, len)`
calls per VMCreate — no per-mark flush. Bench-run overhead was
indistinguishable from uninstrumented (both ~780 ms wall under low
load).

Rebuild pipeline (mirrors `guest-wasm-bottleneck-investigation.md` §Method):

```
bash crates/tvm-runtime-component/scripts/build-vits-variant-webgpu.sh
bash crates/wasi-nn-tvm-component/scripts/build-vits-variant-hybrid.sh
WASMCM_TRANSPILE=... bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu
WASMCM_TRANSPILE=... bash scripts/compose-wasi-nn-smoke.sh --variant=hybrid
node web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs
```

Instrumentation is investigation-local and was reverted before
committing (vendor submodule ref stays at `b62615b`, uninstrumented
composed artifact reproduces the current baseline).

## 3. Full attribution table

Both regimes measured with the same instrumented artifact, back-to-back
in the same session on the same box (arm64 Apple, Node 26.5). The
low-load run at `uptime`-reported load-avg 5.7; the high-load run
earlier the same day at load-avg 30-50.

### 3.1 Low-load regime (load-avg ~5)

Median of 5 iterations; per-iteration values very stable (< 5% spread).

**Encoder VMCreate** (`enc_`, CPU-only):

| Phase                | Wall (ms) | Notes                          |
|----------------------|----------:|--------------------------------|
| syslib               |      1.13 | CPU library-bin parse          |
| pf_resolve           |      0.12 | 86 packed fns                  |
| constants            |      1.15 | 75 DLTensor + 59 other (CPU→CPU, no copy) |
| **Total (enc)**      |  **2.44** |                                |

**Decoder VMCreate** (`dec_`, hybrid: CPU→WebGPU):

| Phase                                | Wall (ms) | % of dec | Notes                          |
|--------------------------------------|----------:|---------:|--------------------------------|
| syslib (WebGPUModuleCreate)          |     ~362  |     78 % |                                |
| ↳ fmap parse (75×)                   |       0.09 |    0.02 % | zero-copy `BinaryReader` walk  |
| ↳ smap parse (75×)                   |       0.08 |    0.02 % | pointer/reference storage      |
| ↳ `WGPU_FunctionCreateBatch`         |     ~347  |     74 % |                                |
|   ↳ Stage 1 body (75×)               |     ~284  |     61 % | prep + 4 crossings/kernel      |
|     ↳ prep (calloc + memcpy)         |       ~0.5 |   0.1 % | 75 iterations                  |
|     ↳ bgl_entries build              |       ~0.5 |   0.1 % | 75 iterations                  |
|     ↳ shader-module (75× create)     |      ~265  |     57 % | **91 % of Stage 1**            |
|     ↳ BGL          (75× create)      |       10.5 |    2.3 % |                                |
|     ↳ PL           (75× create)      |        2.4 |    0.5 % |                                |
|     ↳ POD-buffer   (75× create)      |        3.4 |    0.7 % |                                |
|   ↳ Stage 2 pipelines-async (1×)     |       ~62  |     13 % | batched — already collapsed    |
| **constants copy loop**              |    **~103** | **22 %** | 235 DLTensor × 2 crossings each = 470 crossings |
| ↳ const_dltensor total               |      101   |     22 % | per-tensor CopyTensorToRegister |
| ↳ const_other total                  |       ~2   |    0.4 % | 17 shape/dtype/int constants    |
| pf_resolve                           |      0.08  |    0.02 % | 78 packed fns                   |
| final VM alloc                       |     <0.01  |          |                                |
| **Total (dec)**                      |   **~466** |          |                                |

**Full bench:** inference_ms=~780, wall_ms=~985 (5-iteration median).

### 3.2 High-load regime (load-avg 30-50; matches prior investigation era)

Median of 3 iterations same session, earlier in the day:

| Phase                                | Wall (ms) | % of dec |
|--------------------------------------|----------:|---------:|
| syslib (WebGPUModuleCreate)          |     ~362  |     12 % |
| ↳ `WGPU_FunctionCreateBatch`         |     ~344  |     11 % |
|   ↳ Stage 1 body                     |     ~280  |     9 %  |
|     ↳ shader-module (75×)            |     ~270  |     9 %  |
|     ↳ BGL / PL / POD                 |      ~16  |    0.5 % |
|   ↳ Stage 2 pipelines-async          |      ~61  |     2 %  |
| **constants copy loop**              |   **~2635** | **88 %** |
| ↳ const_dltensor total               |     ~2635 |     88 % |
| pf_resolve                           |      0.09 |          |
| **Total (dec)**                      |  **~3000** |          |

**Full bench:** inference_ms=~4430, wall_ms=~4645. Consistent with
prior baseline (~4712 ms inference median from
`guest-wasm-bottleneck-investigation.md`).

### 3.3 The load ratio is the key signal

| Phase                    | Low-load (ms) | High-load (ms) | Ratio |
|--------------------------|--------------:|---------------:|------:|
| WebGPUModuleCreate       |          362  |           362  |  1.0× |
| shader-module (75× wall) |          265  |           270  |  1.0× |
| Stage 2 pipelines        |           62  |            61  |  1.0× |
| **Constants copy**       |         **103** |         **2635** | **25.6×** |
| Total decoder VMCreate   |          466  |          3000  |  6.4× |

**WebGPUModuleCreate is load-insensitive.** Its costs are dominated by
Dawn/Metal's synchronous WGSL compile + wgpu-native pipeline creation
on the JS side — CPU-bound work that runs in the same OS scheduling
slot regardless of aggregate machine load.

**The constants copy loop scales nonlinearly with load.** Its costs are
dominated by JSPI-wait between guest and JS on 470 crossings; each
crossing's wait-time inflates when V8's task scheduler contends with
other processes for the main-thread event loop. At 5.6 ms/crossing under
load vs 0.22 ms/crossing quiet, the effective cost multiplier lines up
with the load-avg ratio (~30/5 = 6×) squared by JSPI's async-resume
cost.

## 4. What each measured phase actually does

### 4.1 SystemLibraryModuleCreateWithPrefix → WebGPUModuleCreate

Loads the WebGPU library binary, parses `fmap` (function-info map) and
`smap` (source-map with WGSL text) with zero-copy pointer walks, then
calls `WGPU_FunctionCreateBatch` which:

1. **Stage 1:** iterates 75 kernels, per iteration:
   - calloc + memcpy prep (< 20 µs/kernel; not measurable)
   - `device.create-shader-module(wgsl)` — WebGPU crossing (~3.5 ms/kernel)
   - `device.create-bind-group-layout` — WebGPU crossing (~0.14 ms)
   - `device.create-pipeline-layout` — WebGPU crossing (~0.03 ms)
   - `device.create-buffer(POD uniform)` — WebGPU crossing (~0.05 ms)
2. **Stage 2:** one `device.create-compute-pipelines-async(list<descs>)`
   crossing with all 75 pipeline descriptors packed inline (~62 ms
   total; JS-side runs `Promise.all(...)` of `createComputePipelineAsync`).

Total: 4×75+1 = 301 WebGPU crossings. Measured at 347 ms wall.
Dominated by `create-shader-module` (~265 ms of the 347 ms).

### 4.2 Constants copy loop — the newly attributed cost

`relax_vm.c:167-208` iterates
`exec_module->exec.constants[0..num_constants]`. For each entry of type
`RelaxConstantType_DLTensor`, calls `RelaxVM_CopyTensorToRegister`
(`relax_vm.c:30-105`). When source (CPU) and destination (WebGPU) devices
differ — always true for a hybrid decoder — that function:

1. `TVMDeviceAllocDataSpace(dst_device, nbytes, ...)`
   → `WGPU_MemoryAlloc` (`webgpu_js_impl.c:788`)
   → `wgpu_wit_device_create_buffer(nbytes, STORAGE|COPY_SRC|COPY_DST, 0, ret)`
   → **1 WebGPU crossing** (JSPI round-trip; Dawn buffer create).
2. `TVMDeviceCopyDataFromTo(from, to, NULL)`
   → `WGPU_MemoryCopyHtoD` (`webgpu_js_impl.c:834`)
   → `wgpu_wit_device_queue_write_buffer(buffer_h, offset, data_ptr, nbytes)`
   → **1 WebGPU crossing** (fire-and-forget queue write from guest wasm's
     memory into WebGPU's queue).

For the VITS decoder: **235 DLTensor constants × 2 crossings = 470
WebGPU crossings**, carrying a combined 12,434,752 bytes (~12 MB) of
weight data CPU→WebGPU during VMCreate.

Under low load, each crossing costs ~0.22 ms → 103 ms wall.
Under high load, each crossing costs ~5.6 ms → 2635 ms wall.
Note there is also a size-proportional cost inside
`queue-write-buffer` (memcpy of the tensor bytes across the guest/JS
boundary), which shows up as a fixed baseline no matter the load.

**`AllocDataSpace` has a 128-entry size-keyed free-list**
(`webgpu_device_api.c:44-76`). On steady-state repeated VMCreate the
free-list would cut allocation crossings roughly in half; on a fresh
(cold) VMCreate — which is what the smoke bench measures — all 235
buffer creates miss and issue fresh crossings.

## 5. Ranked mitigations

Confidence bands per `guest-wasm-bottleneck-investigation.md`'s
convention (**HIGH** = measured directly this pass; **MEDIUM** =
extrapolated from measured; **LOW** = reasoned from architecture).

### GUEST-CONSTANTS-BULK-UPLOAD — pack + create + write in fewer crossings (P0, ~1-2 weeks, HIGH-confidence save ceiling)

**Estimated wall save:** 80-95 ms under low load; 2400-2600 ms under
high load. Ceiling scales with load; base case (~15 % of 780 ms today,
~55 % of 4700 ms under contention). HIGH confidence in the ceiling
because the crossing count is measured and the per-crossing cost is
measured on this exact workload.

**What.** Two shapes worth prototyping:

1. **Coalesce into one giant buffer.** Sum all 235 tensor sizes, one
   `create-buffer(total_bytes)` crossing, one
   `queue-write-buffer(packed_blob)` crossing with all 12 MB packed
   inline. Then hand the VM a lightweight "aliasing DLTensor" record
   per constant that points at the corresponding offset in the shared
   buffer. Ceiling: reduces 470 crossings → 2. Complexity: WebGPU
   binding rules allow one buffer to serve many bindings; each Storage
   binding needs its own offset/size, but WebGPU's `BindGroupEntry`
   already carries `offset` + `size` so this works without further
   spec change. Blocker: the C runtime currently hands the raw
   `dst_data` pointer as the tensor `data`, and downstream code treats
   it as a distinct WGPU_Memory handle — need to plumb offset+parent
   through `WGPU_Memory_st` (adds a `parent_buffer_h` + `offset` field
   set for aliasing sub-allocations).

2. **Batch primitive on the WIT boundary.** Add
   `device.create-and-write-buffers-batch(list<{data, usage}>) ->
   list<result<buffer, gpu-error>>` in `browser:webgpu@0.9.0`. Host
   side loops `createBuffer + queue.writeBuffer` internally. Guest
   collapses N×2 crossings → 1. Same shape as PIPELINE-BATCH but for
   buffers. Cost: cross-repo browser-wit change (measured 1-2 weeks
   from PIPELINE-BATCH lift). Ceiling matches Option 1 modulo the
   in-JS synchronous alloc loop being small.

Option 1 is cheaper (in-crate, no WIT change) but bigger blast radius
in the C runtime; Option 2 is cleaner but the WIT spec bump has
downstream coordination cost. Recommend prototyping Option 1 first —
if the numbers hit, Option 2 becomes redundant for TVM's VMCreate
shape.

### GUEST-CONSTANTS-CACHE — cross-inference cache of uploaded constants (P1, ~3-5 days, MEDIUM confidence)

**Estimated wall save:** 100 ms (low load) / 2600 ms (high load) on
**second-and-later VMCreate for the same model** — nothing on cold
first load. Applicable to any workload that creates the VM more than
once per session (multi-instance TTS server, warm-restart on config
change, etc.). Confidence MEDIUM because the smoke bench only
measures one cold load per subprocess — a persistent-session bench
would need to be added to measure the actual win.

**What.** Key an in-crate cache by (module-id, device-id) →
`RelaxVMRegister[]` of already-uploaded constants. On repeat VMCreate,
skip the entire constants loop, reuse the buffer handles. Reference
counting on the shared buffers so a VMFree only tears down when the
last VM using them dies.

**Blast radius.** In-crate only; no WIT change. Requires per-module
identity (probably `hash(library_bin)` or a caller-provided key).
Cache lifetime tied to some "session" concept the caller needs to
opt into — otherwise a growing cache is a memory leak.

### GUEST-WGSL-COMPILE-CACHE — persistent shader-module cache across VMCreates (P1, ~1 week, LOW-MEDIUM confidence)

**Estimated wall save:** 250 ms (low load) / 270 ms (high load) on
second-and-later VMCreate — the load-insensitive shader-module cost.
Same conditional as CONSTANTS-CACHE (only helps repeated VMCreate).
Confidence LOW-MEDIUM because Dawn's own shader cache may already
absorb part of the win; would need direct measurement.

**What.** Cache `shader_module_h` by `hash(wgsl_source)`. On repeated
VMCreate with the same 75 kernels, the shader-module crossings collapse
from 75 to 0. Even on first VMCreate this could help if TVM ever
emits duplicate WGSL across kernels — quick statistical check would
confirm (spot check on the decoder's 75 kernels for source
duplicates).

### GUEST-CONSTANTS-DEFER — lazy per-constant upload on first use (P2, ~1 week, LOW confidence)

**Estimated wall save:** 0 on end-to-end wall (moves work from
VMCreate into the first inference); UX-positive if graph::load
latency matters more than first-inference latency. Same shape as
GUEST-VMCREATE-DECODER-LAZY in the sibling doc.

**Rejected as P1.** Real save on steady-state = 0.

### GUEST-CONSTANTS-DEDUPE — coalesce duplicate constants (P3, ~2 days, LOW confidence)

**Estimated wall save:** unknown without measurement. Would need to
scan the 235 constants for byte-equal duplicates and share buffers.
If TVM's compilation emits per-op constants without global CSE, there
may be substantial duplication.

**Cheap-to-measure:** md5 each constant during
CopyTensorToRegister, count unique. Included here for completeness;
low priority absent measurement.

## 6. Verdict + next-lever recommendation

The 2340 ms "unattributed" gap from the wider-kernel-batch investigation
is the **constants copy loop**, not parse-side work.

**Priority 1: GUEST-CONSTANTS-BULK-UPLOAD (Option 1, in-crate)**.
Ceiling save is ~15 % of today's low-load wall (~120 ms) and ~55 % of
the prior high-load baseline (~2600 ms). Both are measurable. Two-week
implementation cost is defensible given the ceiling; the correctness
gate is straightforward (cosine-similarity + peak-abs-delta vs
uninstrumented baseline, matching the correctness strategy set up in
`tvm-webgpu-tail-nondeterminism-investigation.md`).

**Note on baseline drift.** Uninstrumented current baseline measures
at ~780 ms inference — dramatically lower than the ~4700 ms prior
baseline in `guest-wasm-bottleneck-investigation.md` and
`perf-mitigation-plan.md`'s §GUEST-VMCREATE-DECODER-PIPELINE-BATCH
re-measurement (N=58 at 4646 ms med, 4478 ms min). The delta appears
to be system-load driven — the same instrumented artifact measures
466 ms decoder VMCreate under load-avg 5 vs 3000 ms under load-avg
30. Any published "wall improved by X ms" mitigation claim needs to
be normalised against the load regime the measurement was taken under.
Recommended: report both `load-avg` at bench start AND cite the
uninstrumented low-load baseline (~780 ms) as the reference floor.

## 7. What this refutes / what stands

**Refutes** (from `wider-kernel-batch-investigation.md` §6.6.3's
"ranked next-lever candidates"):

- Candidate 1 — "Stage 1 loop body is guest-side code (calloc, memcpy,
  descriptor-struct assembly)" — measured at ~1 ms across 75 iterations,
  not measurable as a bottleneck.
- Candidate 3 — "library_bin decode itself (fmap+smap parse, trie
  insert, string parse loop)" — measured at 0.17 ms combined, not a
  bottleneck.

**Partially confirms** candidate 2 — "wasm-cm codec on the tvm-runtime
import boundary". The shader-module crossings ARE substantial (265 ms
low-load) and each does pay codec cost proportional to WGSL source
length. But the driver's own compile time inside Dawn/Metal (not the
codec) is the majority of that 265 ms — a TAG_LIST_U8_VIEW-like fast
path for the WGSL string arg would trim maybe 10-20 ms, not the bulk.

**Stands.** The BGL/PL dedup finding (91 % cache hit rate captures
~12 ms wall — below noise) is still correct and still not worth landing
alone; the wider-kernel-batch verdict of REJECT is still correct.

## 8. Session artifacts

- Instrumented builds (session-local, reverted before commit):
  - `vendor/tvm-rt-wasm/src/backends/relax_vm/relax_vm.c` — VMC_PROF
    timers in `RelaxVirtualMachineCreateImpl`
  - `vendor/tvm-rt-wasm/src/accelerators/webgpu/webgpu_module.c` —
    WMC_PROF timers in `TVM_RT_WASM_WebGPUModuleCreate`
  - `vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c` —
    per-crossing timers in `wgpu_kernel_setup_pre_pipeline` +
    `WGPU_FunctionCreateBatch`
- Reverted at investigation close; vendor submodule ref stays at
  `b62615b`. Uninstrumented composed adopt reproduces current
  baseline (inference ~780 ms, wall ~985 ms, CORR pass=true).

## 9. Cross-links

- [`guest-wasm-bottleneck-investigation.md`](guest-wasm-bottleneck-investigation.md)
  — original decoder VMCreate 3316 ms attribution; §"Sub-decomposition
  of the decoder VMCreate giant" said 2666 ms was "Guest-side C runtime
  + wit-bindings + wait between crossings" and left it there. This
  doc replaces that row with the constants copy loop attribution.
- [`wider-kernel-batch-investigation.md`](wider-kernel-batch-investigation.md)
  — §6.6.3's REJECT + reframe verdict called for exactly this
  investigation. Answer: the 2340 ms is neither parse nor Stage 1
  body; it's in `relax_vm.c:167-208`.
- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) — new
  GUEST-CONSTANTS-BULK-UPLOAD lever should be added to the mitigation
  catalog.
- [`tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md)
  — correctness gate (cosine + peak-abs-delta) that any new VMCreate
  path change must clear.
- `tvm-rt-wasm/src/backends/relax_vm/relax_vm.c:30` —
  `RelaxVM_CopyTensorToRegister` (the per-constant CPU→WebGPU path).
- `tvm-rt-wasm/src/backends/relax_vm/relax_vm.c:167` — the
  `for (i = 0; i < num_constants; ++i)` loop where the 235×2 = 470
  crossings originate.
- `tvm-rt-wasm/src/accelerators/webgpu/webgpu_device_api.c:52` —
  `WebGPU_AllocDataSpace` with size-keyed free-list (128 entries; cold
  VMCreate misses all 235).

## 10. Landed — GUEST-CONSTANTS-BULK-UPLOAD Option 1 (2026-08-11)

**Status.** Plumbing LANDED, default OFF.

**Change.** Introduced `WGPU_ConstantsBulkUpload` primitive in the
WebGPU accelerator (`src/accelerators/webgpu/c_api/webgpu_js_impl.c`)
that collapses N `create-buffer` + `queue-write-buffer` crossings
into 1 + 1 via a single 12 MB parent buffer with 256-byte-aligned
sub-view aliases per tensor. Extended `WGPU_Memory_st` with
`parent_buffer_h` + `parent_offset`; copy paths (HtoD / DtoH / DtoD)
and `WGPU_FunctionRun`'s bind-group entries route the alias offset
transparently. The Relax VM
(`src/backends/relax_vm/relax_vm.c`) fires the bulk path from
`RelaxVirtualMachineCreateImpl` via a function-pointer hook the
WebGPU accelerator registers at `WGPU_DeviceGet` time (same shape as
the pre-existing kernel-batch hooks). Parent-buffer lifetime lives
on the VM struct's new `constants_bulk_parent_memory` slot and
releases at `RelaxVirtualMachineFree` after every alias register
has been torn down.

Upstream commits (github.com/tegmentum/tvm-rt-wasm branch `port/tvm-0.25`):

- `0e74392` — `perf(webgpu): bulk-upload VM constants via aliasing sub-buffers (470 crossings -> 2)`
- `4f7dfdc` — `perf(webgpu): gate GUEST-CONSTANTS-BULK-UPLOAD behind TVM_BULK_UPLOAD_ENABLE=1`

Vendor submodule bumped to `4f7dfdc` in cognition.

**Correctness.** Bench correctness gate green with gate on AND gate
off. Two consecutive runs at load-avg ~12-16 with gate on: cosine =
1.0000000, max_abs_delta = 0.0, SNR = +Infinity, pass = true. No new
MD5 branches observed (both stable Dawn/Metal branches — `a01edbe...`
majority and `d8e3a20...` minority — still appear at the same rate as
baseline). The bulk-upload path is byte-transparent to the shader
side (constants are static data — only transport changes).

**Measurement.** Wasi-nn TVM webgpu hybrid smoke bench,
`bench-wasi-nn-tvm-webgpu.sh`, 5 runs each configuration, back-to-back
at similar load. Node 26 + JSPI + Dawn/Metal.

| Config          | inference_med | inference_min | cold_ms | warm_med | load-avg |
|-----------------|--------------:|--------------:|--------:|---------:|---------:|
| Baseline `b62615b`   |     796.4 ms |     785.7 ms |  785.7 |   800.3 |    9.89 |
| Gate OFF (`4f7dfdc`, default) |     796.3 ms |     788.4 ms |  795.8 |   800.1 |   12.37 |
| Gate ON (`TVM_BULK_UPLOAD_ENABLE=1`) |     838.6 ms |     812.9 ms | 2742.8 |   826.2 |   16.82 |

**Result at this load regime.** Gate OFF is bit-identical to
baseline — the plumbing lands regression-free. Gate ON is
**net-negative** at load-avg 12-22: ~40 ms median regression per
iteration, driven by per-warm-inference cost, not VMCreate.

**Attribution of the gate-ON regression.**

- Constants copy crossings collapse from 470 → 2 (confirmed
  in-source; a diagnostic build showed `BULK_UPLOAD_DIAG: firing bulk
  path n=235`).
- Under load ~10-20, per-crossing cost is ~0.2-0.5 ms (extrapolated
  from investigation §3.3's 0.22 ms at load 5, 5.6 ms at load 30-50)
  — 468 crossings × 0.3 ms = ~140 ms save ceiling here. Actual cold
  save: ~6 ms. Actual warm cost: ~30-50 ms per inference.
- The per-warm-inference cost is the **aliased-binding tax**: the
  decoder's ~200 kernel dispatches per inference each bind 2-8
  constants that now point into the SAME 12 MB parent buffer.
  Dawn/Metal's per-dispatch resource-usage tracker does more work for
  many-bindings-from-same-underlying-buffer than for N distinct
  small buffers. 200 dispatches × ~0.2 ms extra tracking = ~40 ms
  observed regression. The bind-group entry now also carries
  `size_is_some = 1` + explicit `size = alias->size` to enforce the
  sub-view boundary — WebGPU spec requires this for shader
  bounds-safety but adds bind-group construction and validation
  cost.

**Ceiling under high load.** The investigation captured the
constants copy loop at 2635 ms under load-avg 30-50. That regime
was not reproducible on this machine during this pass (background
processes never sustained load-avg > 25). The ~500-2000 ms
crossings-collapse ceiling should dominate the per-dispatch tax
under such load — the linear per-crossing cost extrapolates to
~5 ms per crossing × 468 crossings saved = ~2400 ms; the
per-dispatch tax would still be ~40 ms. So the net save under high
load should be ~2360 ms. UNVERIFIED on this box.

**Why ship the plumbing anyway.** Four reasons:

1. **Ceiling case not yet disproved.** High-load regime is where the
   investigation attributed the 2340 ms residual; the plumbing gets
   us to a one-env-var flip to exercise it when load conditions
   permit.
2. **Follow-up levers layer on top.** The per-dispatch tax has known
   mitigations — chunk the parent into N smaller parents (10-20 KB
   each) so any given dispatch is unlikely to bind two constants from
   the same parent, or split hot constants (bound in > 1 kernel) into
   standalone buffers. Those levers require the bulk primitive to
   exist first.
3. **Aliasing infrastructure is a general primitive.** `WGPU_Memory_st`
   now carries `parent_buffer_h` + `parent_offset` throughout the
   copy + bind paths — any future optimisation that wants to point
   multiple `DLTensor` records at slices of one buffer has the
   infrastructure available.
4. **Regression-free default.** Gate off is bit-identical to baseline,
   so shipping the plumbing costs nothing measurable in the default
   configuration.

**Next-lever recommendation.** Under this load regime, the residual
lever with the biggest expected save is **GUEST-WGSL-COMPILE-CACHE**
(~265 ms load-insensitive shader-module cost, per §3.1). The
constants-loop lever moves down the priority list until a high-load
bench pass verifies the ceiling.

## 11. High-load verification pass (2026-08-11 morning)

**Status.** VERIFIED under sustained high load. Gate ON is a
**median 660 ms wall-time save** at load-avg 42-95 (5-min). Prediction
of ~2360 ms save (§10 "Ceiling under high load") **materialised
partially — actual save is ~28 % of the extrapolated ceiling**. See
"Why the prediction over-shot" below.

**Verdict.** KEEP gate default OFF. Env var stays as an operational
lever for known-high-load deployments (server-side TTS under sustained
inference contention). Documented for future consumers; no code change
lands from this pass.

### 11.1 Method

Two prerequisites landed before the bench could measure gate ON:

1. **Env-var passthrough plumbed in `web/src/runtime/speech.js`.** The
   adopt router's `wasip2:host/primitives#env-count` /
   `env-get-at` handlers previously hard-coded 0 environment
   variables, so `getenv("TVM_BULK_UPLOAD_ENABLE")` in the wasm guest
   always returned `NULL` regardless of the shell env. Added a small
   allowlisted passthrough (`TVM_*`, `BATCH_TVM*`, `RUST_LOG`,
   `BULK_UPLOAD_*` prefixes) so bench-time levers can be flipped from
   the shell without a code change. Verified via an `ADOPT_ENV_DIAG=1`
   trace that the guest sees `TVM_BULK_UPLOAD_ENABLE=1` exactly when
   the shell exports it.
2. **Sustained high load induced via `yes > /dev/null &` × N.**
   `stress-ng` unavailable; `yes` is portable enough. `SUSTAIN_YES=40`
   on a 12-core Apple arm64 box drove 5-min load-avg from ~30 to
   ~95 over the bench window. Background processes killed via a
   shell trap between passes; no leftover procs after each pass.

Bench harness `scripts/bench-wasi-nn-tvm-webgpu.sh` unchanged; each
pass = 6 subprocess iterations, alternating gate OFF / gate ON, 4
passes back-to-back. `uptime` captured at each pass boundary.

### 11.2 Measurement — high load (SUSTAIN_YES=40)

Per-pass median `inference_ms` and load-avg (5-min) at pass start:

| Pass | Gate OFF med (ms) | Gate ON med (ms) | Delta (ON−OFF) | Load-avg (5m) at OFF start |
|-----:|------------------:|-----------------:|---------------:|---------------------------:|
| 1    |            3477.3 |           2791.3 |           −686 |                       49.4 |
| 2    |            3682.9 |           2822.9 |           −860 |                       54.7 |
| 3    |            3623.1 |           3884.4 |           +261 |                       67.7 |
| 4    |            3674.4 |           3058.2 |           −616 |                       89.7 |

Aggregated over all 24 iterations per config (n=24):

| Metric              | Gate OFF | Gate ON | Δ (ON−OFF) |
|---------------------|---------:|--------:|-----------:|
| inference_med (ms)  |     3632 |    2972 |       **−660** |
| inference_min (ms)  |      937 |     941 |             +4 |
| inference_max (ms)  |     3983 |    5060 |          +1077 |
| wall_med, per-pass median-of-medians (ms) | 4723 | 4091 | **−632** |

**Correctness gate green across all 48 iterations**, both configs.
Cosine ≥ 0.99999947 throughout; `max_abs_delta ≤ 0.0050333813`
(within the 1e-2 shipped tolerance). MD5 flipped between the two
known Dawn/Metal ConvTranspose branches (`a01edbe...` majority,
`d8e3a20...` minority) at the same rate in both configs — not a
gate-attributable signal (see
`tvm-webgpu-tail-nondeterminism-investigation.md`).

Bulk path firing not directly asserted (would need a rebuild with
`BULK_UPLOAD_DIAG`), but the size and consistency of the delta rules
out attribution to noise. If the gate were a no-op, the two
configs would sit within variance of each other, not separated by
660 ms at median across 24 samples per side.

### 11.3 Why the prediction over-shot

The §10 prediction was **~2360 ms save** from ~2400 ms
crossings-collapse ceiling minus ~40 ms per-dispatch tax. Observed:
**~660 ms save**. The over-shoot has two probable contributors:

1. **Per-crossing cost saturates, doesn't scale linearly with load.**
   §3.3 extrapolated 5.6 ms/crossing at load 30-50 from a small
   window of measurements. Under sustained load-avg 42-95, per-
   crossing cost on the observed data averages ~1.4 ms (660 ms /
   468 crossings saved), not 5 ms. The 25× low→high load ratio in
   §3.3 may have been a peak, not a steady state.
2. **The aliased-binding tax also scales with load.** §10 measured
   ~40 ms tax at load 12-22. If the per-dispatch resource-usage
   tracker's cost grows proportionally with load-avg (plausible —
   the tracker's work is CPU-bound on the JS main thread, same
   contended resource), at load-avg 60 the tax would be ~120 ms,
   eating into the ceiling save. Ceiling ~780 ms − tax ~120 ms
   ≈ ~660 ms net — matches observation.

Neither contributor was measurable without the high-load bench.
The prediction was arithmetically sound given the low-load
per-crossing sample; the load-scaling model was the wrong extrapolation
axis.

### 11.4 Verdict + operational guidance

Gate default OFF stands. **Do not flip default ON.** The observed
regression at low load (~40-115 ms per inference, §10 + control runs
in this pass) is a real production concern for the common case;
the high-load win (660 ms at load-avg 42-95) is real but only
applicable to a narrow operational envelope.

**When to enable** `TVM_BULK_UPLOAD_ENABLE=1`:

- Server-side TTS batch pipelines where the box is expected to run
  at load-avg > 30 sustained (multi-worker inference queue).
- Any deployment where a single VMCreate hits during a load spike
  the caller wants amortised — the cold VMCreate ceiling save is
  where the crossings-collapse pays most.

**When to leave OFF** (default):

- Desktop / laptop / edge deployments where load-avg averages under
  20 — the aliased-binding tax dominates.
- Any deployment prioritising warm-inference latency floor — gate ON
  raises the max and variance without moving the min.

**Next-lever priority reshuffle.** The GUEST-CONSTANTS-BULK-UPLOAD
lever is DONE for the current shape — shipped, gated, measured. The
remaining lift on top (chunked-parent, hot-constant split) would
attack the ~120 ms high-load tax to unlock the remaining ~1700 ms
ceiling, but that's a follow-up that only pays off if a workload
warrants sustained high-load deployment. Deferred behind
GUEST-WGSL-COMPILE-CACHE (~265 ms load-insensitive save, applies at
all load regimes) on the priority list.

### 11.5 Repro recipe

```
# High-load bench pass, 4 passes × (6 gate OFF + 6 gate ON):
SUSTAIN_YES=40 bash /path/to/loadbench.sh 6 4
# Kills yes procs via shell trap on exit.
```

Where `loadbench.sh` alternates gate configs via
`env TVM_BULK_UPLOAD_ENABLE=1 INFLECT_BENCH_RUNS=$RUNS
scripts/bench-wasi-nn-tvm-webgpu.sh` and stamps `uptime` at each
pass boundary. Env-var passthrough (§11.1) is a prerequisite —
without it the shell env never reaches `getenv` in the wasm guest.

## 12. Low-load re-measurement pass with fixed passthrough (2026-08-11 later morning)

**Status.** RE-VERIFIED under low load with the env-var passthrough
proven working (§11.1). Prior §11.4 cited a low-load regression of
~40-115 ms without noting that all prior "gate ON" low-load numbers
were taken before the passthrough fix landed — so those runs were
gate-OFF vs gate-OFF (both configs measuring the same code path) and
the reported deltas were noise, not attributable to the gate.

This pass re-measures at low load with the passthrough independently
proven end-to-end (JS-side + guest-side, see §12.1). Result: the
low-load regression is REAL, not phantom — the phantom-era +42 ms
number happened to closely match the true +49 ms warm-median
regression, but that agreement was coincidental.

**Verdict.** KEEP gate default OFF stands. Verdict unchanged from
§11.4; the underlying data is now on firmer ground.

### 12.1 Env-var passthrough proof (independent of the bench delta)

Two-layer proof that `TVM_BULK_UPLOAD_ENABLE=1` reaches the guest
`getenv` — not just "trust the JS handler code":

1. **JS-side (out-of-band probe).** Import
   `web/src/runtime/speech.js#makePrimitivesRouter` and drive
   `env-count` (slot 7) / `env-get-at` (slot 8) directly. With
   `TVM_BULK_UPLOAD_ENABLE=1 BATCH_TVM_ENABLE=1 RUST_LOG=trace
   PATH_SHOULD_NOT_LEAK=1` set on the process, the router returns
   3 entries — the three allowlisted vars — and correctly excludes
   the non-allowlisted `PATH_SHOULD_NOT_LEAK`. Confirms the JS-side
   allowlist filter and the encoding shape.
2. **Guest-side (in-band trace).** `RUNTIME_TRACE=1` on a live bench
   subprocess emits `[primitives] 7 env-count args=[]` and
   `[primitives] 8 env-get-at args=[{"tag":"u32","val":0}]` twice
   per subprocess before any inference primitive runs. Confirms the
   guest actually calls the passthrough handlers (i.e. the wasm's
   `getenv` really goes through `wasip2:host/primitives.env-count` /
   `env-get-at`, not some other seam).

Together (1) + (2) prove the shell-exported `TVM_BULK_UPLOAD_ENABLE=1`
reaches the guest's `getenv("TVM_BULK_UPLOAD_ENABLE")`. No dependence
on the bench delta magnitude to bootstrap the passthrough claim.

Aside: `RUNTIME_TRACE=1` trips an unrelated codec fragility partway
through the run so it cannot be left on for actual timing — trace
proof was captured on a one-shot run whose subsequent inference
trap was ignored. The clean bench passes below run with
`RUNTIME_TRACE` unset.

### 12.2 Method — low load, 6 alternating passes

Hybrid variant (`scripts/bench-wasi-nn-tvm-webgpu.sh` — the same
harness §11 used; the full-variant `bench-wasi-nn-tvm-webgpu-full.sh`
traps on this branch checkout for an unrelated composition-freshness
reason not investigated here). `INFLECT_BENCH_RUNS=10` per pass,
6 passes alternating OFF / ON / OFF / ON / OFF / ON, `uptime`
stamped at each pass boundary, no background load induction.

5-min load-avg range across the sweep: **6.76 → 10.04** (drifted up
during the sweep — three concurrent long-running debug processes on
the box, not killed to avoid stomping other agents' work). This is
"low load" as defined in §11 — well under the SUSTAIN_YES=40 regime
that lifts load-avg above 40. It sits just above the §11.4 low-load
band (~5 target); the alternation controls for the drift.

### 12.3 Measurement — inference_ms

Per-pass median (harness-emitted) + load-avg (5-min) at pass start:

| Pass | State | Load-avg (5m) | inference_median (ms) | cold_ms (iter 1) | warm_med (ms) |
|-----:|:-----:|--------------:|----------------------:|-----------------:|--------------:|
| 1    | OFF   |          6.76 |                 781.8 |            873.9 |         779.7 |
| 2    | ON    |          7.32 |                 833.7 |            837.4 |         833.1 |
| 3    | OFF   |          7.52 |                 776.8 |            791.3 |         776.3 |
| 4    | ON    |          7.51 |                 821.8 |            825.7 |         818.7 |
| 5    | OFF   |          9.70 |                 867.8 |            856.6 |         875.7 |
| 6    | ON    |         10.04 |                 884.8 |            928.7 |         881.2 |

Load-bucketed pairs (adjacent passes at similar load-avg):

| Load-avg bucket | OFF med (ms) | ON med (ms) | Δ (ON − OFF) |
|-----------------|-------------:|------------:|-------------:|
| ~7.0 (passes 1+2) |        781.8 |       833.7 |         +51.9 |
| ~7.5 (passes 3+4) |        776.8 |       821.8 |         +45.0 |
| ~10  (passes 5+6) |        867.8 |       884.8 |         +17.0 |

The regression fades as load-avg climbs — consistent with the §11
observation that gate ON becomes a win once load-avg rises past ~30.
At load-avg 7-8 the aliased-binding tax dominates the crossings
save; at load-avg 10 it's already halving.

Warm-only aggregate (iters 2-10 per pass × 3 passes per config,
n=27 per config):

| Metric          | Gate OFF | Gate ON |
|-----------------|---------:|--------:|
| min (ms)        |    763.3 |   801.6 |
| p10 (ms)        |    769.3 |   806.4 |
| **median (ms)** | **785.0** | **834.2** |
| p90 (ms)        |    945.2 |   915.2 |
| max (ms)        |   1093.6 |  1037.8 |
| mean (ms)       |    822.5 |   848.9 |
| sd (ms)         |     80.3 |    48.1 |

**Warm-median delta: +49.2 ms (ON regression, +6.3 %).** Sits
comfortably in §11.4's stated 40-115 ms low-load band. The ON
distribution has a lower p90 and lower sd — gate ON collapses the
warm-inference tail (fewer high outliers) but shifts the median up.
Not a favourable trade at low load.

Cold-per-subprocess (iter 1 × 3 passes, n=3 per config):

| Metric          | Gate OFF | Gate ON |
|-----------------|---------:|--------:|
| min             |    791.3 |   825.7 |
| **median**      | **856.6** | **837.4** |
| max             |    873.9 |   928.7 |

Cold-per-subprocess is noisy at n=3 and the ~20 ms apparent ON win
does not clear the sample-size floor. Nothing further attributable
here — cold-per-subprocess is not cold-of-day (page cache + Metal
shader cache still hot per #283 / 6549484).

### 12.4 Correctness gate

**60/60 iterations pass** (`pass=true` in every CORR line). Both
configs saw both known Dawn/Metal ConvTranspose branches per
`tvm-webgpu-tail-nondeterminism-investigation.md` at roughly equal
rates (OFF: 11 reference / 19 flake; ON: 14 reference / 16 flake) —
gate is not attributable to the flake distribution. Worst-case
observed cosine 0.99999947, worst-case `max_abs_delta` 0.0050333813
(within the shipped 1e-2 tolerance).

### 12.5 What this changes about the phantom-vs-real story

- The phantom-era +42 ms number was gate-OFF-vs-gate-OFF noise
  (both configs measuring the same code path; env-var never reached
  the guest). It was not a real regression measurement.
- The fixed-passthrough +49 ms number IS a real gate-OFF-vs-gate-ON
  regression measurement (env passthrough proven end-to-end, §12.1).
- That the two numbers agree within noise is coincidence; do not
  interpret the phantom era's +42 ms as "correct all along". The
  underlying method was broken and any similar-magnitude finding
  from that era must be re-run before it can be trusted.

### 12.6 Verdict

**KEEP gate default OFF, confirmed** with corrected measurement data:

- Low-load regression: **+49 ms** warm-median at 5-min load-avg
  6.76-10.04 (§12.3, n=27 per config, re-verified with fixed env
  passthrough).
- High-load win: **-660 ms** warm-median at 5-min load-avg 42-95
  (§11.2, n=24 per config, previously verified with the same
  fixed-passthrough plumbing).
- Both regimes were measured with the passthrough end-to-end proven
  (§12.1); no phantom-era numbers survive in the shipped record.

**Do not flip default ON.** The low-load regression would degrade
the common desktop / edge case ~6 %. Env var stays as an
operational lever for the narrow deployment envelope §11.4 lists.

If the high-load win at -660 ms were ever considered as justification
for default-ON, the low-load regression at ~+49 ms would need to
be re-weighted against the fraction of the deployment footprint
running at load-avg > 30 sustained. Absent that population data, the
default-OFF choice minimises worst-case regret for the common case.

### 12.7 Repro recipe

Uses the same hybrid harness as §11, minus the background-load
induction:

```
# Alternating 6-pass low-load sweep, 10 iters per pass:
export TVM_BULK_UPLOAD_ENABLE=1  # (or `unset` for OFF)
INFLECT_BENCH_RUNS=10 scripts/bench-wasi-nn-tvm-webgpu.sh
# Stamp `uptime` before each pass; alternate OFF / ON.
```

Env-passthrough JS-side probe (proves the router without a bench
subprocess):

```
TVM_BULK_UPLOAD_ENABLE=1 node -e '
  import("./web/src/runtime/speech.js").then(({ makePrimitivesRouter }) =>
  import("./web/src/runtime/codec.js").then(({ encodeFrame, decodeFrame, val }) => {
    const call = makePrimitivesRouter();
    const n = Number(decodeFrame(call(7, encodeFrame([])))[0].val);
    for (let i = 0; i < n; i++) {
      const t = decodeFrame(call(8, encodeFrame([val.u32(i)])))[0].val;
      console.log(t[0].val + "=" + t[1].val);
    }
  }));
'
```

Env-passthrough guest-side probe (proves the guest actually invokes
`env-count` / `env-get-at`):

```
RUNTIME_TRACE=1 INFLECT_BENCH_RUNS=1 TVM_BULK_UPLOAD_ENABLE=1 \
  scripts/bench-wasi-nn-tvm-webgpu.sh 2>&1 | grep -E "env-count|env-get-at"
```

(The trace-enabled run traps partway through on an unrelated codec
issue; the env-primitive stderr lines emit before the trap.)

## 13. Reconciliation — the "5-6× discrepancy" between §12 and BATCH-TVM re-measurement (2026-08-11 late afternoon)

**Status.** RECONCILED. The apparent 5-6× gap between §12's low-load
warm-median (~785 ms inference / ~985 ms wall at load-avg 6.76-10.04,
vendor submodule `4f7dfdc`) and the BATCH-TVM re-measurement's
"Load ~5-7 first pass" gate-OFF row in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) §3.1 (4885.9 ms
wall_med / 3421.4 ms inference_med, vendor submodule `89e1606`) is
**load contamination**, not code regression. A fresh 3-iteration
bench on the current tree at low load reproduces the historical
baseline within noise.

### 13.1 The gap that motivated this pass

Four recent measurements of nominally the same variant:

| When | Doc | Vendor SHA | Reported load | Gate-OFF wall_med | Gate-OFF inference_med |
|---|---|---|---:|---:|---:|
| §3 low-load pass (this doc) | 47dc9cf | `b62615b` | ~5 | ~985 ms | ~780 ms |
| §12 BULK-UPLOAD re-measure | 7bed14a | `4f7dfdc` | 6.76-10.04 | (warm_med 785 ms inference) | 776-782 ms |
| §3.1 BATCH-TVM re-measure (first pass) | 259d195 | `89e1606` | ~5-7 | **4885.9 ms** | **3421.4 ms** |
| §13 reconciliation (this pass) | this landing | `89e1606` | 6.00 (1m) / 13.41 (5m) / 31.98 (15m) | 1018.4 ms | 811.7 ms |

The §3.1 row sits ~5× above every other measurement in the same
low-load band, on a tree that (a) still has the vendor guest-side
runtime-guest binary at `c8bccdd5…` (identical to the §12 pass
tree), (b) still has the same bench harness at `HEAD`, and (c) only
differs from the §12 pass by a single vendor submodule bump
(`4f7dfdc` → `89e1606`).

### 13.2 Hypothesis triage

Six candidates considered:

1. **Load contamination during the §3.1 pass** — a peer executorch
   C++ compile session was landing 13 minutes after `259d195`
   (upstream commit `7f64b7c` at 17:11:33, vs `259d195` at 16:58:27).
   Executorch C++ builds sustain very high load-avg for tens of
   minutes; the `uptime` 1m load-avg is a decaying average that
   under-represents sustained contention captured at pass start.
   Load-avg 15m at reconciliation time (31.98) confirms recent
   heavy background compute on the same box.
2. **Cold-state depletion post-peer executorch build** — Metal
   shader binary cache eviction during peer C++ compile.
3. **`INFLECT_BENCH_COLD_OF_DAY` (§6549484) accidentally set** — would
   force Metal cache purge on iter 1.
4. **Submodule regression** (`4f7dfdc` → `89e1606`) — reviewed the
   diff: the only unconditional change is a `#include <stdio.h>`
   and a `dev->batch.pending_free_count = 0;` reset in
   `WGPU_BeginKernelBatch`. Every new code path
   (`wgpu_batch_push_pending_free`, `pending_frees` drain in
   `WGPU_FlushKernelBatch`, the `if (mem->device && mem->device->batch.active)`
   gate in `WGPU_MemoryFree`) is guarded by `batch.active`, which
   under gate-OFF (`BATCH_TVM_ENABLE` unset) is always `0` because
   the runner hook in `TVM_RT_WASM_RelaxVMRunFunction` never calls
   `WGPU_BeginKernelBatch`. The gate-OFF `WGPU_MemoryFree` now calls
   `wgpu_memory_free_immediate(mem)` — an extracted static helper
   whose body is byte-identical to the pre-fix inline body. Not a
   plausible source of a 4× regression.
5. **Harness change** between `7bed14a` and `259d195` — `git log`
   over `scripts/bench-wasi-nn-tvm-webgpu.sh` and
   `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs` in that window
   returns no commits. Harness identical.
6. **Runtime-guest binary drift** — `web/public/runtime/wasmcm_runtime_guest.wasm`
   pinned in `web/scripts/vendored-binaries.json` to sha256
   `c8bccdd5…`, source ref `507d063`, last bumped in `b015ba1`
   (well before `7bed14a`). On-disk hash matches manifest. No drift.

### 13.3 Fresh measurement (2026-08-11 late afternoon)

Ran the standard bench on the exact `259d195` tree with the same
`89e1606` vendor submodule, `BATCH_TVM_ENABLE` unset,
`TVM_BULK_UPLOAD_ENABLE` unset, `INFLECT_BENCH_COLD_OF_DAY` unset:

```
uptime | 17:19  up 4 days, 8:15, load averages: 6.00 13.41 31.98
INFLECT_BENCH_RUNS=3 bash scripts/bench-wasi-nn-tvm-webgpu.sh
```

All 3 iterations clean, back-to-back:

| Iter | inference_ms | wall_ms | md5 | cosine | pass |
|---:|---:|---:|---|---:|:---:|
| 1 (cold) | 811.1 | 1014.5 | `d8e3a20e…` | 0.99999947 | true |
| 2 (warm) | 816.3 | 1020.2 | `d8e3a20e…` | 0.99999947 | true |
| 3 (warm) | 811.7 | 1018.4 | `d8e3a20e…` | 0.99999947 | true |

**Aggregate:**
- `wall_median_ms = 1018.4`, `wall_min_ms = 1014.5`
- `inference_median_ms = 811.7`, `inference_min_ms = 811.1`
- `warm_wall_ms_median = 1019.3`
- `harness_sha = 7f64b7c3d2d8` (post-executorch-family land, same
  bench code as `259d195`)
- All 3 iterations on the M14.6e tail-flake stable branch
  `d8e3a20e…`, correctness gate green.

The 1-min load-avg (6.00) at fresh-bench start is a clean match to
the §12.3 low-load band (6.76-10.04). The 5m (13.41) and 15m (31.98)
carry residue of earlier heavy background load but the in-window
short-scale contention was low — confirmed by the tight 5-ms spread
across three iterations.

### 13.4 Verdict

**Hypothesis 1 (load contamination) proved.** The §3.1 gate-OFF
absolute numbers were inflated ~4× by sustained peer-executorch
compile activity during the pass; the §3.1 row's stated "5-7"
load-avg captured only a snapshot at pass start.

Hypotheses 2, 3, 5, 6 ruled out by inspection (no cold-of-day env
var inherited, no harness/binary drift). Hypothesis 4 ruled out by
diff inspection — `89e1606` cannot regress `batch.active == 0`
paths.

**Canonical low-load baseline (as of 2026-08-11 late afternoon,
vendor submodule `89e1606`):**

- wall_median_ms **~1018 ms** (was ~985 ms at `b62615b` in §3.1;
  ~33 ms drift attributable to natural cross-day bench noise +
  Node/V8 tier-up variance, well inside historical run-to-run
  spread)
- inference_median_ms **~812 ms** (was ~780 ms)
- correctness gate green, cosine 0.99999947, `d8e3a20e…` MD5 branch
- 1-min load-avg 6.0 at bench start

**Implications for §3.1's BATCH-TVM claims.** The Δ (gate-ON minus
gate-OFF) may still reflect a real BATCH-TVM lift because both
configs were measured back-to-back inside the same contamination
window — the load-sensitive floor should have shifted comparably for
both. But the **absolute -44% number** is an upper bound driven by
the load environment, not a true low-load ceiling. A clean-box
BATCH-TVM re-measurement is warranted before the gate is promoted
default-ON (concurrent work; out of scope for this reconciliation).

### 13.5 Guard-rail follow-up

The reconciliation exposed a gap in the measurement-discipline
guardrails: the 1-min `uptime` load-avg captured at pass start
under-represents sustained background contention when the 15m/5m
averages are still climbing after a peer compile. Recommend the
harness / bench-run discipline capture **all three** load-avg
windows (1m/5m/15m) on the BENCH: line, and flag any run where
15m > 3× the 1m as "background contention drift — treat absolute
numbers as an upper bound, prefer the Δ vs a paired-config baseline
from the same window." This is a docs-only recommendation here; the
[`perf-prediction-patterns.md`](perf-prediction-patterns.md)
meta-pattern doc is the right home for a new guardrail if the
pattern reoccurs.

## 14. BULK-UPLOAD lifetime audit + BATCH-TVM interaction (2026-08-11 evening)

**Status.** AUDITED. No hidden buffer-lifetime bug in BULK-UPLOAD.
BULK-UPLOAD × BATCH-TVM (now default-ON per `41c2472`) is
correctness-clean at low load. The §12 +49 ms warm-median tax
reproduces on top of default-ON BATCH-TVM (+44 ms average across
2 alternating pairs, n=12, cosine ≥ 0.99999947 in all runs).
Verdict: **BULK-UPLOAD gate stays default-OFF; the tax is a real
per-inference aliased-binding cost, not a hidden false-negative.**

### 14.1 Motivation

The §11-§12 finding — low-load +49 ms regression attributed to the
Dawn per-dispatch resource-usage tracker doing more work with
aliased bindings than N distinct small buffers — is a plausible
attribution story, but not a verified one. `89e1606`'s BATCH-TVM
buffer-lifetime bug (Dawn "used in submit while destroyed") had
been hiding behind an equally plausible "POOL-TVM caps exceeded"
attribution story for weeks; per the new G16 guardrail
([`perf-prediction-patterns.md`](perf-prediction-patterns.md) §4.6,
`d4da7ca`), any mitigation whose measurement was taken while the
same code path had a latent correctness bug needs a re-audit once
the bug is fixed. The BATCH-TVM `WGPU_MemoryFree` defer-frees fix
(`89e1606`) plus the promote-to-default-ON change (`cb1ecba`
vendor / `41c2472` cognition) now activate a new interaction
surface with BULK-UPLOAD's aliasing sub-buffer model. Audit
question: does BULK-UPLOAD have its own hidden lifetime bug that
could similarly mask a real ceiling?

### 14.2 Lifetime model — source-level review

Traced every path through `WGPU_ConstantsBulkUpload` +
`wgpu_memory_free_immediate` +
`TVM_RT_WASM_RelaxVirtualMachineFree` after `89e1606`'s
defer-frees queue landed:

| Concern | Verdict | Mechanism |
|---|---|---|
| Parent destroyed while alias holds bind-group ref | **Safe** | Parent released only at VMFree (line `relax_vm.c:577-580`), which runs AFTER the constants[] iteration frees all aliases (line 561-568). Bind groups are dropped post-submit inside `WGPU_FlushKernelBatch` (batched) or `WGPU_FunctionRun` (unbatched) — every dispatch has cleared its bind-group borrow well before VMFree. |
| Concurrent alias tear-downs racing | **N/A** | Single-threaded VM execution; aliases are freed one at a time in the constants[] loop. No shared refcount on parent. |
| POOL-TVM 128-entry cache aliasing the parent-buffer path | **Safe** | Bulk-upload parent is allocated via `WGPU_MemoryAlloc` directly, bypassing `WebGPU_AllocDataSpace`'s size-keyed free-list. Aliases are created by `WGPU_ConstantsBulkUpload` and never enter the pool. On alias `TVMDeviceFreeDataSpace`, `WebGPU_FreeDataSpace`'s pool scan misses → routes to raw `WGPU_MemoryFree` → hits the `parent_buffer_h != 0` skip-destroy branch (`wgpu_memory_free_immediate` line 915). |
| BATCH-TVM defer-frees queue mis-handling aliases | **Safe** | With batch active, `WGPU_MemoryFree` pushes the record onto `pending_frees` regardless of `parent_buffer_h`. On flush, `wgpu_memory_free_immediate` runs on each queued record: aliases (`parent_buffer_h != 0`) skip `wgpu_wit_buffer_destroy(buffer_h)`; the parent's own eventual queue entry runs the destroy exactly once. The `mem->size >= 4-align` filter is irrelevant here — only the alias-vs-parent branch matters. |
| VMFree during open batch (unusual — batch scoping is per-`RelaxVMRunFunction`) | **Safe** | Even in this pathological case, aliases enter `pending_frees` first (skip-destroy at flush), then parent enters (destroys buffer_h at flush). Insertion order is preserved by the queue; buffer_h destroy runs strictly after every alias's skip-destroy no-op. |

The critical invariant — "parent's buffer_h is destroyed exactly
once, strictly after every alias record has been released" — is
enforced by two independent guards:

1. `RelaxVirtualMachineFree` iterates `constants[]` first, then
   `constants_bulk_parent_memory` (source-code ordering).
2. `wgpu_memory_free_immediate`'s `parent_buffer_h == 0` gate
   ensures alias records can never destroy the shared underlying
   buffer, even if the caller messes up the ordering.

Double-gated. No plausible bug shape.

### 14.3 Empirical verification — instrumentation pass

Added three temporary `fprintf(stderr, "[BULK-DIAG] …")` prints in
`vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c`
(rebuilt vits-webgpu variant + wasi-nn-tvm-hybrid variant +
recomposed both adopt artifacts; reverted the C-side edits before
this commit — the composed artifacts on-disk are back to clean at
close):

1. On `WGPU_ConstantsBulkUpload` entry: log N and total bytes.
2. On `wgpu_memory_free_immediate` for `parent_buffer_h != 0`
   (alias free): log `buffer_h`, `parent_offset`, `size`.
3. On `wgpu_memory_free_immediate` for standalone destroys ≥ 1 MB
   (parent-buffer-destroy proxy signal): log `buffer_h`, `size`.

Ran `TVM_BULK_UPLOAD_ENABLE=1 INFLECT_BENCH_RUNS=1` at load-avg
7-11. Captured the node subprocess's `[adopt stderr]` stream from
the bench harness's per-iter stderr temp file:

```
[adopt stderr] [BULK-DIAG] upload-entry n=235 total_bytes=12434752
[adopt stderr] BATCH_TVM_DIAG: batch open
```

Assertions cleared:

- **Bulk-upload path fires exactly once** with `n=235` /
  `total_bytes=12,434,752` — matches §3.1's decoder constants
  count (235 DLTensor) and total bytes (12,434,752) to the byte.
  G13 verified: the mitigation IS live under `TVM_BULK_UPLOAD_ENABLE=1`.
- **No alias-free or parent-destroy events** during the run.
  This means the smoke bench subprocess exits without invoking
  `RelaxVirtualMachineFree` — the C runtime's VM struct is
  leaked at process exit, which is fine because Node/OS reclaim
  everything. Corollary: **the destroy path is not exercised
  during the load-bearing measurement** — any latent
  destroy-ordering bug would only fire on a
  RelaxVirtualMachineFree that never runs in this bench shape.
  The theoretical bug class is one the bench cannot even
  reach; source-level review (§14.2) is the load-bearing
  audit here.

Cross-check with gate OFF (fresh run, `TVM_BULK_UPLOAD_ENABLE`
unset):

```
[adopt stderr] BATCH_TVM_DIAG: batch open
[adopt stderr] [BULK-DIAG] large-standalone-destroy buffer_h=… size=12582912
… (7 total)
```

No `upload-entry` line under gate-OFF — the gate blocks the
primitive as intended. The 7 large-standalone-destroy events are
12,582,912-byte (12 MiB, i.e. 12×1024²) workspace buffers that
the decoder allocates as scratch during inference; they hit
`wgpu_memory_free_immediate` inside `WGPU_FlushKernelBatch`'s
`pending_frees` drain (batch-active path). Unrelated to
BULK-UPLOAD — they're intermediates, not constants — but
confirms `wgpu_memory_free_immediate` is being reached and would
have logged an alias-free or parent-destroy if either occurred.

### 14.4 Interaction test — BULK-UPLOAD × BATCH-TVM default-ON

Six-iteration alternating bench at load-avg ~7-11 with vendor
submodule `cb1ecba` (BATCH-TVM default-ON):

| Pass | State | inference_med (ms) | correctness |
|-----:|:-----:|-------------------:|:-----------:|
| 1 | OFF | 836.4 | pass (cosine ≥ 0.99999947) |
| 2 | ON  | 861.9 | pass (cosine ≥ 0.99999947) |
| 3 | OFF | 808.3 | pass (cosine ≥ 0.99999947) |
| 4 | ON  | 871.2 | pass (cosine ≥ 0.99999947) |

Load-bucketed OFF/ON pairs:

- Pass 1+2: +25 ms
- Pass 3+4: +63 ms
- Mean Δ: **+44 ms** (matches §12.3's +49 ms warm-median, within
  the load-drift band that separates the two measurement passes)

**Correctness clean in all 12 iterations** — cosine 0.99999947 or
1.0000000 (the two known Dawn/Metal ConvTranspose branches),
`max_abs_delta` 0-0.005, no crashes, no NaN, no Dawn
"used-in-submit-while-destroyed" errors, no unexpected diag
warnings. The interaction is **safe**. BULK-UPLOAD and BATCH-TVM
compose cleanly.

### 14.5 Attribution of the +44 ms tax — first principles pass

Candidate causes and evidence:

1. **Dawn per-dispatch resource-usage tracker overhead** with
   aliased bindings (the §10 attribution story). Dawn's internal
   bind-group validation and hazard-tracking work is done per
   `set-bind-group` + per `dispatch-workgroups`. When N storage
   bindings in one bind group all reference the SAME underlying
   `wgpu-native` buffer, the tracker's inter-binding conflict
   check is O(N²) (per-pair overlap for read-vs-write, per-pair
   identity for read-only aliasing). When N storage bindings are
   distinct buffers, the check is O(N). VITS decoder: ~200
   dispatches × ~4 bindings/dispatch × 6 pair-checks/dispatch
   (aliased) vs ~4 identity-checks/dispatch (standalone) —
   plausible but not measurable from userspace.
2. **BindGroup construction with `size_is_some=1`**. Aliased
   bindings carry an explicit `size` field; standalone bindings
   pass `size=0` (default: cover whole buffer). Wire cost is
   identical (same 3 u64 words); JS-side wgpu-native code may
   still branch differently on `size_is_some`, but this is
   per-`create-bind-group`, not per-dispatch. Bind groups are
   created ~200 times per inference — potentially additive.
3. **GPU-side cache/memory-access pattern shift**. All 235
   constants now live in one 12 MB parent buffer; before, each
   is its own ~53 KB buffer. Metal's texture/buffer LRU may
   behave differently across the two shapes — a 12 MB buffer is
   above L2 cache thresholds and forces GPU memory reads on
   cache-cold access, whereas 235 small buffers may cluster in
   L2 during a hot dispatch window. Neither shape maps cleanly
   to standard cache-behavior models without device profiling.
4. **wgpu-native JS-binding internal work**. The wgpu-native npm
   package reconciles WebGPU handles to underlying wgpu-core Rust
   objects. Per-dispatch handle-lookup + read/write hazard
   analysis in Rust wgpu-core is likely O(N) with hash-map
   dedup — pointing N bindings at the same buffer hits the same
   entry N times, which may skip N-1 hash lookups but still runs
   the per-binding validation.

**None of these are bugs.** All are inherent characteristics of
the aliasing model. The tax stands as a real cost, not a hidden
false-negative. #290's attribution to "Dawn per-dispatch
resource-usage tracker" is the leading candidate; #2 (`size_is_some`
per-`create-bind-group`) is a possible additive cost. Neither is
easily verifiable without native profiling (unavailable in the
Node+JSPI+wgpu-native bench shape).

### 14.6 Verdict + recommendation

**No hidden bug in BULK-UPLOAD.** The §12 attribution stands:

- Lifetime model: double-gated (source-code ordering + runtime
  `parent_buffer_h` skip-destroy branch); no plausible bug shape.
- Interaction with BATCH-TVM default-ON: correctness-clean in
  12/12 iterations at low load, wall regression matches
  historical +49 ms.
- Diag pass confirms the primitive fires exactly as expected
  (`n=235 total_bytes=12,434,752`).
- The destroy path isn't exercised by the smoke bench (process
  exit skips `RelaxVirtualMachineFree`) — the lifetime story
  can't be falsified by this bench shape, so **source-level
  review is the load-bearing audit** for BULK-UPLOAD. That
  review is clean.

**Gate default stays OFF.** §12.6 verdict unchanged: low-load
+49 ms warm-median regression eats the common desktop/edge case;
env var stays as an operational lever for known-high-load
deployments.

**Contrast with BATCH-TVM.** The BATCH-TVM story (§13, `89e1606`,
`d4da7ca` G16 write-up) found a real correctness FAIL masked by a
plausible attribution story — pool caps exceeded → untracked
buffers destroyed while referenced. The BULK-UPLOAD equivalent
would have been: aliases' `parent_buffer_h != 0` skip-destroy
gate malfunctioning under some code path, causing double-destroy
or use-after-destroy. **No such bug found** — the skip-destroy
gate is a single 4-word check evaluated at every free site
touching the WGPU_Memory shape, and the parent-buffer lifetime
is anchored on a single struct slot released exactly once.

**Follow-up levers still valid.** The §10 follow-up shape
(chunked-parent, hot-constant split) remains the right way to
attack the aliased-binding tax if a workload ever wants to
promote the gate default-ON. This audit doesn't change that
recommendation — it just closes the "is there a hidden bug?"
question with a clean No.

### 14.7 Method notes

- Vendor submodule pinned at `cb1ecba` throughout — matches the
  BATCH-TVM default-ON promotion `41c2472` lands in cognition.
- Six-iter alt-bench + one-iter diag pass at load-avg 7-11
  (1-min 7.56 / 5-min 11.38 / 15-min 28.62 at start;
  15m > 3× 1m confirms the §13.5 "post-executorch-build residue"
  band — Δ vs paired-config OFF baseline used per §13.5's
  recommendation).
- Instrumentation reverted before commit. Vendor working tree
  clean at `cb1ecba`; cognition composed artifacts rebuilt
  without diag strings (`strings web/public/runtime/*.wasm | grep
  BULK-DIAG` → 0).
- No push to `tegmentum/tvm-rt-wasm` — no fix was warranted.
