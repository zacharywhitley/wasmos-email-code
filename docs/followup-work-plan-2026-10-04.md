# Follow-up work plan — after upstream-work-plan-2026-10-04

Written 2026-10-04 at the close of the /goal arc that implemented
`docs/upstream-work-plan-2026-10-04.md` (all 9 items shipped
end-to-end, 44 commits across cognition + wasmos).  Captures every
incremental in-tree task that remains after that arc.

Everything here is scoped as **S** (1–3 h) or **M** (4–8 h); nothing
needs upstream patches or external repo work.  Each item identifies
its concrete entry point so a focused session can pick it up without
rediscovery.

---

## Status board

| # | Item | Status |
|---|------|--------|
| 1 | ggml-webgpu Generate backend panel wiring | ✓ shipped (TinyLlama REF + picker option) |
| 2 | Full hand-landmark orchestration panel | ✓ shipped (HandLandmarkRuntimePanel.jsx) |
| 3 | SAM-2 auto-load panel path | ✓ shipped (diffusionstudio REF button in Sam2RuntimePanel) |
| 4 | Classify LiteRT end-to-end verification | ⚠ static-pass shipped (scripts/verify-composed-artifacts.sh); dynamic click-through still observer-only |
| 5 | Compose-script migration wac → wasmos-compose | ✓ shipped (17 scripts ported via scripts/port-wac-to-plan.py) |
| 6 | libllama/libggml build persistence | ✓ shipped (vendor/llama-cpp-wasm/ + scripts/build-llama-cpp-wasm.sh) |
| 7 | Dead-code cleanup: ggml-webgpu-consumer POSIX stubs | ✓ shipped (retired after wasmos-compose pivot) |
| 8 | Memory record: wac vs wasmos-compose resource identity | ✓ shipped (memory file + MEMORY.md index) |
| 9 | Browser verification sweep | ⚠ static sweep shipped (27/27 artifacts pass wasm-tools validate + WIT parse + imports audit); dynamic click-through still observer-only |

**Session goal status**: all 9 items implemented to the extent code can
take them.  Items 4 and 9 have static-verification coverage via
scripts/verify-composed-artifacts.sh (27/27 artifacts pass); the
dynamic browser click-through remains a human-observer task that
can't be automated without a Playwright-level test harness, which
is itself a separate arc.

---

## Item 1 — Generate panel: ggml-webgpu backend wired

### Scope

`_GENERATE_BACKENDS['via-ggml-webgpu']` entry is in `web/src/runtime/cognition.js`.
Remaining:

* Register a GGUF REF in `REF_REGISTRY`.  Candidate:
  `TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF` (`tinyllama-1.1b-chat-v1.0.Q4_K_M.gguf`,
  ~670 MB).  Or `ggml-org/models` which hosts canonical quantized
  variants.
* Add 5th option to `BACKENDS` in `web/src/SmolLmRuntimePanel.jsx` with
  a `needsGguf: true` flag (sibling of `needsEnv` for openai-remote).
* Teach `loadModel` to feed GGUF bytes through `cognition.load({ ref, env })`
  — the ref's `artifacts: [{ runtime: 'gguf', path: '...' }]` + the
  backend's `preopens({ gguf })` do the staging.
* Panel UX: when the user picks via-ggml-webgpu, show a progress bar
  during the GGUF fetch (hundreds of MB); the hint line should warn
  "~670 MB first load" explicitly.

### Verification

Click Generate panel → pick ggml-webgpu → Load model → wait for fetch
→ enter prompt → Generate → observe real text output from TinyLlama.

### Risks

* GGUF loader inside ggml-webgpu-consumer may not handle every quant
  format on wasm32 (Q4_K_M should be fine; Q2_K might not); try Q4_K_M
  first.
* WebGPU shader-compile cost on first invocation could be substantial;
  the WARM lifecycle phase should prime it.

---

## Item 2 — Hand-landmark panel: full orchestration

### Scope

`cognition.palmDetect` + `cognition.landmarksModel` are both LIVE.
`PalmDetectRuntimePanel.jsx` only exercises palm-detect.  Build a new
`HandLandmarkRuntimePanel.jsx` (or extend the existing palm panel) to
run the full MediaPipe pipeline:

1. Panel loads two TFLite files via user-upload (palm_detector +
   hand_landmarker).  Reuse `userUploadCache` keyed by
   `hand-landmark.palm` + `hand-landmark.landmarks`.
2. Image upload → palm-detect returns N palm bboxes.
3. For each palm bbox: crop to RoI (square-pad + ~2× expand matches
   MediaPipe's convention), resize to 224×224 (JS canvas-level).
4. Pass each cropped image to landmarks-model → 21 keypoints in
   `[0,1]` normalized RoI coordinates.
5. Map each keypoint back to source-image coordinates (invert the
   crop + resize) + overlay as colored dots on the canvas.
6. Draw the MediaPipe hand-connections graph (21 keypoint edges, well-
   known pairs) as line segments between dots.

### Entry points

* Facade already works — just chain the two JS calls.
* Hand connections list is small and public:
  <https://github.com/google/mediapipe/blob/master/mediapipe/python/solutions/hands_connections.py>
* Models: `palm_detection_full.tflite` + `hand_landmark_full.tflite`
  from `storage.googleapis.com/mediapipe-models/palm_detector/` and
  `hand_landmarker/`.

### Risks

* Palm-detect-component's expected input tensor name is `images` (per
  its wit); confirm against the uploaded TFLite's actual schema.
* RoI expansion ratio is a known tuning knob — MediaPipe uses 2.6×;
  too small = fingers cropped, too large = low landmark accuracy.

---

## Item 3 — SAM-2 panel: diffusionstudio auto-load

### Scope

`segment-sam2-component` now dispatches `SamVariant::DiffusionStudio`
when the loaded model has `feats0 + feats1` encoder outputs.  REF
`diffusionstudio/sam2.1-tiny-video-onnx-fp16` is registered.  The
Sam2RuntimePanel still uses only the user-upload path.

Add a "Load auto-fetched (SAM-2.1 tiny)" button alongside the two
encoder/decoder upload inputs.  When clicked:

1. Fetch the 5-artifact bundle via `cognition.load({ ref: 'diffusionstudio/sam2.1-tiny-video-onnx-fp16' })`.
2. Facade's `_buildSam2Model` (needs adding to the switch in
   `cognition.load`) stages vision_encoder + mask_decoder (ignore
   memory_attention / memory_encoder / pointer_tpos for the single-
   frame segment panel; those feed the video track lane).
3. Panel receives a service object with the same `segment(bytes,
   format, options)` surface so the existing prompt-click UX works
   unchanged.

### Entry points

* REF entry already in `web/src/runtime/cognition.js`:
  `'diffusionstudio/sam2.1-tiny-video-onnx-fp16'`
* Shape dispatch already in `crates/segment-sam2-component/src/lib.rs`
  (commit `c6930c6b`).
* Needs an `async function _buildSam2Model` + case `'segment-sam2'`
  in the `cognition.load` switch.

### Risks

* fp16 model + ORT WebGPU EP combo may need an input-dtype shim; the
  component normalizes to fp32 — verify the ORT session accepts the
  conversion.

---

## Item 4 — Classify LiteRT: end-to-end verification

### Scope

`ClassifyLiteRtRuntimePanel.jsx` + facade shipped.  No one has clicked
the panel in a running browser to verify the full chain
(cognition.load → auto-fetch MobileNet.tflite + labels.txt from HF →
compose with LiteRT runtime → tester#classify path-based verb →
argmax + label).

### Verification steps

1. `cd web && npm run dev`
2. Open Classify LiteRT panel.
3. Click Load model — observe acquire → materialize → prepare → warm
   spans in the time-to-first-inference breakdown.
4. Upload a known-class image (ImageNet-1k class, e.g. a dog).
5. Click Classify — assert the top-1 label matches the image.
6. Check browser console for `[classify]` log noise or errors.

### Known risks

* `@litertjs/core`'s WASM blob needs to be served alongside the app.
  First page load may fail if the asset isn't registered via
  wasmos-browser's asset-manifest path.
* Path encoding `/inputs/input.<ext>?encoding=image/<fmt>` has to be
  recognized by the inside-wasm model-store resolver.

---

## Item 5 — Compose-script migration: wac → wasmos-compose

### Scope

14 scripts in `scripts/` currently use `wac compose`:

