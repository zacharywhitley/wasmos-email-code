# ExecuTorch WebGPU backend: `et_vk.conv_with_clamp.default` missing

**STATUS (2026-08-25, updated): ALREADY LANDED UPSTREAM — peer-checkout is stale.**

A fresh `git clone --depth 100 https://github.com/pytorch/executorch` (HEAD
`7d163c9`, 2026-08-25 01:04 UTC) at
`~/scratch/executorch-conv-work/executorch` shows **124 registered WebGPU
ops** including every op MobileNetV2 needs:

- `et_vk.conv_with_clamp.default` → `conv_with_clamp_impl` (backends/webgpu/runtime/ops/conv_with_clamp/ConvWithClamp.cpp)
- `aten.convolution.default` → `conv2d_impl` (backends/webgpu/runtime/ops/et_vk_conv2d/Conv2d.cpp)
- `et_vk.q8ta_conv2d{,_dw,_pw,_transposed}.default` — full quantized conv family
- `conv1d_dw`, `conv_transpose2d`, `conv2d_gemm`, `conv2d_vec4` variants

Peer's `~/git/executorch/` is at commit `3dd7ccd1d8` from **2026-08-06**
(~2.5 weeks stale). The `backends/webgpu/runtime/ops/` directory in peer's
tree lists only ~30 ops (no conv/*/); upstream landed the conv family
after that date.

**Actual fix for cognition's `executorch-adopt-webgpu` SKIP:** peer rebases
`~/git/executorch/` onto current pytorch/executorch main, rebuilds
`$HOME/git/executorch/build-wasi-sdk-webgpu/`, cognition's row re-runs and
should produce output. No upstream WGSL kernel work needed.

Downstream: the `docs/upstream/executorch-webgpu-conv-family.md` doc
scoped by the prior fork (multi-day upstream engineering) is unnecessary —
that work already exists. The two-path scope analysis below is preserved
as an investigation record but Path A is a no-op; only Path B (or the
"peer rebase" path above) is real.

Fork #2's earlier "no conv ops" claim was rooted in peer's stale checkout
being treated as authoritative. The scope analysis below misread the
upstream state because it did not consult a fresh clone. Corrected here.

---

**Historical status (2026-08-25 morning, superseded by the block above):**
scope confirmed as multi-day upstream engineering; interim mitigation
available.

## What triggers this

Any `.pte` model whose delegate blob contains `et_vk.conv_with_clamp.default`
(the fused `Conv2d + clamp(0,6)` op) or any base `aten.convolution.default`
trips the following throw at delegate init:

```cpp
// ~/git/executorch/backends/webgpu/runtime/WebGPUGraph.cpp:694
if (!webgpu_operator_registry().has_op(op_name)) {
  throw std::runtime_error("WebGPU backend: unsupported op: " + op_name);
}
```

Cognition's `executorch-adopt-webgpu` row (14th leg in
`scripts/bench-mobilenetv2-all-runtimes.sh`) reproduces this reliably —
diagnostic trail in `scripts/executorch-mobilenet-webgpu-loader/
mobilenet_webgpu_runner.cpp` file header + commit `d4a0fdf`.

## Why it happens — root cause is scope, not a missing symbol

ExecuTorch's WebGPU backend is **prototype, transformer-focused**. Landed
ops as of 2026-08 (`~/git/executorch/backends/webgpu/runtime/ops/`):

- element-wise: `add`, `mul`, `div`, `binary_op`, `fill`
- attention: `sdpa`, `sdpa_fd_decode`, `rope`, `update_cache`
- LLM: `linear`, `linear_q4gsw`, `q4gsw_embedding`, `rms_norm`, `log_softmax`
- reshape/index: `permute`, `select`, `cat`, `expand_copy`, `gather`, `index`, `dim_order`
- misc: `bmm`, `mm`, `reduce`, `embedding`, `prepack`, `fused_ce`

Planned per `backends/webgpu/README.md`: `mul`, `sigmoid`, more shape ops,
`index` — the remaining Llama 3.2 1B ops.

**No conv of any kind in landed or planned lists.** The WebGPU backend
README's "Operator Support" table doesn't list convolution as in-scope.
Vulkan backend has conv (see `backends/vulkan/runtime/graph/ops/impl/
Convolution.cpp` — hundreds of lines), but WebGPU backend has NOT ported it.

The `et_vk.conv_with_clamp.default` op-name in the failing .pte comes from
`backends/transforms/fuse_conv_with_clamp.py`, a graph pass that fuses
`Conv2d → clamp(0,6)` into the custom op registered in
`backends/vulkan/custom_ops_lib.py`. `VulkanPartitioner` delegates this op
to the Vulkan backend where `VK_REGISTER_OP(et_vk.conv_with_clamp.default,
conv);` handles it. When the WebGPU backend consumes the same VK00
FlatBuffer, the op-name is present in the chain but the WebGPU runtime
has no handler for it.

## Why cognition's `.pte` includes conv ops

`~/git/cognition-models/mobilenet-v2-executorch/export_mobilenet_v2_webgpu.py`
uses `VulkanPartitioner(operator_allowlist=WEBGPU_SUPPORTED_OPS)` with a
LOCAL `WEBGPU_SUPPORTED_OPS` list that speculatively includes:

```python
exir_ops.edge.aten.convolution.default,
exir_ops.edge.et_vk.conv_with_clamp.default,
exir_ops.edge.et_vk.q8ta_conv2d.default,
exir_ops.edge.et_vk.q8ta_conv2d_dw.default,
exir_ops.edge.et_vk.q8ta_conv2d_pw.default,
# ... etc, ~40 entries beyond upstream's list
```

Upstream's ACTUAL `WEBGPU_SUPPORTED_OPS` in
`~/git/executorch/backends/webgpu/test/tester.py` is 11 ops (add, rms_norm,
mul, view_copy, select_copy, sigmoid, squeeze_copy, unsqueeze_copy,
slice_copy, permute_copy, cat) — no conv.

So the cognition export script anticipated a WebGPU allowlist expansion
that has not happened. The .pte is "correct" only if the WebGPU runtime
grows conv support.

## Two paths forward

### Path A: Upstream conv2d + conv_with_clamp WGSL kernels

Real fix. Roughly the shape of an existing multi-file op like `sdpa`
(`sdpa_compute_attn_weights.wgsl` + `sdpa_softmax.wgsl` +
`sdpa_compute_out.wgsl` + registration + C++ dispatch). Estimated scope:

- `conv2d` general case: kernel size, stride, padding, dilation, groups,
  batch → several WGSL variants (im2col-based, direct, tiled). Vulkan's
  `Convolution.cpp` is 800+ lines with 5+ WGSL/GLSL shader files.
- `conv2d_pw` (1×1 pointwise): degenerate case, could share matmul kernel.
- `conv2d_dw` (depthwise, groups==C_in==C_out): specific layout,
  MobileNetV2 uses these in every inverted-residual block.
- `conv_with_clamp` fusion: trivial once conv exists (apply
  `min(max(x,0.0), 6.0)` before write in each variant).
- WGSL vs GLSL differences: no push constants, different buffer binding
  syntax, no image types for weight packing (WebGPU has no 3D storage
  textures per the README) — force buffer-only storage.
- CI: add MobileNetV2 to `backends/webgpu/test/models/`.

This is upstream engineering that should coordinate with the WebGPU
backend team's roadmap. Not a one-session drop-in patch.

**Concrete first steps** for a future contributor:

1. Read `backends/webgpu/runtime/ops/quantized_linear/q4gsw_linear.wgsl`
   + `backends/webgpu/runtime/ops/OperatorRegistry.cpp` to understand
   the shader-string / dispatch idiom.
2. Copy `backends/vulkan/runtime/graph/ops/impl/Convolution.cpp` to
   `backends/webgpu/runtime/ops/conv/` as a starting point; adapt to
   WebGPU's buffer-only storage constraint.
3. Port one WGSL shader per variant (start with `conv_pw` — smallest).
4. Grow `WEBGPU_SUPPORTED_OPS` in `tester.py` incrementally.
5. Add MobileNetV2 to the test suite.

### Path B: Immediate mitigation — align cognition export with reality

Trim `~/git/cognition-models/mobilenet-v2-executorch/export_mobilenet_v2_webgpu.py`'s
`WEBGPU_SUPPORTED_OPS` to what the WebGPU runtime actually implements.
Result: MobileNetV2 conv ops fall back to XNNPACK CPU (via the default
partitioner cascade), while the residual delegated fragment (element-wise
ops, view/permute/cat) runs on WebGPU. The .pte would then LOAD and
FORWARD cleanly.

Trade-off: the `executorch-adopt-webgpu` row would show output, but its
GPU-utilization would be nearly zero — MobileNetV2 is ~99% conv by FLOPs.
The row's perf would be indistinguishable from `executorch-adopt-xnnpack`.
The row's VALUE would be "adopt-mode plumbing works with the WebGPU
delegate in the loop even if it's not doing much" — useful as a scaffold
row while waiting for Path A.

Not implemented here because `~/git/cognition-models/` has peer's
untracked f16 work in adjacent directories (see repo `git status` — e5,
gliner, mobilenet fixtures) and touching the export script without
coordination might collide. If desired, this is a one-line-per-op change:

```diff
- exir_ops.edge.aten.convolution.default,
- exir_ops.edge.et_vk.conv_with_clamp.default,
- exir_ops.edge.et_vk.q8ta_conv2d.default,
- exir_ops.edge.et_vk.q8ta_conv2d_dw.default,
- exir_ops.edge.et_vk.q8ta_conv2d_pw.default,
```

Re-run `python export_mobilenet_v2_webgpu.py` under the ExecuTorch venv
to produce a Path-B-compatible `.pte`.

## Peer boundary

`~/git/executorch/` is on a detached HEAD with peer's uncommitted MLX
scaffold + submodule changes (per memory). Any Path-A engineering must
happen in a separate `git worktree add` off a clean base, not in the
peer's working tree.

## What cognition side already has

- `scripts/executorch-mobilenet-webgpu-loader/mobilenet_webgpu_runner.cpp`
  produces the diagnostic checkpoints + workarounds needed for both paths.
- `scripts/executorch-mobilenet-webgpu-loader/eh_stubs.cpp` prints
  `type_info::name()` + `std::exception::what()` before aborting — this
  is what surfaced the exact error message. Permanent improvement,
  useful for any future ExecuTorch integration debugging.
- `scripts/compose-executorch-mobilenet-webgpu-adopt.sh` composes the
  runner cleanly through wasmos-browser.
- `web/test/executorch-mobilenet-webgpu-adopt.headless.mjs` drives the
  composed artifact through the adopt-mode pipeline.
- Row 14 in `scripts/bench-mobilenetv2-all-runtimes.sh` is wired
  correctly and will start producing output the moment Path A OR Path B
  lands.

## When to remove this doc

When either Path A ships upstream and `~/git/executorch/build-wasi-sdk-
webgpu/` includes the new WGSL kernels, or Path B is applied and the
row starts producing output. At that point flip the SKIP note in the
aggregator header + update the observed snapshot.
