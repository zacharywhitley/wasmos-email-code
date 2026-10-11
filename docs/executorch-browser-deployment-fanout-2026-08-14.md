# ExecuTorch browser-deployment fan-out — status memo 2026-08-14

Fan-out for "what's left before ExecuTorch runs in a real browser tab" hit
the weekly subagent limit mid-launch. This memo captures the inline
investigation results for Items 1 and 4 (main-loop-scoped) and parks
Items 2 and 3 for resumption after 2026-08-19 15:00 ET (subagent quota
reset).

## Landscape

Four items were fanned out:

| # | Item | Status |
|---|---|---|
| 1 | MobileNetV2 `.pte` with WebGPU delegate partitioning | Investigation done inline (below) |
| 2 | Real browser-tab execution via wasmos | Parked for 2026-08-19 |
| 3 | v0.3 graph-handle-retention in `executorch-native-host` | Parked for 2026-08-19 |
| 4 | Tiered VM Phase 3 activation scoping | Investigation done inline (below) |

## Item 1 — MobileNetV2 WebGPU-delegated `.pte` (verdict)

**Design is (a) with a narrow allowlist gate.** `executorch-wasm` DOES
ship a WebGPU delegate at `backends/webgpu/runtime/WebGPUBackend.cpp`,
registered under the `VulkanBackend` id (shares the Vulkan FlatBuffer
serialization). AOT partitioning happens via
`executorch.backends.vulkan.partitioner.vulkan_partitioner.VulkanPartitioner`
with an explicit `operator_allowlist`.

Current allowlist (from
`~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/export_webgpu_model.py`
lines 40-52, matches `backends/webgpu/test/tester.py:WEBGPU_SUPPORTED_OPS`):

- `aten.add.Tensor`
- `aten.mul.Tensor`
- `aten.view_copy.default`
- `aten.select_copy.int`
- `aten.sigmoid.default`
- `aten.squeeze_copy.dims`
- `aten.unsqueeze_copy.default`
- `aten.slice_copy.Tensor`
- `aten.permute_copy.default`
- `aten.cat.default`
- `et_vk.rms_norm.default`

MobileNetV2's op mix is convolutional: `aten.conv2d`, `aten.batch_norm`
(or `aten._native_batch_norm_legit_no_training`), `aten.hardtanh` (for
ReLU6), `aten.mean.dim`, `aten.linear`. **None of those five ops are on
the current WebGPU allowlist.** Exporting MobileNetV2 through
`VulkanPartitioner` today will fall the whole model back to the
portable-ops CPU path — no WebGPU dispatch happens.

**What's actually needed:**

- Expand the WebGPU delegate op coverage in
  `~/git/executorch-wasm/backends/webgpu/runtime/` to include
  `conv2d` + `batch_norm` + `hardtanh` (or `relu6`) + `mean.dim` +
  `linear`. Upstream (or fork-side) backend work in C++ against the
  Dawn/wgpu compute-shader surface. This is peer's territory in
  `executorch-wasm-*` sessions — NOT a cognition-side script tweak.
- Once the delegate ops land, `export_mobilenet_v2_webgpu.py`
  becomes a straight adaptation of `export_webgpu_model.py` with the
  MobileNetV2 module in place of `TinyAddMul` and the allowlist
  extended to match. Cognition-side ~30 LOC + doc.

**Interim path for Item 2 (browser tab)**: use the existing
`webgpu_smoke.pte` (`((a+b)*a)+b`, ~1 KB) — the tab-proof does not
require MobileNetV2. Real MobileNetV2 wall-clock numbers need the
delegate expansion first.

**Impact on cross-provider shootout**: today's ExecuTorch WebGPU
comparison against ORT Web / TVMjs cannot be MobileNetV2 until the
delegate expansion lands. Any current claim of "ExecuTorch runs
MobileNetV2 on WebGPU" is only true through the portable/CPU fallback,
not the delegate.

## Item 4 — Tiered VM Phase 3 activation (verdict)

**No new scoping doc needed.** Phase 3 is already spelled out in
[`docs/tvm-tiered-vm-integration-plan.md`](tvm-tiered-vm-integration-plan.md)
§Phase 3 (line 584-596):

- Phase 3 scope: ~130-160 LOC across 3 edits
  - `wasi-nn-executorch-component/src/lib.rs::load` — tiered-header
    detection + `Session::load_by_handle` call (~50-80 LOC)
  - `graph-loader::load-into-tvm(path)` primitive OR
    `wasi:filesystem` + tvm-fill helper (~50 LOC)
  - `inflect-component` (or caller layer) prefer handle-load path
    above a size threshold (~30 LOC)
- Confidence: M — WIT surface (smuggled-header vs real verb) is the
  main open question
- Timeline: ~3-5 days engineering-time