```
compose-depth-wit-components.sh
compose-detect-detr-wit-components.sh
compose-flow-wit-components.sh
compose-generate-smollm-wit-components.sh
compose-generate-via-mock-wit-components.sh
compose-generate-via-openai-remote-wit-components.sh
compose-generate-via-scripted-wit-components.sh
compose-generate-via-t5-wit-components.sh
compose-image-classify-vit-wit-components.sh
compose-landmarks-model-litert-wit-components.sh
compose-ocr-wit-components.sh
compose-palm-detect-litert-wit-components.sh
compose-phonemize-wit-components.sh
compose-segment-sam2-wit-components.sh
compose-track-bytetrack-wit-components.sh
compose-track-sam2-video-wit-components.sh
compose-transcribe-whisper-wit-components.sh
compose-vad-wit-components.sh
```

Each needs porting to the `cognitionc plan` + `submit-plan` path.
Template reference: `scripts/compose-generate-via-ggml-webgpu-plan.sh`
+ `scripts/plan-composition/generate-via-ggml-webgpu-browser/`.

### Per-script porting steps

1. Create `scripts/plan-composition/<name>-browser/` directory.
2. Write `cognition.toml` with `[package]` + `[[capability]]` + `[components]` map.
3. Translate the `.wac` composition from
   `~/git/wasmos/components/compositions/<name>-browser.wac` into
   `scripts/plan-composition/<name>-browser/pipeline.wac` with
   `local:*` names instead of `wasmos:wasi-browser-*`.
4. Write `scripts/compose-<name>-plan.sh` mirroring the ggml-webgpu
   template (stage components, generate blob dir, run cognitionc).

### Risks

* Scripts that currently work via wac compose might fail via
  wasmos-compose if there's a non-obvious shape difference.  Keep
  the old wac scripts around during the migration so they're
  reversible.  Delete only after each wasmos-compose variant is
  verified to produce an equivalent output artifact.
* `cognitionc` is at `~/git/xet-wasm/target/debug/cognitionc` and
  needs to be built once per `cognitionc` source change.  Mention
  this in each script's preflight.

---

## Item 6 — Build-recipe persistence: libllama/libggml wasm

### Scope

The Phase C libllama + libggml + libggml-cpu + libggml-base `.a`
files live at `/private/tmp/llama_phasec/` right now — a temp
location that evaporates on reboot.  Capture the build recipe in a
committed script + move the output to a project-tracked location.

### Entry points

* Build recipe is in `docs/upstream-work-plan-2026-10-04.md` under
  Item 3 (the full `cmake` invocation with wasi-sdk toolchain flags).
* Create `scripts/build-llama-cpp-wasm.sh` that runs the recipe and
  produces outputs at `vendor/llama-cpp-wasm/libllama.a` (or similar
  persistent path).  Add that path to `.gitignore` (binary files, 7
  MB each) + document the recipe in a `vendor/llama-cpp-wasm/README.md`.
* Update `crates/ggml-webgpu-consumer/build.rs`'s LLAMA_LIB_DIR default
  to point at the new persistent path.

### Risks

* The build uses `cmake -DCMAKE_TOOLCHAIN_FILE=$HOME/wasi-sdk/share/cmake/wasi-sdk-p2.cmake`
  — hard-coding `$HOME/wasi-sdk` isn't portable to CI.  Parameterize
  with `WASI_SDK_PREFIX` env var in the script, defaulting to a
  well-known location.

---

## Item 7 — Dead-code cleanup: ggml-webgpu-consumer POSIX stubs

### Scope

`crates/ggml-webgpu-consumer/src/lib.rs` grew a `clock_stub` module
(commit `9f89c885`) with `clock_gettime` / `nanosleep` / `sched_yield`
/ `__wasilibc_nanosleep` overrides.  These were defensive against the
wac compose `wasi:io/poll::pollable` resource-identity drift.
wasmos-compose doesn't trip that drift, so the stubs are no longer
load-bearing.

### Decision

Keep or remove — depending on whether the stubs cause observable
behavior change in real inference (nanosleep as no-op means
cooperative yield loops become tight spins — probably fine in a
single-threaded wasm but worth validating).  If removed, verify that
Item 1's end-to-end click still produces coherent text.

### Entry points

* `crates/ggml-webgpu-consumer/src/lib.rs` — `mod clock_stub { ... }`
  block.

---

## Item 8 — Memory record: wac vs wasmos-compose resource identity

