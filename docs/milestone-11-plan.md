# Milestone 11 — Third Semantic Workload Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: extend the M10 result — "the `tegmentum:ai/inference` seam is workload-agnostic in practice" — with a third semantic workload from a new interface family. Introduce `tegmentum:ai/embed.embed(text)` backed by a small sentence-transformer running through the unchanged M5 seam.

Reads on top of [`milestone-5-completion.md`](milestone-5-completion.md) §4 (the inference seam this reuses), [`milestone-10-plan.md`](milestone-10-plan.md) §4.6 (the "no diff to inference.wit" gate), and [`milestone-10-completion.md`](milestone-10-completion.md) §5.1 (the codec-bundling arc this plan mirrors for tokenizers).

Same discipline as the prior plans: opinionated defaults, alternatives named, open questions surfaced before code lands.

---

## 1. Definition of done

M11 is done when all of the following hold:

1. **A new WIT interface** — `wit/embed.wit`, package `tegmentum:ai`, interface `embed`. Design rationale documented inline the same way `wit/vision.wit` documents its choices.
2. **A new component crate** — `crates/embed-component/` compiles to a WebAssembly component that exports `tegmentum:ai/embed` and imports `tegmentum:ai/inference` (unchanged from M5). Tokenizer bundled in-crate from day one (§4).
3. **The M5 inference seam is unchanged.** Zero diff to `wit/inference.wit`. Same success gate M10 held. If a change is required, it becomes an explicit contingent sub-task 11.X with its own justification.
4. **Native embedder runs end-to-end.** `crates/embed-component-wasmos-host/` — sibling of `detect-component-wasmos-host` — loads the component with a real BGE-small ONNX model and returns a `list<f32>` for a fixed input string. Cosine similarity vs. a Python `sentence-transformers` reference exceeds 0.9999 (§5).
5. **Every existing Inflect and Detect test still passes.** M11 is pure addition — 32 lib + 1 e2e Inflect; 36 lib + 1 e2e Detect; both wasmos-e2e paths.
6. **A new WasmOS-side provider manifest.** `crates/embed-component/provider-manifest.json` (parallel to Detect's). `scripts/compose.sh` grows an `embed` mode.
7. **Docs closed out.** `docs/milestone-11-completion.md` in the same shape as M10.

**Non-goals for M11:**
- **No batching.** `embed(text: string) -> list<f32>`; batch API waits for a caller who needs it.
- **No pooling knobs.** Mean-pool with attention-mask is baked in; alternative pool strategies are additions when needed.
- **No matryoshka / dimension truncation.** Full model-dim output.
- **No browser demo, no artifact-service work, no boundary-cost work.** Same shortcuts M10 took.
- **No second-workload validation for the embed interface.** `classify()`-style text tasks stay deferred.

---

## 2. Model selection

Three credible options; recommendation and reasoning follow.

| Model | Params | Dim | Tokenizer | ONNX | License |
| --- | ---: | ---: | --- | --- | --- |
| **all-MiniLM-L6-v2** (sentence-transformers) | 22.7M | 384 | WordPiece (BERT-uncased) | Xenova mirror + native ST export | Apache-2.0 (Xenova); mixed lineage upstream |
| **BGE-small-en-v1.5** (BAAI) | 33M | 384 | WordPiece (BERT-uncased) | Native ONNX branch + Xenova mirror | MIT |
| **nomic-embed-text-v1.5** (Nomic AI) | 137M | 768 (matryoshka to 64) | WordPiece (modified BERT) | Native ONNX release | Apache-2.0 |

**Recommendation: BGE-small-en-v1.5.**

- Clean MIT license (cleaner than MiniLM's mixed upstream lineage).
- 384-dim, ~130 MB fp32 / ~35 MB int8 — same envelope as YOLOv8n (M10's ~13 MB weights fit in `--model-dir` without forcing WasmOS-artifact-service).
- WordPiece tokenizer — the `tokenizers` crate handles this with `default-features = false`.
- Higher MTEB quality than MiniLM without changing the architecture family.
- No task-prefix or matryoshka complication (unlike nomic).

Fallback: all-MiniLM-L6-v2 if BGE licensing or ONNX-export quirks bite during 11.2.

---

## 3. WIT surface

New file `wit/embed.wit`; new `world embed` in `wit/world.wit`.

```wit
package tegmentum:ai;

/// Semantic embedding interface — text in, fixed-dim f32 vector out.
interface embed {
    variant embed-error {
        invalid-input(string),
        inference-failed(string),
        unsupported(string),
    }

    /// Embed a single text into a fixed-dimensional vector. The vector
    /// is L2-normalised (unit length); callers compare via dot product.
    /// Dimension is a property of the implementation (BGE-small: 384).
    embed: func(text: string) -> result<list<f32>, embed-error>;
}
```

`world embed { import inference; export embed; }`. Same shape as `world detect`.

Deliberately narrow: no options record, no batching, no dimension knob. Growth points (batch, pooling strategy, prompt prefix for asymmetric retrieval) land when a caller needs them — same M3 discipline as `speech.wit` and `vision.wit`.

---

## 4. Component shape

Parallel to Detect. Layout:

```
crates/embed-component/
├── Cargo.toml           (image-crate analog: tokenizers, default-features = false)
├── provider-manifest.json
├── src/
│   ├── lib.rs           (Guest impl + wiring)
│   ├── tokenize.rs      (WordPiece via tokenizers crate)
│   ├── pool.rs          (mean-pool with attention mask + L2 normalise)
│   └── labels.rs?       (none — model bundle needs tokenizer.json only)
└── tests/fixtures/
    └── tokenizer_smoke.json
```

**Tokenizer bundling — day one.** No temporary WIT-import stopgap. Rationale: M10 already validated the codec-in-crate pattern; a WIT import for tokenization would be a stopgap this milestone deletes in-milestone. Skip the arc.

**`tokenizers` crate (HuggingFace).** The canonical Rust WordPiece implementation. Compiles to `wasm32-wasip1` with `default-features = false` (drops `onig` and `rayon`). Verify during 11.1; fallback is a ~200-line inline WordPiece implementation matching HuggingFace's `tokenizer.json` config format.

**Kernel reuse — `inflect-ort-kernel`.** Yes, with one new constructor. Mirrors M10's `load_yolo_from_dir` addition:

```rust
LoadedModel::load_bert_from_dir(&Path) -> Result<Self>
// reads: model.onnx (single graph "default") + tokenizer.json
// exposes metadata_blobs["tokenizer.json"]
```

No new kernel crate. The M5 seam absorbs it identically to how it absorbed YOLOv8n.

**Native embedder — `crates/embed-component-wasmos-host/`.** Layer-3 sibling of `detect-component-wasmos-host/`. Reuses `inflect-ort-kernel` for the ORT session; whitelist maps `"bge-small-en"` to `--model-dir`.

---

## 5. Correctness gate

Same shape as M10's IoU-tolerance test, adapted to cosine similarity.

**Ground truth.** `scripts/compute_embed_reference.py` runs `sentence-transformers/BAAI/bge-small-en-v1.5` on the fixed input `"The quick brown fox jumps over the lazy dog."`, writes the 384-dim f32 vector to `tests/fixtures/reference_embedding.json`.

**Acceptance.** `crates/embed-component-wasmos-host/tests/e2e.rs`:
1. Calls `embed()` on the same input through the wasm-side pipeline.
2. Cosine-similarity vs. reference vector must exceed **0.9999**.
3. Dim must equal 384.
4. Second call with same input must produce byte-identical output (determinism).

Cosine tolerance sits at the same discipline point as Detect's IoU tolerance and Inflect's ≤2 int16/1.6% waveform band — tight enough to catch real bugs (wrong pooling, off-by-one on attention mask), loose enough to survive ORT-version drift.

---

## 6. Sub-task breakdown

Seven sub-tasks. 11.2 depends on 11.1; 11.3–11.7 chain.

- **11.1 — WIT + world scaffold.** `wit/embed.wit`, `world embed` in `wit/world.wit`. WIT only.
- **11.2 — Component scaffold + tokenizer spike.** Verify `tokenizers` crate builds for `wasm32-wasip1` with feature pruning; produce a smoke test that tokenizes `"hello world"` inside wasm and matches a reference token-ID vector. If the spike fails, fall back to the inline WordPiece implementation.
- **11.3 — Kernel extension.** `LoadedModel::load_bert_from_dir` in `inflect-ort-kernel`. One new constructor; `metadata_blobs["tokenizer.json"]`. Existing Inflect + Detect callers untouched.
- **11.4 — Component pipeline.** `tokenize → to input_ids/attention_mask tensors → invoke("default", …) → mean-pool with mask → L2 normalise → Vec<f32>`. Full `Guest::embed` wired.
- **11.5 — Native embedder.** `crates/embed-component-wasmos-host/`. CLI: `--component --model-dir --text [--output vec.json]`. E2E test asserts cosine ≥ 0.9999 vs. reference fixture.
- **11.6 — Composition + manifest.** `provider-manifest.json`, `scripts/compose.sh` grows `embed` mode. `wac plug`s `embed_component.wasm + inference-provider-ort` → `embed.composed.wasm`. `wasmos-inspect` renders the graph.
- **11.7 — Completion doc.** `docs/milestone-11-completion.md` in the M4/M5/M10 shape; §5 status table filled in.

---

## 7. Risks

- **`tokenizers` crate on wasm32-wasip1.** Historically has needed patches for `onig` / `rayon`. Fallback (~200-line inline WordPiece) is cheap. Verify in 11.2 before committing to the shape.
- **Model licensing drift.** BGE-small-en-v1.5 is MIT on the BAAI HF repo today; verify at 11.3 that the ONNX export chosen ships with the same license. Same discipline as M10's Ultralytics AGPL sensitivity.
- **Numerical drift.** `sentence-transformers` uses fp32 mean-pool; ORT CPU should match to <1e-5 per element. If cosine < 0.9999, suspect (a) missing attention-mask in pooling, (b) missing L2 normalise, or (c) wrong sentence-transformers pooling config (some models use CLS-pool instead of mean). Read `1_Pooling/config.json` from the model repo to disambiguate.
- **Tokenizer.json versioning.** `tokenizers` crate deserialises a JSON schema that occasionally changes across HF releases; pin a known-compatible fixture.

---

## 8. Open questions for user

Before implementation lands:

1. **Model choice.** BGE-small-en-v1.5 (MIT, 384-dim, recommended) vs. all-MiniLM-L6-v2 (smaller, more established) vs. nomic-embed-text-v1.5 (larger, 768-dim, task-prefix).
2. **License stance.** Confirm MIT/Apache-2.0-only is the standing rule (would rule out any AGPL/CC-BY-NC fallback).
3. **WIT shape narrowness.** `embed(text) -> list<f32>` scalar, no options record. Confirm batching + pooling knobs stay out for M11.
4. **Tokenizer approach.** `tokenizers` crate (recommended, verify in 11.2) vs. hand-rolled inline WordPiece (fallback, ~200 lines).
5. **Reference input.** `"The quick brown fox jumps over the lazy dog."` for the correctness gate — any preference for something more domain-realistic?

---

## Summary of decisions

| # | Decision | Choice |
| --- | --- | --- |
| §2 | Model | BGE-small-en-v1.5 (MIT, 384-dim) |
| §3 | WIT shape | Scalar `embed(text) -> list<f32>`; no options |
| §4 | Tokenizer delivery | Bundled day one; `tokenizers` crate with fallback to inline WordPiece |
| §4 | Kernel | Reuse `inflect-ort-kernel` + `load_bert_from_dir` |
| §5 | Correctness gate | Cosine similarity ≥ 0.9999 vs. `sentence-transformers` reference |
| §6 | Codec-arc precedent | Skip the temporary-WIT-import phase; M10 already validated the pattern |
