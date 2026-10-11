# Milestone 10 — Second Semantic Workload Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: docs/architecture.md Part I §18 Milestone 10 — "After TTS works,
implement either `transcribe()` or `detect()`. Prefer whichever workload
most strongly tests assumptions discovered during Inflect
implementation."

Reads on top of the earlier milestone docs. The load-bearing prior work
this plan builds on:

- [`milestone-2-decomposition.md`](milestone-2-decomposition.md) — the
  stage-classification discipline this plan copies for §3.
- [`milestone-3-speech-wit.md`](milestone-3-speech-wit.md) — the design
  discipline that keeps semantic APIs from prematurely generalising.
- [`milestone-5-completion.md`](milestone-5-completion.md) §4 — the
  generic `tegmentum:ai/inference` seam this workload reuses without
  modification.
- [`milestone-7-completion.md`](milestone-7-completion.md) §3 — the
  provider-manifest + `wac plug` composition pattern.
- [`milestone-8-completion.md`](milestone-8-completion.md) §5 — the
  temporary-modality-codec import pattern
  (`tegmentum:inflect/phonemizer`) this plan generalises to a second
  codec.

Same discipline as the earlier plans: opinionated defaults, alternatives
spelled out, open questions surfaced for user review before execution
begins.

---

## 1. Workload selection — the load-bearing early decision

The arch doc leaves the second-workload choice open with one criterion:
"whichever most strongly tests assumptions discovered during Inflect
implementation." Two candidates.

### 1.1 Option A — `tegmentum:ai/speech.transcribe(audio) -> transcription`

Automatic speech recognition. Symmetric with `synthesize()`; the same
`speech` interface grows a second function. Reference model: Whisper
(OpenAI, MIT license; ONNX exports on Hugging Face at
`onnx-community/whisper-*` and `Xenova/whisper-*`).

Reuses: same `tegmentum:ai/speech` interface (`transcribe` slots in
next to `synthesize`, sharing the `audio` record), same
`tegmentum:ai/inference` seam (encoder + decoder — exactly the
multi-graph shape M5 designed for).

Stress-tests:

- **Autoregressive decoding loop.** Whisper decodes one token at a
  time; each step is a separate `invoke("decoder", …)` call. Where
  Inflect crosses the inference seam twice per chunk, Whisper crosses
  it O(tokens) times per second of audio — potentially hundreds of
  round trips per call. Exactly the boundary-cost concern arch doc
  Part II §25 warns about, and M5 §3.1 deferred.
- **Audio input handling.** Arch doc §1 sketches container-decode →
  resample → channel-conversion → VAD → chunking → feature-extraction.
  None of that exists for `synthesize()`.
- **A second modality codec** — but symmetrically (audio-in,
  audio-out already exists, so the codec shape is familiar).
- **Tokenizer + detokenizer.** GPT-2-style BPE, plus special-token
  vocabulary for language/task/timestamps.

### 1.2 Option B — `tegmentum:ai/vision.detect(image, options) -> list<detection>`

Object detection. Fully new modality. Reference model: YOLOv8n
(Ultralytics, AGPL-3.0 upstream but weights permissively
redistributable via `Xenova/yolov8n` and equivalent ONNX exports).

Reuses: same `tegmentum:ai/inference` seam (YOLOv8n is single-graph;
even simpler than Inflect), same provider-manifest + `wac plug`
composition (M7), same phonemizer-shape pattern for its modality codec
(image decoder in place of espeak-ng).

Stress-tests:

- **A brand new WIT interface.** First component to export something
  other than `tegmentum:ai/speech`. Directly tests whether the M3
  discipline generalises to a second interface, or whether we baked
  speech-specific assumptions into the pattern that don't survive
  contact with a non-audio workload.
- **Structured output.** `list<detection>` with box + label +
  confidence is a genuinely different output shape from `audio`. Tests
  whether the result-payload side of the semantic API generalises
  beyond media-blob returns.
- **Postprocessing weight.** Arch doc §1's object-detection sketch
  explicitly names non-inference postprocessing (confidence filtering,
  NMS, coordinate conversion, label mapping) as substantial glue. The
  canonical example of arch doc §21's "encapsulate the model"
  principle — the semantic component earns its keep because
  postprocessing is non-trivial and application-agnostic.
- **A different modality codec.** Image decoding (JPEG, PNG, WebP)
  instead of phonemization. Symmetric shape but stress-tests whether
  the temporary-codec-import pattern generalises.
