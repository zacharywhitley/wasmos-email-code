# Demo expansion plan — 2026-10-03

## Status (updated 2026-10-03)

**Ten new lanes shipped**, covering every in-tree capability that
could be built without upstream work.  Browser demo now exposes
~25 tabs including every pre-existing one.

| Lane | Capability | Backend |
|---|---|---|
| **1.2 ViT** | image classify (ImageNet-1k) | ORT WebGPU |
| **1.3 DETR** | detect (set-based, no NMS, second ref) | ORT WebGPU |
| **1.1 Whisper** | audio transcribe (tiny.en) | ORT WebGPU |
| **1.5 SmolLM** | text-generation WIT-shape demo | mock/scripted shell |
| **2.1 Depth** | monocular depth estimation (DAv2) | ORT WebGPU |
| **2.4 Flow** | optical flow (RAFT) | ORT WebGPU |
| **2.5 Track** | ByteTrack (resource-based session) | ORT WebGPU + libtrack |
| **2.6 SAM-2** | prompt-based segmentation (click points) | ORT WebGPU + 2-graph |
| **2.7 VAD** | real-time speech/silence (mic) | libfvad |
| **2.8 Phonemize** | text → IPA | pure-Rust table |

All ten follow the same recipe: cargo build component → wasm-tools
component new → plan_compose_pair with providers → compose with
wasi-browser-* → bindings regenerate + alignment patch → facade
`_build…Model` + `cognition.<cap>()` entry → React panel.

### Live-input UX enhancements (follow-up pass)

Beyond the WIT-component plumbing, the first-pass tabs leaned on file
uploads.  Second pass added live sources to the capabilities where it
makes sense:

| Panel | Enhancement |
|---|---|
| Whisper | 🎤 mic recording (MediaRecorder → webm → OfflineAudioContext decode) |
| Detect (YOLOv8n + DETR) | 🎥 webcam live mode (~5 fps) |
| Segment (SegFormer-b0) | 🎥 webcam live mode (~2 fps — mask-heavy) |
| Depth (Depth-Anything v2) | 🎥 webcam live mode (~3 fps) |
| Flow (RAFT) | 🎥 webcam live mode (consecutive-frame pairs, ~2.5 fps) |
| ViT classify | 🎥 webcam live mode (fast path, ~5 fps) |
| Track (ByteTrack) | 🎥 webcam live mode (alongside the video-file flow) |
| SAM-2 | 📸 snap-from-webcam (prompt-driven, so single-frame instead of loop) |

Shared `web/src/webcam.js` → `startWebcamLoop({video, onFrame, intervalMs, format, quality})`
keeps the capture-rate adaptive (awaits each frame's `onFrame` before
capturing the next).

### Still deferred

* ~~**1.4 RT-DETR** — needed @0.2.12 migration.~~ Shipped: routes through the already-@0.2.12 detect-detr composed artifact via the detect-component's auto-dispatch on input tensor name.  REF `onnx-community/rtdetr_r50vd_coco_o365`.
* **1.6 T5** / **1.7 Llama / ggml-webgpu** — real-weight backends; need the GLiNER-style @0.2.12 rebuild + model artifacts registered in REF_REGISTRY.
* **1.8 openai-remote** — needs a `wasi-browser-http` implementor component; the composed artifact imports `wasi:http/{types,outgoing-handler}` which the existing wasi-browser-{io,cli,fs,clocks,random} set doesn't satisfy.

### Shipped since 2026-10-03

* **Generate backend picker** — Generate panel now switches between SmolLM (mock shell), via-mock (echo), and via-scripted (fixed response).  Three satisfiers, one adapter, one WIT.  See `scripts/build-generate-variants.sh` for the rebuild recipe.
* **3.1 OCR completion** — needs @0.2.12 rebuild of trocr-recognize-component + text-detect-component + CRAFT model.
* **3.2 Classify (LiteRT)** — needs a browser-side LiteRT runtime (sibling to `makeOnnxImpls`).
* **2.2 TrOCR standalone** — subset of OCR completion.
* **2.3 Hand / palm landmarks** — LiteRT blocker (same as 3.2).
* **SAM-2 video tracking** — the segment-sam2-video-component with memory-attention state across frames.
* **Model-upload UX** — SAM-2 and RAFT panels take user-supplied ONNX; auto-fetch requires picking + registering specific HF repos for each.

Original plan below for reference.

---

Catalog of every cognition capability not yet exposed in `web/`'s
browser demo, with per-item scope and the minimal path to a
functional panel.  Builds on the lifecycle facade shipped in
`docs/model-lifecycle-plan-2026-10-03.md` — every new capability
lands as a `cognition.load(ref)` registry entry + a `_build…Model`
in `web/src/runtime/cognition.js` + a thin React panel.

