# ExecuTorch MobileNetV2 WebGPU delegation — Item 1 resumption, 2026-08-18

Follow-up to
[`executorch-browser-deployment-fanout-2026-08-14.md`](executorch-browser-deployment-fanout-2026-08-14.md)
Item 1. That memo concluded that MobileNetV2 WebGPU delegation is blocked
on upstream backend op-coverage expansion in `~/git/executorch-wasm/`.
This memo resumes the investigation against the real trees on disk
(both `~/git/executorch/` and `~/git/executorch-wasm/`), files a precise
op inventory, and confirms the block is real and sized as multi-week
upstream shader authoring — not something a single cognition session
should attempt.

**Verdict: STOP + REPORT. Do not attempt WebGPU compute-shader
authoring in this pass.** Rationale below.

## 1. Where the WebGPU backend actually lives

The Aug-14 memo referred to `~/git/executorch-wasm/backends/webgpu/`.
That path does not exist — `executorch-wasm/` is the wasm-integration
overlay (crates, examples, wit) and does not contain a copy of the
backend tree. The authoritative WebGPU backend lives at
**`~/git/executorch/backends/webgpu/`** (Meta upstream, checked out at
tag `v1.4.0`, detached HEAD, with local modifications carried in the
peer session's working tree).

Key files:

- `backends/webgpu/runtime/WebGPUBackend.cpp` — registers under the
  `"VulkanBackend"` id (line 192); consumes the Vulkan `VK00`
  FlatBuffer. Reads runtime options `enable_f16_kv_cache` and
  `enable_f16_accumulate_gemm`. 198 LOC.
- `backends/webgpu/runtime/ops/` — 40+ op directories, each with a
  `<Op>.cpp` dispatch file and one or more `<op>.wgsl` shaders.
- `backends/webgpu/test/tester.py` — pytest harness plus the
  `WEBGPU_SUPPORTED_OPS` allowlist that constrains
  `VulkanPartitioner`.
- `examples/smoke-wasi-sdk-webgpu/export_webgpu_model.py`
  (executorch-wasm side) — mirrors the same 11-op allowlist verbatim.

## 2. Op inventory — reality as of v1.4.0 checkout

Grepping `WEBGPU_REGISTER_OP(` across
`backends/webgpu/runtime/ops/` yields **~50 registered ops** (not
"11 elementwise/view" as the memory file previously implied). The
runtime has grown substantially since the Aug-14 snapshot; the
`tester.py` allowlist is now a strict subset of what the runtime
actually dispatches.

### Currently registered in the WebGPU runtime (relevant to MobileNetV2)

| Op | Registered? | File | Notes |
|---|---|---|---|
| `aten.linear.default` | YES | `ops/linear/Linear.cpp:199` | 2D only, fp32, vec4-K path when K%4==0. Sufficient for MobileNetV2's `classifier[1]` (1280→1000) after the flatten. |
| `aten.mean.dim` | YES | `ops/reduce/Reduce.cpp:270` | Shares reduce dispatch with `sum.dim_IntList`. Sufficient for the global-avg-pool tail. |
| `aten.mm.default` / `aten.bmm.default` | YES | `ops/mm/Mm.cpp`, `ops/bmm/Bmm.cpp` | Not directly used by MobileNetV2 but on the sibling GEMM path. |
| `aten._softmax.default` | YES | `ops/softmax/Softmax.cpp` | Not on MobileNetV2 hot path (classifier applies argmax externally). |
| `aten.sigmoid.default` | YES | `ops/sigmoid/UnaryOp.cpp` | The only elementwise unary registered today. |

### NOT registered — blocks MobileNetV2

| Op | Vulkan has it? | WGSL shader? | Rough port cost |
|---|---|---|---|
| `aten.convolution.default` | YES (4 variants: `Convolution.cpp` router → `Conv2dPW`, `Conv2dDW`, `Conv2dGemm`, `Conv2dIm2Col`, plus `Conv1d*`) | NO | LARGE — see §3 |
| `aten._native_batch_norm_legit_no_training.default` | YES (`impl/BatchNorm.cpp`) | NO | MEDIUM — but typically folded into `conv` at export time; verify with a real MobileNetV2 export before shader-authoring. |
| `aten.hardtanh.default` (= ReLU6 min=0 max=6) | YES (via `DEFINE_CLAMP_FN` in `impl/UnaryOp.cpp:153`, registered `UnaryOp.cpp:169`) | NO | SMALL — 50-100 LOC, mirrors the existing `ops/sigmoid/UnaryOp.cpp` pattern with an extra 2-scalar params struct for min/max. |

### Present but not in `WEBGPU_SUPPORTED_OPS` allowlist

`aten.linear.default` and `aten.mean.dim` are registered at runtime
but excluded from `tester.py:WEBGPU_SUPPORTED_OPS` (11 items):

```
add.Tensor, mul.Tensor, view_copy.default, select_copy.int,
sigmoid.default, squeeze_copy.dims, unsqueeze_copy.default,
slice_copy.Tensor, permute_copy.default, cat.default,
et_vk.rms_norm.default
```

Adding `linear.default` + `mean.dim` to the allowlist is a strict
correctness improvement (reflects actual coverage). But by itself
this does NOT unblock MobileNetV2 — without `convolution.default`
the partitioner emits no meaningful subgraph (MobileNetV2 is ~52
conv layers; without conv the delegate lowers ~1% of the FLOPs
and the rest falls to portable CPU). Not worth landing without
conv landing at the same time.

## 3. Architectural gap: buffer vs texture storage

The blocker is not just "port GLSL shaders to WGSL." The WebGPU
runtime uses **buffer storage** (`WGPUBuffer`, `storage`/
`read-only storage` bindings) for every tensor. See
`ops/linear/Linear.cpp:105-112` — three plain `Storage`/
`ReadOnlyStorage` bindings, then a `Uniform`.

The Vulkan conv variants (`Conv2dPW`, `Conv2dDW`, `Conv2dGemm`) use
**texture storage** — specifically `CHANNELS_PACKED_TEXTURE` and
`HEIGHT_PACKED_TEXTURE` (see
`backends/vulkan/op_registry.py:855-895`,
`pick_conv_storage()`). The Vulkan `pick_conv_storage()` selects
per-op which texture layout the FlatBuffer will serialize.

So the WebGPU op-coverage expansion has two sub-choices:

- **(A) Extend the WebGPU runtime to support texture storage.**
  Requires wiring `WGPUTextureView` bindings through the tensor
  abstraction (currently buffer-only), teaching `WebGPUGraph` how
  to prepack conv weights into channels-packed / height-packed
  texture layout, translating the Vulkan texture-storage image ops
  1:1 to WGSL `texture_storage_2d`. Estimated LARGE (~2000+ LOC of
  runtime scaffolding + 4 conv WGSL shaders × several storage
  layouts). Matches the Vulkan design.
- **(B) Author buffer-storage conv shaders from scratch.**
  Rewrite `Conv2dPW`/`DW`/`Gemm`/`Im2Col` for `storage` bindings
  (flatten NHWC/NCHW into linear buffers, do the im2col + GEMM
  purely in `storage` land). Estimated LARGE-but-smaller (~1000
  LOC of WGSL + C++ dispatch). Diverges from Vulkan reference.
  Perf will be worse than the texture-storage path on GPU
  architectures where texture cache dominates.

Either path is multi-week upstream C++/WGSL work, and per the
memory `WIT extensions > emulation` disposition the correct posture
is to wait for (or drive) upstream Meta to land conv2d for WebGPU
rather than fork-and-emulate.

## 4. Why the "session-limit STOP" gate fires

The Item 1 brief (Aug-18) explicitly said:

> **Session-limit risk**: if the investigation reveals need for
> net-new shader authoring, STOP + report — don't attempt to author
> WebGPU compute shaders in a single burst.

Investigation reveals three ops need net-new shaders — `hardtanh`
(small), `convolution` (large), `batch_norm` (medium, and usually
folded away). Even if we cherry-picked `hardtanh` alone (the cheap
one), MobileNetV2 still wouldn't delegate without conv. And conv is
where the gate rightly fires: net-new shader authoring across
buffer-vs-texture storage layouts is not a single-session task.

## 5. What Item 1 CAN produce this pass (non-shader deliverables)

Landed here:

- This memo — precise op inventory + storage-model gap analysis +
  path A/B sizing.
- Memory refresh in `executorch_target.md` (see §6 of this doc
  for the diff summary).

Not landed (intentionally):

- **No `export_mobilenet_v2_webgpu.py`.** Producing a `.pte` today
  would either (a) fail the delegate-presence assert in the
  template's `if "VulkanBackend" not in delegate_ids: raise` check
  (nothing partitions without conv), or (b) succeed only after
  removing that guard, at which point the output is misleading
  (a "MobileNetV2 WebGPU" file that dispatches nothing on WebGPU).
  Neither is worth committing. The script will land in the same
  commit as conv2d shader coverage.
- **No `tester.py` allowlist widening.** Same reason — without
  conv, adding `linear.default` + `mean.dim` alone is a real-but-
  cosmetic change that would need to be revisited when conv lands.
  Bundle both changes together.
- **No cross-provider-shootout row update.** No new number to
  report.
- **No WebGPU-runtime C++ or WGSL changes in
  `~/git/executorch/backends/webgpu/`.** Peer session territory;
  detached-HEAD tree state suggests active peer work; no branch
  isolation available for a safe commit here.

## 6. Memory-file diff summary

The memory file's "WebGPU delegate op-coverage gate (2026-08-14
finding)" section carried three inaccuracies:

- Referred to `~/git/executorch-wasm/backends/webgpu/…` — path
  does not exist; the backend is at `~/git/executorch/backends/webgpu/`.
- Called the runtime "11 elementwise/view ops today" — the runtime
  has ~50 registered ops today; only `tester.py`'s
  `WEBGPU_SUPPORTED_OPS` allowlist is 11.
- Listed `linear` and `mean.dim` as needing to be added — both are
  already registered at the runtime; only the allowlist excludes
  them.

The 2026-08-18 refresh corrects these + adds §3 architectural
storage-model note (buffer vs texture).

## 7. Recommended next actions (out of scope for this pass)

1. **User confirmation**: is upstream Meta already tracking WebGPU
   conv2d as a work item? Search
   `https://github.com/pytorch/executorch/issues?q=webgpu+conv` /
   PRs. If yes, wait; if no, file the issue with this memo as the
   attachment.
2. **Alternative path for the ExecuTorch × MobileNetV2 × WebGPU
   cross-provider shootout row**: use TVM's Relax VM WebGPU path
   for MobileNetV2 (already working per shootout `TVMjs WebGPU`
   row), and mark ExecuTorch's WebGPU-MobileNetV2 cell as "blocked
   on upstream Meta conv2d WebGPU shader coverage" for now.
3. **If a driver-parity number is needed sooner**, use the existing
   `adopt-gpu` warm-path (23.05 ms median with SessionCache) as
   the ExecuTorch × MobileNetV2 × GPU comparator — CoreML
   direct-driver, not portable browser WebGPU, but a real number.
4. **Peer coordination**: next `executorch-wasm-*` peer session
   should be pointed at this memo before scoping any WebGPU shader
   authoring, so the buffer-vs-texture storage decision (§3 A/B)
   is made explicitly.