- **Smaller model artifact.** YOLOv8n is ~6 MB (FP32 ONNX);
  Whisper-tiny is ~39 MB, base 74 MB, small 244 MB. Side-steps the
  artifact-size fight, which belongs to WasmOS-artifact-service work
  (M7 gate 5, deferred) rather than second-workload work.

### 1.3 Recommendation — `detect()`

**Chosen: `detect()`**, backed by YOLOv8n (YOLOv5-Nano as fallback).

Justification against the arch-doc criterion:

- **`detect()` tests interface generalisation. `transcribe()` mostly
  re-uses it.** M3's speech WIT was designed for one workload; we have
  no evidence yet that the *discipline* generalises. A second workload
  in the same family (transcribe) validates the discipline weakly. A
  second workload in a new family (detect) validates it strongly. Arch
  doc §14 enumerates four future interfaces (`speech`, `vision`,
  `text`, `image`) — we need to prove the pattern crosses interface
  boundaries.
- **`detect()`'s postprocessing is richer.** NMS + coordinate
  transforms + label lookup are the canonical example of the
  "substantial non-inference glue" from arch doc §1 and §10. Whisper's
  postprocessing (detokenization, timestamp alignment) is concrete but
  less architecturally illuminating.
- **`detect()` has a cleaner output-shape story.** `list<detection>`
  is a structured record type. Whisper output is a string plus optional
  segment records; structurally simpler.
- **`detect()` avoids the autoregressive-loop scope explosion.**
  Whisper's inner decoder loop would force M10 to answer M5's
  deferred boundary-cost question (resource-based tensors, or a
  stateful inference session that keeps buffers on the provider side).
  That's a real question and it deserves its own milestone;
  entangling it with the interface-generalisation question would
  confuse both.
- **`detect()`'s model artifact is small enough to punt on WasmOS
  artifact fetch.** ~6 MB fits comfortably in `--model-dir`.
  Whisper's ~40–250 MB forces the artifact-service question that M7
  gate 5 deferred.
- **`detect()` costs less to verify.** A single image → single
  detection list; the reference is any Python ultralytics install.
  Whisper's ground truth is WER against a transcription — a real
  number, but one we'd need an evaluation harness for. "Same bounding
  boxes within IoU tolerance" is a much cleaner acceptance criterion
  than "same transcription within WER tolerance".

Cost of the recommendation:

- **We don't yet test the boundary-cost pain point.** Whisper's inner
  loop would. Acceptable — that pain point is best answered when M9's
  alternative provider (TVM/AOT) is on the table, where per-op cost
  differences between ORT and TVM actually get measured.
- **Vision interface design lands cold** — no second speech-family
  caller to validate `speech`'s growth path (the M3 doc §5 "deferred"
  list stays deferred). Acceptable — that growth path was already
  partly validated by M6/M7/M8; a second same-family workload would
  be incremental rather than illuminating.

Fallback: if the vision-interface design turns out to be blocked
(image codec impossibility, YOLO ONNX operator gap, licensing
surprise), M10 falls back to `transcribe()` with a Whisper-tiny
reference. §9 tracks the specific blockers to watch for.

---

## 2. Definition of done

M10 is done when all of the following hold:

1. **A new WIT interface** — `wit/vision.wit`, package `tegmentum:ai`,
   interface `vision`. Contents match §4.2–§4.4. Design rationale
   documented inline the same way `wit/speech.wit` documents its
   choices.
2. **A new component crate** — `crates/detect-component/` compiles to
   a WebAssembly component that exports `tegmentum:ai/vision` and
   imports `tegmentum:ai/inference` (unchanged from M5) plus a
   temporary modality codec (§4.5).
3. **The M5 inference seam is unchanged.** Not a single WIT change to
   `wit/inference.wit`. The seam has to accommodate the second
   workload as-is, or we've learned something important about where
   the abstraction leaked. If a change is required, it becomes an
   explicit contingent sub-task (§5) with its own justification.
4. **Test host runs the component end-to-end.**
   `crates/detect-component-host/` — sibling of
   `crates/inflect-component-host/` — instantiates the component with
   a real YOLOv8n ONNX model and a real test image, exercises
   `detect()`, and produces a JSON list of detections that a golden
   fixture matches within IoU tolerance (§7).
5. **Every existing Inflect test still passes.** 32 lib + 3 host + 1
   e2e in the vanilla path; M6 browser demo unchanged; M7
   wasmos-embedder path unchanged. M10 lands as pure addition.
