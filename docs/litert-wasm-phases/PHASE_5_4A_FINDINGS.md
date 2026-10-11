# Phase 5.4a Findings — LiteRT WebGPU delegate upstream surface probe

Phase 5.4a is the LiteRT-upstream half of the 5.4 WebGPU-pathway
investigation. Peer agents cover 5.4b (cognition-side
`browser:webgpu@0.8.0` wiring) and 5.4c (executorch-wasm WebGPU
pathway reference). This doc answers: *does LiteRT itself have a
WebGPU delegate we can activate under wasi-sdk, and if so, what
would it take?* All work is read-only against `~/git/LiteRT/` at
`f6745779`. No LiteRT, cognition, or executorch-wasm sources were
modified.

---

## Executive summary

**Yes — LiteRT ships a first-class WebGPU delegate in-tree**, named
`ml_drift_delegate`, roughly 15 kLOC of C++ under
`~/git/LiteRT/ml_drift_delegate/`. Prebuilt `libLiteRtWebGpuAccelerator.{so,dll}`
binaries ship for Linux x86_64/arm64, Android arm64/x86_64, and Windows
x86_64 (see `~/git/LiteRT/litert/prebuilt/*/libLiteRtWebGpuAccelerator.*`).
The C API is stable: `LiteRtDeleteMlDriftWebGpuDelegate(TfLiteDelegate*)`
plus the `MlDriftWebGpuDelegateDefaultOptions{,Ptr}()` /
`CreateMlDriftWebGpuDelegate()` C++ constructors, discovered at
runtime through `LiteRtAcceleratorImpl` in
`litert/runtime/accelerators/gpu/ml_drift_webgpu_accelerator.cc`.

**But the delegate is unshippable under wasi-sdk in its current
shape**, for three orthogonal reasons that compound:

1. **Ml Drift is not open source.** The delegate `#include`s
   ~20 headers from `@ml_drift//ml_drift/{common,webgpu}/*`; that
   Bazel external's `http_archive` in `~/git/LiteRT/WORKSPACE:390-396`
   has NO `urls` field — it's populated internally at Google via
   copybara. No public tarball, no visible source in the tree, not
   on GitHub. This is a hard blocker for componentizing.
2. **Bazel-only build.** All `ml_drift_delegate/**` targets are
   Bazel `cc_library`s; there are zero CMake references to `ml_drift`
   or WebGPU in `litert/CMakeLists.txt`, `cmake_build_c_api/`, or
   `cmake_build_wasi_sdk/`. Our entire Phase 3+ toolchain lives on
   the CMake path.
3. **Native Dawn + Emscripten only.** The two wasm-relevant code
   paths in `delegate_webgpu.cc` are `#ifdef __EMSCRIPTEN__` (uses
   `emscripten_webgpu_get_device()` — Emscripten JS interop) and
   the native default (uses Dawn C++ types `wgpu::Device`,
   `wgpu::AdapterInfo`, `wgpu::DawnCacheDeviceDescriptor`, and the
   `dawn/dawn_proc.h` proc table). No wasi-sdk arm exists; the
   `//tools/cc_target_os:emscripten` Bazel `select()` in the BUILD
   file is the sole wasm selector.

Shortest-path options in preference order:

- **Preferred**: Extend the existing cognition-side native embedder
  seam (5.4b) so `litert-runtime-native` links the prebuilt
  `libLiteRtWebGpuAccelerator.dylib`/`.so` and maps its WGPU device
  handle into `browser:webgpu@0.8.0` at the wasm boundary. This is
  the "map, don't componentize" arm of the Phase 1 v0.2 decision,
  and it works because the WebGPU delegate is already load-bearing
  on the native side — the wasm satisfier stays variant-agnostic
  and no new wasi patches are needed.
- **Blocked**: Componentizing the delegate under wasi-sdk would
  require Google to open-source ml-drift AND porting Dawn (or a
  wgpu-native shim) to wasi-sdk. The executorch-wasm peer's patch
  0011 (`webgpu-cmake-wasi-dawn-shim.patch`, called out in
  `PHASE_3B_FINDINGS.md:68`) is the analog experiment, and per that
  finding it hasn't been productionized on the ExecuTorch side
  either.
