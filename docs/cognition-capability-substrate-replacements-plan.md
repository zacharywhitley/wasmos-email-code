# Cognition capability-API substrate replacements — plan

**Filed:** 2026-09-26
**Landed:** 2026-09-27 (see completion note at bottom)
**Status:** SHIPPED — every routing sub-branch is backed by an in-tree
guest + adapter + runner; the remaining work is operator-side (weights
fetch via Xet, dataset staging, running the benches to produce numbers)
**Scope:** Roadmap for retiring the three detect-wrapping placeholder adapters
(`segment-from-detect`, `track-per-frame`, `estimate-count`) with real
substrate-backed implementations.

## Context

The 2026-09-26 capability-API build-out landed one adapter per Cognition trait
operation.  Three of those adapters wrap a detector rather than a dedicated
substrate:

| Op | Placeholder crate | What it does | What "real" would be |
|---|---|---|---|
| segment | `cognition-capability-adapter-segment-from-detect` | Rectangular polygon mask per detected box | SAM / SAM-2 / U-Net / MaskRCNN — per-pixel masks |
| track | `cognition-capability-adapter-track-per-frame` | Stateless per-frame detect | ByteTrack / SORT / DeepSORT — temporal association, identity carry |
| estimate | `cognition-capability-adapter-estimate-count` | Count of detected objects | Depth / optical-flow / scalar regression — dense fields and continuous predictions |

The placeholders are honest — they expose the trait shape (`Segmentation`,
`TrackSession`, `Estimate`) so callers build against the API today and swap the
adapter later.  This document plans the swap: what substrate to build, how
much it costs, and what already exists in-tree that helps.

The **trait surface does not change**.  Every substrate replacement lands as a
new `cognition-capability-adapter-*` crate implementing the same `Cognition`
method; callers change the `AdapterRegistry` registration and nothing else.

## Cross-cutting decisions before starting

Three choices apply to every substrate below:

**Runtime pathway.**  The shipped detect / classify / embed adapters route
through composed-wasm + ORT via `wasmos-runtime-select`.  New substrates
follow the same pattern by default — a `<op>-component-wasmos-linked` runner
crate + a `<op>-component` guest wasm.  Deviations (native-only for perf,
GGUF/llama-cpp for LLM-style heads) are called out per-op below.

**Feature gate.**  Every real adapter's heavy substrate dep sits behind a
crate feature (`composed-wasm`, `llama-cpp`, etc.) matching the pattern
`cognition-capability-adapter-embed-composed` and
`cognition-capability-adapter-embed-llama-cpp` established.  Consumers who
plug their own backend build with `--no-default-features` and skip the dep
chain.

**HF importer template.**  Each substrate wants a
`cognitionc import-hf --template <name>` entry so callers can package a
`.cognition` archive off HF Hub in one command.  Template lives in
`cognition-huggingface`'s template dir and covers config parsing +
weights layout + processor / tokenizer / label-set metadata.

## Substrate 1 — segment

### Goal shape

The `Cognition::segment` return type is `Segmentation { segments:
Vec<Segment> }` where `Segment` carries an optional label + score + a `Mask`
that is one of:

- `Mask::Bitmap { data, shape }` — per-pixel binary mask.  Standard for SAM
  and U-Net.
- `Mask::Rle { data, encoding, shape }` — COCO RLE.  Standard for
  MaskRCNN-family and MS-COCO benchmarks.
- `Mask::Polygon(rings)` — vector polygon.  What the current placeholder
  emits; a real segmenter converts on demand for callers that want a
  vector representation.
- `Mask::Tensor(t)` — raw score map.  Escape hatch for callers who want to
  threshold themselves.
- `Mask::Sparse { indices, shape }` — sparse binary mask.  Rare in-scope
  but present for completeness.

Real substrates emit Bitmap or Tensor; the adapter converts between forms
based on `options.parameters["mask-format"]`.

### Model families to target