6. **A new WasmOS-side provider manifest.**
   `crates/detect-component/` ships a `wasmos-provider-manifest`
   custom section declaring `tegmentum:ai/vision` provided. The M7
   `inference-provider-ort` component and the composed provider-plug
   recipe are exercised without modification.
7. **Docs closed out.** `docs/milestone-10-completion.md` in the same
   shape as `milestone-4/5/7-completion.md`. §5 status table filled in.

**Non-goals for M10:**

- **No `transcribe()`.** Deferred as a later-milestone
  second-family workload.
- **No boundary-cost work.** M5 §3.1's resource-based tensor path
  stays deferred. If YOLOv8n's tensor sizes make the value-based path
  visibly painful, we log the number and move on.
- **No WasmOS-artifact-service work.** Model bytes come off disk via
  `--model-dir`, same as M5 and M7.
- **No browser demo.** Analogous to the M4→M6 gap; the browser demo
  lands as a separate milestone. The component MUST be
  architecturally browser-ready but the demo itself is out of scope.
- **No multi-model support.** One reference model hardcoded by name,
  same shortcut Inflect took.
- **No espeak-ng-style codec bundling required.** The image codec
  starts as a temporary WIT import (§4.5); a follow-up sub-task
  bundles a Rust decoder.

---

## 3. Pipeline decomposition

Every stage from `image` in to `list<detection>` out. Same shape as
[`milestone-2-decomposition.md`](milestone-2-decomposition.md) §1.

```
Caller: image { data: encoded-bytes, format: jpeg|png|webp }
   │
   ▼    ┌── inside crates/detect-component/ ────────────────────┐
        │ image::decode        encoded bytes → RGB(u8) HWC      │
        │  (WIT import; 10.6 bundles image crate)               │
        │       ↓ width, height, rgb: Vec<u8>                   │
        │ preprocess::letterbox → 640x640 (114,114,114) padding │
        │       ↓ RGB HWC + pad_x, pad_y, scale                 │
        │ preprocess::normalise u8 → f32 / 255.0                │
        │ preprocess::to_tensor HWC → CHW [1,3,640,640]         │
        │       ↓                                               │
        │ INFERENCE via tegmentum:ai/inference:                 │
        │   invoke(model, "default", [images=…])                │
        │       ↓ Tensor [1,84,8400] f32                        │
        │ postprocess::split   rows 0..4 = xywh centre;         │
        │                      rows 4..84 = 80 class scores     │
        │ postprocess::filter  drop where max score < threshold │
        │ postprocess::nms     per-class greedy NMS             │
        │ postprocess::coord_transform  undo letterbox          │
        │ postprocess::label_lookup     via model.metadata      │
        │ postprocess::cap_max          sort + truncate         │
        └───────────────────────────────────────────────────────┘
   │
   ▼    list<detection> — label + confidence + normalised xywh
Caller renders / logs / feeds into downstream logic.
```

### 3.1 Stage classification

| # | Stage | Location today | Target | Seam | Note |
| --- | --- | --- | --- | --- | --- |
| 1 | Encoded-image input | caller | **caller** | A | Analogous to `text: string` for synthesize. |
| 2 | `image::decode` | *(new)* | **semantic** via temp import | new codec seam | 10.5 imports; 10.6 bundles `image` crate. |
| 3–5 | letterbox / normalise / to_tensor | *(new)* | **semantic** | (none) | Standard preprocessing. |
| 6 | **YOLOv8n inference** | *(new)* | **inference provider** | B | Single graph, single crossing per call. |
| 7–9 | split / filter / NMS | *(new)* | **semantic** | (none) | Rich postprocessing pipeline. |
| 10 | coord_transform | *(new)* | **semantic** | (none) | Undo letterbox. |
| 11 | label_lookup | *(new)* | **semantic** | B (via metadata) | `labels.json` via `model.metadata`. |
| 12 | cap_max | *(new)* | **semantic** | (none) | Sort + truncate. |
| 13 | Rendering | caller | **caller** | A | Analogous to `<audio>` playback. |

Every stage except (1), (6), and (13) lives inside
`crates/detect-component/`. That's the arch doc §21 principle applied
to a different modality — the caller does no image-tensor math, no
NMS, no coordinate munging. Seam B is crossed exactly twice per
`detect()` call (once for `load`, once for `invoke`) — contrast with
Inflect's 2N crossings per synthesize call.

### 3.2 Model loading

