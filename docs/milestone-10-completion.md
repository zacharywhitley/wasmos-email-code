# Milestone 10 — Completion

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: reconciles [`milestone-10-plan.md`](milestone-10-plan.md). Written
after the sub-tasks landed and the verification described in §4 passed.
Milestone 10 introduces the second semantic workload —
`tegmentum:ai/vision.detect()` — as the first real test of whether the
M3–M8 abstractions generalise beyond speech.

Reads on top of the earlier docs, especially
[`milestone-3-speech-wit.md`](milestone-3-speech-wit.md) (WIT
discipline), [`milestone-5-completion.md`](milestone-5-completion.md) §4
(the `tegmentum:ai/inference` seam this workload reuses without
modification), [`milestone-7-completion.md`](milestone-7-completion.md)
§3 (the provider-manifest + `wac plug` composition pattern), and
[`milestone-8-completion.md`](milestone-8-completion.md) §5 (the
temporary-modality-codec import pattern this milestone generalises to
a second codec).

---

## 1. Status

Milestone 10 is complete for all seven sub-tasks (10.1–10.5 shipped
in the initial pass; 10.6 landed as a follow-up commit that bundled
the `image` Rust crate directly into `crates/detect-component/` and
retired the temporary `tegmentum:vision/image-codec` WIT import).
Same shape as Inflect M4 → M4.6, but simpler because no wasi-sdk
C-crate build was involved (`image` compiles cleanly to
wasm32-wasip1 out of the box).

Definition-of-done from [`milestone-10-plan.md`](milestone-10-plan.md) §2,
checked against what actually shipped:

| Gate | State |
| --- | --- |
| 1. A new WIT interface `tegmentum:ai/vision` in `wit/vision.wit`. | Held. See §2.1. |
| 2. A new component crate `crates/detect-component/` that exports `tegmentum:ai/vision`, imports `tegmentum:ai/inference` (unchanged from M5) plus the temporary codec. | Held. See §2.2. |
| 3. The M5 inference seam is unchanged — no diff to `wit/inference.wit`. | Held. **Zero-line diff to `wit/inference.wit`.** See §2.3. |
| 4. Test host runs the component end-to-end against a real YOLOv8n ONNX model + a real test image. | Held. See §4. |
| 5. Every existing Inflect test still passes. | Held. 32 lib + 1 e2e + 1 wasmos-e2e all pass bit-exact against the M5 baseline. See §4.4. |
| 6. A new WasmOS-side provider manifest, exercised through the M7 `wac plug` recipe unchanged. | Held. `scripts/compose.sh` grew a detect mode; the M7 machinery consumed it as-is. See §2.4. |
| 7. Docs closed out. | This doc. Plan §5 status table updated below. |

Sub-task status (mirrors plan §5):

| # | Status | Commit |
| --- | --- | --- |
| 10.1 | landed | WIT + world scaffold |
| 10.2 | landed | crate scaffold + preprocess pure functions |
| 10.3 | landed | postprocessing (NMS, coord transform, label lookup) |
| 10.4 | landed | detect-component-wasmos-host + e2e test |
| 10.5 | landed | image-codec-provider-image + `wac plug` recipe (retired by 10.6) |
| 10.6 | landed | `image` crate bundled into detect-component; `tegmentum:vision/image-codec` WIT import + `image-codec-provider-image` crate deleted |
| 10.7 | landed | this document |

Non-goals from plan §2 all held:

- No `transcribe()` — deferred as a later same-family workload.
- No boundary-cost work — YOLOv8n crosses the seam exactly twice per
  call (once `load`, once `invoke`); §5.2 records the observed cost.
- No WasmOS-artifact-service work — model bytes come off
  `--model-dir`, same shortcut Inflect took.
- No browser demo — that's a separate milestone (analogous to the
  M4 → M6 gap).
- No multi-model support — the component asks for `"yolov8n"` by name.

---

## 2. What shipped

Same shape as M4/M5 — one WIT file, one interface, one new component
crate, one native embedder, one provider crate, one WIT-deps directory.

### 2.1 `wit/vision.wit` — the semantic API

New file, package `tegmentum:ai`, interface `vision`. Follows the M3
discipline point-for-point (see the file itself for the full doc-
comments):