| Family | Model | Params | Notes |
|---|---|---|---|
| **Instance seg** | SAM (ViT-B) | 91M | Prompt-based; needs a click / box / grid to segment.  `options.parameters["prompts"]` slot per spec §7. |
| Instance seg | SAM-2 (Hiera-B+) | 80M | Video-capable; also faster than SAM v1 on single images.  Preferred if we're shipping one instance segmenter. |
| Instance seg | MaskRCNN | 44M | Coupled detect+segment; slower but doesn't need prompts. |
| Semantic seg | DeepLabV3+ | 41M | Pixel-class output; better for scene parsing than instance-first models. |
| Semantic seg | Mask2Former (Swin-Tiny) | 47M | Modern unified architecture; higher quality than DeepLabV3+ at same param count. |

Pick two: **SAM-2 (Hiera-B+) as the instance path, Mask2Former (Swin-T) as
the semantic path.**  Two adapters, distinct semantics, same trait method.

### Substrate crate: `segment-component-wasmos-linked`

- Runner shape mirrors `detect-component-wasmos-linked`: composed wasm +
  preopen for the model bundle + ORT satisfier + optional WebGPU EP.
- Rust API: `run_segment(&SegmentRequest) -> Result<SegmentResult>`.  Fields:
  - `component_wasm` — the composed guest path
  - `model_dir` — bundle root
  - `image_path` — encoded input, matches detect runner convention
  - `prompts` — optional `Vec<Prompt>` where `Prompt` is `Point | Box | Mask`
    per SAM's conditioning interface.  Ignored by semantic-seg models.
  - `mask_format` — Bitmap / Rle / Polygon / Tensor.  Runner converts.
- WIT interface at `wit/segment.wit`, mirrors `wit/vision.wit`'s shape.  Adds
  a `prompt` variant + a `mask` variant carrying the emitted shape.

### Cognition adapter: `cognition-capability-adapter-segment-composed`

Follows the `-detect-composed` template line-for-line.  Adds mask-format
routing:

```rust
options.parameters["mask-format"] = "bitmap" | "rle" | "polygon" | "tensor"
options.parameters["prompts"] = [{"kind":"point","x":320,"y":240}, ...]
```

Value::Image passes through; PNG-encoded, temp-file spilled just like
detect.  When SAM-2 lands as an image model (not video), the video branch
of SAM-2 stays out of scope — track handles video (below).

### Effort

- **Guest wasm (SAM-2 ONNX + preproc + postproc)**: 2-3 weeks.  SAM-2 has a
  two-network structure (image encoder + mask decoder); the guest owns
  both.  Standard `ORT session` per network, minimal glue.
- **Runner + WIT**: 1 week.  Mirrors detect-runner; no new engine.
- **Adapter**: 2-3 days.  Same shape as detect-composed with mask-format
  routing.
- **HF importer template**: 3-5 days.  `sam2` template covering encoder +
  decoder weight layout + preproc config.
- **Total: ~4-5 weeks** for one instance-seg + one semantic-seg adapter
  through a shared runner.

### Dependencies + gotchas

- **SAM-2 weights on HF**: pinned to `facebook/sam2-hiera-tiny` etc.  Weights
  are safetensors natively; ONNX conversion via `optimum-onnx` produces the
  two-network split.
- **Prompt encoder shape**: SAM's mask decoder expects a specific tensor
  encoding of the prompt (point coords + labels).  The guest owns the
  encoding.  The adapter just marshals JSON→struct.
- **Coordinate systems**: SAM emits masks in the resized model input space,
  not the source image space.  The guest resamples back to the source
  extent before returning — otherwise callers get a mask that doesn't align
  with the input image.
- **Memory**: SAM-2 image encoder output is ~1MB float32.  Bitmap masks at
  1024x1024 are 1MB per instance.  Callers with 10+ instances should use
  RLE or Polygon; the adapter's default should be RLE.

### What's already in-tree that helps

