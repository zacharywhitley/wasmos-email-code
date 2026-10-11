# Third-batch capabilities plan — 2026-10-04

Third pass after:
- `docs/new-capabilities-plan-2026-10-04.md` (S1-S6, M1-M4, L1-L3)
- `docs/second-batch-capabilities-plan-2026-10-04.md` (N1-N6)

Focus: gaps the current demo doesn't cover — image colorization,
document layout understanding, face identity (embedding + similarity),
text embedding corpus search, and speech translation.  Plus two
natural reach items (zero-shot object detection, grammatical error
correction) that fit the same compose-and-wire pattern.

Each item ships at the same bar as the first two batches:
compiling-clean crate (if new WIT), WIT + world, plan-v1 compose
dir + script, REF entry, facade helper, dedicated panel + tab,
NewCapabilitiesPanel row.

Browser-side composed `.wasm` artifacts land once the sibling wasmos
repo gets matching `.wac` files (same deferral as previous batches).

---

## Dependency map

```
                          host:onnx-runtime
                                  │
          ┌────────────────┬──────┴──────┬──────────────────┐
          │                │             │                  │
       T1-colorize    T2-OWLv2       T3-layout         T4-face-ident
          │                │             │                  │
          └──────────── all independent ─┴──────────────────┘

                          cognition.js facade only (no new crate):
                                  │
                      ┌───────────┴──────────────┐
                      │                          │
                 T5-grammar                 T6-text-search
                 (T5 preset)                (ANN over cognition.embed)

                                  │
                       ┌──────────┴───────────┐
                       │                      │
                 T7-image-search          T8-speech-translate
                 (ANN over CLIP)          (Whisper → T5 translate)
```

Items split into two tiers:
- **Tier T (new WIT/crate)** — T1-T4.  Each is a new semantic
  capability needing its own crate.
- **Tier U (facade + panel only)** — T5-T8.  Zero new WIT; reuses
  existing lanes through the `cognition` namespace.

---

## Tier T — new WIT + crate (4 items)

### T1 — Image colorization

**WIT.** `tegmentum:ai/colorize@0.1.0`:

```wit
interface colorize {
    enum image-format { jpeg, png, webp }
    record image { data: list<u8>, format: image-format }
    record colorize-options {
        /// Blend factor between original brightness and colorized
        /// output (0.0 = original gray, 1.0 = full colorization).
        saturation: option<f32>,
    }
    record colorized-image { data: list<u8>, width: u32, height: u32 }
    variant colorize-error {
        invalid-input(string),
        inference-failed(string),
        unsupported(string),
    }
    colorize: func(input: image, options: option<colorize-options>)
        -> result<colorized-image, colorize-error>;
}
```

**Model.** `onnx-community/ddcolor-paper-tiny` or `piddnad/DDColor`
(~140 MB) — the DDColor paper's tiny variant.  Alternatives:
`deepai/ddcolor-artistic` (artistic), `jantic/DeOldify_stable`
(classic, needs separate ONNX export).

**Pipeline.** Resize to 256×256; convert to L channel (grayscale);
forward the L→AB regression; recompose Lab → RGB at source resolution;
blend with original gray by saturation factor.

**Deliverables.** `crates/colorize-component/` + WIT + plan + panel
+ REF `onnx-community/ddcolor-paper-tiny` + facade
`cognition.colorizeImage`.

---

### T2 — Zero-shot object detection (OWL-ViT / OWLv2)

**WIT.** `tegmentum:ai/zero-shot-detect@0.1.0`:

```wit
interface zero-shot-detect {
    enum image-format { jpeg, png, webp }
    record image { data: list<u8>, format: image-format }
    record scored-box {
        bbox: list<f32>,
        label: string,
        score: f32,
    }
    record detect-options {
        score-threshold: option<f32>,
        nms-threshold: option<f32>,
    }
    variant detect-error {
        invalid-input(string),
        inference-failed(string),
        unsupported(string),
    }
    detect: func(input: image, labels: list<string>, options: option<detect-options>)
        -> result<list<scored-box>, detect-error>;
}
```

**Model.** `Xenova/owlv2-base-patch16-ensemble` (~450 MB) —
OWLv2 "detect objects named by text prompts".  Combines CLIP-style
text encoding with a DETR-like region proposer; each candidate box
scored against each candidate label.

**Pipeline.** Encode image once; encode each label via the text
encoder; forward the detection head conditioned on each (image, label);
NMS per-label; concatenate across labels.

**Deliverables.** `crates/zero-shot-detect-component/` + WIT + plan +
panel + REF + facade `cognition.zeroShotDetect`.

---

### T3 — Document layout understanding (Donut / LayoutLMv3)