- **Defer**: If 5.4c reports that ExecuTorch's WebGPU pathway is
  further along, treat 5.4 as ExecuTorch-first and let LiteRT's
  ml-drift arm land after ml-drift itself is either open-sourced or
  replaced with an in-tree WebGPU compute-shader implementation.

---

## Upstream surface catalog

### Directory tree

`~/git/LiteRT/ml_drift_delegate/` (top-level, sibling to `litert/`):

```
ml_drift_delegate/
├── delegate/                      # C++ delegate impl (14,975 LOC total)
│   ├── delegate_webgpu.{cc,h}     # WebGPU delegate entrypoint (783 + 66 LOC)
│   ├── gpu_backend_webgpu.{cc,h}  # WebGPU backend (723 LOC)
│   ├── gpu_backend_webgpu_litert.{cc,h}
│   ├── gpu_backend_webgpu_litert_extweights.cc
│   ├── gpu_backend_webgpu_litert_runtimecapi.cc
│   ├── buffer_handler_webgpu.{cc,h}   # Buffer lock/unlock/create (329 LOC)
│   ├── delegate_kernel.{cc,h}     # Common kernel (has `#ifdef __EMSCRIPTEN__` branches)
│   ├── delegate_options.h         # Includes `<webgpu/webgpu_cpp.h>` directly
│   ├── cache/webgpu_pipeline_cache.{cc,h,fbs}
│   ├── shared_memory_manager/shared_memory_manager_webgpu{,_litert}.{cc,h}
│   ├── composite/                 # Op-composition ir + custom parsers
│   ├── serialization_program_cache/
│   ├── serialization_weight_cache/
│   ├── (siblings: buffer_handler_{metal,opencl,vulkan}, delegate_{metal,opencl,vulkan,opengl})
│   └── BUILD
├── tflite/                        # LiteRT/TFLite model-builder glue
│   ├── model_builder.{cc,h}
│   ├── ir_model_builder{,_helper}.{cc,h}
│   ├── operation_parser.{cc,h}
│   ├── convert/                   # per-op converters
│   ├── support/
│   └── BUILD
└── (no CMakeLists.txt anywhere — Bazel-only)
```

### Runtime accelerator wiring

`~/git/LiteRT/litert/runtime/accelerators/gpu/`:

- `ml_drift_webgpu_accelerator.cc:34-174` — the `GpuWebGpuAccelerator`
  class + `extern "C" LiteRtAcceleratorImpl` discovery symbol.
  Registers into the `LiteRtAcceleratorDef` v1 vtable
  (`get_name = "GPU WebGPU"`, `create_delegate` wired to
  `litert::ml_drift::CreateMlDriftWebGpuDelegate`, buffer handlers
  wired to `LiteRt{Create,Destroy,Lock,Unlock,Clear,Import}WebGpuMemory`).
- `ml_drift_webgpu_accelerator.cc:145-156` — the seven
  `LiteRtTensorBufferType` arms this delegate advertises:
  `WebGpuBuffer`, `WebGpuBufferFp16`, `WebGpuTexture`,
  `WebGpuTextureFp16`, `WebGpuImageBuffer`,
  `WebGpuImageBufferFp16`, `WebGpuBufferPacked`.
- `gpu_registry.cc:54,62,67` — dlsym lookup path for
  `libLiteRtWebGpuAccelerator.{so,dylib,dll}` (per-platform lookup).
- `BUILD:174,224,234,243,258` — Bazel targets for the shared-lib
  build (`libLiteRtWebGpuAccelerator.so` / `.dylib` / `.dll`).

### Public C headers (LiteRT-side)

- `litert/c/litert_webgpu_types.h` — `LiteRtWGPUBuffer` opaque
  handle typedef, guarded on `LITERT_HAS_WEBGPU_SUPPORT`.
- `litert/c/litert_tensor_buffer_types.h:46-47` —
  `LiteRtWebGpuBufferDeallocator`,
  `LiteRtWebGpuTextureDeallocator` callback typedefs.
- `litert/c/litert_tensor_buffer.h:238,254` +
  `litert/c/litert_tensor_buffer.cc:381,402` — Create/import
  WebGPU-backed tensor buffers from client-supplied WGPU handles.
- `litert/c/litert_environment_options.h:39-40,53,56,75` —
  `LiteRtEnvOptionTag` arms that carry WebGPU state across the
  LiteRT environment boundary:
  - `kLiteRtEnvOptionTagWebGpuDevice = 8` — client-supplied
    `WGPUDevice` handle (int carrying `WGPUDevice*`).
  - `kLiteRtEnvOptionTagWebGpuQueue = 9` — client-supplied
    `WGPUQueue` handle.
  - `kLiteRtEnvOptionTagWebGpuInstance = 19` — shared
    `WGPUInstance` (for shared-library instance singleton, since
    "shared libraries [must] not create their own instances").
  - `kLiteRtEnvOptionTagWebGpuProcs = 20` — DEPRECATED; Dawn
    proc-table pointer.
  - `kLiteRtEnvOptionTagWebGpuFlushCallback = 29` — sync-readback
    flush hook for Dawn Wire.
- `litert/c/internal/litert_runtime_c_api.h:503,511` — internal
  proxy C ABI mirroring the above tensor-buffer entrypoints.
- `litert/cc/internal/litert_runtime_proxy.h:876,892` — C++ proxy
  wrappers.
- `litert/c/windows_exported_symbols.def:19` — comment referencing
  `libLiteRtWebGpuAccelerator.dll` symbol export mode.

### ML-Drift delegate C++ API (public)

`ml_drift_delegate/delegate/delegate_webgpu.h`:

```
extern "C" void LiteRtDeleteMlDriftWebGpuDelegate(TfLiteDelegate* delegate);