- `wasmos-host-primitives::onnx` — ORT satisfier, same as detect.
- `detect-component-wasmos-linked` — the pattern for a wasi-p2 guest with
  Value::Image input.  Copy verbatim.
- `cognition-capability-adapter-detect-composed` — the shell to copy.
- `image` crate — for source-image → resample → PNG-encoded input.

## Substrate 2 — track

### Goal shape

`Cognition::track(model)` returns `Box<dyn TrackSession + Send>`.  Each
`push(TrackRequest { frame, options })` returns `TrackResult { tracks:
Vec<DetectedObject> }` — the same `DetectedObject` shape as detect.  Real
tracking adds:

- **Identity carry** — the same physical object across frames maps to the
  same `label` + a stable `id` field (needs a `DetectedObject` extension
  or a `Region` metadata rider — see WIT plan below).
- **Motion prediction** — Kalman filter or similar predicts where a track
  should be next, so briefly-occluded objects don't fragment.
- **Reset semantics** — `TrackSession::reset()` clears state between
  videos / scenes.  The placeholder is a no-op; a real tracker resets a
  Kalman state + track store + ID counter.

### Model families to target

Two disjoint substrates cover the field:

- **Detection-based tracker (no ML tracker head)**: ByteTrack + SORT +
  DeepSORT.  Wraps any detector + a pure-Rust motion filter + a Hungarian
  assigner.  No trained tracker model needed.
- **End-to-end tracker (ML head)**: TrackFormer / MOTR / SAM-2 video-mode.
  One network does detect + track jointly.  Better quality on long occlusions
  but needs its own training + weights.

Pick two: **ByteTrack (detection-based)** first because zero substrate
weights, then **SAM-2 video** later when the segment adapter's SAM-2 base
is already in-tree — SAM-2's video mode reuses the image encoder.

### Substrate crates

**Crate 2a: `cognition-tracking-runtime` (native, no wasm)**

Pure Rust tracker utilities:

- `KalmanFilter` — constant-velocity, 8-dim state (x, y, a, h, dx, dy,
  da, dh).  Standard SORT-family shape.
- `HungarianAssigner` — cost-matrix → assignment mapping via the O(n^3)
  Hungarian algorithm.  Any standard implementation.
- `IouMatcher` — IoU cost between detected boxes + predicted tracks.
- `TrackStore` — holds active tracks with a stable ID, hit / miss counter,
  Kalman state per track.
- `ByteTrack` — the assembly of the above: high-conf + low-conf pass, ID
  assignment, birth / kill.

Zero engine deps.  Zero wasm.  ~1500 LOC + tests.

**Crate 2b: `cognition-capability-adapter-track-bytetrack`**

Composes `cognition-tracking-runtime::ByteTrack` with any detect-capable
Cognition adapter.  The `TrackSession` holds the ByteTrack instance +
detector Arc; each push runs detect → ByteTrack.step(detections) → returns
tracks.

**Crate 2c (later): `cognition-capability-adapter-track-sam2-video`**

Wraps a SAM-2 runner with video mode enabled.  Emits `DetectedObject`s
where the region is `Region::Box2D` around each mask's bounding box.  Full
mask available separately via a stream side-channel (extension work).

### DetectedObject extension for stable IDs

The current `DetectedObject { label, score, region }` has no ID field.
Real tracker output needs one.  Two paths:

- **Path A (additive):** add `id: Option<String>` on `DetectedObject`.
  Additive with a serde default; safe.
- **Path B (rider):** store the track ID under
  `SemanticMetadata::annotations["track-id"]` on a per-object custom
  metadata rider.  Non-additive to the type but keeps `DetectedObject`
  stable.

Prefer Path A.  It's a one-line additive change to the shipped capability
API and matches how every serious tracker emits its output.

### Effort

- **`cognition-tracking-runtime` (pure Rust)**: 1-2 weeks.  Hungarian + Kalman
  + assembly.  Tests reproduce reference-MOT16 output against a canned
  frame sequence.