**WIT.** `tegmentum:ai/document-layout@0.1.0`:

```wit
interface document-layout {
    enum image-format { jpeg, png, webp }
    record image { data: list<u8>, format: image-format }
    record layout-element {
        bbox: list<f32>,
        kind: string,     // "title" | "paragraph" | "table" | "figure" | ...
        confidence: f32,
    }
    record layout {
        elements: list<layout-element>,
        page-width: u32,
        page-height: u32,
    }
    variant layout-error {
        invalid-input(string),
        inference-failed(string),
        unsupported(string),
    }
    analyze: func(input: image) -> result<layout, layout-error>;
}
```

**Model.** Two candidates:
- `Xenova/layoutlmv3-base` (~500 MB) — token classifier over OCR'd
  words + bounding boxes.  Requires pre-OCR step; composes with the
  existing `tegmentum:ai/vision` seam.
- `Xenova/donut-base-finetuned-cord-v2` (~800 MB) — vision-only;
  reads the whole document end-to-end into a JSON structure.

Pick LayoutLMv3 for the first cut (cheaper and composes naturally
with the OCR lane).

**Pipeline.**
1. Run OCR via `inf::invoke("ocr-detect", ...)` — reuses the
   existing OCR provider seam.
2. Tokenize + encode OCR'd words with their normalized bboxes.
3. Forward LayoutLMv3 → per-token classification over layout kinds.
4. Group adjacent same-kind tokens into layout elements.

**Deliverables.** `crates/document-layout-component/` + WIT + plan +
panel + REF + facade `cognition.documentLayout`.

---

### T4 — Face embedding + similarity search

**WIT.** `tegmentum:ai/face-embed@0.1.0`:

```wit
interface face-embed {
    enum image-format { jpeg, png, webp }
    record image { data: list<u8>, format: image-format }
    record face-embedding {
        /// 512-d (ArcFace) or 128-d (FaceNet) L2-normalized vector.
        values: list<f32>,
        /// Which face in the input the embedding is for (bbox).
        bbox: list<f32>,
    }
    variant face-embed-error {
        invalid-input(string),
        no-face-detected(string),
        inference-failed(string),
        unsupported(string),
    }
    embed: func(input: image) -> result<list<face-embedding>, face-embed-error>;
}
```

**Model.** `Xenova/facenet-pytorch-vggface2` (~90 MB) or
`buffalo-l / arcfaceresnet100-11.onnx` (~250 MB).  Both consume a
cropped face image at 160×160 (FaceNet) or 112×112 (ArcFace) and
emit a dense embedding vector.

**Pipeline.**
1. Reuse M3 face-detect to find face bboxes.
2. Crop each face; resize to the model's input size.
3. Forward → per-face embedding.
4. L2-normalize.

**Deliverables.** `crates/face-embed-component/` + WIT + plan + panel
+ REF + facade `cognition.faceEmbed`.  Panel bundles a client-side
JS similarity-search helper (store embeddings in-page, cosine match
against new captures).

---

## Tier U — facade + panel only (4 items)

Each U-item reuses an already-shipped capability; no new WIT, no new
crate.  Delivery is a panel + a facade helper (if useful).

### T5 — Grammatical error correction

**Shape.** Reuses the T5 lane with the preset
`"grammar: <text>"`.  Shipped as a preset on the Generate panel +
a standalone `GrammarPanel` + `cognition.correctGrammar(model, text)`.

T5-base supports the "grammar" prompt via the C4-200M dataset's
training; results are mediocre on anything beyond common typos.  For
production-quality GEC, add `grammarly/coedit-large` as a dedicated
backend later.

### T6 — Text embedding corpus search

**Shape.** JS-side: user pastes a corpus (one doc per line), the
panel embeds each line through `cognition.embed({model: 'minilm' | 'e5'})`,
caches the embedding matrix in-page.  A query input runs through the
same embedder and performs cosine-similarity ANN against the matrix.

No new WIT or crate — the panel is pure composition over
`cognition.embed`.  Add `cognition.textSearch(query, corpus, {model})`
convenience helper that bundles the two-step shape.

### T7 — Image embedding corpus search

**Shape.** JS-side: user uploads multiple images, panel embeds each
through CLIP's vision encoder (via `cognition.load({ref: 'clip-vit-base-patch32'})`),
caches the matrix.  A query image or text runs through the matching
encoder (vision for image, text for text) and ANN-ranks the corpus.

Reuses S3's CLIP both ways.  Panel adds the corpus-management shape
on top; no new WIT.  Facade helper `cognition.imageSearch({query, corpus})`.

### T8 — Speech translation pipeline