- **`image`** record — encoded bytes plus a format hint (`enum
  image-format { jpeg, png, webp }`). Deliberately breaks the
  "raw at the seam" symmetry with `speech.audio` — the file's
  doc-comment spells out why (caller has an encoded image; model
  wants a normalised tensor; hand off at the shape natural to the
  non-semantic side).
- **`detection-options`** record — three optionals matching the
  YOLOv8 CLI defaults (confidence 0.25, IoU 0.7, max 300).
- **`bounding-box`** record — normalised xywh in [0.0, 1.0]. Callers
  do the pixel multiplication themselves; carrying image dims through
  the record would be wire bloat.
- **`detection`** record — label string (verbatim from the model's
  vocabulary), f32 confidence, box.
- **`vision-error`** variant — four variants
  (`invalid-input`/`unsupported-format`/`inference-failed`/`unsupported`),
  same "coarse + string payload" discipline as
  `speech.speech-error`.
- **`detect`** function — `(image, options) -> result<list<detection>,
  vision-error>`, determinism guarantee identical to `synthesize()`.

The interface is 156 lines including doc-comments — about the same
scale as `speech.wit` (154 lines).

### 2.2 `crates/detect-component/` — the semantic pipeline

New crate mirroring `crates/inflect-component/`. Layout:

```
crates/detect-component/
├── Cargo.toml
├── provider-manifest.json
├── src/
│   ├── lib.rs                     (Guest impl + wiring)
│   ├── preprocess.rs              (letterbox / normalise / to-tensor)
│   ├── postprocess.rs             (split / filter / NMS / coord / cap)
│   └── labels.rs                  (labels.json parser)
└── tests/fixtures/
    └── labels_coco80.json         (verbatim COCO-80 label set)
```

The pipeline follows plan §3 stage-for-stage: decode (via WIT
import) → letterbox to 640² with grey (114,114,114) padding →
normalise u8/255 → HWC→CHW → `invoke("default", [images])` across
the inference seam → split the `[1,84,8400]` output → confidence
filter → per-class greedy NMS → coord-transform (undo letterbox) →
label lookup → sort + cap. Every stage except decode and inference
lives inside the component.

36 unit tests in detect-component cover the pure functions with
golden vectors verified against Python ORT — see
`scratchpad/compute_reference.py`. (Pre-M10.6 this was 33 tests in
detect-component + 4 in the separate `image-codec-provider-image`;
M10.6 dropped the crate, ported the 3 non-redundant decode roundtrip
tests into `detect-component`, and left the format-hint-string
`unsupported-format` test behind as unreachable — the M10.6 bundle
uses the WIT-bound `ImageFormat` enum so a bogus format string can't
exist.)

### 2.3 The inference seam did not change

Not a single line diff to `wit/inference.wit`. Not a single diff to
`crates/inference-provider-ort/`. The M5 design absorbed the second
workload as-is:

- YOLOv8n's `{ model.onnx, labels.json }` bundle maps onto one
  session under graph name `"default"`; `LoadedModel`'s existing
  `HashMap<String, Session>` shape held.
- The `metadata()` seam that Inflect uses for `config.json` served
  `labels.json` unchanged. The one delta was on the shared native
  kernel side: `LoadedModel::config_bytes: Vec<u8>` widened to
  `metadata_blobs: HashMap<String, Vec<u8>>` so a bundle can carry
  more than one metadata key. This is a private impl detail — the WIT
  boundary is byte-identical.
- YOLOv8n's tensor I/O (`float32` input, `float32` output) is already
  the Float32 arm of M5's `tensor-data` variant.
- YOLOv8n uses standard ONNX ops (Conv, Add, Mul, Sigmoid, Concat,
  Split, Softmax, Reshape, Transpose, Slice, Gather, Resize, MaxPool,
  Sub, Div, Shape, Gather) — all supported by ORT 2.0-rc.10.

This is exactly the "negative result" plan §4.6 called out as the
strongest possible validation of M5's design.

### 2.4 Composition

M10.5 shipped a separate `crates/image-codec-provider-image/`
component (129 lines wrapping the `image` Rust crate behind the
temporary `tegmentum:vision/image-codec` seam, structurally identical
to `crates/phonemizer-provider-piper/`) and four `wac plug`
invocations (full + partial for detect). M10.6 collapsed that back
to a single semantic component with `image` bundled in-crate — the
codec-provider crate + its WIT interface + the `detect.partial.wasm`
composition are all gone. `scripts/compose.sh` now produces just
`detect.composed.wasm` for Detect:

