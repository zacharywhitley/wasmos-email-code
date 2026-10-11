# Second-batch capabilities plan — 2026-10-04

Follow-on to `docs/new-capabilities-plan-2026-10-04.md` (which covers
S1-S6, M1-M4, L1-L3).  Captures the next pass of gaps: text-side
capabilities (we have good image/audio coverage but no stand-alone
sentiment / QA / zero-shot-text / fill-mask), audio tagging
(sound-event recognition beyond VAD / transcribe), and a composed-
pipeline demo (chaining two capabilities).

Sequencing is independent — each N-item ships end-to-end from one
pass since they reuse the ORT / LiteRT infrastructure built out in
the first batch.

---

## N1 — Zero-shot text classification (BART-MNLI)

**WIT.** `tegmentum:ai/zero-shot-text-classify@0.1.0`:

```wit
interface zero-shot-text-classify {
    use tegmentum:common/model.{model-ref};
    record scored-label { label: string, score: f32 }
    record classify-options {
        multi-label: option<bool>,
        hypothesis-template: option<string>,
    }
    classify: func(text: string, labels: list<string>, options: option<classify-options>)
        -> result<list<scored-label>, string>;
}
```

**Model.** `Xenova/bart-large-mnli` (~400 MB) or `Xenova/distilbart-mnli-12-1`
(~150 MB).  Treats classification as NLI: for each candidate label,
runs `(premise=text, hypothesis="This text is about <label>.")` and
reads the entailment logit.

**Pipeline.** For N labels: N forward passes (one per hypothesis),
softmax over entailment logits.  Reuses `embed-component`-style
tokenizer bridge.

**Deliverables.** `crates/zero-shot-text-classify-component/` + WIT +
plan + panel + REF `Xenova/bart-large-mnli` + facade
`cognition.zeroShotTextClassify`.

---

## N2 — Sentiment analysis

**WIT.** `tegmentum:ai/sentiment@0.1.0`:

```wit
interface sentiment {
    record scored-sentiment { label: string, score: f32 }
    analyze: func(text: string) -> result<list<scored-sentiment>, string>;
}
```

**Model.** `Xenova/distilbert-base-uncased-finetuned-sst-2-english`
(~65 MB) — standard POS/NEG binary.  Alt: `Xenova/twitter-roberta-base-sentiment`
for POS/NEU/NEG.

**Pipeline.** Single forward on tokenized input; softmax over 2 (or 3)
output logits; map to label strings via `id2label` from `config.json`.

**Deliverables.** `crates/sentiment-component/` + WIT + plan + panel +
REF + facade `cognition.sentiment`.

---

## N3 — Extractive question answering

**WIT.** `tegmentum:ai/qa@0.1.0`:

```wit
interface qa {
    record answer { text: string, score: f32, start: u32, %end: u32 }
    answer: func(question: string, context: string) -> result<answer, string>;
}
```

**Model.** `Xenova/distilbert-base-cased-distilled-squad` (~65 MB).
Standard SQuAD-shaped: `(question, context)` → `(start_logits, end_logits)`.

**Pipeline.** Tokenize pair with offset tracking, forward, pick argmax
`start`+`end` positions, decode the answer span from original text
using the offsets.

**Deliverables.** `crates/qa-component/` + WIT + plan + panel + REF +
facade `cognition.qa`.

---

## N4 — Fill-mask (BERT MLM)

**WIT.** `tegmentum:ai/fill-mask@0.1.0`:

```wit
interface fill-mask {
    record completion { token: string, score: f32, sequence: string }
    fill: func(text: string, top-k: option<u32>) -> result<list<completion>, string>;
}
```

**Model.** `Xenova/bert-base-uncased` (~110 MB).  Caller writes
`"The capital of France is [MASK]."`; model fills top-K tokens at the
mask position.

**Pipeline.** Tokenize, forward, extract logits at `[MASK]` position,
softmax, top-K; reconstruct full sentences via substitution.

**Deliverables.** `crates/fill-mask-component/` + WIT + plan + panel +
REF + facade `cognition.fillMask`.

