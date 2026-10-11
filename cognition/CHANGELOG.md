# Changelog

Format loosely follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Dates are ISO-8601 (YYYY-MM-DD).

## [Unreleased]

### Added

- `CHANGELOG.md` — this file.
- `scripts/lib/test_scorers.py` — 16 golden-value unit tests for
  the four bench metric scorers (`track_mota`, `segment_map`,
  `depth_rmse`, `flow_epe`).  Pure-stdlib where possible; numpy-
  gated tests skip when unavailable.
- `cognition-hf plan --template <name>` — resolves a canonical
  HF repo from `benches/default-bundles.toml` by capability
  name.  Errors on unknown template, on conflict with an
  explicit `--repo`.
- `scripts/lib/segment_map.py` gains `--annotation-format
  instances|panoptic`.  Panoptic path uses `panopticapi` when
  available; both paths honor the new
  `ANN_FORMAT=instances|panoptic` env var on
  `scripts/bench-segment.sh`.
- `scripts/compose-m17-seam.sh` (thin wrapper) +
  `scripts/compose-runtime.sh --stop-after={compose,all}` —
  isolate the provider-side wac-plug step from the shared
  adopt-mode pipeline for callers verifying a compose seam
  without needing the wasi-rs + wasmcm-transpile toolchain
  staged.  M17 §7.1 closed.
- `DeviceState::parent_adapter_wit_handle` in
  `cognition-webgpu-c-shim` — parent adapter's WIT handle
  retained by `wgpuAdapterRequestDevice` so device-scoped
  queries without a mainline `device.*` verb can consult the
  `adapter.*` side.
- `wgpuDeviceHasFeature` wired via
  `browser:webgpu-ext/adapter-has-feature@0.10.0-alpha.1` —
  sidesteps the mainline `device.get-features()` list-return
  ABI gap.  Device inherits its adapter's feature set under
  the WebGPU model.
- `wgpuCommandEncoderBeginComputePass` honours the caller's
  `WGPUComputePassDescriptor.timestampWrites` — routes
  through `begin-compute-pass-with-timestamps` on the
  timestamp-queries extension when non-null, falls back to
  the mainline argless factory otherwise.  Retires the
  "descriptor dropped on the floor" TODO on the shim's
  compute-pass entry point.  Wire additions:
  `WGPUComputePassTimestampWrites` /
  `WGPUComputePassDescriptor` wire structs matching
  `webgpu.h`; `WGPU_LIMIT_U32_UNDEFINED` sentinel; layout
  assertions covering both structs.
- Uncaptured-error callback registry in
  `cognition-webgpu-c-shim` —
  `OnceLock<Mutex<HashMap>>` keyed by device WIT handle;
  `DeviceState::drop` clears the entry on release;
  `dispatch_uncaptured_error(handle, ty, msg)` helper fires
  the stashed callback (currently `#[allow(dead_code)]` — routing
  side downstream).

### Fixed