namespace litert::ml_drift {
MlDriftDelegateOptionsPtr MlDriftWebGpuDelegateDefaultOptionsPtr();
TfLiteDelegatePtr CreateMlDriftWebGpuDelegate(
    MlDriftDelegateOptionsPtr options, LiteRtEnvironment env);
}  // namespace litert::ml_drift
```

Only one true C-linkage function (`LiteRtDeleteMlDriftWebGpuDelegate`).
Everything else is C++ (`MlDriftDelegateOptionsPtr` is a
`std::unique_ptr<...>`, `TfLiteDelegatePtr` is a `unique_ptr` alias),
so a Rust-side FFI has to either link the C++ TU directly or hop
through a `cxx`-style bridge — same story as the rest of LiteRT's
compiled-model APIs.

### Related demos in-tree

- `tensor/wasm/demo/segmentation_webgpu_demo.html` +
  `tensor/wasm/demo/segmentation_webgpu_wasm.cc` — Emscripten-target
  browser demo that drives the delegate via `emscripten_webgpu_get_device()`.
- `tensor/examples/segmentation/segmentation_example_webgpu.cc` —
  native example.
- `tensor/examples/gemma3/mldrift_main.cc` — Gemma-3 native example
  using ml-drift.
- `litert/cc/litert_compiled_model_webgpu_test.cc` — C++ compiled-
  model API test that pins WebGPU device/queue via the
  `LiteRtEnvOption` arms.

---

## ml-drift status

**Present as a Bazel external, source not distributed.**

`~/git/LiteRT/WORKSPACE:389-396`:

```
# ML Drift -----------------------------------------------------------
http_archive(
    name = "ml_drift",
    repo_mapping = {
        "@fp16": "@FP16",
    },
    strip_prefix = "ml-drift-main",
)
```

Note the missing `urls` / `url` field — every other `http_archive`
in the same WORKSPACE has one. This `http_archive()` is a shell that
Bazel expects a `--override_repository=ml_drift=/path/to/ml-drift`
to satisfy (or a copybara-populated stanza at Google-internal
release time). No public tarball URL is visible anywhere in the
tree; no `git clone`-able upstream is referenced.

The delegate depends on the following `@ml_drift` targets (from
`ml_drift_delegate/delegate/BUILD` `delegate_webgpu` rule at line
765-836):

- `@ml_drift//ml_drift/common:precision`
- `@ml_drift//ml_drift/common:status`
- `@ml_drift//ml_drift/webgpu:environment`
- `@ml_drift//ml_drift/webgpu:execution_environment`
- `@ml_drift//ml_drift/webgpu:instance`
- `@ml_drift//ml_drift/webgpu:webgpu_headers`
- `@ml_drift//ml_drift/webgpu:buffer`
- `@ml_drift//ml_drift/webgpu:converter`
- `@ml_drift//ml_drift/webgpu:inference_context`
- `@ml_drift//ml_drift/webgpu:memory_manager`
- `@ml_drift//ml_drift/webgpu:spatial_tensor`
- `@ml_drift//ml_drift/webgpu:webgpu_api_util`
- `@ml_drift//ml_drift/webgpu:webgpu_weights_manager`

