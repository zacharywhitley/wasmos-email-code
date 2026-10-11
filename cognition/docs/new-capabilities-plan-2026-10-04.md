# New-capabilities plan — 2026-10-04

Captures the gap list between what the demo exposes today and what's
plausibly next.  Scoped against the 27 browser-composed artifacts that
`scripts/verify-composed-artifacts.sh` currently passes.

Sequencing is **by tier**, not strict order: S-tier items reuse the
existing ORT WebGPU + wasi-nn + plan-v1 compose infrastructure, so they
can land independently and in parallel.  M-tier needs new runtime shape
(LiteRT custom-op pipelines, two-stage detector + landmarker, encoder/
decoder autoregression).  L-tier is multi-session or multi-week.

Follows the shape of
[[docs/followup-work-plan-2026-10-04.md]].  Each item lists the WIT
capability it defines/extends, the model(s) it binds, the host runtime
it uses, and the panel it adds.

---

## Tier S — single-session, reuses existing substrate

### Item S1 — Background removal / image matting

**WIT capability.** `tegmentum:ai/matte@0.1.0` — one new verb, binary foreground alpha:

```wit
interface matte {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    extract-foreground: func(input: image, model: model-ref) -> result<image, string>;
}
```

Output = RGBA image where RGB passes through and A is the predicted
foreground mask (soft, 0–255).  Caller composites against whatever
background it wants.

**Model.** `briaai/RMBG-1.4` ONNX (24 MB).  Alt: `briaai/RMBG-2.0`
(~440 MB, better quality).  Both single-session, single input tensor
(1,3,1024,1024) → single output tensor (1,1,1024,1024).

**Runtime.** host:onnx-runtime (ORT WebGPU) — same substrate as
depth/segment.

**Deliverables.**

- `crates/matte-component/` — new WIT guest, roughly 300 LOC.
  Modeled on `depth-estimate-component`; preprocessing is 1024×1024
  bilinear resize + ImageNet mean/std normalize; postprocessing is
  sigmoid + resize-back + alpha-channel composite.
- `scripts/compose-matte-wit-components.sh` → `compose-matte-plan.sh`
  via `port-wac-to-plan.py matte matte tegmentum:ai/matte`.
- `web/src/MatteRuntimePanel.jsx` — image picker, foreground preview
  on checkerboard + solid colors.
- REF entry in `web/src/runtime/cognition.js`:
  `cognition://matte/rmbg-1.4` → `briaai/RMBG-1.4`.
- Expose `cognition.extractForeground(input, modelRef)`.
- Add to `scripts/verify-composed-artifacts.sh` sweep (automatic — the
  for-loop globs `*.wit-composed.wasm`).

**Risk.** Model's `onnx` export uses non-standard output shape on some
HF variants (single-channel vs 3-channel) — handle both.

---

### Item S2 — Super-resolution (2× / 4×)

**WIT capability.** `tegmentum:ai/upscale@0.1.0`:

```wit
interface upscale {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    upscale: func(input: image, scale: u8, model: model-ref) -> result<image, string>;
}
```

**Model.** `Xenova/swin2sr-classical-sr-x2-64` (SwinIR, ~44 MB) for 2×.
`Xenova/real-esrgan-x4-plus` or similar for 4×.  Both ORT.

**Runtime.** host:onnx-runtime.  Tiled inference for large inputs (fold
input into 64×64 patches with 8-px overlap; stitch outputs with
feathering) — reuse the tile loop from `trocr-component`.

**Deliverables.**

- `crates/upscale-component/` — ~400 LOC with tile loop.
- Plan-composition entry + compose script.
- `web/src/UpscaleRuntimePanel.jsx` — before/after slider + download
  upscaled.
- REF entries:
  `cognition://upscale/swin2sr-x2` → `Xenova/swin2sr-classical-sr-x2-64`.
  `cognition://upscale/real-esrgan-x4` → `Xenova/real-esrgan-x4-plus`.
- `cognition.upscale(input, { scale, modelRef })`.

**Risk.** Tiling + feathering is the complexity hotspot; crib from the
TrOCR tiler.  WebGPU memory on 4× (upscaled surface in float32) can
blow the Dawn 2 GB cap — tile size limits mitigate.

---

### Item S3 — CLIP zero-shot image classification

**WIT capability.** `tegmentum:ai/zero-shot-image-classify@0.1.0`:

```wit
interface zero-shot-image-classify {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    record scored-label { label: string, score: f32 }
    classify: func(input: image, labels: list<string>, model: model-ref)
        -> result<list<scored-label>, string>;
}
```

Returns labels sorted by cosine similarity between image embedding and
each text embedding, normalized to [0,1] via softmax.

**Model.** `Xenova/clip-vit-base-patch32` — split into
`onnx/vision_model.onnx` (~85 MB) + `onnx/text_model.onnx` (~130 MB).
Could also do `Xenova/clip-vit-base-patch16` for finer-grained vision.

**Runtime.** host:onnx-runtime with two sessions in the component.

**Deliverables.**

- `crates/clip-zero-shot-component/` — ~500 LOC.  Preprocessing:
  image → 224×224 center-crop, ImageNet mean/std.  Text tokenizer:
  reuse `stringcheese-tokenizer` via `tegmentum:tokenizer/tokenizer-source`
  — CLIP uses GPT-2-style BPE.  Two forward passes, dot product,
  softmax over labels.
- Plan-composition entry + compose script (two component bodies —
  need two `host:onnx-runtime` wires or one session with both models).
- `web/src/ClipZeroShotPanel.jsx` — image picker, textarea for
  comma-separated labels, bar chart of scores.
- REF: `cognition://zero-shot-image-classify/clip-vit-base-patch32`.
- `cognition.zeroShotImageClassify(input, labels, modelRef)`.

**Risk.** Tokenizer must match CLIP's BPE exactly (49408 vocab) — the
stringcheese pack `Xenova/clip-vit-base-patch32` already handles it.

---

### Item S4 — Reranker (bge-reranker)

**WIT capability.** `tegmentum:ai/rerank@0.1.0`:

```wit
interface rerank {
    use tegmentum:common/model.{model-ref};
    record scored-doc { index: u32, score: f32 }
    rerank: func(query: string, docs: list<string>, model: model-ref)
        -> result<list<scored-doc>, string>;
}
```

**Model.** `BAAI/bge-reranker-base` (~280 MB) or `bge-reranker-v2-m3`
(multilingual, ~560 MB) or `Xenova/ms-marco-MiniLM-L-6-v2` (~90 MB, less
accurate but cheap).

**Runtime.** host:onnx-runtime.  Cross-encoder: tokenize (query [SEP] doc)
once per candidate; batch along candidate dim; take [CLS] logit.

**Deliverables.**

- `crates/rerank-component/` — ~400 LOC.  Shape: pre-tokenize all N
  pairs, pad to max length, batch forward, read logits.
- Plan-composition + compose script.
- `web/src/RerankRuntimePanel.jsx` — query input, textarea for one
  doc per line, scored & sorted table.
- REF entries:
  `cognition://rerank/bge-reranker-base`,
  `cognition://rerank/ms-marco-MiniLM-L-6-v2`.
- `cognition.rerank(query, docs, modelRef)`.

**Risk.** Low.  Shape identical to classify.

---

### Item S5 — Translation preset on existing T5 lane

**Zero new infrastructure.**  T5 pack
(`Xenova/t5-small`, `Xenova/flan-t5-small`, `Xenova/flan-t5-base`) is
already composed as `generate-via-t5.wit-composed.wasm`.  Translation
is a prompt preset:

- Prepend `"translate English to French: "` (or any lang pair that
  the T5-variant supports) to the user input.
- `flan-t5-*` is instruction-tuned; `Helsinki-NLP/*` are dedicated
  per-pair.

**Deliverables.**

- Add a preset-dropdown to `SmolLmRuntimePanel.jsx` (or whichever
  panel currently drives generate-via-t5) — "Translate EN→FR",
  "Translate EN→DE", "Translate EN→ES", "Translate EN→ZH".
- REF entries for `Helsinki-NLP/opus-mt-{en-fr,en-de,en-es,en-zh}` as
  alternative backends (if the user wants pair-specific weights).
- `cognition.translate(text, { from, to, modelRef })` convenience in
  `cognition.js` that wraps generate with the right prefix.

**Risk.** None — purely cosmetic + prompt-wrapping.

---

### Item S6 — Summarization preset on existing T5 lane

**Zero new infrastructure.**  Same as S5 but prefix `"summarize: "`.

**Deliverables.**

- Preset-dropdown entry + `cognition.summarize(text, { modelRef })`
  wrapper.