- Three `cognition-llm` warnings retired (unused `FinishReason`
  / `UsageRecord` imports at module scope where the uses were
  only inside `#[cfg(test)]` blocks; `unused_mut` on
  `kv_key.rs:74`'s `push` closure).
- `cognition-capability-adapter-generate-llama-cpp` — unresolved
  `cognition_llm::SessionOpenOptions` import broke
  `cargo check --workspace`.  The type lives in
  `cognition-ggml-adapter`; corrected.
- `cognition-ggml-adapter` — `PersistentContext` promoted from
  module-private to `pub(crate)` to match its use as the type
  of a `pub(crate)` field on `LlamaCppSessionHandle`.  Retires
  the `private_interfaces` warning that fired on every
  workspace check.

### Tested

- `cognition-webgpu-c-shim::dispatch_uncaptured_error_fires_registered_callback`
  — behavioural coverage: registered callback fires with the
  correct `WGPUErrorType` and a null-terminated C string whose
  scanned length matches the source message.  Silent no-op
  when no callback is registered.  Helper now
  `pub(crate)` with `#[cfg_attr(not(test), allow(dead_code))]`
  until production call sites are wired.

## Second execution pass — 2026-09-27 (late evening)

Under `/goal execute the items in docs/backlog-trigger-register.md`:

### Changed

- `browser:webgpu-ext` WIT package stabilised in-tree:
  `@0.10.0-alpha.1` → `@0.10.0`.  All nine proposal WITs
  (`error-scope`, `compute-pass-debug-groups`,
  `timestamp-queries`, `buffer-map-state`,
  `compute-pipeline-reflection`,
  `shader-module-compilation-info`, `adapter-has-feature`,
  `buffer-mapped-range`, `adapter-info-decomposed`) rebadged;
  shim `wit/world.wit` imports rewritten to match; docstrings
  and inline comments in `crates/cognition-webgpu-c-shim/src/lib.rs`
  updated.  No peer consumers reference this package name, so
  the bump lands cleanly without a cross-repo coordination
  step.  Retires the §1 residual row from
  `docs/backlog-trigger-register.md`.
  `wasm-tools component wit wit/proposals/browser-webgpu-extensions/`
  resolves cleanly; `cargo check -p cognition-webgpu-c-shim`
  passes; all 41 shim tests still green.

### Fixed

- `inference-provider-tvm` — implement Slice C.2
  `load_with_options` verb on the wit-bindgen guest.  Honours
  `None` and CPU-only configs (which map onto pre-baked
  kernels); returns `Unsupported` for non-CPU providers per
  the WIT contract (EP selection is compiled ahead of time
  by `crates/inflect-tvm-kernel/scripts/tvm_compile.py`, not
  runtime-selectable).
- `inference-provider-executorch` — same pattern.  ExecuTorch's
  `.pte` carries EP selection at export time (XNNPACK / CoreML
  / Metal / MPS / Vulkan / WebGPU delegates); `LoadBackendOptionsMap`
  configures already-partitioned backends but does not enable
  a backend that wasn't compiled in.  Native-side
  `executorch-runtime-native/src/native/backend_options.rs`
  already carries the full mapping (verified against pytorch/executorch
  `@d6739303` earlier this session); this WIT-surface addition
  keeps the two sides consistent.

Both misses were surfaced by running `scripts/compose.sh` to
build the wasi_stack precursor for the M17 §7.5 wasi-nn-tvm
re-bench prerequisites.  Same pattern as
`inflect-component-host`'s host-side `load_with_options` at
`src/host/mod.rs:188` which shipped alongside the WIT
extension.

## [2026-09-27] — Substrate replacement arc

Every routing sub-branch introduced by
`docs/cognition-capability-substrate-replacements-plan.md` is
now backed by an in-tree guest + adapter + runner.  The
placeholder detect-wrapping adapters (`segment-from-detect`,
`track-per-frame`, `estimate-count`) shipped 2026-09-19 as
trait-surface scaffolds are retired via `#[deprecated]` — real
substrate for each of the three ops is in-tree.

### Added — WIT contracts

- `wit/segment.wit` — image + prompts → labelled masks; bitmap /
  RLE / polygon / tensor mask formats.
- `wit/track-session.wit` — resource-based session with
  `push` / `reset` + additive `save-state` / `restore-state`
  (memory-bank primitive).
- `wit/estimate.wit` — three sub-interfaces: `depth`, `flow`,
  `scalar-regression`.
- 12 new worlds in `wit/world.wit` (six semantic + six composed).

### Added — Cognition-side adapters

- `cognition-capability-adapter-segment-composed` — SegmentBackend
  trait; all four mask formats.
- `cognition-capability-adapter-track-bytetrack` +
  `cognition-tracking-runtime` — pure-Rust ByteTrack (BBox /
  KalmanFilter / Kuhn-Munkres Hungarian / TrackStore + versioned
  snapshot format).
- `cognition-capability-adapter-track-sam2-video` — video tracker
  composing on top of a segmenter.
- `cognition-capability-adapter-estimate-depth` /
  `-estimate-flow` / `-estimate-regression`.

### Added — runner crates

- `segment-component-wasmos-linked` / `depth-component-wasmos-linked`
  / `flow-component-wasmos-linked` — CLI + composed-wasm driver
  per capability.  Full `--help` shipping capability-specific
  knobs (prompts, depth-scale, iterations).

### Added — semantic guest crates

- `segment-component` — SegFormer / DeepLabV3+ / Mask2Former;
  softmax argmax + nearest-neighbour upsample + score-threshold
  filter + Suzuki-Abe polygon extraction (outer + hole rings
  paired per instance, Douglas-Peucker simplified at 1.0-pixel
  epsilon).
- `segment-sam2-component` — two-graph SAM-2 with point / box /
  grid prompt encoding + top-IoU multi-mask selection.
- `depth-estimate-component` — Depth-Anything / DPT / MiDaS.
- `flow-estimate-component` — RAFT-family two-frame.
- `regression-estimate-component` — scalar heads with quantile
  intervals.
- `track-bytetrack-component` — resource-based session over any
  `vision.detect`-exporting guest.
- `track-sam2-video-component` — grid-prompt masks → bboxes →
  ByteTrack association.

### Added — HF importer routing

- Three new `SemanticCapability` variants (Segment / Estimate /
  Track).
- HF pipeline_tag mapping + card architecture heuristic +
  repo-hint sub-branches for each family.
- All 7 new guest names retired from
  `runtime_component_is_aspirational` — only the two pre-plan
  entries (`detect-rtdetr-component`, `embed-minilm-component`)
  remain.

### Added — bench harnesses

- `scripts/bench-{segment,track,depth,flow}.sh` — canonical-
  dataset scorers (MS-COCO mAP / MOT16 MOTA / NYUv2 RMSE / KITTI
  EPE).
- `scripts/lib/{segment_map,track_mota,depth_rmse,flow_epe}.py`
  — metric implementations.
- `cognition-tracking-runtime/examples/mot16_run.rs` — MOT-
  challenge protocol path (det.txt → ByteTrack).
- `detect-component-wasmos-linked/examples/mot16_e2e.rs` — end-
  to-end path (composed detect + ByteTrack).

### Added — ops scaffolding

- `scripts/compose-substrate.sh` — table-driven composition
  recipes for the seven new artifacts.
- `scripts/stage-benchmark-datasets.sh` — dataset staging with
  Xet CAS fetch precedence over direct URL.
- `scripts/substrate-check.sh` — validates current staging
  state; exits non-zero on incomplete staging.
- `benches/default-bundles.toml` + `scripts/lib/default-bundles.sh`
  — one canonical HF repo per capability (all permissively
  licensed).
- `docs/substrate-runbook.md` — five-section operator runbook.
- `docs/hf-templates/{sam2,depth-anything,raft}.md` — per-family
  bundle-shape reference.

### Added — capability API

- `DetectedObject.id: Option<String>` — stable track identity
  carrier (additive; every downstream site defaults to `None`).
- `Segment.is_thing: Option<bool>` + `BackendSegment.is_thing:
  Option<bool>` — panoptic-segmentation thing/stuff distinction.
- `tegmentum:ai/inference.load-with-options` — Slice C.2 EP
  selection surface (landed earlier; caught up here in
  `inflect-component-host`).

### Added — spec doc

- `docs/spec/cognition-capability-api.md` §7.1 / §7.2 / §8.1 /
  §14.1 — panoptic extension + in-tree implementer tables per
  operation.

### Changed

- RLE mask emission switched from proprietary `run-length-u32`
  to COCO's standard uncompressed-RLE (column-major u32 LE run
  lengths).  Enables real COCO mAP via pycocotools.