```
==> wac plug (detect full: detect + inference)
    wrote target/wasm32-wasip1/release/detect.composed.wasm (1020921 bytes)
```

`wasmos-inspect` (the M7.6 introspection tool) pointed at
`detect_component.wasm` + `inference_provider_ort.wasm` dumps a
coherent resolved graph — see §4.2.

### 2.5 `crates/detect-component-wasmos-host/` — the embedder

New crate mirroring `crates/inflect-component-wasmos-host/`. Two
binaries plus a lib:

- `detect-component-wasmos-host` — the CLI. Flags `--component
  <path>`, `--model-dir <dir>`, `--image <path>`, optional
  `--confidence`, `--iou`, `--max-detections`, `--output <path.json>`.
- The lib exposes `run_detect(&DetectRequest) -> DetectResult` for
  the e2e test.

`crates/detect-component-wasmos-host/src/host/mod.rs` is 90% identical
to the M7.5 host: wasmtime `bindgen!` against `world detect`,
`tegmentum:ai/inference` implementation delegating to
`inflect-ort-kernel`. Only differences from the Inflect embedder:
model whitelist is `"yolov8n"` instead of `"inflect-nano"`/`-micro`;
`LoadedModel::load_yolo_from_dir` instead of `load_from_dir`; no
preopened tempdir (the M10.6 bundled `image` decoder is pure).
(Pre-M10.6 the embedder bound to `world detect-partial` and loaded
the composed `detect.partial.wasm`; those both went away in 10.6.)

The shared `inflect-ort-kernel` grew one function
(`load_yolo_from_dir`) and one field-shape refactor (`config_bytes`
→ `metadata_blobs`); the existing Inflect callers of `load_from_dir`
and `metadata("config.json")` are byte-compatible.

---

## 3. Model and image artifacts

Same policy as Inflect: model bytes live outside the repo, embedder
reads them via `--model-dir`.

**Model.** `~/git/cognition-models/yolov8n/model.onnx` (12,823,637
bytes, MD5 `e855367b81d26a4a16af61e4c6e42836`). Source:
`https://huggingface.co/salim4n/yolov8n-detect-onnx/resolve/main/yolov8n-onnx-web/yolov8n.onnx`.

The plan cited `Xenova/yolov8n` (Apache-2.0 mirror) as the intended
source. That HF repo does not exist as of 2026-07-28 — Xenova has
`yolov8n-pose` (pose only) and various `yolov9-*` mirrors, but no
plain `yolov8n`. `salim4n/yolov8n-detect-onnx` is a standard
YOLOv8n object-detection ONNX export (verified via the ONNX
producer info: `pytorch 2.3.1`, opset 17, input `images
[1,3,640,640] f32`, output `output0 [1,84,8400] f32` — exactly the
schema the plan §4.6 anticipates). Licensing is inherited from the
upstream weights; the `salim4n` repo has no explicit LICENSE.
Anyone downstream of this milestone with an AGPL-3.0 sensitivity
should switch to a YOLOv5 or explicitly-MIT variant, per plan §9's
"Model licensing" risk paragraph.

**Reference image.** `bus.jpg` from
`https://github.com/ultralytics/assets/raw/main/im/bus.jpg`,
810x1080, 137,419 bytes. Standard Ultralytics test image.

**Labels.** `labels.json` is the standard COCO-80 vocabulary, hand-
authored under `~/git/cognition-models/yolov8n/labels.json` and
duplicated verbatim as
`crates/detect-component/tests/fixtures/labels_coco80.json` for the
labels-parser unit test.

Neither the model, the image, nor the label file is committed to the
cognition repo — same policy as Inflect models.

---

## 4. Verification

### 4.1 Build

```
$ bash scripts/compose.sh
==> cargo component build (all wasm components)
    ...
==> wac plug (inflect full: ...)      → 2.8M
==> wac plug (inflect partial: ...)   → 2.7M
==> wac plug (detect full: ...)       → 1.0M

==> verifying detect.composed.wasm (only wasi:* imports, exports vision)
  import host:onnx-runtime/runtime@0.1.0;
  export tegmentum:ai/vision;

==> verifying detect_component.wasm (imports tegmentum:ai/inference, exports vision)
  import tegmentum:ai/inference;
  export tegmentum:ai/vision;
```