`ml_drift/webgpu/` provides the compute-shader library that
actually generates WGSL, packs tensors, and runs the pipeline.
`ml_drift_delegate` is a thin adapter that lifts a TFLite graph
into ml-drift's IR + backend. Without the ml-drift tarball this
is roughly a stub of a delegate that can't compile at all.

**CMake wiring**: none. Grep for `ml_drift`/`ml-drift`/`WEBGPU`
across `~/git/LiteRT/litert/CMakeLists.txt`,
`~/git/LiteRT/cmake_build_c_api/`, and
`~/git/LiteRT/cmake_build_wasi_sdk/` returns zero hits (the only
"dawn" strings in the CMake tree are false positives inside
TF-source test data). The wasi-sdk build cannot pick up the
delegate today even if ml-drift were available, without material
new CMake authoring.

**Optionality**: at the Bazel level, `ml_drift_delegate` +
`libLiteRtWebGpuAccelerator.so` are opt-in — the base LiteRT
compiled-model surface builds without it, and the accelerator is
dlsym'd at runtime from the shared lib. So this is a clean seam.

---

## C API surface a satisfier would need to call

If we go the "componentize" route (blocked, but for completeness),
a wasm-side satisfier or a wasi-sdk-built `ml_drift_delegate`
component would need to speak:

**To construct the delegate:**
- `litert::ml_drift::MlDriftWebGpuDelegateDefaultOptionsPtr()` —
  returns C++ `unique_ptr<MlDriftDelegateOptions>`.
- `litert::ml_drift::CreateMlDriftWebGpuDelegate(options, env)` —
  returns C++ `unique_ptr<TfLiteDelegate, Deleter>`.
- Optional: set `options->weight_loader` for external-weight
  loading; set `options->enable_constant_tensors_sharing = true`
  when `weight_loader` is non-null.
- `LiteRtDeleteMlDriftWebGpuDelegate(TfLiteDelegate*)` — pure-C tear-down.

**To attach a client-supplied WebGPU device:** register
`LiteRtEnvOption`s with these tags on the `LiteRtEnvironment`
(`litert/c/litert_environment.cc:82-84`):
- `kLiteRtEnvOptionTagWebGpuDevice` — `LiteRtAny{int_value =
  reinterpret_cast<intptr_t>(wgpu_device)}`.
- `kLiteRtEnvOptionTagWebGpuQueue`.
- `kLiteRtEnvOptionTagWebGpuFlushCallback` — sync-readback flush hook.
- `kLiteRtEnvOptionTagWebGpuInstance` — for shared-library instance sharing.

**To lift tensors:**
- `LiteRtCreateTensorBufferFromWebGpuBuffer(...)`
  (`litert/c/litert_tensor_buffer.h:238`).
- `LiteRtCreateTensorBufferFromWebGpuTexture(...)` (:254).
- `LiteRt{Create,Destroy,Lock,Unlock,Clear,Import}WebGpuMemory` —
  advertised through `LiteRtAcceleratorImpl.buffer_handlers` at
  `ml_drift_webgpu_accelerator.cc:137-142`.