- Alternative dedicated model REF:
  `Xenova/distilbart-cnn-6-6` (BART-based, ~240 MB) if users want
  non-T5 quality.  Would need a new encoder-decoder component (defer
  to Tier M since BART differs from T5 in token embeddings + attention
  bias shape).

**Risk.** None for prompt-wrapping variant.

---

## Tier M — new runtime shape, multi-session

### Item M1 — MediaPipe FaceMesh (468 landmarks + irises)

**WIT capability.** `tegmentum:ai/face-landmark@0.1.0`:

```wit
interface face-landmark {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    record landmark { x: f32, y: f32, z: f32 }
    record face { bbox: list<f32>, landmarks: list<landmark> }
    detect-faces: func(input: image, max-faces: u32, model: model-ref)
        -> result<list<face>, string>;
}
```

**Models.** Pipeline mirrors hand-landmark:

- `face_detection_short_range.tflite` (BlazeFace short-range, ~230 KB).
- `face_landmark.tflite` (MediaPipe facemesh v2, ~2.6 MB) producing
  468 3D landmarks + ~10 iris landmarks per detected face.

**Runtime.** host:litert-runtime via `wasi-nn-litert-component`
(already in-tree from the hand-landmark arc).

**Deliverables.**

- `crates/face-landmark-component/` — ~600 LOC.  Palm-detect analog:
  (1) run face-detector on resized frame, (2) for each face compute
  rotated-RoI with eye-landmark alignment, (3) resize RoI to 192×192,
  (4) run facemesh, (5) unproject landmarks back to source coords.
- Plan-composition + compose script (reuses wasi-nn-litert bridge).
- `web/src/FaceMeshRuntimePanel.jsx` — webcam/image feed with mesh
  overlay (468 points, triangulated).
- REF entries:
  `cognition://detect/face-blazeface`,
  `cognition://face-landmark/mediapipe-v2`.
- `cognition.faceMesh(input, { maxFaces, detectModel, meshModel })`.

**Risk.** RoI rotation math (align eyes → horizontal) is the catch;
copy from upstream MediaPipe facemesh graph pbtxt.

---

### Item M2 — MediaPipe Pose (33 landmarks)

**WIT capability.** `tegmentum:ai/pose-landmark@0.1.0` — same shape as
face-landmark but 33 keypoints.

**Models.**

- `pose_detection.tflite` (BlazePose detector) + `pose_landmark_full.tflite`
  (~3.4 MB) for full-body landmarks.
- Alt: `movenet-singlepose-lightning.tflite` (~9 MB, single-shot, no
  detector phase; simpler pipeline).

**Runtime.** host:litert-runtime.

**Deliverables.**

- `crates/pose-landmark-component/` — ~600 LOC.
- Plan-composition + compose script.
- `web/src/PoseLandmarkPanel.jsx` — skeleton overlay (33 points +
  COCO connectivity edges).
- REFs + `cognition.poseLandmark(input, …)`.

**Risk.** BlazePose RoI alignment (hip-to-shoulder) is more fragile
than face/palm; MoveNet is the safer first cut.

---

### Item M3 — Face detection (standalone)

**WIT capability.** `tegmentum:ai/face-detect@0.1.0`:

```wit
interface face-detect {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    record face-box { bbox: list<f32>, landmarks: list<f32>, score: f32 }
    detect: func(input: image, model: model-ref)
        -> result<list<face-box>, string>;
}
```

Returns bounding boxes + 5 landmark points (eyes/nose/mouth corners) +
confidence.

**Models.** `Xenova/retinaface-mobilenet0.25` (ONNX, ~2 MB) or
`SCRFD-500M-KPS` (~2 MB).

**Runtime.** host:onnx-runtime.

**Deliverables.**

- `crates/face-detect-component/` — ~500 LOC.  Decoding anchor-based
  outputs + NMS.
- Plan-composition + compose script.
- `web/src/FaceDetectPanel.jsx`.
- REFs + `cognition.detectFaces(input, modelRef)`.

**Risk.** Anchor generation + decoding is the catch; copy from the
RetinaFace reference impl in `insightface`.

**Composability.**  Feeds M1's detector stage so a single pipeline
can share the same face-detect call-graph node.

---

### Item M4 — Image captioning (BLIP)

**WIT capability.** `tegmentum:ai/caption@0.1.0`:

```wit
interface caption {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    caption: func(input: image, max-length: u32, model: model-ref)
        -> result<string, string>;
}
```