```
inference::load("yolov8n")
        │
        ▼
provider resolves name → { yolov8n.onnx, labels.json }
        │
        ▼
model.metadata("labels.json") — JSON list of 80 COCO class strings
        │
        ▼
Component caches labels[Vec<String>] for the session lifetime
```

`labels.json` is model-family metadata (COCO 80 for YOLOv8n; different
for a yolo-oiv7 variant, different for a custom-trained model). The
component reads it via `metadata()` — the same seam Inflect uses for
`config.json` — so the label vocabulary travels with the model bundle
without requiring the component to hardcode it.

---

## 4. Load-bearing design decisions

Six calls to make. All recommended defaults; overrides in §8.

### 4.1 WIT interface shape — new `vision` interface

**Chosen:** new interface, new file, package `tegmentum:ai`.

```
wit/
├── inference.wit    # unchanged (M5)
├── speech.wit       # unchanged (M3)
├── vision.wit       # new
└── world.wit        # grows a new `detect` world
```

Alternatives: extending `speech` is nonsense (different modality,
unrelated types). A new package `tegmentum:vision` would work but
breaks arch doc §14's `tegmentum:ai/{speech,vision,text,image}`
taxonomy and creates a second package to keep in sync with WasmOS's
standard-names table. A multi-interface `vision.wit` covering
`detect`, `classify`, and `segment` at once is premature — the arch
doc lists them all as future work but M10 only builds `detect`.

### 4.2 Image input representation

**Chosen:** encoded bytes + format hint.

```wit
enum image-format { jpeg, png, webp }

record image {
    data: list<u8>,
    format: image-format,
}
```

| Option | Pro | Con |
| --- | --- | --- |
| **Encoded bytes + format hint (chosen)** | Matches what callers naturally hold. Decoding lives inside the component per arch doc §1. One codec choice inside the component. | Requires an image codec inside the component (§4.5). |
| Raw decoded pixels `{ width, height, format, pixels }` | Symmetric with `speech.audio`. No codec problem. | Every caller re-solves the codec problem. |
| Variant supporting both | Flexible. | Two APIs for one job; the M3 rejection of premature generalisation applies. |
| Resource | Streams large images without a full-buffer copy. | Overkill: a 640x640 RGB image is ~1.2 MB decoded, ~50–200 KB as JPEG. Same trade-off M3 §2 made against a stream resource for audio. |