## Shape of each addition

Each new capability follows a 5-step pattern:

1. **Compose for browser** — `scripts/compose-<cap>-wit-components.sh`
   wrapping `dist/<cap>.composed.wasm` with the five `wasi-browser-*`
   implementor components; drops at `web/public/runtime/<cap>.wit-composed.wasm`.
2. **Regenerate bindings** — `bash scripts/regenerate-bindings.sh <cap>`
   plus re-apply the TAG_LIST_U32/F32/S64_VIEW alignment patch to the
   newly generated `.mjs`.
3. **Add REF entry** — one object in `REF_REGISTRY` with
   `{capability, namespace, hfRepo, modelRef, artifacts, …}`.
4. **Add `_build<Cap>Model`** — mirrors `_buildDetectModel` /
   `_buildSegmentModel`; wires `warmupSession` + `createX` composed-boot
   + inner span wrapping.  Optionally adds a WARM prime-the-pump
   inference for conv-heavy / shader-compile-expensive models.
5. **Panel** — React tab calling `cognition.load(ref)` + a
   capability-specific result renderer.

## Tier 1 — pre-built dist artifacts (lowest friction)

Each has a composed `dist/*.composed.wasm` already on disk; just needs
the browser compose script + bindings + panel.  WASI version check
required before composing (some may need the @0.2.12 migration GLiNER
needed if their guest components are stale).

### 1.1 Whisper (openai/whisper-tiny.en)

* **dist**: `openai-whisper-tiny.en.composed.wasm`
* **capability name**: `transcribe` (new in facade)
* **model ref**: `Xenova/whisper-tiny.en` (public ONNX repackage)
* **artifact list**: `onnx/encoder_model.onnx` + `onnx/decoder_model_merged.onnx` + `tokenizer.json` + `preprocessor_config.json`
* **UX**: file-upload for a `.wav`/`.mp3`/`.webm` clip + `<audio controls>` playback + transcription textarea.  Follow-up: `MediaRecorder` capture button for live recording.
* **Shape notes**: audio → log-mel preprocess (guest-side) → encoder.onnx → decoder.onnx autoregressive loop → text.  Non-trivial: streaming the decoder loop through WIT crossings adds overhead vs the batch encoder.  Steady-state latency acceptable; TTFI will be slow (~5-10 s on CPU EP, probably 1-2 s on WebGPU for encoder, decoder stays CPU-bound).
* **Rough effort**: 1 day panel + 0.5 day fixup for decoder-loop WIT crossings.

### 1.2 ViT image classification (google/vit-base-patch16-224)