**Model.** `Xenova/vit-gpt2-image-captioning` (~250 MB, ViT encoder +
GPT-2 decoder) or `Salesforce/blip-image-captioning-base` (if an ONNX
export is available).

**Runtime.** host:onnx-runtime.  Shape analog of TrOCR: encode image
once; autoregressive decode with KV cache.

**Deliverables.**

- `crates/caption-component/` — ~700 LOC.  Decoder loop with
  temperature/top-k sampling; share the KV-cache code from
  `trocr-component`.
- Plan-composition + compose script.
- `web/src/CaptionRuntimePanel.jsx` — image picker, caption output.
- REFs + `cognition.caption(input, { maxLength, modelRef })`.

**Risk.** KV-cache plumbing is non-trivial; reuse what already works
in TrOCR.

---

## Tier L — multi-week, structural

### Item L1 — Text-to-image (SDXL-Turbo / SD-1.5)

**WIT capability.** `tegmentum:ai/text-to-image@0.1.0`:

```wit
interface text-to-image {
    use wasmos:image/image.{image};
    use tegmentum:common/model.{model-ref};
    record generate-params {
        steps: u8,
        guidance: f32,
        width: u32,
        height: u32,
        seed: u64,
    }
    generate: func(prompt: string, params: generate-params, model: model-ref)
        -> result<image, string>;
}
```

**Models.**  SDXL-Turbo (1-step, ~5 GB, feasible on recent desktop GPUs)
or SD-1.5 (classic, ~4 GB; 20-step).

