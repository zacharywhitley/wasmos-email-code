# ExecuTorch MobileNetV2 WebGPU delegation - Aug 18 memo is STALE

Supersedes the "STOP + REPORT" verdict in
[`executorch-mobilenet-webgpu-delegation.md`](executorch-mobilenet-webgpu-delegation.md)
(2026-08-18). That memo was correct against the `~/git/executorch/`
checkout the peer session was working on (detached HEAD at
`stable-2023-08-29-12582-g3dd7ccd1d8` = v1.4.0 era, April 2026). It is
wrong against Meta's actual `origin/main` (HEAD `161d9f92b4`,
2026-08-11). Meta upstream landed conv2d for WebGPU **~4 weeks ago**.

## Verdict: PULL, not PUSH

The block is a stale-checkout problem, not a Meta upstream gap. The
tractable action is to bump cognition's ExecuTorch pin past
**`007fc2bbd8`** (2026-07-23, PR
[#21243](https://github.com/pytorch/executorch/pull/21243) "Shared
pipeline + dispatch-grid + vec4-align helpers (op-suite foundation)"
- this commit is the first to add `backends/webgpu/runtime/ops/et_vk_conv2d/`).
No shader authoring required in cognition or in executorch-wasm.

## What ships on origin/main today (relevant to MobileNetV2)

Files added between v1.4.0 and origin/main HEAD:

| Path | LOC | Purpose |
|---|---:|---|
| `backends/webgpu/runtime/ops/et_vk_conv2d/Conv2d.cpp` | 469 | fp32 conv2d + conv_transpose2d dispatcher, routes to vec4/gemm shaders |
| `.../et_vk_conv2d/conv2d.wgsl` | 81 | direct conv2d (scalar fallback) |
| `.../et_vk_conv2d/conv2d_vec4.wgsl` | 98 | vec4-aligned direct conv2d |
| `.../et_vk_conv2d/conv2d_gemm.wgsl` | 116 | im2col-tiled GEMM (groups=1 path, 1.1-2.4x faster per PR #20873) |
| `.../et_vk_conv2d/conv_transpose2d.wgsl` | ~100 | transposed conv2d (same registration, folds via `transposed` arg) |
| `.../conv1d_dw/` (Conv1dDW.cpp + 3 wgsl) | ~400 | depthwise conv1d |
| `.../conv_with_clamp/ConvWithClamp.cpp` | ~150 | fused conv + hardtanh (ReLU6 folding) |
| `.../q8ta_conv2d/Q8taConv2d.cpp` + siblings | ~800 | int8 quantized conv2d (general/dw/pw/transposed) |
| `.../batch_norm/BatchNorm.cpp` | ~100 | batch norm (usually folded into conv but registered) |
| `.../avg_pool2d/AvgPool2d.cpp` | ~150 | avg pool (MobileNetV2 tail) |

`backends/webgpu/test/tester.py:WEBGPU_SUPPORTED_OPS` on origin/main
already contains `aten.convolution.default`,
`et_vk.conv_with_clamp.default`, `aten.hardtanh.default`,
`aten.avg_pool2d.default`, and the four q8ta_conv2d variants.

Grand total of net-new conv shader / dispatch code on origin/main:
**~2400 LOC C++ + WGSL** - almost exactly the "Path A / ~2000 LOC" the
Aug 18 memo estimated, but *already merged upstream*.

The Aug 18 memo's Path A/B refutation stands as an architectural note
(the runtime is buffer-only, so texture-storage would have been the
"wrong" port). But irrelevant now - Meta chose Path B (buffer storage)
and shipped it.

## Smallest scope tractable in one session

Two options, both feasible:

1. **Fixture-first win, no ExecuTorch bump** (~30 min, real deliverable):
   Widen `_WEBGPU_SUPPORTED_OPS` in
   `~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/export_webgpu_model.py`
   to include `aten.linear.default`, `aten.mm.default`,
   `aten.bmm.default`, `aten.mean.dim`, `aten.sigmoid.default` (all
   registered on v1.4.0 today), and add a
   `pure_mlp_smoke.pte` fixture with a Linear+sigmoid+mean chain. This
   demonstrates WebGPU delegation of a matmul-shaped compute path
   end-to-end without any upstream bump. Zero risk.

2. **The real unblock** (~half day, single session, higher risk):
   `cd ~/git/executorch && git checkout origin/main`; rebuild
   `build-wasi-sdk-webgpu/`; refresh cognition's export script to
   include `aten.convolution.default`; export
   `mobilenet_v2_webgpu.pte`; verify `VulkanBackend` delegate presence.
   Risk: the ExecuTorch runtime ABI (or VulkanPartitioner Python API)
   may have shifted between v1.4.0 and origin/main; the local
   patches under `~/git/executorch-wasm/patches/` may not apply cleanly.
   If either breaks, budget a second session to either land the API
   shim or wait for v1.5.0 to cut a stable pin.

## Userspace / extension-point path (not worth pursuing anymore)

`WEBGPU_REGISTER_OP` is a C++ static-initializer macro
(`backends/webgpu/runtime/ops/OperatorRegistry.h:45`). There is no
Python-side op registration. Adding a custom op requires touching the
ExecuTorch tree. But since Meta already landed conv2d, this was moot
even before we learned that.

The 1x1-pointwise-conv-to-matmul rewrite pass I considered as a
partial-partition workaround (rewrite `aten.convolution.default` with
`kernel_size==1, stride==1, padding==0, groups==1` to
`view + aten.linear.default + view`, running as an
`ExportPass` before `to_edge_transform_and_lower`) is also moot -
same reason. It would have unblocked ~75% of MobileNetV2 FLOPs
against a v1.4.0-frozen ExecuTorch. Keep the idea filed in case we
ever need it against a downlevel ExecuTorch pin.

## What to write down (memory-file diffs)

- `executorch_target.md`: replace the "WebGPU op-coverage gate"
  bullet with "ExecuTorch pin bump gate": to unblock MobileNetV2
  WebGPU, cognition needs to move past `007fc2bbd8`. Note that
  v1.4.0 (April 2026) is the last release tag; no v1.5.0 yet, so a
  pin bump means either `origin/main` HEAD or waiting for v1.5.0.
- Same file: correct the Aug 18 conclusion "multi-week upstream
  shader work" - Meta shipped it as ~2400 LOC across ~15 files
  landed Jul 23 - Aug 10.
- `executorch-mobilenet-webgpu-delegation.md` (the Aug 18 memo):
  add a top-banner "SUPERSEDED - see 2026-08-19 rescope" pointer.

## Follow-up questions I did not answer

1. Does executorch-wasm's `patches/apply.sh` still cleanly apply
   against origin/main? Would need to attempt the checkout switch.
2. Has the Vulkan `VK00` FlatBuffer schema (which the WebGPU
   runtime consumes) had a schema-breaking bump between v1.4.0 and
   origin/main? If yes, exported `.pte` files from a v1.4.0 venv
   would silently fail against the origin/main runtime and vice
   versa.
3. What's the state of `origin/main`'s ExecuTorch Rust FFI surface
   (`crates/executorch/`)? cognition's crate bindings may need a
   refresh.
4. Is there an announced v1.5.0 release date? If it's <2 weeks out,
   waiting for the tag is safer than pinning to a moving HEAD.