- `scripts/lib/segment_map.py` gains a real pycocotools scoring
  path with a histogram-fallback for environments without the
  library.

### Deprecated

- `cognition-capability-adapter-segment-from-detect::SegmentFromDetectAdapter`
  — migrate to `ComposedSegmentAdapter`.
- `cognition-capability-adapter-track-per-frame::PerFrameTrackAdapter`
  — migrate to `ByteTrackAdapter` (or `Sam2VideoTrackAdapter`).
- `cognition-capability-adapter-estimate-count::EstimateCountAdapter`
  — migrate to `DepthEstimateAdapter` / `FlowEstimateAdapter` /
  `RegressionEstimateAdapter`.

All three placeholders stay in-tree as scaffold + fallback for
prototyping, mobile / air-gapped deployment targets, and the
specific "how many X" case.  Crate-level `#![allow(deprecated)]`
silences internal uses; downstream callers see a compile
warning naming the successor by path.

### Fixed

- `inflect-component-host` — implement `load_with_options` on
  `impl inf::Host` (missing since the Slice C.2 WIT extension
  2026-09-25).  Delegates to `load(name)` for CPU-only configs;
  returns `unsupported` for any non-CPU EP.
- Unused-variable warning in `cognition-tracking-runtime::bytetrack`
  pass-2 return.
- Unused `ByteTrackConfig` import in
  `cognition-tracking-runtime::snapshot`.

### Verified

- `cargo check --workspace` clean.
- All seven substrate guest crates build clean for
  `wasm32-wasip1`.
- Per-crate lib tests all green (16 segment-component,
  14 segment-composed adapter, 7 capability-integration,
  54 tracking-runtime, 73 huggingface, plus every touched crate).

### Operator-side (external, not shipped)

Remaining work is external to this repo and covered by
`docs/substrate-runbook.md`:

1. Fetch weights for the 8 canonical bundles via `cognition-hf plan`.
2. Seed Xet CAS with MS-COCO / MOT16 / NYUv2 / KITTI.
3. Compose artifacts (`compose-substrate.sh all`).
4. Run benches, publish real numbers.
5. SAM-2 memory-attention native binding when a decomposed
   ONNX export lands (`VARIANT_SAM2_MEMORY = 1` slot reserved
   in `cognition-tracking-runtime::snapshot`).