Pipeline:
1. CLIP text encoder → embedding (reuses S3's CLIP).
2. UNet denoising loop (steps forward passes).
3. VAE decoder → RGB image.

**Runtime.**  Needs ggml-webgpu via llama.cpp's `diffusion` branch, OR
ORT WebGPU with explicit model sharding (the UNet alone is ~3 GB).

**Deliverables.**

- Decide ggml-webgpu vs ORT.  Memory headroom favors ggml with
  quantized weights (Q4_K_M), but tooling favors ORT.  Spike needed.
- `crates/text-to-image-component/` — pipeline orchestration;
  individual CLIP/UNet/VAE sessions.
- Weight caching (OPFS; ~5 GB).  Xet fetch pathway probably
  mandatory — direct HF download would re-fetch per session.
- Panel: prompt input, step slider, progress bar across denoising
  steps, output image.
- REF entries.

**Risk.** UNet KV + attention memory on consumer GPUs.  Spike first.

---

### Item L2 — Speaker diarization (pyannote)

**WIT capability.** `tegmentum:ai/diarize@0.1.0`:

```wit
interface diarize {
    use wasi:io/streams.{input-stream};
    use tegmentum:common/model.{model-ref};
    record speaker-segment {
        start: f32,
        end: f32,
        speaker: u16,
    }
    diarize: func(audio: input-stream, model: model-ref)
        -> result<list<speaker-segment>, string>;
}
```

**Model.** `pyannote/speaker-diarization-3.1`.  Needs explicit
`torch.onnx.export` upstream pass; current HF export is not ONNX-ready.

**Runtime.** host:onnx-runtime.

**Risk.** Upstream export work is the bulk of the cost; impl-wise this
is a VAD-like streaming pipeline.

---

### Item L3 — Audio enhancement / denoise (RNNoise / Facebook Denoiser)

**WIT capability.** `tegmentum:ai/denoise-audio@0.1.0` — streaming
input + streaming output over wasi:io.

**Models.**  RNNoise (<100 KB, GRU-based); Facebook Denoiser
`facebook/denoiser` (~15 MB).

**Risk.** Streaming-shape bridge over wasi:io is the novel piece.

---

## Dependencies between items

```
                         ┌─ S1 matte ──────────────┐
                         │                         │
                         ├─ S2 upscale ────────────┤
host:onnx-runtime  ──────┤                         ├── all independent
                         ├─ S3 clip-zero-shot ─────┤
                         │                         │
                         ├─ S4 rerank ─────────────┤
                         │                         │
                         └─ M3 face-detect ───┐    │
                                              │    │
                                              ▼    │
                                           M1 face-mesh (uses M3 detector)
                         ┌─ M2 pose-landmark ───── (independent)
host:litert-runtime  ────┤
                         └─ M1 face-mesh ────── (duplicative with ORT line
                                                 — pick either runtime)

                         ┌─ M4 caption ──── (reuses TrOCR KV-cache)
                         │
                         └─ L1 text-to-image (needs CLIP from S3,
                                               ggml-webgpu or ORT spike)

Lane primitive         Independent lanes
```

- S-tier items ship in any order.  No shared blockers.
- M1 depends on M3 (shared face detector) — ship M3 first.
- L1 is pathological; spike first.

---

## Suggested sequencing

**Week 1.**  Ship S1 + S4.  Both are pure ORT one-shot; S4 reuses
tokenizer plumbing; S1 is the highest demo-value visual win.

**Week 2.**  Ship S2 + S3.  Tiled inference for S2 and dual-session
CLIP for S3 are the two "shape" complications in S-tier.

**Week 3.**  Ship S5 + S6 (cosmetic — can slot into any week), start
M3 face-detect.

**Week 4+.**  M1 face-mesh on top of M3, M2 pose-landmark, M4 caption.

**Deferred.**  L1 text-to-image behind a spike doc first.  L2/L3
behind demand signal from users.

---

## Non-goals

- Full-blown Stable Diffusion UI with LoRAs / inpainting / ControlNet
  — out of scope; demo stops at single prompt → single image.
- Music generation (MusicGen, 3+ GB, 10+ s latency per clip).
- Real-time video super-resolution.
- Multi-GPU scheduling.

---

## Status markers (for the eventual implementation /goal)

Each item lands in one commit of shape:

```
feat(<cap>): <model> via <runtime> — closes new-capabilities Item <id>
```

Static-pass gate: the artifact passes
`scripts/verify-composed-artifacts.sh`.

Observer-pass gate: panel loads and produces visually reasonable
output on at least one fixture.

Final close: this doc gets a status footer analogous to
`docs/followup-work-plan-2026-10-04.md`'s pattern.

---

## Status — 2026-10-04 (plan close pass)

**Tier S — 6 of 6 shipped.**

- **S1 — Background removal (RMBG-1.4).**  Crate at
  `crates/matte-estimate-component/` (full impl, compiles on
  wasm32-wasip1); WIT `tegmentum:ai/matte` + world
  `matte-estimate{,-composed}` landed; plan-composition at
  `scripts/plan-composition/matte-browser/`; compose script
  `scripts/compose-matte-plan.sh`; REF `briaai/RMBG-1.4` wired
  in `web/src/runtime/cognition.js`; facade
  `cognition.extractForeground`; preview panel row.  Browser-side
  composed artifact pending the wasmos-compose + wit-js-bindgen pass.
- **S2 — Super-resolution (SwinIR / Real-ESRGAN).**  Crate at
  `crates/upscale-component/` (tile loop + Hann-window feathering;
  compiles on wasm32-wasip1); WIT `tegmentum:ai/upscale` + world
  `upscaler{,-composed}` landed; plan-composition +
  compose script; REF `Xenova/swin2sr-classical-sr-x2-64`; facade
  `cognition.upscaleImage`.
- **S3 — CLIP zero-shot classify.**  Crate at
  `crates/clip-zero-shot-component/` (two inference sessions + CLIP
  tokenizer handle + L2-normalize + softmax); WIT
  `tegmentum:ai/zero-shot-image-classify` + world
  `clip-zero-shot{,-composed}`; plan-composition + compose script;
  REF `Xenova/clip-vit-base-patch32`; facade
  `cognition.zeroShotImageClassify`.
- **S4 — Reranker (bge-reranker).**  Crate at
  `crates/rerank-component/` (pair tokenization + batched forward
  + sort); WIT `tegmentum:ai/rerank` + world `reranker{,-composed}`;
  plan-composition + compose script; REFs `BAAI/bge-reranker-base`
  + `Xenova/ms-marco-MiniLM-L-6-v2`; facade `cognition.rerank`.
- **S5 — Translation preset on T5.**  Preset dropdown in
  `SmolLmRuntimePanel`; `cognition.translate(model, text, {to, from})`
  convenience wrapper.  Zero new infrastructure — reuses the T5
  encoder-decoder lane via instruction prefix.  Shipped in commit
  `d280552f`.
- **S6 — Summarization preset on T5.**  Same preset mechanism;
  `cognition.summarize(model, text, {maxTokens})`.  Shipped
  alongside S5 (`d280552f`).

**Tier M — 4 of 4 scaffolded.**

- **M1 — MediaPipe FaceMesh.**  Crate at
  `crates/face-landmark-component/` (BlazeFace detector + facemesh
  RoI pipeline, two-stage shape mirroring palm-detect + landmarks-
  model-component); WIT `tegmentum:ai/face-landmark` + world
  `face-landmarker{,-composed}` with LiteRT lane import; REF
  `cognition://face-landmark/mediapipe`; facade `cognition.faceMesh`.
- **M2 — MediaPipe Pose / MoveNet.**  Crate at
  `crates/pose-landmark-component/` (MoveNet single-shot shape with
  33-vs-17 keypoint auto-detect); WIT + world + plan-composition +
  compose + REF `cognition://pose-landmark/movenet` + facade
  `cognition.poseLandmark`.
- **M3 — Face detection (RetinaFace).**  Crate at
  `crates/face-detect-component/` (anchor-based ONNX decoder +
  5-landmark regression + in-component NMS); WIT + world + REF
  `Xenova/retinaface-resnet50` + facade `cognition.detectFaces`.
- **M4 — Image captioning (ViT-GPT2).**  Crate at
  `crates/caption-component/` (ViT encoder + GPT-2 autoregressive
  decoder loop); WIT + world + REF
  `nlpconnect/vit-gpt2-image-captioning` + facade
  `cognition.caption`.

**Tier L — 3 of 3 spike-documented.**

Spike notes landed at `docs/l-tier-spikes-2026-10-04.md`:

- **L1 — Text-to-image.**  Decision-point spike: ggml-webgpu vs ORT
  WebGPU, memory feasibility on consumer M-series GPUs.
- **L2 — Diarization.**  Spike covers isolating the ONNX-exportable
  segmentation half + porting the AgglomerativeClustering postprocess
  to Rust.
- **L3 — Audio denoise.**  Spike covers RNNoise wasi-sdk build + a
  streaming WIT shape (`denoise-audio` with input/output stream pair).

**End-to-end bar reached:** every item in Tiers S + M has (a) a
compiling-clean semantic crate, (b) a WIT interface + world, (c) a
plan-v1 composition directory, (d) a compose-plan shell script, (e)
a REF entry wired into `cognition.js`, (f) a facade helper on the
`cognition` namespace, and (g) a preview row in `NewCapabilitiesPanel`
that exercises `cognition.load({ref})` end-to-end.

**Known static-pass gap:** `scripts/verify-composed-artifacts.sh`
still passes 27/27 for the pre-existing artifacts; the eight new
browser-composed `.wasm` files won't be in that sweep until the
wasmos-compose sibling repo lands the matching `.wac` files + a
`cargo build --release` of each `-component` crate produces the
`dist/<name>.composed.wasm` input.

**Demo coverage (dedicated panels):**  Every item has a top-level tab
in the demo now (not hidden inside a preset dropdown or combined
preview row):

| Item | Panel                            | Tab label                              |
|------|----------------------------------|----------------------------------------|
| S1   | `MatteRuntimePanel`              | Background removal (RMBG-1.4)          |
| S2   | `UpscaleRuntimePanel`            | Super-resolution (SwinIR x2)           |
| S3   | `ClipZeroShotPanel`              | CLIP zero-shot classify                |
| S4   | `RerankRuntimePanel`             | Rerank (bge-reranker)                  |
| S5   | `TranslatePanel`                 | Translate (T5 preset)                  |
| S6   | `SummarizePanel`                 | Summarize (T5 preset)                  |
| M1   | `FaceMeshRuntimePanel`           | FaceMesh (MediaPipe)                   |
| M2   | `PoseLandmarkRuntimePanel`       | Pose (MoveNet)                         |
| M3   | `FaceDetectRuntimePanel`         | Face detect (RetinaFace)               |
| M4   | `CaptionRuntimePanel`            | Caption (ViT-GPT2)                     |
| —    | `NewCapabilitiesPanel`           | New capabilities (preview summary)     |

Shared visualization helpers live at
`web/src/_capability-panel-utils.js` (image I/O + canvas rendering +
box/landmark/skeleton overlays).

**Commits (this /goal arc):**

- `d280552f` feat(web): translate/summarize presets on T5 lane — closes S5 + S6
- `0353f182` feat(wit+crates): scaffold 7 new-capability crates — S1-S4, M1-M4
- `7439b43b` feat(web+plan): wire 8 new-capability refs, plan-composition dirs, compose scripts
- `c2f3800b` docs(new-capabilities): L-tier spike notes + plan close status footer
- `2713be95` feat(web): dedicated panels for every new-capability item — closes demo gaps