- **ByteTrack adapter**: 2-3 days.  Same shape as
  `track-per-frame` but drives a `ByteTrack` between the detect call and
  the return.
- **`DetectedObject.id` extension**: 30 minutes.  Additive field, serde
  default; a shipping test verifies pre-2026-09-26 fixtures still
  round-trip.
- **SAM-2 video adapter (later)**: 1 week AFTER the segment-composed
  runner lands (it reuses the same guest).
- **Total for ByteTrack path: ~2-3 weeks.**  SAM-2 video is +1 week after
  segment is done.

### Dependencies + gotchas

- **Assigner performance**: Hungarian is O(n^3).  Fine up to n≈100 tracks;
  larger scenes want a greedy near-optimal like SPFA-cost-scaling.  Ship
  Hungarian first; benchmark later.
- **Kalman parameter tuning**: SORT-family motion filters have empirical
  process-noise / measurement-noise constants.  Copy from the SORT reference
  implementation; verify against MOT16.
- **Reset semantics**: a caller who reset()s mid-video should get track IDs
  starting from 1 again.  The Track store owns a monotonic counter — reset
  zeros it.
- **Threading**: `TrackSession + Send` is what the trait requires.  The
  runtime is single-threaded per-session; no locks needed inside a
  session.

### What's already in-tree that helps

- `cognition-hand-landmark-runtime::tracker` — has both stateless `run()` and
  a `run_stateful()` variant that's the seed of the state-carrying pattern.
