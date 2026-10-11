# LiteRT WebGPU delegate — dispatch design (E.6)

Design decisions for wiring `WebGpuKernelInvoke` in
`webgpu_delegate.cc`, which currently returns `kTfLiteError` with
a `TODO(E.6)` marker.  Grounded in the current delegate + FFI +
WGSL codegen state — the compile-half is live; only the dispatch
side is missing.  Referenced from
[[docs/multi-session-roadmap-2026-09-22.md]] §3 Phase A.

## Terminology

- **Node** — one TFLite operator instance in the model graph
  (e.g., `Add`, `Relu`).
- **Subgraph** — the set of consecutive supported nodes the
  delegate claims via `ReplaceNodeSubsetsWithDelegateKernels`.
  All nodes in a subgraph share one `WebGpuKernelState`.
- **Kernel** — LiteRT's word for the delegate's per-subgraph
  callback bundle (`Init`/`Prepare`/`Invoke`/`Free`).  One TFLite
  kernel represents one whole subgraph even though the subgraph
  may contain N nodes.
- **WebGPU pipeline** — compiled WGSL module + entry point,
  ready for `computePassEncoder.setPipeline`.  One per node in
  the subgraph.


## 1. WebGPU device / context ownership

**Decision: lazy singleton on the parent `WebGpuDelegateState`.**

The delegate's C++ code compiles behind a `webgpu.h` include that
resolves differently in two contexts:

- **Native build** (linked into `litert-runtime-native`) — the
  header is Dawn's native webgpu.h; the runtime creates a
  hardware WebGPU device.
- **Wasm build** (staticlib linked into a `wasm32-wasip2`
  component) — the header is `wasi-dawn-shim/include/webgpu/
  webgpu.h`; each call routes through the browser-side
  `browser:webgpu@0.9.0` WIT surface.

In both cases the WebGPU C API is the same.  The delegate never
sees the difference.

**Lazy singleton pattern:**

    WebGpuDelegateState {
        // ... existing fields ...
        WGPUDevice device;         // NULL until first Prepare
        WGPUQueue queue;           // == device.queue when non-NULL
        WGPUAdapter adapter;       // retained for feature queries
    }

On the first `WebGpuKernelPrepare` call, if
`ks->parent->device == NULL`:
1. `wgpuCreateInstance(NULL)` → instance.
2. `wgpuInstanceRequestAdapter(instance, &opts, &cb)` — async;
   spin-wait via `wgpuInstanceProcessEvents` until callback fires.
3. `wgpuAdapterRequestDevice(adapter, NULL, &cb)` — same shape.
4. `wgpuDeviceGetQueue(device)` — sync.

Cache all three on `WebGpuDelegateState`; the delegate outlives
individual kernels so subsequent subgraphs reuse.  `Delete`
tears down in reverse order.

**Rejected: global-static device.**  Would break test isolation
and prevent per-model precision (fp16 vs fp32) selection.

**Rejected: caller-supplied device.**  LiteRT's C API doesn't
have a slot for it, and threading a `WGPUDevice*` through
`TfLiteGpuWebGpuDelegateOptions` would be a breaking ABI change
against the upstream shape.


## 2. Tensor buffer lifecycle

**Decision: allocate at kernel Prepare (once), reuse across
Invokes, copy input bytes in and output bytes out per-Invoke.**

TFLite invariants that constrain this:
- Tensor `data.raw` pointers may change between Invokes when
  LiteRT re-plans memory.  But for delegate-owned tensor
  storage, LiteRT keeps the pointer stable across Invokes.
- Tensor shapes are fixed at model load (no dynamic shapes in
  MobileNetV2 or the initial elligibility set).
- Tensor buffer bytes are read/written host-side by other
  (non-delegate) kernels — the delegate must synchronize.

**Concrete allocation strategy:**

At `WebGpuKernelPrepare`, walk each node's `TfLiteNode.inputs`
and `TfLiteNode.outputs` (from the subgraph's `nodes_to_replace`
list).  For each unique tensor index:
1. Read `TfLiteTensor.bytes` (size in bytes).
2. `wgpuDeviceCreateBuffer` with `usage = STORAGE |
   COPY_SRC | COPY_DST`.  Non-mappable — inputs are staged via
   `queue.writeBuffer`, outputs via `readback buffer +
   mapAsync`.
3. Store the `(tensor_index → WGPUBuffer)` pair on the kernel
   state.