* **dist**: `google-vit-base-patch16-224.composed.wasm`
* **capability name**: `classify-vit` (keep `classify` reserved for the LiteRT lane)
* **model ref**: `Xenova/vit-base-patch16-224` (public ONNX repackage of google's ViT-B/16, ImageNet-1k)
* **artifact list**: `onnx/model.onnx` + `config.json` (id2label) + `preprocessor_config.json`
* **UX**: image upload → top-5 class table with bar-chart confidence.
* **Shape notes**: conv-free (pure attention over 14×14 = 196 patches), smallest demo on this list.  WebGPU EP wins big here.
* **Rough effort**: half-day.

### 1.3 DETR object detection (facebook/detr-resnet-50)

* **dist**: `facebook-detr-resnet-50.composed.wasm`
* **capability name**: `detect` (shares with YOLOv8n — add a second ref)
* **model ref**: `Xenova/detr-resnet-50` (public ONNX repackage)
* **UX**: adds a second ref to the Detect panel's model picker.  Visually indistinguishable UX; demonstrates set-based detection (no NMS) and lets users compare timings via the Benchmark panel.
* **Rough effort**: trivial — share `_buildDetectModel`, add REF entry, add model picker to `DetectRuntimePanel.jsx`.

### 1.4 RT-DETR object detection (PekingU/rtdetr_r50vd)

* **dist**: `PekingU-rtdetr_r50vd.composed.wasm`
* **capability name**: `detect` (third ref alongside YOLOv8n + DETR)
* **model ref**: `onnx-community/rtdetr_r50vd` (verify public access; may need Xenova mirror)
* **UX**: third option in the Detect model picker.
* **Rough effort**: trivial — same as 1.3.

### 1.5 SmolLM text generation (HuggingFaceTB/SmolLM2-135M-Instruct)

* **dist**: `HuggingFaceTB-SmolLM2-135M-Instruct.composed.wasm`
* **capability name**: `generate` (new)
* **model ref**: `HuggingFaceTB/SmolLM2-135M-Instruct` (ONNX export in `onnx-community/` or `Xenova/` — verify)
* **UX**: chat-shape panel (prompt + generated completion); stream tokens incrementally via `tegmentum:ai/text-generation` WIT if the composed guest exposes streaming.  Max-tokens + temperature controls.
* **Shape notes**: 135M quantized ≈ 90 MB.  First infer is slow (shader compile + initial attention cache); steady state is the per-token latency.  WebGPU EP essential for anything interactive.
* **Rough effort**: 1-2 days — streaming decode loop needs careful wiring; sampling (greedy vs top-k vs temperature) lives in facade or guest.

### 1.6 T5 text-to-text (text-generation.t5)

* **dist**: `text-generation.t5.composed.wasm` + `text-generation.t5.past-kv.composed.wasm`
* **capability name**: `t5-generate` or absorb into `generate`
* **model ref**: `Xenova/t5-small` (public ONNX)
* **UX**: text input → text output; prefix like `summarize: …` or `translate English to German: …` to steer.
* **Shape notes**: encoder-decoder with past-kv cache (`.past-kv.composed.wasm` is the variant that uses incremental decode).  Lighter than SmolLM; good for a first text-generation lane.
* **Rough effort**: 1 day.

### 1.7 Llama via ggml-webgpu

* **dist**: `text-generation.via-ggml-webgpu.composed.wasm`
* **capability name**: `generate` (another backend variant)
* **model ref**: a `.gguf` file (not a HuggingFace model repo in the standard sense — may need custom loader)
* **UX**: proof the Phase-2 Path D ggml-webgpu substrate works end-to-end through the facade.  Currently exposed indirectly via the Llama-WebGPU and VLM-WebGPU tabs (adopt-mode).
* **Shape notes**: `web/public/runtime/` would need `.gguf` byte handling.  Likely overlaps with Llama-WebGPU tab's current implementation.
* **Rough effort**: 1 day exploratory, then follow-up for parity with the adopt-mode Llama-WebGPU panel.

### 1.8 Llama via llama-cpp / mock / scripted / openai-remote

* **dists**: `text-generation.via-{llama-cpp, mock, scripted, openai-remote}.composed.wasm`
* **capability name**: `generate` with backend-ref variants
* **UX**: not standalone panels — these are **alternate runtimes** behind the same WIT.  Expose through the Benchmark panel so users can compare the four runtimes on the same prompt + model.  mock/scripted don't produce real text; `openai-remote` needs an API key and reaches out through `wasmos:browser/fetch`.
* **Rough effort**: half-day to wire into Benchmark; `openai-remote` demo tab is a separate half-day (auth UX).

## Tier 2 — components without pre-built composed artifacts

Each needs a `cargo build --release --target wasm32-wasip1 -p <crate>` +
`wasm-tools component new --adapt` + a plan-compose script to plug into
`inference-provider-ort` / `host:artifact-service` / etc.  Then Tier-1
steps apply.

### 2.1 Depth estimation (depth-estimate-component)

* **crate**: `crates/depth-estimate-component`
* **capability name**: `depth`
* **candidate models**: `Xenova/depth-anything-small-hf`, `Intel/dpt-hybrid-midas` (ONNX export)
* **UX**: image upload → heatmap-rendered depth overlay (colormap: inferno or viridis).  Visually impressive.
* **Shape notes**: single-model (no two-graph).  Preprocess + inverse-depth-map post is cognition-side.
* **Rough effort**: 1-2 days (component rebuild + compose + model fetch + heatmap renderer).

### 2.2 TrOCR recognize + text-detect (OCR pipeline completion)

* **crates**: `crates/trocr-recognize-component`, `crates/text-detect-component`, `crates/ocr-pipeline-component`
* **capability name**: `ocr` (replaces the current scaffold)
* **candidate models**:
  - text-detect: CRAFT via `Xenova/craft-mlt-25k`
  - trocr: `Xenova/trocr-small-printed` (encoder + decoder)
* **UX**: image upload → text-region boxes + recognized text per region, drawn on canvas.
* **Shape notes**: 2-stage pipeline.  Needs @0.2.12 migration of trocr-recognize + text-detect first (same recipe GLiNER + ocr-pipeline needed — check Cargo.toml for `wit-bindgen-rt` vs inline macro).  Two model refs in REF_REGISTRY.
* **Rough effort**: 2-3 days.

### 2.3 Hand landmarks (palm-detect + landmarks-model + landmarks-decode)

* **crates**: `palm-detect-component`, `landmarks-model-component`, `landmarks-decode-component`
* **capability name**: `landmarks-hand`
* **candidate models**: Google MediaPipe palm-detection + hand-landmarks (TFLite via LiteRT, or ONNX exports)
* **UX**: webcam frame or image upload → 21 landmarks drawn per detected hand.  Great for a video demo but LiteRT means we hit the browser-LiteRT-not-wired blocker (same as Classify-wit).
* **Shape notes**: three-component pipeline + LiteRT host (not yet in browser).  Blocked on the same LiteRT backend Classify needs.
* **Rough effort**: deferred until browser LiteRT lands.

### 2.4 Optical flow (flow-estimate-component)

* **crate**: `crates/flow-estimate-component`
* **capability name**: `flow`
* **candidate models**: RAFT-small via `onnx-community/raft-small` (verify)
* **UX**: upload two images / two frames → flow field rendered as HSV (direction = hue, magnitude = value).
* **Rough effort**: 2 days.

### 2.5 Object tracking (track-bytetrack-component / track-sam2-video-component)

* **crates**: `crates/track-bytetrack-component`, `crates/track-sam2-video-component`
* **capability name**: `track`
* **UX**: upload a short video → per-frame boxes with persistent track IDs.  ByteTrack is cheap (uses existing detect output); SAM-2 video is heavier.
* **Rough effort**: 2 days ByteTrack; 3-4 days SAM-2 video.

### 2.6 SAM-2 prompt-based segmentation (segment-sam2-component)

* **crate**: `crates/segment-sam2-component`
* **capability name**: `segment-sam2` (new, alongside the existing semantic-segment)
* **UX**: image upload + point/box prompts (click to drop points, drag to draw box) → interactive mask.
* **Shape notes**: two-graph (image-encoder + mask-decoder, with memory-attention state for video).  Mentioned explicitly in `segment-component/src/lib.rs` header as living in this sibling crate.
* **Rough effort**: 3-4 days.

### 2.7 Voice activity detection (webrtc-vad-component)

* **crate**: `crates/webrtc-vad-component`
* **capability name**: `vad`
* **UX**: mic input → live visualization of speech / silence regions.  Low-latency on CPU.  Pairs well with Whisper (gate transcription on VAD-detected speech).
* **Rough effort**: 1 day.

### 2.8 Static-table phonemizer (static-table-phonemizer-component)

* **crate**: `crates/static-table-phonemizer-component`
* **capability name**: `phonemize`
* **UX**: text input → IPA phonemes.  Diagnostic for the speech stack; useful alongside Speech-WIT.
* **Rough effort**: half-day — small component, text-in/text-out.

## Tier 3 — scaffold completions (already have tabs)

### 3.1 OCR

See 2.2 above.  Panel scaffold already in place.

### 3.2 Classify (LiteRT)

Blocked on browser-side `host:litert-runtime/runtime@0.1.0` implementation
— needs a sibling to `makeOnnxImpls` in `_bindgen-shared.js` that bridges
LiteRT WebGPU bindings.  Significant infrastructure work (multi-week).
Current trap stubs render in panel; functional lane requires either:
  * Build a browser-side LiteRT runtime (via `litert-wasm`), OR
  * Switch classify-litert's composition to use `host:onnx-runtime`
    instead (reduces to a ViT-style classify lane; 2.2 above is simpler).

## Suggested ordering

Highest ratio of "demo visibility per unit of work":

1. **ViT image classify** (1.2) — half-day, fully visible, Tier 1.
2. **DETR / RT-DETR as second detect refs** (1.3 + 1.4) — trivial additions once ViT lands (same shape as segment did for the ref-based facade).
3. **Whisper** (1.1) — biggest showpiece, 1-1.5 days.
4. **Depth estimation** (2.1) — most visually striking, 1-2 days.
5. **SmolLM text-generation** (1.5) — 1-2 days; opens the generate capability.
6. **T5** (1.6) — half-day once SmolLM infrastructure lands.
7. **OCR completion** (3.1 / 2.2) — 2-3 days; moves scaffold → functional.
8. **VAD** (2.7) — pairs with Whisper for a "listen then transcribe" demo.
9. **Phonemize** (2.8) — half-day diagnostic.
10. Everything else is Tier 2 and gated on either LiteRT backend or novel per-capability UX.

## What this plan does NOT include

* Browser-side LiteRT runtime (gates Classify + hand-landmarks).
* Any .gguf-based LLM path beyond the already-live Llama-WebGPU / VLM-WebGPU adopt-mode tabs.
* Replacing adopt-mode speech (end-to-end TTS works through Speech-WIT with OPFS staging as of 2026-10-03).
* Multi-model pipelines beyond what WIT compositions already assemble
  (OCR text-detect + trocr, segment semantic + SAM-2).  Multi-capability
  pipelines like "detect → classify" belong in `cognition-pipeline`, not
  this plan.
* Pose estimation, face detection, or other vision tasks whose
  components don't already exist in `crates/`.