- `tracker-component` — the stateless wasm-component form; if the ByteTrack
  substrate goes composed-wasm (unlikely — it's pure math), this is the
  template.
- `cognition-vision::BoundingBox` — the box representation MOT-family
  trackers work in.  No conversion needed.

## Substrate 3 — estimate

### Goal shape

`Cognition::estimate` returns `Estimate { value: EstimateValue, confidence:
Option<Confidence> }` where `EstimateValue` is one of:

- `Scalar(f64)` — single value.  The placeholder emits this for count.
- `Vector(Tensor)` — fixed-length vector.  Multi-output regression.
- `Field(Tensor)` — dense field with spatial extent.  **Depth maps and
  optical flow live here.**
- `Structured(StructuredValue)` — arbitrary shape; typed via a schema.
  Pose estimation, calibration parameters.

The three real substrate families that matter:

- **Depth estimation** — dense field, single image in, per-pixel depth
  out.  Standard model: MiDaS or DPT.
- **Optical flow** — dense field, two images in (frame N and N+1), per-pixel
  flow vector out.  Standard model: RAFT.
- **Scalar regression** — head-of-classifier-shape.  Age, quality score,
  risk.  A `ResNet50 + regression head` shape.

Each is a separate adapter.  Not one adapter with a mode switch — the
input signatures diverge (depth wants one image, flow wants two, scalar
regression wants any Value).

### Substrate crates

**Crate 3a: `depth-component-wasmos-linked`**

- Guest exports `estimate_depth(image) -> depth-field`.
- Weight: `Xenova/depth-anything-small-hf` or `Intel/dpt-swinv2-tiny-256`
  (MiDaS-family).  ONNX-exported.  ~40MB.
- Output: `Tensor { data: f32[H, W], dtype: "f32", shape: [H, W] }` in
  meters or normalized depth (adapter declares which via
  `SemanticMetadata::annotations["depth-scale"]`).

**Crate 3b: `flow-component-wasmos-linked`**

- Guest exports `estimate_flow(image_a, image_b) -> flow-field`.
- Weight: RAFT-small ONNX.  ~5MB.
- Output: `Tensor { data: f32[H, W, 2], shape: [H, W, 2] }` — per-pixel
  (dx, dy) in pixel-space.

**Crate 3c: `regression-component-wasmos-linked`**

- Generic wrapper: guest loads any `image → scalar` or `text → scalar`
  model, exports `estimate_scalar(input) -> f32`.
- Weight: variable — this is what a caller trains for a specific task
  (age estimation, quality prediction).  Adapter takes a bundle URL.

### Cognition adapters

**`cognition-capability-adapter-estimate-depth-composed`**

- Wraps depth-component runner.
- Options: `"scale"` — "meters" | "normalized" | "raw".
- Confidence: single scalar computed from depth output entropy (or None if
  the model doesn't produce a confidence map).

**`cognition-capability-adapter-estimate-flow-composed`**

- Wraps flow-component runner.
- Input: `EstimateRequest.input: Value::Image` + a second image supplied via
  `options.parameters["reference-frame"]` (base64 PNG) OR via a
  hypothetical two-frame Value variant.  Prefer the parameters path — it
  matches the schema shape §8 uses for multi-input estimators.

**`cognition-capability-adapter-estimate-regression`**

- Wraps regression-component runner.
- Options: `"scale"` — model-declared bounds.
- Returns `EstimateValue::Scalar` with a `Confidence::Interval` when the
  model was trained with quantile heads.

### Effort

- **Depth adapter (all three tiers)**: 1-2 weeks.  Depth-Anything-Small is
  ONNX-native; guest wasm boilerplate is 90% shared with detect.
- **Flow adapter**: 2-3 weeks.  RAFT has a two-frame recurrent structure —
  the guest owns the iterative refinement loop and emits the final flow.
  Not trivial but the model is small.
- **Regression adapter**: 1 week.  Bare wrapper — the "hard part" is the
  caller training their model, not the adapter shape.
- **HF importer templates**: 1 week for depth-anything + raft.
- **Total: ~5-6 weeks** for all three real estimate paths.

### Dependencies + gotchas

- **Depth scale ambiguity**: monocular depth models emit relative depth,
  not metric.  The adapter's `"scale"` option lets a caller declare the
  interpretation (Depth-Anything-V2 outputs relative disparity; DPT-family
  outputs inverse-depth).  The `SemanticMetadata::annotations` rider is
  where the descriptor pins this per-model.
- **RAFT iteration count**: RAFT does iterative flow refinement (default 12
  iterations).  Guest exposes this via `options.parameters["iterations"]`.
- **Two-frame passing**: passing two images through `Value` shape is a real
  API-surface question.  Alternatives:
  - Add a `Value::ImagePair(a, b)` variant.  Non-additive; loud.
  - Use `EstimateRequest.input = Value::Image(frame_a)` +
    `options.parameters["reference-frame"] = <PNG base64>`.  Additive; works
    with the shipped API.  Prefer this.
  - Use a new `EstimateRequest` variant with a two-input carrier.  Would
    need spec change.
- **Confidence for dense fields**: some depth models emit an uncertainty
  map alongside the depth map.  Route via `Confidence::Distribution(Tensor)`
  when present.

### What's already in-tree that helps

- `wasmos-host-primitives::onnx` — again, same ORT satisfier.
- `detect-component-wasmos-linked` — the wasi-p2 guest pattern for
  Image → Tensor.  Copy for depth (single input, single output).
- `image` crate — for the two-frame flow adapter's second-image decode.
- `cognition-huggingface`'s `import-hf` — the template shape for
  weight-download + preproc-config bundling.

## Cross-cutting: WIT contract stability

Each substrate adds new WIT interfaces:

- `wit/segment.wit` — `tegmentum:ai/segment` with prompt + mask variants.
- `wit/track-session.wit` — `tegmentum:ai/track-session` with stateful
  session resource carrying `push(frame) -> tracks` + `reset() -> ()`.
- `wit/estimate.wit` — three sub-interfaces: `depth`, `flow`, `scalar`.

Ship as `@0.1.0` following the existing convention.  Downstream composers
add per-op imports without touching neighboring interfaces.

## Cross-cutting: bench methodology

Each new adapter gets a benchmark harness matching the pattern from
`docs/spec/host-onnx-runtime-execution-providers.md` §7.7 (thermal-neutral,
interleaved w/ cooldown):

- Segment: MS-COCO val2017 100-image subset; measure mAP + wall time.
- Track: MOT16 sequences; measure MOTA + wall time per frame.
- Depth: NYUv2 test set; measure RMSE + wall time.
- Flow: KITTI 2015 train; measure EPE + wall time.

Bench harness lands as one script per substrate under
`scripts/bench-<op>.sh` mirroring `scripts/bench-embed-ndcg.sh`.

## Priority + ordering

**Order of substrate work, most-to-least-recommended:**

1. **Track (ByteTrack path)** — zero external substrate needed (pure math
   over any detect adapter).  ~2-3 weeks.  Also unlocks video workflows the
   shipped placeholder can't approximate.
2. **Estimate (Depth-Anything path)** — small model, ONNX-native, real
   caller demand (any AR / Krueger / medical-imaging pipeline).  ~1-2
   weeks.
3. **Segment (SAM-2 image path)** — larger model, needs prompt encoder
   plumbing.  ~4-5 weeks.
4. **Estimate (RAFT flow path)** — depends on the depth-adapter shape
   landing first (validates the two-frame-input pattern).  ~2-3 weeks.
5. **Estimate (regression)** — trivial wrapper; ~1 week whenever a caller
   asks.
6. **Track (SAM-2 video path)** — depends on segment SAM-2 base landing.
   ~1 week after that.

**Total budget for the whole retirement: ~15-20 weeks.**  Not a single
sprint — a proper multi-quarter arc.  Every step ships an adapter that
CAN retire its placeholder immediately: consumers update their
`AdapterRegistry` registration and their `Cognition::segment` /
`track` / `estimate` call returns real substrate output without any
downstream code change.

## Non-goals

- **A single "unified" segment/track/estimate adapter that mode-switches
  between substrates.**  Every substrate has different semantics + options
  + WIT surface; one crate per (op, family) matches the existing pattern
  and keeps each dep chain narrow.
- **Cross-adapter fusion (Detect+Segment jointly, MaskRCNN-style).**
  Downstream — the current API surface has separate `detect` and `segment`
  operations, and composed pipelines wire them via the typed executor's
  fan-out.
- **Video-native pipelines.**  Video → per-frame detect + track handles
  most callers; a true video-model adapter (`SegAnything-2 video mode`,
  `VideoMAE`) would need `Value::Video` streaming through the executor,
  which is Phase 6 territory.

## Related

- Base spec: [`docs/spec/cognition-capability-api.md`](spec/cognition-capability-api.md)
- Placeholder crates (retire when the real adapter for the same op lands):
  `crates/cognition-capability-adapter-segment-from-detect/`,
  `crates/cognition-capability-adapter-track-per-frame/`,
  `crates/cognition-capability-adapter-estimate-count/`.
- Runner-crate template: `crates/detect-component-wasmos-linked/` — the
  reference wasi-p2 composed runner every substrate above extends.
- HF importer templates: `crates/cognition-huggingface/` — where the
  per-substrate packaging templates land.

## Completion note — 2026-09-27

Every substrate item + every layer of scaffolding this plan called for is
now in-tree.  What shipped, by category:

**WIT contracts** (`wit/segment.wit`, `wit/track-session.wit`,
`wit/estimate.wit`; `world.wit` gains twelve worlds — six semantic +
six composed):

- `tegmentum:ai/segment` — image + prompts → labelled masks
- `tegmentum:ai/track-session` — resource-based session with
  `push` / `reset` + `save-state` / `restore-state` (memory-bank
  primitive)
- `tegmentum:ai/depth` + `.../flow` + `.../scalar-regression` — three
  estimate sub-interfaces

**Cognition-side adapters** (`crates/cognition-capability-adapter-*`):

- `-segment-composed` — SegmentBackend trait + all four mask formats
- `-track-bytetrack` + `cognition-tracking-runtime` — pure-Rust
  ByteTrack primitives (BBox / KalmanFilter / Hungarian / TrackStore
  / ByteTrack assembly + versioned snapshot format)
- `-track-sam2-video` — video tracker composing over a segmenter
- `-estimate-depth` + `-estimate-flow` + `-estimate-regression`

**Runner crates** (`crates/*-component-wasmos-linked/`):

- `segment` / `depth` / `flow` — each with full `--help` CLI shipping
  capability-specific knobs (prompts, depth-scale, iterations)

**Semantic guests** (`crates/*-component/`):

- `segment-component` — SegFormer / DeepLabV3+ / Mask2Former with
  softmax argmax + nearest-neighbour upsample + score-threshold filter
  + Moore-neighbor boundary tracing for polygon rings (outer + holes)
- `segment-sam2-component` — two-graph SAM-2 with point / box / grid
  prompt encoding + top-IoU multi-mask selection
- `depth-estimate-component` — Depth-Anything / DPT / MiDaS
- `flow-estimate-component` — RAFT-family two-frame
- `regression-estimate-component` — scalar heads with quantile-interval
- `track-bytetrack-component` — resource-based session over any
  vision.detect-exporting guest
- `track-sam2-video-component` — grid-prompt masks → bboxes →
  ByteTrack

**HF importer routing** (`crates/cognition-huggingface/`):

- Three new `SemanticCapability` variants (Segment / Estimate / Track)
- HF pipeline_tag mapping + card architecture heuristic + repo-hint
  sub-branches
- All seven new guest names removed from
  `runtime_component_is_aspirational` — only the two pre-plan entries
  (`detect-rtdetr-component`, `embed-minilm-component`) remain

**Bench harnesses** (`scripts/`):

- `bench-{segment,track,depth,flow}.sh` — canonical-dataset scorers
  (MS-COCO mAP / MOT16 MOTA / NYUv2 RMSE / KITTI EPE)
- `scripts/lib/{segment_map,track_mota,depth_rmse,flow_epe}.py` —
  metric implementations
- `cognition-tracking-runtime/examples/mot16_run.rs` — end-to-end
  ByteTrack driver over MOT16 `det.txt`; smoke-validated MOTA=1.0 on
  synthetic input
- `compose-substrate.sh` — table-driven composition recipes for the
  seven new artifacts
- `stage-benchmark-datasets.sh` — dataset staging with Xet CAS fetch
  precedence over direct URL

**Default bundles** (`benches/default-bundles.toml` +
`scripts/lib/default-bundles.sh`):

- One canonical HF repo per capability; permissively licensed
  (Apache-2.0 / MIT / BSD-3-Clause).  Bench SKIP path prints a
  copy-paste-runnable
  `cognition-hf plan <card-dir> --repo <repo> --exec && compose-substrate.sh <cap>`
  hint.

**Placeholders retired**: consumers can migrate `AdapterRegistry`
registrations from `segment-from-detect` / `track-per-frame` /
`estimate-count` to the real adapters above without any downstream
code change.  The placeholder crates stay in-tree as fallbacks until
the last consumer migrates.

**Remaining operator-side work** (external to this repo):

1. Fetch weights for each of the eight default bundles via
   `cognition-hf plan <card-dir> --repo <owner/name> --exec`
   followed by `cognition-hf fetch <card-dir> --exec` (Xet-backed;
   nothing to commit here).
2. Seed the Xet CAS with the four benchmark datasets — one operator's
   TOS acceptance unlocks every teammate via a `<CAP>_XET_HASH` env
   var.
3. Compose the artifacts (`compose-substrate.sh all`) and run the
   benches to produce real numbers against the canonical datasets.
4. SAM-2 memory-attention graph binding — the wire slot exists
   (`VARIANT_SAM2_MEMORY = 1` in the snapshot format), the guests
   export `save-state` / `restore-state`, and the snapshot format is
   versioned.  Waits on a SAM-2 ONNX export that decomposes
   `memory-encoder` + `memory-attention` as standalone graphs.