Per-Invoke (implemented in §3 Phase C):
1. **Inputs** — for each input tensor, if it's not
   delegate-owned (i.e., the previous op was a non-delegate
   CPU kernel), copy `tensor->data.raw` (`bytes` bytes) into
   its WebGPU buffer via `queue.writeBuffer`.
2. **Outputs** — after dispatch, for each output tensor that
   feeds a non-delegate op, allocate a mappable readback
   buffer, `command_encoder.copyBufferToBuffer` from the
   compute buffer into the readback, submit, `mapAsync`,
   memcpy into `tensor->data.raw`.

**Optimization deferred to §3 Phase E:** dirty tracking.  Skip
the input `queue.writeBuffer` if the tensor's contents haven't
changed since the last Invoke (all inputs originating from
delegate-owned tensors in the same subgraph).

**Precision handling:** the kernel state's `parent->options.
precision` determines whether the WGSL uses `f32` or `f16`.
The DSL codegen already handles the switch; the host-side buffer
sizes are computed via `bytes` from the TfLiteTensor (which is
already precision-correct because LiteRT's model loader honors
the on-disk dtype).


## 3. Bind-group layout construction

**Decision: one bind group per node, constructed at Prepare,
reused every Invoke.**

Each node's WGSL has a stable set of `@group(0) @binding(i)`
declarations — the codegen emits them deterministically for
each op's DSL.  Specifically:

- **Binary op** (Add, Mul, Sub) — 3 bindings: `src0` @ 0,
  `src1` @ 1, `dst` @ 2.
- **Unary op** (Relu, Relu6, Logistic) — 2 bindings: `src` @ 0,
  `dst` @ 1.

Codegen future ops (Conv2D, DepthwiseConv2D, Pool) will need
more elaborate patterns (weight tensors, bias vectors, uniform
blocks for stride/padding).  The bind-group builder must switch
on `builtin_code` to know what to bind.

**Concrete construction:**

    for each node in subgraph:
      pipeline_layout = wgpuDeviceCreatePipelineLayout(
          device, /* bind_group_layouts = */ {
              build_bg_layout_for_op(node.builtin_code)
          });
      shader = wgpuDeviceCreateShaderModule(device, ks->wgsl_sources[i]);
      pipeline = wgpuDeviceCreateComputePipeline(
          device, {
              layout: pipeline_layout,
              compute: { module: shader, entry_point: "main" }
          });
      bind_group = wgpuDeviceCreateBindGroup(
          device, {
              layout: pipeline_layout->bg_layouts[0],
              entries: [
                  { binding: 0, buffer: buffer_for(node.inputs[0]) },
                  { binding: 1, buffer: buffer_for(node.inputs[1]) },
                  { binding: 2, buffer: buffer_for(node.outputs[0]) },
              ]
          });
      // Cache pipeline + bind_group on the kernel state,
      // indexed by node position in the subgraph.

**Cached on kernel state:**

    WebGpuKernelState {
        // ... existing fields ...
        WGPUComputePipeline* pipelines;   // wgsl_count entries
        WGPUBindGroup* bind_groups;       // wgsl_count entries
        WGPUBuffer* tensor_buffers;       // keyed by TfLiteTensor idx
        int tensor_buffer_count;
    }


## 4. Workgroup size selection + dispatch counts

**Decision: same workgroup-size defaults the codegen uses;
dispatch count computed at Invoke from tensor size.**

The WGSL codegen crate (`litert-wgsl-codegen`) already picks
`@compute @workgroup_size(64, 1, 1)` for the elementwise family.
`CompileNodeWgsl` hardcodes those same 64/1/1 counts in the
`litert_wgsl_compile_op` call.

For the elementwise family, dispatch count is:

    let elem_count = tensor.bytes / bytes_per_element(tensor.type);
    let workgroups_x = (elem_count + 63) / 64;

For binary ops the elem_count is `min(src0, src1)` (broadcasting
is not on the initial elligibility set; codegen rejects it).

**Future ops** (Conv2D, Pool) will need more elaborate 3D
dispatch counts computed from output tensor dimensions
(H × W × C).  Delegate + codegen agree on convention via the
WGSL's `@workgroup_size` declaration:
- Elementwise: `(64, 1, 1)` → 1D grid.
- Conv2D over `(N, H, W, C_out)`: `(8, 8, 1)` → `(ceil(W/8),
  ceil(H/8), N * ceil(C_out/32))` maybe.
- Details are per-op; the delegate reads the WGSL's declared
  `workgroup_size` and computes dispatch accordingly.


## 5. Dispatch pattern

**Decision: use the fused `device.dispatch-compute-one` verb
where each kernel dispatches exactly once, per-verb encoder for
multi-node subgraphs.**

The [[dispatch_configured_perf_lever_wip]] arc from this
session added two fused verbs to `browser:webgpu@0.9`:

- `device.dispatch-compute-one(pipeline, bind_group, x, y, z)` —
  encoder + pass + submit fused for a single dispatch.
- `compute-pass-encoder.dispatch-configured(pipeline,
  bind_group, x, y, z)` — set-pipeline + set-bind-group +
  dispatch fused for the inner triple.

For a **1-node subgraph** (most claimed subgraphs in practice
because non-delegate ops interleave heavily), use `dispatch-
compute-one` — one crossing per Invoke.

For a **multi-node subgraph** (rare but possible for
uninterrupted elementwise chains):
1. `wgpuDeviceCreateCommandEncoder(device)`.
2. `wgpuCommandEncoderBeginComputePass(encoder)`.
3. For each node: use `dispatch-configured` (the inner-fuse
   verb) — 1 crossing per node instead of 3.
4. `wgpuComputePassEncoderEnd(pass)`.
5. `wgpuCommandEncoderFinish(encoder) → command_buffer`.
6. `wgpuQueueSubmit(queue, [command_buffer])`.

Both patterns land the same 5× ORT-fork-style crossing
efficiency the arc validated.


## 6. Synchronization (output readback)

**Decision: `on_submitted_work_done()` await + `mapAsync` +
`getMappedRange` per output tensor, per Invoke.**

TFLite's Invoke contract is synchronous — when the delegate
returns, downstream CPU kernels expect outputs in host memory
NOW.  We can't defer.

**Sequence:**

    for each output tensor of the subgraph:
        // Only outputs feeding non-delegate ops need readback.
        if !is_delegate_owned(next_consumer(tensor)):
            wgpuCommandEncoderCopyBufferToBuffer(
                encoder,
                compute_buffer[tensor], 0,
                readback_buffer[tensor], 0, tensor.bytes);

    wgpuQueueSubmit(queue, [encoder.finish()]);
    wgpuQueueOnSubmittedWorkDone(queue).await;  // JSPI-suspend

    for each output tensor with readback:
        wgpuBufferMapAsync(readback_buffer[tensor],
            MAP_READ, 0, tensor.bytes).await;
        void* mapped = wgpuBufferGetMappedRange(
            readback_buffer[tensor], 0, tensor.bytes);
        memcpy(tensor->data.raw, mapped, tensor.bytes);
        wgpuBufferUnmap(readback_buffer[tensor]);

**Note on JSPI:** in the wasm build, the two `.await`s above
suspend via JSPI — they need wit-bindgen 0.44 async support
(see §1 Spike D2 in the roadmap).  In the NATIVE build, Dawn's
sync surface handles the await natively; no JSPI dependency.

**This means:** §3 can land NATIVE-only end-to-end without
waiting on §1.  The wasm-side E.6 landing is coupled to §1.


## 7. Failure modes + fallback

**Decision: If any WebGPU call fails at Prepare or Invoke,
return `kTfLiteError`.  LiteRT will treat the whole subgraph
as broken.**

Currently `WebGpuKernelInvoke` returns `kTfLiteError` and the
code says LiteRT will NOT fall back after claiming.  So a
delegate failure is fatal — the whole model fails to run.

**Correct posture:** claim only what we can confidently
dispatch.  `IsOpSupported` filters at Prepare time; if a
supported op fails at Invoke, we're already committed.

**Robustness at Prepare:** if `wgpuDeviceRequestAdapter` or
`wgpuAdapterRequestDevice` fails (no GPU available, permission
denied), the delegate should **decline to claim any nodes**
instead of returning `kTfLiteError`.  `WebGpuPrepare` should
try the device init first; if it fails, mark
`claimed_node_count = 0` and return `kTfLiteOk` — LiteRT then
runs its own kernels for every op (byte-identical to a
no-delegate CPU run).


## 8. Test strategy

**Unit tests (native):**
- `test_dispatch_add_1d` — 128-element f32 tensor A + B → C;
  assert `C[i] == A[i] + B[i]` at 5 sample indices.
- `test_dispatch_relu` — mixed positive/negative input;
  assert `output[i] == max(0, input[i])`.
- `test_multi_node_subgraph` — Add followed by Relu, both
  claimed; one Invoke should produce the composed output.

**Integration test (native):**
- Load MobileNetV2 fixture through `LiteRT + WebGpu delegate`
  (native path); run one Invoke on the panda image; assert
  argmax=795 (matches `litert-native-cpu` gold) and
  argmax_value ≈ 0.3838 within 5% tolerance.

**Bench leg (native):**
- New row in `web/test/lib/bench-legs-manifest.mjs`:
  `litert-native-webgpu-delegate`, LIVE when
  `LITERT_LIB_DIR` + `LITERT_WEBGPU_DELEGATE_LIB_DIR` set.
  Warm baseline capture + compare against `litert-native-
  xnnpack` (46 ms) — if WebGPU delegate is slower, either
  the codegen'd WGSL is under-optimized or the eligibility
  set is too narrow (all conv ops still fall through to CPU).


## 9. Implementation order (Phase B-F)

1. **Phase B.1 — Device init on the delegate state.**  Lazy
   singleton, error handling, feature detection.  ~50 LOC in
   `webgpu_delegate.cc`.
2. **Phase B.2 — Buffer allocation at Prepare.**  Walk tensors,
   size + create + cache.  ~80 LOC.
3. **Phase B.3 — Pipeline + bind-group construction.**  Per
   node in subgraph.  ~120 LOC.
4. **Phase C.1 — Input copy at Invoke.**  ~40 LOC.
5. **Phase C.2 — Dispatch encoding.**  Single-node fast path
   via `dispatch-compute-one`; multi-node encoder path.
   ~60 LOC.
6. **Phase C.3 — Output readback with sync.**  ~50 LOC.
7. **Phase D — MobileNetV2 correctness fixture.**  Wire the
   delegate into a native test crate; assert argmax.
8. **Phase E — Perf regression against XNNPACK.**  Aggregator
   row added.
9. **Phase F — Manifest note update, `litert-webgpu-plugin`
   flips from SKIP to LIVE.**

Total estimated LOC: ~500 in `webgpu_delegate.cc` + ~200 in
test/fixture code.


## 10. Build-system prerequisite (added 2026-09-22)

Phase B+ implementation requires a native `webgpu.h` header and a
linkable WebGPU implementation.  Current state on this workspace:

    $ find /opt/homebrew /usr/local/include -name webgpu.h
    (nothing)
    $ find ~/git -name webgpu.h -not -path '*/target/*'
    /Users/zacharywhitley/git/executorch-wasm/crates/wasi-dawn-shim/include/webgpu/webgpu.h
    /Users/zacharywhitley/git/cognition/crates/cognition-webgpu-c-shim/include/webgpu/webgpu.h
    /Users/zacharywhitley/git/webgpu-wit-shim/include/webgpu/webgpu.h

All three are wasm-shim headers — none link against a native
WebGPU implementation.  Three considered options:

- **Option 1** — Install Dawn natively.  Build from source via
  `depot_tools + gn + ninja`, or track a homebrew tap when one
  materializes.  Multi-day setup; Dawn's build system is
  substantial.
- **Option 2** — Use gfx-rs/wgpu-native's C ABI.  Build from
  source (`cargo build --release` on
  github.com/gfx-rs/wgpu-native) produces `libwgpu_native.a` +
  `webgpu.h`.  Modify `litert-webgpu-delegate/build.rs` to link
  against it.  Session-scale setup (~30 min build + integration).
- **Option 3 — Rust FFI bridge (Recommended, revised
  2026-09-22).**  Extend the existing pattern already used by
  `litert_wgsl_compile_op`.  Add new `#[no_mangle] extern "C"`
  functions in `litert-webgpu-delegate/src/ffi.rs` that
  encapsulate device init, pipeline creation, and dispatch
  behind Rust's `wgpu` crate:

      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_init() -> *mut WgpuDeviceHandle;
      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_create_pipeline(
          device: *mut WgpuDeviceHandle,
          wgsl_source: *const c_char,
          entry_point: *const c_char,
      ) -> *mut WgpuPipelineHandle;
      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_create_buffer(
          device: *mut WgpuDeviceHandle,
          size: u64,
          usage: u32,
      ) -> *mut WgpuBufferHandle;
      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_write_buffer(
          device: *mut WgpuDeviceHandle,
          buffer: *mut WgpuBufferHandle,
          offset: u64,
          data: *const u8, data_len: u64,
      );
      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_dispatch(
          device: *mut WgpuDeviceHandle,
          pipeline: *mut WgpuPipelineHandle,
          bind_group: *mut WgpuBindGroupHandle,
          x: u32, y: u32, z: u32,
      );
      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_read_buffer(
          device: *mut WgpuDeviceHandle,
          buffer: *mut WgpuBufferHandle,
          offset: u64,
          out: *mut u8, out_len: u64,
      );
      #[no_mangle]
      pub unsafe extern "C" fn litert_wgpu_drop_device(
          device: *mut WgpuDeviceHandle,
      );

  Rust side uses `wgpu = "0.20"` (or current version — the
  workspace's wasmtime-48 lane is compatible).  The `wgpu` crate
  handles platform-specifics (Metal on macOS, Vulkan on Linux,
  D3D12 on Windows) transparently.  The C++ delegate calls
  these Rust functions instead of raw `wgpu*` C ABI — same
  pattern as `litert_wgsl_compile_op` already established.

**Why Option 3 over Option 2**:
1. Reuses the FFI pattern already in the crate (proven).
2. No separate wgpu-native build step; the wgpu Rust crate is
   pulled by Cargo automatically.
3. Portable across platforms without touching per-OS
   configurations.
4. The C ABI surface is narrower (7 functions vs webgpu.h's
   ~90) — smaller test surface, easier to mock.
5. Async operations (adapter/device request, buffer map) can
   use `pollster::block_on` on the Rust side; the C++ delegate
   sees fully-synchronous entry points.

**Wasm mode (revised)**: the Option 3 FFI shape naturally
extends to wasm — the Rust ffi.rs body switches on
`#[cfg(target_arch = "wasm32")]` to either use `wgpu` (native)
or the wasi-dawn-shim externs (wasm).  Under wasm, JSPI-suspend
happens inside the Rust ffi function via wit-bindgen 0.44
generated futures.  Callers stay synchronous.  This means the
delegate C++ code doesn't need `#ifdef __wasm__` — one code
path serves both.

## 10a. Option 3 implementation sketch

`src/ffi.rs` gains a new module `wgpu_bridge`:

    #[cfg(not(target_arch = "wasm32"))]
    mod wgpu_bridge_impl {
        use wgpu;
        pub struct DeviceHandle {
            instance: wgpu::Instance,
            adapter: wgpu::Adapter,
            device: wgpu::Device,
            queue: wgpu::Queue,
        }
        pub fn init() -> Box<DeviceHandle> {
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(
                instance.request_adapter(&wgpu::RequestAdapterOptions::default())
            ).expect("no adapter");
            let (device, queue) = pollster::block_on(
                adapter.request_device(&Default::default(), None)
            ).expect("no device");
            Box::new(DeviceHandle { instance, adapter, device, queue })
        }
        // ... create_pipeline, create_buffer, dispatch, etc.
    }

The build.rs unchanged — Cargo pulls the `wgpu` dep at compile
time.  The consuming C++ (`webgpu_delegate.cc`) declares:

    typedef struct WgpuDeviceHandle WgpuDeviceHandle;
    extern "C" {
        WgpuDeviceHandle* litert_wgpu_init(void);
        void litert_wgpu_drop_device(WgpuDeviceHandle*);
        // etc.
    }

and uses those in place of `wgpuCreateInstance` /
`wgpuInstanceRequestAdapter` etc.





## 11. Open questions (resolve during implementation)

- **Q1**: Does the initial elligibility set (Add/Mul/Sub/Relu/
  Relu6/Logistic) exercise ANY nodes in MobileNetV2?  MobileNetV2
  is Conv + DepthwiseConv + Relu6 + Reshape + AvgPool + Softmax.
  Only the Relu6s would be claimed — probably 30 of ~65 nodes.
  Enough to prove the plumbing.  Full acceleration needs Conv +
  DepthwiseConv codegen coverage (Phase B.3.b or later).
- **Q2**: Does the LiteRT C API expose `TfLiteContext.
  GetNodeAndRegistration` from inside kernel `Prepare`?  The
  current code assumes yes (line 313).  Confirm before Phase B.2.
- **Q3**: Does the native Dawn build expose an async pump the
  spin-wait pattern hooks against?  If Dawn's request-adapter/
  device callbacks require an event loop, we may need to run
  a tiny Dawn callback pump on a background thread.  Check
  `wgpuInstanceProcessEvents` API availability.