**What's advertised in `LiteRtAcceleratorImpl` v1**
(`ml_drift_webgpu_accelerator.cc:121-157`):
- 7 supported `LiteRtTensorBufferType` arms (Buffer, BufferFp16,
  Texture, TextureFp16, ImageBuffer, ImageBufferFp16, BufferPacked).
- Device tag = `kLiteRtEnvOptionTagWebGpuDevice`, queue tag =
  `kLiteRtEnvOptionTagWebGpuQueue`.
- `is_tflite_delegate_responsible_for_jit_compilation = true` —
  ml-drift compiles WGSL at delegate-modify time, not lazily.

---

## Dependency chain

### Direct #includes in the WebGPU delegate TUs

From `grep '^#include' ml_drift_delegate/delegate/{delegate,gpu_backend,buffer_handler}_webgpu.cc`:

- `@ml_drift`: `ml_drift/common/{precision,status,data_type,gpu_info,gpu_model,gpu_model_builder,model,util}.h` +
  `ml_drift/common/task/{buffer_desc,gpu_tensor,profiling_info,tensor_desc}.h` +
  `ml_drift/webgpu/{environment,execution_environment,instance,buffer,converter,inference_context,memory_manager,spatial_tensor,webgpu_api_util,webgpu_headers,webgpu_weights_manager}.h`.
- `@dawn`: `<webgpu/webgpu.h>` (C header, wrapped by IWYU export) and
  `"dawn/dawn_proc.h"` (proc-table pointer type, only under
  `!__EMSCRIPTEN__ && ML_DRIFT_USE_DAWN_PROC`).
- `@com_google_absl`: `absl/{status,strings,synchronization,types/span,container/flat_hash_{map,set},log,base,cleanup}` — heavy usage.
- `@farmhash_archive`: `farmhash.h` (pipeline-cache key hashing).
- `//litert/c[/internal]`: `litert_{any,common,environment_options,logging,runtime_context}.h`.
- `//tflite`: `builtin_ops.h`, `c/c_api_types.h`, `core/c/common.h`.
- `//weight_loader`: `external_weight_loader_litert.h` (for external-weight arm).

### Dawn dependency shape

`~/git/LiteRT/third_party/dawn/workspace.bzl` fetches
`https://github.com/google/dawn/archive/v20260720.160313.tar.gz`
(open source, BSD-3-Clause). BUILD is at
`~/git/LiteRT/third_party/dawn/dawn.BUILD`. The delegate uses these
Dawn targets under different Bazel `select()` arms
(`ml_drift_delegate/delegate/BUILD:822-834`):

- `//tools/cc_target_os:emscripten` → no Dawn deps (uses
  Emscripten's `emscripten_webgpu_get_device()` which returns a
  browser-backed `WGPUDevice`).
- `//litert:litert_runtime_link_mode_dynamic` → `@dawn//:dawn_headers`
  only (dlsym'd at runtime).
- `@ml_drift//ml_drift/webgpu:ml_drift_use_dawn_proc` →
  `@dawn//:dawn_headers` + `@dawn//:libdawn_proc` (proc-table
  indirection, used when the client supplies its own procs).
- default → `@dawn//:dawn_headers` + `@dawn//:webgpu_dawn` (full
  static Dawn).

`buffer_handler_webgpu.cc:41,43` also does the belt-and-braces
`<webgpu/webgpu.h>` include ("IWYU pragma: export").

### wasi-sdk compilability

- ml-drift source: **not available**. Blocker #1.
- Dawn under wasi-sdk: **not attempted upstream**. Dawn is authored
  around native GPU backends (Metal / D3D12 / Vulkan) and browser
  JS-shim. There is no wasi-sdk arm; even the `__EMSCRIPTEN__` arm
  assumes Emscripten's JS runtime. The executorch-wasm peer's
  patch 0011 (`webgpu-cmake-wasi-dawn-shim.patch`, referenced from
  `PHASE_3B_FINDINGS.md:68`) is the only known probe of Dawn under
  wasi-sdk, and per that finding it "hasn't been productionized".
- Emscripten branch: irrelevant to us — cognition + litert-wasm
  are wasi-sdk-only per Phase 3b's `wasmos > jco` decision.
- LiteRT's own `absl` / `farmhash` / `tflite/*` deps already build
  under wasi-sdk (Phase 3b/3c/4.5 proved this for the XNNPACK arm).
  So the LiteRT-side #includes are portable; only `@ml_drift` and
  `@dawn` are the wasi-sdk-hostile pieces.

---

## Componentization sketch

If ml-drift were open-sourced tomorrow and we wanted to build the
delegate under wasi-sdk as a component that imports
`browser:webgpu@0.8.0`, the shape would be:

**Wasm side** (call it `ml-drift-delegate-component`, analog of
cognition's `tvm-runtime-component` at
`~/git/cognition/crates/tvm-runtime-component/`):

- WIT world: `world ml-drift-delegate { import
  browser:webgpu/gpu@0.9.0; import browser:webgpu/types@0.9.0;
  export ...delegate-construction API... }`.
- The wasm module would #include `<webgpu/webgpu.h>` (Dawn's C
  header) and link against a wasi-sdk-built shim (or emitted-by-
  wit-bindgen C stubs) that translates each `wgpu*()` call into
  a `browser:webgpu` WIT call. Same posture as
  `tvm-runtime-component/vendor/tvm-rt-wasm/`'s WebGPU shim.