Artifact sizes (post-M10.6):

| Artifact | Bytes | Notes |
| --- | ---: | --- |
| `detect_component.wasm` | 886,491 | Semantic component with `image` bundled (jpeg+png+webp); imports only `tegmentum:ai/inference` and `wasi:*` |
| `detect.composed.wasm` | 1,020,921 | Full plug (`detect_component + inference-provider-ort`); imports only `host:onnx-runtime/runtime@0.1.0` and `wasi:*` |

(Pre-M10.6 the split was `detect_component.wasm` 236,711 + a
separate `image_codec_provider_image.wasm` 749,884, joined by `wac
plug` into a 989,994-byte `detect.partial.wasm`. The M10.6 bundle
replaces both provider paths with a single 886,491-byte artifact and
drops `detect.partial.wasm` entirely — the plain component IS that
shape now.)

### 4.2 Introspection

Post-M10.6 the composed graph has one fewer provider node:

```
$ ./target/release/wasmos-inspect \
    --speech target/wasm32-wasip1/release/detect_component.wasm \
    --provider target/wasm32-wasip1/release/inference_provider_ort.wasm

Cognition — resolved graph (Milestone 7.6)
============================================================

Speech component:  target/wasm32-wasip1/release/detect_component.wasm
Composed providers:
    inference-provider-ort       ← target/.../inference_provider_ort.wasm
Native providers:
    inflect-component-wasmos-host::host::onnx  (tegmentum:ai/inference)

Resolution:
------------------------------------------------------------
tegmentum:ai/vision
    implementation: detect-component
    priority:       100
    enhanced-by:    component-model, wasi:preview2
    requires:
        wasm:mvp                        → wasm:mvp (runtime-supplied)
        tegmentum:ai/inference          → native (embedder-supplied; wraps ort 2.0-rc.10)
```

Note the "Speech component:" label — the M7.6 tool assumes an Inflect-
shaped invocation and pretty-prints the semantic component under that
header. The graph itself is correct.

### 4.3 End-to-end detection

```
$ ./target/release/detect-component-wasmos-host \
    --component target/wasm32-wasip1/release/detect_component.wasm \
    --model-dir ~/git/cognition-models/yolov8n \
    --image ~/git/cognition-models/yolov8n/bus.jpg

component:   target/wasm32-wasip1/release/detect_component.wasm
model-dir:   /Users/zacharywhitley/git/cognition-models/yolov8n
image:       /Users/zacharywhitley/git/cognition-models/yolov8n/bus.jpg
Image 810x1080, 5 detections, inference 0.15s
  person       conf=0.8894  xyxy=[670.4,380.1,809.9,879.6]
  person       conf=0.8822  xyxy=[221.7,407.5,343.8,856.2]
  person       conf=0.8792  xyxy=[50.6,397.3,244.5,905.4]
  bus          conf=0.8419  xyxy=[34.9,229.6,797.4,767.1]
  person       conf=0.4361  xyxy=[0.5,549.7,58.0,868.4]
```

The canonical `bus.jpg` five-detection set: four `person` + one
`bus`, matching Ultralytics' own reference at defaults. Deltas vs the
Python-ORT reference computed by
`scratchpad/compute_reference.py`:

| # | Label | Python ORT conf | Rust conf | Δconf | Box IoU (Rust vs. Python) |
| --- | --- | --- | --- | --- | --- |
| 1 | person | 0.8962 | 0.8894 | −0.0068 | ~0.98 |
| 2 | person | 0.8830 | 0.8822 | −0.0008 | ~0.99 |
| 3 | person | 0.8732 | 0.8792 | +0.0060 | ~0.99 |
| 4 | bus | 0.8362 | 0.8419 | +0.0057 | ~0.98 |
| 5 | person | 0.4296 | 0.4361 | +0.0065 | ~0.98 |

Confidence drift is <1 percentage point on all five; box IoU against
the reference is >=0.98. The tolerance-band fixture in
`crates/detect-component-wasmos-host/tests/e2e.rs` is looser
(conf_min 0.35–0.80, iou_min 0.80–0.85) to survive ORT-version
drift the way plan §7.2 asks for.