---

## N5 — Audio classification (YAMNet)

**WIT.** `tegmentum:ai/audio-classify@0.1.0`:

```wit
interface audio-classify {
    record scored-label { label: string, score: f32 }
    classify: func(pcm: list<f32>, sample-rate: u32)
        -> result<list<scored-label>, string>;
}
```

**Model.** YAMNet (`google/yamnet.tflite`, ~16 MB) — 521 AudioSet
classes.  LiteRT lane.  Input: 16 kHz mono f32; output: per-class
scores averaged across patches.

**Pipeline.** Resample caller's audio to 16 kHz if needed; frame into
~0.96 s patches; forward each; mean-reduce to global scores; map
indices to label strings from an embedded CSV.

**Deliverables.** `crates/audio-classify-component/` + WIT + plan +
panel + REF `google/yamnet` + facade `cognition.audioClassify`.

---

## N6 — Composed pipeline panel

Not a new WIT; a UI panel that chains two already-shipped capabilities:

- **"Describe in Spanish"** = `cognition.caption(image)` → `cognition.translate(model, caption, {to:'Spanish'})`
- **"Scan + translate receipt"** = OCR → T5 translate per line.
- **"Transcribe + summarize call"** = Whisper → T5 summarize.
- **"Transcribe + sentiment"** = Whisper → DistilBERT sentiment.

**Deliverables.** `web/src/ComposedPipelinePanel.jsx` — dropdown of
recipes, image/audio picker, step-by-step output surface.

---

## Status gate

Each N item ships at the same bar as the first batch:
- compiling-clean crate on wasm32-wasip1,
- WIT + world,
- plan-v1 composition dir + compose-plan.sh,
- REF entry in cognition.js,
- facade helper on `cognition`,
- dedicated tab + panel in App.jsx.

Browser-side composed `.wasm` artifacts land once the sibling
wasmos repo gets matching `.wac` files + release builds.

---

## Status — 2026-10-04 (plan close pass)

**All 6 N-items shipped end-to-end:**

| Item | Crate                                | WIT                                    | Panel                             | Tab                                |
|------|--------------------------------------|----------------------------------------|-----------------------------------|------------------------------------|
| N1   | `zero-shot-text-classify-component`  | `tegmentum:ai/zero-shot-text-classify` | `ZeroShotTextClassifyPanel`       | Zero-shot text classify (BART-MNLI)|
| N2   | `sentiment-component`                | `tegmentum:ai/sentiment`               | `SentimentPanel`                  | Sentiment (DistilBERT SST-2)       |
| N3   | `qa-component`                       | `tegmentum:ai/qa`                      | `QaRuntimePanel`                  | Question answering (DistilBERT-SQuAD) |
| N4   | `fill-mask-component`                | `tegmentum:ai/fill-mask`               | `FillMaskPanel`                   | Fill-mask (BERT-base)              |
| N5   | `audio-classify-component`           | `tegmentum:ai/audio-classify`          | `AudioClassifyPanel`              | Audio classify (YAMNet)            |
| N6   | — (pure UI)                          | — (chains existing WITs)               | `ComposedPipelinePanel`           | Composed pipeline (chaining)       |

All 5 crates compile clean on `wasm32-wasip1`.  5 new WITs + 10 new
worlds in `wit/world.wit` (semantic + composed variants).  5 new
plan-composition dirs + 5 compose-plan shell scripts.  9 new REF
entries wired through the lifecycle facade.  New facade helpers:
`cognition.{zeroShotTextClassify, sentiment, qa, fillMask, audioClassify}`.

Browser-side composed `.wasm` artifacts remain pending the wasmos-
compose + wit-js-bindgen pass (same deferral as the first batch).

**Composed pipeline recipes** (N6) covered:
- Describe image → Translate caption (image → caption → T5 translate).
- OCR image → Translate text (image → OCR → T5 translate).
- Describe image → Sentiment (image → caption → DistilBERT SST-2).
- Describe image → Zero-shot text classify (image → caption → BART-MNLI).