The encoded-bytes choice deliberately breaks the "raw at the seam"
symmetry with speech. Rationale: for TTS the model *produces* audio
and the caller receives it, so the natural handoff is what the model
produces. For detect the caller *has* the image (fetched, decoded, or
captured) and the model consumes a normalised tensor. Both follow
the same underlying principle ("hand off at the shape most natural to
the party that isn't the semantic component") applied to opposite
ends of the pipeline.

The `image-format` enum covers >95% of web-shipped images. WebP is
included because modern browsers ship it by default from
`canvas.toBlob`. Adding TIFF, BMP, AVIF, or HEIC is a new variant
when a caller needs one — same discipline as M3's error variants.

### 4.3 Detection output shape

**Chosen:** normalised xywh, list of detection records.

```wit
record bounding-box {
    /// Normalised coordinates in [0.0, 1.0] relative to input W (x)
    /// and H (y). (0,0) is top-left. Absolute pixel coordinates are
    /// the caller's responsibility (multiply by input dimensions).
    x: f32, y: f32, width: f32, height: f32,
}

record detection {
    /// Human-readable class label — the model's own vocabulary,
    /// verbatim (COCO categories like "person", "car").
    label: string,
    /// Model confidence in [0.0, 1.0]. Ordinal, not calibrated.
    confidence: f32,
    /// Predicted bounding box in normalised coordinates.
    box: bounding-box,
}
```

Alternatives considered:

- **Absolute pixel coordinates.** Requires carrying image dimensions
  through the pipeline into the output. Caller already knows the
  dimensions; multiplication is trivial.
- **`(x1, y1, x2, y2)` corner-pair.** COCO's native format;
  equivalent info. xywh matches ONNX YOLO output convention and is
  what most rendering code wants.
- **Class index instead of string label.** Smaller wire size but
  callers need the class-index-to-label mapping, which is
  model-family-specific. Same argument as M5's `metadata()` seam.
- **Structured class `{ index: u32, label: string }`.** Bloats the
  wire without a caller who needs the index. If one arrives, add a
  variant.

### 4.4 Detection options

**Chosen:** three optionals matching the YOLOv8 CLI defaults.

```wit
record detection-options {
    /// Discard below-threshold detections. Default 0.25.
    confidence-threshold: option<f32>,
    /// IoU threshold for NMS. Default 0.7.
    iou-threshold: option<f32>,
    /// Max detections returned (post-NMS). Default 300.
    max-detections: option<u32>,
}
```

Same discipline as `synthesis-options`: every field optional,
component documents its defaults.

Deliberately left out: class filter (callers can filter the returned
list themselves; add when a latency-sensitive caller arrives),
multi-scale inference / test-time augmentation (model-family
specific), input-tensor letterbox strategy (implementation detail).

### 4.5 How the component decodes images — temporary WIT import

**Chosen:** temporary import `tegmentum:vision/image-codec`, same
phonemizer-shape stopgap M4.C used.

```wit
package tegmentum:vision;

/// TEMPORARY — Milestone 10 unblocker analogous to
/// tegmentum:inflect/phonemizer per milestone-4-plan.md §4.C.
/// Bundled in 10.6; this interface disappears then.
interface image-codec {
    variant decode-error {
        unsupported-format(string),
        malformed(string),
    }
    record decoded-image {
        width: u32,
        height: u32,
        /// RGB, three bytes per pixel, row-major.
        rgb: list<u8>,
    }
    decode: func(data: list<u8>, format: string)
        -> result<decoded-image, decode-error>;
}
```

Alternatives:

- **Bundle image codecs at the start.** The Rust `image` crate
  compiles cleanly to `wasm32-wasip1` (unlike `ort`). Cost:
  ~200–500 KB depending on format features. **Would work.** The only
  reason not to start here is that the phonemizer-shape import
  pattern is exactly what M4/M8 established as the way to unblock
  while keeping bundling as a follow-up. §8.2 asks the user to
  confirm this ordering.
- **Require raw pixels from the caller.** §4.2 already ruled this
  out.
- **Reuse a host provider through the M7 `wac plug` recipe.** Same
  shape, more machinery. That's what 10.5 does anyway.

Follow-up sub-task 10.6 bundles `image` and deletes this import;
mirrors the M4.6 espeak-ng arc.

Package `tegmentum:vision` matches the M7 rename rule (WasmOS's
standard-names table admits `tegmentum:*`; `internal:*` is
forbidden — M7 §3.2).

### 4.6 Model source and provider — no change to the M5 seam

**Chosen:** the M5 `tegmentum:ai/inference` seam is enough. No
changes to `wit/inference.wit`.

Why this is a real decision, not a default:

- **YOLOv8n is single-graph.** M5's `resource model` shape (multiple
  named graphs per bundle) supports a single-graph model trivially —
  `graphs()` returns `["default"]` (or the exporter's name),
  `invoke(model, "default", inputs)` runs inference. Strict subset of
  Inflect.
- **YOLOv8n I/O is named f32 tensors** — the Float32 variant of M5's
  `tensor-data` already covers this.
- **YOLOv8n uses standard ONNX ops** (Conv, Add, Mul, Sigmoid,
  Concat, Split, Softmax, Reshape, Transpose, Slice, Gather) — all
  supported by ORT 1.22, the version M5's provider bundles.

If a specific YOLOv8n export embeds NMS as a graph op, ORT supports
`NonMaxSuppression`. §9 tracks this as low-risk to verify during 10.4.

The negative result — "we tried a genuinely different workload and
the inference seam didn't need to change" — is the strongest possible
validation of M5's design. If a change *is* required, this plan is
the wrong document; write a new one for the seam change first.

**Model artifact:** YOLOv8n exported via
`yolo export model=yolov8n.pt format=onnx`. Published mirrors:
`Xenova/yolov8n` (Hugging Face), `ultralytics/assets` (GitHub
Releases). Weights permissively redistributable under the AGPL-3.0
exception for pretrained models used as-is (see §9 risk).

Component asks for `"yolov8n"` by name (hardcoded, same shortcut as
Inflect's `"inflect-nano"`). Host maps the name to a directory
containing `yolov8n.onnx` + `labels.json`. Labels come back via
`model.metadata("labels.json")` — same seam Inflect uses for
`config.json`.

---

## 5. Sub-task breakdown

Each sub-task is one PR / one commit's worth of work. 10.2 depends on
10.1; 10.3–10.7 chain sequentially.

**Status (post-execution):**

| # | Status | Commit |
| --- | --- | --- |
| 10.1 | landed | WIT + world scaffold |
| 10.2 | landed | crate scaffold + pure-function stages |
| 10.3 | landed | postprocessing (NMS, coord transform, label lookup) |
| 10.4 | landed | detect-component-wasmos-host + e2e test |
| 10.5 | landed | image-codec-provider-image + `wac plug` recipe (retired by 10.6) |
| 10.6 | landed | codec bundling — `image` crate inlined into detect-component; provider crate + WIT import deleted (see [`milestone-10-completion.md`](milestone-10-completion.md) §5.1) |
| 10.7 | landed | [`milestone-10-completion.md`](milestone-10-completion.md) |

### 10.1 — WIT design + world scaffold

Add `wit/vision.wit` (§4.2–§4.4), `wit/deps/tegmentum-vision/image-codec.wit`
(§4.5), and a new `world detect { import inference; import
tegmentum:vision/image-codec; export vision; }` in `wit/world.wit`
alongside `world inflect`. Verify with `wasm-tools`. WIT only.

### 10.2 — Crate scaffold + pure-function stages

`crates/detect-component/` scaffolded like `crates/inflect-component/`
(cargo-component, `wit-bindgen-rt`, `["cdylib","rlib"]`,
`provider-manifest.json` sidecar, `#[link_section]` per
`crates/inflect-component/src/lib.rs:38-42`, `world = "detect"`).
Ported with unit tests and golden fixtures against a Python
ultralytics reference: `preprocess::letterbox` (resize + grey pad),
`preprocess::normalise` (u8 → f32/255), `preprocess::to_tensor` (HWC
→ CHW), `postprocess::confidence_filter`, `postprocess::box_convert`
(centre-xywh → top-left-xywh + normalise). Fixtures in
`tests/fixtures/`.

### 10.3 — Postprocessing pipeline

`postprocess::nms` (per-class greedy NMS, ~40 lines),
`postprocess::coord_transform` (undo letterbox),
`postprocess::labels` (`labels.json` → class-index lookup). Wire the
whole pipeline in `lib.rs` behind `Guest::detect`. First end-to-end
run against a stub deterministic inference proves the plumbing.

### 10.4 — Native host + e2e test

`crates/detect-component-host/` — wasmtime + wasmtime-wasi sibling of
`crates/inflect-component-host/`. Provides `tegmentum:ai/inference`
natively via the shared `inflect-ort-kernel` (`ff8dd3f`) and
`tegmentum:vision/image-codec` natively via the `image` crate. CLI:
`--model-dir <dir> --image <path> [--confidence 0.25] [--iou 0.7]
[--output detections.json]`. `tests/e2e.rs` runs against `bus.jpg`,
asserts fixture match within IoU tolerance (§7).

### 10.5 — WasmOS provider-manifest + `wac plug` recipe

`crates/detect-component/provider-manifest.json` (parallel to
Inflect's). Extend `scripts/compose.sh` with a `detect` mode —
plugs the codec provider, leaves inference unresolved for the
embedder. `crates/detect-component-wasmos-host/` — same
wasmtime-direct approach M7.5 used. Verify `wasmos-inspect` enumerates
the new component's manifest.

### 10.6 — Bundle image codec, delete the codec import

Depend on the `image` crate (RGB + JPEG + PNG + WebP features only).
Wire the in-crate codec behind the same `decode` shape. Delete
`wit/deps/tegmentum-vision/image-codec.wit`, the import from
`world detect`, the codec-provider crate, and the codec-plug from
`scripts/compose.sh`. Verify e2e still passes; expect ~200–500 KB
wasm growth. Update `provider-manifest.json`.

If 10.6 spikes badly, park — milestone still ships with the import
(Inflect precedent: M4 shipped with the phonemizer import; M4.6
landed the bundling later).

### 10.7 — Completion doc

`docs/milestone-10-completion.md` in the M4/M5/M7 shape. Update this
plan's §5 status table. Update `docs/milestone-7-completion.md` §7
to mark M10 as no longer deferred. Consider marking `detect()`
implemented in `docs/architecture.md` §14.

### Contingent sub-task 10.X — inference-seam change

If §4.6's negative result turns positive (i.e. the M5 seam turns out
to need a change to support detect), that becomes 10.X with its own
justification. Not expected; called out here so the plan tracks it.
Landing 10.X blocks 10.4 and later.

---

## 6. Migration story

Pure addition. Nothing existing breaks:

- **Inflect component, native host, wasmos host, browser demo:
  untouched.** WIT files it depends on don't change; `world.wit` gains
  a new sibling world.
- **Shared infrastructure:**
  - `crates/inflect-ort-kernel/` (`ff8dd3f`) gets its first non-Inflect
    consumer via `crates/detect-component-host/`. First real test of
    whether the extraction was clean or accidentally kept
    Inflect-specific assumptions. If it grew them (unlikely per the
    M8 audit), M10 surfaces and fixes them — worth calling out as a
    generalisation test.
  - `crates/inference-provider-ort/` — no changes. Stubbed wasm-side
    provider from M7 stays stubbed; native embedders satisfy
    inference the same way M7.5 does.
  - `scripts/compose.sh` grows a `detect` mode alongside `inflect`
    and `inflect-partial`.
- **WasmOS host:** no changes beyond `wasmos-inspect` picking up the
  new component's manifest.

M4/M5-shape workspace growth: one new component crate, one new native
host, one new WasmOS host, one WIT file, one WIT dep dir.

---

## 7. Testing strategy

Same three tiers as M4/M5/M7.

### 7.1 Rust unit tests

Every ported function has a golden vector against a Python
ultralytics reference. Fixtures in
`crates/detect-component/tests/fixtures/`:

- `letterbox` — 800x600 → 640x640, expected padding values.
- `normalise` — 4x4x3 u8 with known values → known f32 output.
- `nms` — 5 hand-picked overlapping boxes with hand-computed
  keep/drop at IoU 0.5, 0.7.
- `coord_transform` — inverse of letterbox for known padding.
- `labels` — deterministic parse of a fixture `labels.json`.

Total fixture directory: ~10 KB.

### 7.2 Component-integration test — the reference bounding boxes

**Ground truth:** run Python ultralytics against the canonical
`bus.jpg` (Ultralytics assets repo,
`releases/download/v0.0.0/bus.jpg`, 810x1080). YOLOv8n at defaults
(confidence=0.25, iou=0.7) produces a well-known five-detection set:
four `person` + one `bus`. Exact coordinates depend on the ORT
version, so the fixture records boxes with a tolerance:

```json
[
  {"label": "bus",    "confidence_min": 0.85, "box_iou_target": 0.95, "box": {...}},
  {"label": "person", "confidence_min": 0.80, "box_iou_target": 0.90, "box": {...}}
]
```

**Acceptance:** for each fixture detection, the component's output
contains a same-label detection whose IoU against the fixture box is
>= `box_iou_target` and whose confidence is >= `confidence_min`.
Additional low-confidence detections are unconstrained.

**Fallback fixture:** COCO validation image `000000000139.jpg`
(alarm-clock, potted-plant) as a second sanity check.

Direct analog of M4/M5's MD5-match test adapted for a workload whose
output isn't a byte-for-byte reproducible waveform. The IoU tolerance
handles ORT-version drift the same way M5's "≤2 int16 on ≤1.6% of
samples" tolerance does.

### 7.3 Regression on the Inflect side

Existing tests unchanged: 32 lib + 3 host + 1 e2e in the vanilla
Inflect path; wasmos-inflect embedder e2e (bit-exact MD5 match vs.
M5); browser demo (manual spot check). Any break means M10 is
touching things it shouldn't be.

---

## 8. Decisions (all four questions answered)

Four calls needed before implementation. All four went with the
plan's recommendation:

1. **Workload: `tegmentum:ai/vision.detect()`.** Introduces a new
   WIT interface family, a fundamentally different output shape, and
   the substantial-postprocessing case arch doc §1 explicitly names.
   Stress-tests the abstractions in ways transcribe wouldn't.
   Whisper's autoregressive decoder loop would have forced answering
   M5 §3.1's deferred boundary-cost question — deliberately deferred
   until M9's TVM path makes per-op costs measurable.
2. **Image codec delivery: import first (10.5), then bundle later
   (10.6).** Mirrors the M4/M4.6 arc; keeps 10.5 demonstrable without
   the codec-bundling spike. Also exercises the M7 `wac plug`
   machinery with a second workload.
3. **Model: YOLOv8n via the Xenova Apache-2.0 ONNX mirror.** ~6 MB
   FP32, stable ONNX export, published mirrors on Hugging Face.
   Upstream Ultralytics is AGPL-3.0, so the Xenova mirror is the
   distribution the plan follows.
4. **Component structure: one crate — `crates/detect-component/`.**
   Mirrors `crates/inflect-component/`. Split into shared
   preprocessing crates when the second consumer (`classify()` /
   `segment()`) arrives, not preemptively.

---

## 9. Risks and unknowns

Not blockers — things to watch during execution.

**Model licensing.** Ultralytics packages YOLOv8 under AGPL-3.0, but
the AGPL specifically exempts using pretrained weights as-is
(weights are data, per Ultralytics' own documentation). ONNX-exported
weights on `Xenova/yolov8n` are redistributed under Apache-2.0. If
AGPL sensitivity is a real concern (downstream permissive licensing),
YOLOv5 or an MIT-licensed YOLO fork is the fallback. Deserves an
explicit user answer before code lands; §8.3 is the companion.

**ORT operator coverage.** YOLOv8n uses Conv, Add, Mul, Sigmoid,
Concat, Split, Softmax, Reshape, Transpose, Slice, Gather — all
supported by ORT 1.22. If a specific export embeds NMS as a graph op,
ORT supports `NonMaxSuppression`. Low risk; verify during 10.4 by
opening the exported ONNX in Netron and checking the op list.

**`inflect-ort-kernel` extraction quality.** Extracted in `ff8dd3f`.
M10 is the first real test of whether the extraction was clean or
accidentally kept Inflect-specific assumptions. If it grew them
(unlikely per the M8 audit), M10 exposes them and fixes them —
architecturally useful, might grow the sub-task budget slightly.

**Image codec size cost.** Bundling `image` in 10.6 adds ~200–500 KB
depending on which format features are enabled. Acceptable —
Inflect's component is ~3.5 MB after espeak-ng bundling; a detect
component at ~7 MB (weights + 500 KB codec + Rust runtime) sits
comfortably in the same envelope. If codec size becomes an issue,
JPEG-only is the natural first cut.

**Model artifact size and delivery.** YOLOv8n ONNX is ~6 MB. Fits in
`--model-dir`; fits in `include_bytes!`. Neither approach forces the
WasmOS-artifact-service question (M7 gate 5) that stays deferred. If
a larger YOLO variant is chosen later, the artifact-service question
stays deferred but starts to actually matter.

**Autoregressive-loop gap.** Choosing `detect()` deliberately defers
the M5 §3.1 boundary-cost concern that Whisper would have forced. If
a future workload really needs that fought (LLM inference, streaming
ASR, video-model temporal chains), M10 provides no signal.
Acceptable — the boundary-cost question deserves its own milestone
(M11 or later), likely paired with M9's alternative provider work
where per-op cost differences between ORT and TVM actually get
measured.

**COCO label file.** YOLOv8n trains on COCO's 80 classes. Label file
is a JSON list of strings alongside the model. Not a technical risk
but off-by-one in class-index-to-label mapping is a classic bug;
worth an explicit unit test in 10.3.

**Two-worktree fan-out.** After 10.1, 10.2 and the codec-provider
stub could plausibly fan out to parallel agents. Not obviously worth
it — M4's four-agent fan-out worked because both espeak-ng-bundling
and the pipeline port were meaty; here the pipeline port is the
meaty one and the codec is small. Recommend serial unless the user
requests otherwise.

---

## Summary of decisions

Load-bearing choices, all recommended defaults, all overridable via §8:

| # | Decision | Choice |
| --- | --- | --- |
| §1 | Workload | `detect()` (YOLOv8n reference) |
| §4.1 | WIT interface shape | New `wit/vision.wit` under `tegmentum:ai`; interface `vision`; export function `detect` |
| §4.2 | Image input | Encoded bytes + format hint (jpeg/png/webp) |
| §4.3 | Detection output | Normalised xywh bounding box + label string + f32 confidence |
| §4.4 | Options | Three optionals: confidence-threshold, iou-threshold, max-detections |
| §4.5 | Codec import | Temporary `tegmentum:vision/image-codec` WIT import; bundled in 10.6 |
| §4.6 | Inference seam | Unchanged from M5. Any required change is a separate sub-task 10.X |
| §8.2 | Bundle timing | Import first (10.1–10.5); bundle in 10.6 |
| §8.3 | Model | YOLOv8n; YOLOv5-Nano fallback for licensing |
| §8.4 | Crate structure | One crate `crates/detect-component/`; split only when reuse demands it |

Everything else is a call the plan makes without pre-decision. Any
surprise during execution surfaces in
`docs/milestone-10-completion.md`.