Inference cost is 0.15s wall time on macOS-aarch64 (Apple Silicon,
release build, CPU backend). Two seam crossings per call (one
`load`, one `invoke`) — contrast Inflect's 2N crossings per
synthesize.

### 4.4 Unit and integration tests

| Suite | Tests | State |
| --- | ---: | --- |
| `cargo test -p detect-component --lib` | 36 | pass (33 original + 3 decode-tests ported from the retired `image-codec-provider-image`) |
| `cargo test -p detect-component-wasmos-host --release --test e2e` | 1 | pass (against `bus.jpg`) |
| `cargo test -p inflect-component --lib` | 32 | pass unchanged |
| `cargo test -p inflect-component-host` | 1 (e2e) | pass unchanged (MD5-exact against M5 baseline) |
| `cargo test -p inflect-component-wasmos-host` | 1 (e2e) | pass unchanged (MD5-exact against M5 baseline) |
| `cargo test -p inflect-ort-kernel` | 0 | pass (crate exposes no in-crate tests) |
| `cargo test -p inference-provider-ort` | 2 | pass unchanged |

All Inflect tests remain byte-for-byte unchanged; the M5 baseline
MD5 (`65c75c8498be18675f140118953cb406`) still matches on both the
M5 and M7.5 paths.

---

## 5. Deferred and follow-ups

### 5.1 Codec bundling (sub-task 10.6) — landed

Landed as a follow-up commit. The `image` Rust crate is now bundled
directly into `crates/detect-component/` (jpeg/png/webp features,
`default-features = false`), and the temporary
`tegmentum:vision/image-codec` WIT import is retired — same shape as
Inflect's M4 → M4.6, but simpler because `image` compiles cleanly to
wasm32-wasip1 with no wasi-sdk gymnastics. Delta from the 10.5
snapshot:

- Added `image = { version = "0.25", default-features = false,
  features = ["jpeg", "png", "webp"] }` to
  `crates/detect-component/Cargo.toml`.
- Replaced the `codec::decode(...)` call in
  `src/lib.rs::detect_impl` with an in-crate `decode_rgb()` that
  wraps `image::load_from_memory_with_format(...).into_rgb8()`. The
  three roundtrip unit tests from the retired provider crate moved
  into `mod decode_tests` inside `src/lib.rs`.
- Deleted `wit/deps/tegmentum-vision/image-codec.wit` (and the whole
  `wit/deps/tegmentum-vision/` directory — it held nothing else).
- Deleted `import tegmentum:vision/image-codec;` from `world detect`
  and deleted both `world image-codec-provider` and `world
  detect-partial` (the latter is now redundant with `world detect` —
  the plain `detect_component.wasm` IS the partial-composed shape).
- Deleted `crates/image-codec-provider-image/`.
- Dropped both image-codec `wac plug` invocations from
  `scripts/compose.sh`. The Detect FULL composition now plugs only
  `inference-provider-ort`; there is no separate `detect.partial.wasm`
  artifact (the M10.4 embedder loads `detect_component.wasm` directly).
- The M10.4 embedder's `wasmtime::component::bindgen!` retargeted
  from `world detect-partial` to `world detect`; the `DetectPartial`
  type renamed to `Detect`; CLI and e2e-test docstrings + paths
  updated to point at `detect_component.wasm`.
- `provider-manifest.json` for detect-component lost the
  `tegmentum:vision/image-codec` line under `requires`; the
  `wasmos-provider-manifest` custom section is still present
  (460 bytes) with the reduced requires set.
- Artifact size deltas: `detect_component.wasm` 236,711 → 886,491
  bytes (+650 KB, bundling the full jpeg+png+webp decoder chain plus
  `moxcms`/`pxfm`/`zune-jpeg`/`image-webp`/`png`/`bytemuck`);
  `detect.composed.wasm` 1,125,891 → 1,020,921 bytes (−105 KB —
  the composed form is slightly smaller because `wac plug` no longer
  needs to reconcile duplicated runtime between the semantic
  component and a separate codec provider).

### 5.2 Boundary-cost measurement

Plan §9 explicitly noted that choosing `detect()` over `transcribe()`
deferred the M5 §3.1 resource-based-tensor question. Empirically, the
YOLOv8n round-trip is:

- One `load("yolov8n")` call, then one `invoke("default", [images])`.
- The one WIT-crossing tensor is `[1,3,640,640] f32` = 4,915,200 f32s
  = 19.66 MB uncompressed (input). Output tensor is `[1,84,8400] f32`
  = 705,600 f32s = 2.82 MB.
- End-to-end wall time is 0.15s on Apple Silicon CPU. The Cranelift
  `component-model` value-copy for a 20 MB f32 list is a measurable
  fraction of that but has not been isolated with a profiler; the
  arch doc §25 boundary-cost concern remains an open question best
  answered when M9's TVM/AOT provider is on the table and per-op
  costs get measured against a second backend.

### 5.3 Vision browser demo

Out of scope for M10 (plan §2), analogous to the M4 → M6 gap.

### 5.4 A wasmos-inspect that isn't Inflect-branded

`crates/inflect-component-wasmos-host/src/inspect.rs::native_providers`
hardcodes `inflect-component-wasmos-host::host::onnx` as the only
native provider. Detect uses the same native provider (the same
`inflect-ort-kernel` crate, same ORT session cache), so the label
is factually correct but the crate name is now a slight lie. The
tool is workload-generic in every other respect. Sizing this to a
first-class multi-workload inspection binary belongs with the
WasmOS `host:inspect` primitive work that M7.6 stubbed for.

### 5.5 `classify()` and `segment()`

Both explicitly deferred by plan §8.4 and non-goals in §2. They land
as additional functions on `interface vision` when a caller arrives;
the M3 discipline of "grow when a caller needs it" applies.

---

## 6. What the abstractions learned

The load-bearing question M10 set out to answer was: do the M3–M8
abstractions survive a workload that isn't speech? Answers:

- **The `tegmentum:ai/inference` seam is workload-agnostic in
  practice, not just in principle.** Zero WIT diff. The single-graph
  YOLOv8n workload sits inside the design M5 built for encoder +
  decoder; the value-based tensor path handled a ~20 MB tensor
  crossing without objection. The `resource model` shape with
  `metadata()` served `labels.json` the same way it served
  `config.json`. If a change had been required, this document would
  be about it — the fact that this section is short is the important
  result.
- **The WIT-writing discipline generalises.** `wit/vision.wit`
  follows the same shape as `wit/speech.wit` — coarse errors +
  string payloads, all options optional with implementations
  documenting defaults, records rather than variants for the common
  case. The M3 doc's design instincts held.
- **The "hand off at the shape natural to the non-semantic side"
  principle survives inversion.** Speech hands raw f32 audio to the
  caller because the caller consumes it; detect takes encoded image
  bytes from the caller because the caller has them. Same principle,
  opposite ends of the pipeline. Documenting it in `vision.wit`'s
  `image` record forced the underlying rule out explicitly, which is
  worth capturing.
- **The provider-shape pattern generalises.**
  `image-codec-provider-image` was a near-identical structural copy
  of `phonemizer-provider-piper`: `#[link_section]` manifest, wasm
  cdylib + rlib crate-type pair, thin wrapper around a Rust native
  library. `wac plug` accepted the second-workload provider
  identically to the first. (The crate itself is retired in M10.6 —
  the pattern was validated, then the workload's stopgap got bundled
  once the composition machinery had proved out.)
- **The pipeline-shape pattern generalises.** The M2 decomposition
  discipline of "list every stage, tag it semantic/inference/native,
  cross the seam only where the tag changes" is exactly what plan §3
  did for detect. The stage-classification exercise is smaller for a
  simpler workload but the shape carries.

Plan §1.3's "acceptable cost" list (no boundary-cost work, no second
speech-family caller) held; those trade-offs land in later milestones
without regret for the M10 scope.

---

## 7. Architecture doc updates

- `docs/architecture.md` Part I §14 (future semantic interfaces) —
  `tegmentum:ai/vision.detect` should move from "future" to
  "implemented"; `classify()` and `segment()` remain deferred.
- `docs/architecture.md` Part I §18 Milestone 10 — mark as done;
  point at this doc.
- `docs/milestone-7-completion.md` §7 (deferred to M10) — the "detect
  workload" entry can be marked as no-longer-deferred.

Deferring these edits so they land in the same commit as their
respective author's next pass through the arch doc, per repo
convention.