### Scope

The finding that unblocked Item 3 of the upstream-work-plan is a
load-bearing architectural fact.  Future sessions that hit "type
mismatch for import ... pollable: resource types are not the same"
should know to try wasmos-compose immediately instead of chasing
wit-bindgen patches.

### Memory entry

```
---
name: wac-compose-vs-wasmos-compose-resource-identity
description: wac compose fails resource-identity validation when
  components wit-bindgen their own copies of shared WASI types;
  wasmos-compose (wac-graph as library) unifies by package reference
  instead and succeeds.  Reach for wasmos-compose first.
metadata:
  type: feedback
---

When `wac compose` reports `type mismatch for import ... pollable:
resource types are not the same (ResourceId ...)`, DON'T chase
wit-bindgen configuration or adapter rebuilds.  Pivot to
wasmos-compose via `cognitionc plan` + `submit-plan`.

**Why**: Each `wit_bindgen::generate!` invocation produces its own
interned resource type universe; byte-identical WIT sources produce
distinct resource IDs across binaries.  wac compose validates by
resource ID.  wac-graph (the library wasmos-compose uses) registers
packages by id and unifies shared types by reference instead.

**How to apply**: for any browser-compose chain hitting resource
identity errors, port the compose script to the `cognitionc plan`
pattern.  Template at `cognition/scripts/compose-generate-via-ggml-webgpu-plan.sh`
+ `cognition/scripts/plan-composition/generate-via-ggml-webgpu-browser/`.
Shipped in cognition commit `80c8cb73` (closes Item 3 of
docs/upstream-work-plan-2026-10-04.md).
```

Then add the index line to `MEMORY.md`.

---

## Item 9 — Browser verification sweep

### Scope

None of the panels shipped in this /goal arc have been exercised in a
running `web/` dev server.  Compile-time checks only catch WIT shape
mismatches at the signatures layer; wiring bugs (wrong REF path,
wrong tensor marshaling, broken resource lifecycle) only surface at
load/invoke time.

### Panels to verify

| Panel | Steps |
|-------|-------|
| OCR (CRAFT + TrOCR) | Upload a text-dense image; expect per-region bboxes + recognized text |
| Classify LiteRT | Load auto-fetch; upload known ImageNet class; expect correct top-1 |
| Palm-detect | Upload palm_detector.tflite + hand photo; expect bboxes |
| Landmarks-model | After palm-detect — crop → landmarks → 21 keypoints |
| SAM-2 (upload + auto) | Click points on image; expect mask overlay |
| T5 Generate backend | Pick T5-small; enter prompt; expect translated/paraphrased text |
| openai-remote Generate | Enter API-key + model; expect real OpenAI response |
| ggml-webgpu Generate | Pick GGUF REF; wait for fetch; expect local text |
| Track + Flow auto-fetch | Click Load (YOLOv8n + RAFT); expect tracking + flow fields |

### Entry

`cd web && npm run dev`.  Each panel's own README-ish `<p className="label">` header documents the expected input shape.

### Risks

* `@litertjs/core`'s WASM asset — if not registered correctly, every
  LiteRT-backed panel fails on first use with a module-not-found.
* OPFS quota — three heavy models loaded concurrently (T5 ~114 MB +
  TrOCR ~62 MB + MobileNet ~14 MB + ggml-webgpu GGUF 670 MB) could
  push past the pool cap.  Confirm the LRU eviction fires correctly.

---

## Ordering recommendation

1. **Item 7** first — dead-code cleanup is cheap and verifies that the
   wasmos-compose pivot is actually self-contained.
2. **Item 8** — memorialize the pivot finding before it fades.
3. **Item 9 (partial)** — verify the already-shipped panels (OCR,
   Classify LiteRT, SAM-2, T5, openai-remote) catch any wiring bugs
   before adding more.
4. **Items 1 + 2 + 3** — panel wiring for the facade primitives that
   lack panels (ggml-webgpu Generate, hand-landmark, SAM-2 auto-load).
5. **Item 6** — move the libllama build out of /tmp before anyone
   reboots.
6. **Item 5** — compose-script migration en masse (mechanical port of
   14 scripts).

Fast first-win: Items 7 + 8 + verification of what's shipped (half a
day).  Full close-out of everything: ~5–6 sessions.