Dormant scaffolding at
`crates/inference-provider-executorch-tiered/src/lib.rs` already carries
Phase 3 handoff wording: sentinel string `PHASE 3+ REQUIRED`, dormant
posture proven by a `const _: () = { assert!(…) }` compile-time trip
wire, error body naming the exact concerns Phase 3 must resolve
(SharedTvmHost wire-up + handle → bytes resolution + guest-side
handle-carrier).

**Prerequisites for launching Phase 3 implementation** (per plan doc §7
+ crate doc-strings):

1. Peer's ExecuTorch wasm-build arc (R2 in plan doc) — largely landed
   per `0e640b9` end-to-end proof and `065baaf`/`e471d57` satisfier
   catch-up. Prerequisite: **effectively met**.
2. `executorch-runtime-native::HostSession::load_by_handle` — Phase 2
   `a4b1ebb` landed the WIT surface + stub host binding. Prerequisite:
   **partially met** (surface exists; host body is a stub).
3. Llama-Q4 fixture generation (R5 in plan doc) — **NOT met**. Named as
   "the biggest concrete blocker to a Phase 5 smoke, larger than any
   tvm-wasm integration question." ~1-2 weeks PyTorch export work.

**Go/no-go for Phase 3 activation:**
- **Go**: prerequisites 1-2 above are enough for Phase 3 CODE to land
  (implementation + unit tests). Phase 3 does not need the Llama-Q4
  fixture — MobileNetV2 (small model, single region) exercises the
  handle-load path byte-transparently and is enough for correctness
  regression.
- **Wait**: Phase 5 (end-to-end smoke with actual >4 GiB model) needs
  R5 solved. That's a separate blocker with its own owner.

**Verdict**: Phase 3 CAN launch immediately (subagent capacity
permitting). The gate is not the plan (plan is written) or scaffolding
(scaffolding is dormant-ready) — it is engineering-hours + the peer
coordination for `HostSession::load_by_handle` body completion.

## Items 2 + 3 — parked scope for 2026-08-19 resumption

### Item 2 (browser-tab execution wiring)

Scope brief for the parked agent:

- Compose `smoke.component.wasm` with wasi + `browser:webgpu@0.8.0`
  satisfier bindings (follow `web/scripts/compose-runtime.sh` pattern
  for ORT/TVM adopt components).
- Wire a minimal test page (`web/test/executorch-adopt-webgpu.html`)
  loading via wasmos + `web/src/runtime/webgpu-host-impl.js`.
- Run the 3-op smoke `((a+b)*a)+b`; assert output `[21, 64, 129, 216]`
  matches torch reference (per `runner.cpp` line 63 constant
  `kExpected`).
- Verify in Chrome + Safari; capture WebGPU adapter detect + smoke
  output.
- Doc: `docs/executorch-browser-tab-proof.md` + update deployment
  matrix in `docs/cross-provider-shootout.md`.

Time-box: 4-5 hours.

### Item 3 (v0.3 graph-handle-retention)

Scope brief for the parked agent:

- `SessionCache { entries: HashMap<[u8; 32], HydratedSession> }` in
  `executorch-native-host` keyed by content-hash of `.pte` bytes.
- Wire `session::load-by-handle` (WIT surface Phase 2 `a4b1ebb`) to
  the cache lookup; miss = fallback to `session::load` + populate.
- Adopt bench (`scripts/bench-wasi-nn-executorch-adopt.sh`) uses the
  retention path after first iter.
- Warm-path measurement (N=3, load-stamped) vs prior 54/56 ms baseline.
- Integration test `crates/executorch-native-host/tests/session_cache_hit.rs`.

Time-box: 4-5 hours.

**Coordination**: peer session `executorch-wasm-*` nominally owns this
territory. Not currently online in `ListAgents`. Confirm peer
disposition before landing.

## Weekly-limit context

- Subagent quota exhausted 2026-08-14; resets **2026-08-19 15:00
  America/New_York** (5 days).
- Main-loop agent (this session) retains tool access; used inline for
  Items 1 + 4 investigations.
- Items 2 + 3 require multi-hour bench + build cycles that don't fit
  main-loop scope.
- Load state at time of fan-out attempt: 1m=51.07 (from Phase 2b
  compile heat + persistent openj9-admission-stdout-smoke ×5 +
  sjlj-repro-wasmtime ×1). Bench-window discipline (see
  `wasmcm-interpreter-replacement-plan.md` §5.5.5.1) blocks
  wall-clock measurement until load recovers.

## Cross-refs

- Deployment matrix: `docs/cross-provider-shootout.md` §ExecuTorch
- Tiered VM Phase 3: `docs/tvm-tiered-vm-integration-plan.md` §Phase 3
- Dormant scaffolding: `crates/inference-provider-executorch-tiered/src/lib.rs`
- 3-op smoke reference: `~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/`
- WebGPU delegate: `~/git/executorch-wasm/backends/webgpu/runtime/WebGPUBackend.cpp`