**Shape.** Composed pipeline: Whisper (`cognition.transcribe(audio)`)
→ T5 translate (`cognition.translate(model, transcript, {to})`).

Zero new WIT.  Panel adds a target-language picker + mic recording +
transcript + translation surfaces.  Fits naturally into the existing
`ComposedPipelinePanel` recipes but gets its own dedicated panel for
visibility on the tab bar.

---

## Status gate

Each item at the same close bar as previous batches:
- Tier T: compiling-clean crate on wasm32-wasip1, WIT + 2 worlds,
  plan-composition dir, compose-plan.sh, REF entry, facade helper,
  dedicated panel, NewCapabilitiesPanel row.
- Tier U: facade helper (if useful), dedicated panel, tab in App.jsx.

Browser-side composed `.wasm` artifacts (Tier T only) remain pending
the wasmos-compose + wit-js-bindgen pass.

---

## Suggested sequencing

1. **T6 + T7 + T8** (one commit each) — zero-infrastructure wins
   that make the demo immediately richer: corpus search + speech
   translate are compelling even on day-one.
2. **T5** (one commit) — grammar via T5 preset; takes an hour.
3. **T1** (one commit) — image colorization; most visually striking
   of the Tier T items.
4. **T4** (one commit) — face embedding; composes with the existing
   face-detect lane for a natural face-identity story.
5. **T2** (one commit) — zero-shot detect; OWL-ViT is heavy but
   headline-worthy.
6. **T3** (one commit) — document layout; depends on OCR being up,
   so leave for last.

---

## Non-goals

- Full-blown document QA (Donut end-to-end JSON) — defer to a later
  batch; LayoutLMv3's structured output already covers the main
  gap.
- Voice cloning / voice conversion — ethics-adjacent; separate
  decision.
- Online retrieval (vector DB persistence) — Tier U corpus search
  stays in-page.  A persistence story composes on top later.

---

## Status — 2026-10-04 (plan close pass)

**All 8 items shipped end-to-end** (4 Tier T + 4 Tier U):

| Tier | Item | Crate                             | WIT                              | Panel                     |
|------|------|-----------------------------------|----------------------------------|---------------------------|
| T1   | Image colorization | `colorize-component`     | `tegmentum:ai/colorize`          | `ColorizePanel`           |
| T2   | Zero-shot detect   | `zero-shot-detect-component` | `tegmentum:ai/zero-shot-detect` | `ZeroShotDetectPanel`     |
| T3   | Document layout    | `document-layout-component` | `tegmentum:ai/document-layout` | `DocumentLayoutPanel`     |
| T4   | Face identity      | `face-embed-component`   | `tegmentum:ai/face-embed`        | `FaceEmbedPanel`          |
| T5   | Grammar correction | — (T5 preset)             | — (reuses text-generation)       | `GrammarPanel`            |
| T6   | Text corpus search | — (facade only)           | — (reuses embed)                 | `TextSearchPanel`         |
| T7   | Image corpus search | — (facade only)           | — (reuses CLIP)                 | `ImageSearchPanel`        |
| T8   | Speech translation | — (facade only)           | — (reuses Whisper + T5)          | `SpeechTranslatePanel`    |

**End-to-end bar hit:** 4 compiling-clean Rust crates on wasm32-wasip1,
4 new WIT interfaces + 8 new worlds, 4 plan-composition dirs + 4
compose-plan shell scripts, 4 new REF entries, 8 new facade helpers
(`cognition.{colorizeImage, zeroShotDetect, documentLayout, faceEmbed,
correctGrammar, textSearch, imageSearch, speechTranslate}`), 8 new
dedicated panels + 8 new tabs in `App.jsx`, 4 new rows in
`NewCapabilitiesPanel`.

Browser-side composed `.wasm` artifacts (Tier T only) remain pending
the wasmos-compose + wit-js-bindgen pass (same deferral as previous
batches).  Tier U items (T5-T8) are fully live when their underlying
model lanes (T5 for grammar/translate/summarize; embed-* for search;
CLIP for image-search; Whisper + T5 for speech-translate) are built.

**Panel highlights:**
- `FaceEmbedPanel` includes an in-page gallery + cosine-similarity
  query shape; the identity matching happens entirely client-side
  over L2-normalized FaceNet vectors.
- `ImageSearchPanel` supports arbitrary text queries ("a cat in a
  box", "a sunset") against an uploaded image corpus via CLIP's
  text + vision encoders.
- `ColorizePanel` includes a saturation slider so the user can blend
  between full color and grayscale pass-through at any mix.
- `ZeroShotDetectPanel` auto-assigns distinct colors to each
  candidate label for the detection overlay.