- The 86 `wgpu::*` / `WGPU*` call sites (grep count across
  `ml_drift_delegate/delegate/`) map to specific WIT resources
  under `browser:webgpu@0.8.0`:
  - `WGPUDevice` → `resource device` (webgpu.wit:491).
  - `WGPUQueue` → returned by `device.get-queue` (implied by
    `create-buffer`/`submit` calls).
  - `WGPUBuffer` → `resource buffer` (:947).
  - `WGPUCommandEncoder` → `resource command-encoder` (:820).
  - `WGPUShaderModule` → `resource shader-module` (:673).
  - `WGPUComputePipeline` → `resource compute-pipeline` (:1581).
  - `WGPUBindGroup` / `WGPUBindGroupLayout` /
    `WGPUPipelineLayout` → resources at :1312, :1278, :767.
  - `WGPUQuerySet` (for benchmarking) → `resource query-set` (:1639).
- **Surface fit**: v0.8's late additions cover the ExecuTorch-driven
  needs (compute pipelines, batched-async pipeline creation,
  adapter/device introspection, query sets) — that matches the
  ml-drift delegate's needs 1:1. No gaps identified from the
  #include set alone; a real port would surface any residuals.
- **What ml-drift itself calls beyond `webgpu.h`**: `wgpu::AdapterInfo`,
  `wgpu::DawnCacheDeviceDescriptor` (with `SetDawnLoadCacheDataCallback`
  / `SetDawnStoreCacheDataCallback`), `dawnProcSetProcs()` — these are
  Dawn-C++ / Dawn-internal, NOT standard WebGPU. Would need to be
  either stubbed out or replaced with the corresponding standard-WebGPU
  path (e.g. an app-side pipeline cache instead of Dawn's).

**Native side** (already exists, path 5.4b): the native embedder
answers `browser:webgpu@0.8.0` from a real `wgpu`-native /
platform-Dawn implementation; that's the same seam TVM's
runtime-component uses today (see cognition commit `bcfc25b
refactor(adopt/webgpu): retrofit router slot table for
browser:webgpu@0.8.0`).

**Alternative wasi-sdk-side shape**: skip Dawn entirely and let
ml-drift's WGSL generation feed directly through
`browser:webgpu` (i.e. treat WGSL text as the interchange). The
delegate's `webgpu_api_util` / `execution_environment` layer
looks structured for this — it takes `wgpu::Device` at construction
and does all shader assembly on top. This is the more elegant
route if we ever get here.

---

## Verdict

**5.4 is not shippable via a LiteRT-native WebGPU delegate on the
short horizon.** The ml_drift_delegate + ml-drift-source hard
blocker means we can't componentize; the native-map path via the
prebuilt shared lib is viable but requires the embedder-side
plumbing that 5.4b owns (and even there we're consuming the
Bazel-built prebuilt for arm64/x86_64 Linux/Windows/Android — not
macOS, notably; no `libLiteRtWebGpuAccelerator.dylib` in
`~/git/LiteRT/litert/prebuilt/`). If macOS matters we would need
to build the shared lib ourselves via Bazel and bundle it, which
reintroduces the load-bearing "Bazel-only" decision LiteRT-wasm
was set up to sidestep.

**Recommended path forward** (in order of preference):

1. **Defer to 5.4c's ExecuTorch findings.** If ExecuTorch has a
   real, upstream, non-Bazel WebGPU delegate path with WGSL emit,
   ship that first; it's the pragmatic Rocm-scale delegate for
   Milestone-15's WebGPU story.
2. **If LiteRT WebGPU is required in the same window**: land a
   *native-only* `delegate::ml-drift` arm — cognition's
   `litert-runtime-native` links prebuilt
   `libLiteRtWebGpuAccelerator.{so,dll}` (or builds it via Bazel
   for macOS), maps its `WGPUDevice`/`WGPUQueue` handles into the
   embedder-owned `browser:webgpu@0.8.0` implementation, and
   returns `kLiteRtStatusUnsupportedOperation` from the wasi-p2
   satisfier when the embedder is not native-linked. Wasm side
   stays variant-agnostic — no new WIT imports at either satisfier
   layer, no new wasi-sdk patches, no ml-drift dependency at wasm
   compile time.
3. **Long-term (Phase 8+ or Milestone-16 kickoff)**: if
   Google open-sources ml-drift (or if we can extract just the
   `ml_drift/webgpu/*` layer under a compatible license) AND we
   commit to authoring a `browser:webgpu@0.8.0`-flavored shader
   dispatch shim under wasi-sdk, componentize on the
   `tvm-runtime-component` template. This is a multi-phase effort,
   not a Phase 5.4 lift.

**Concretely for Phase 5.4 close-out**: mark the "componentize
`ml_drift_delegate`" arm of the Phase 1 v0.2 decision
(`docs/PHASE_1_FINDINGS.md:86-104`) as **BLOCKED — ml-drift source
not distributed**, and pivot the WebGPU story to the "map at the
native embedder" arm, which reuses the exact seam TVM's runtime
component landed against `browser:webgpu@0.8.0` in cognition's
recent `feat(tvm-runtime-component): update WIT world to
browser:webgpu@0.8.0` commit chain.

---

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| litert-wasm | HEAD after 5.4a doc commit | Doc only. No code change. |
| LiteRT | HEAD `f6745779` (unchanged) | Read-only probe. `ml_drift_delegate/` present in-tree; `@ml_drift` external not populated. |
| cognition | not touched | 5.4b owns cognition-side. Referenced commits: `bcfc25b`, `bae177b`. |
| executorch-wasm | not touched | 5.4c owns. Reference to peer patch 0011 taken from this repo's `PHASE_3B_FINDINGS.md:68`. |

## Cross-refs

- Phase 1 v0.2 decision (componentize vs map): `docs/PHASE_1_FINDINGS.md:78-104`.
- Prior Dawn-under-wasi note: `docs/PHASE_3B_FINDINGS.md:68`.
- Prior "GPU/ml-drift arm via browser:webgpu" queue entry:
  `docs/PHASE_4_5_FINDINGS.md:359-363`, `docs/PHASE_5_1_FINDINGS.md:284-286`,
  `docs/PHASE_5_3_FINDINGS.md:237`.
- Cognition WIT surface: `~/git/cognition/wit-packages/browser-webgpu/wit/webgpu.wit`
  (1713 LOC, `package browser:webgpu@0.8.0;`).
- LiteRT ml-drift delegate: `~/git/LiteRT/ml_drift_delegate/delegate/delegate_webgpu.{cc,h}`.
- LiteRT accelerator wiring: `~/git/LiteRT/litert/runtime/accelerators/gpu/ml_drift_webgpu_accelerator.cc`.
- Prebuilt shared libs: `~/git/LiteRT/litert/prebuilt/{linux_x86_64,linux_arm64,windows_x86_64,android_arm64,android_x86_64}/libLiteRtWebGpuAccelerator.{so,dll}`.
