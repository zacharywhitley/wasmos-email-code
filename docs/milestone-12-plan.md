# Milestone 12 — Second Embed Implementation Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: extend the M11 result — "the `tegmentum:ai/inference` seam is workload-agnostic across three families" — with a second implementation of the M11 semantic surface. Introduce `crates/embed-e5-component/`, backed by `intfloat/e5-small-v2`, exporting the unchanged `tegmentum:ai/embed` interface. Where M10 was Detect-to-Inflect (same seam, new family) and M11 was Embed (third family, new seam), M12 is same-seam-different-implementation — the discipline Detect brought to inference in M10, brought to `embed` in M12.

Reads on top of [`milestone-11-completion.md`](milestone-11-completion.md) §5–§8 (the WIT surface being pressure-tested), [`milestone-10-plan.md`](milestone-10-plan.md) §4.6 (the "no diff to the seam" gate), and [`milestone-5-completion.md`](milestone-5-completion.md) §4 (the seam this plan continues to leave alone).

Same discipline as the prior plans: opinionated defaults, alternatives named, open questions surfaced before code lands.

---

## 1. Definition of done

M12 is done when all of the following hold:

1. **A new component crate** — `crates/embed-e5-component/` compiles to a wasm component that exports `tegmentum:ai/embed` and imports `tegmentum:ai/inference` + `hf:tokenizers/tokenizer-interface`, both unchanged.
2. **A new world** — `world embedder-e5` in `wit/world.wit`. `world embedder` (M11's nomic component) stays untouched.
3. **The `wit/embed.wit` interface is unchanged.** Zero-line diff. Same gate M10 held for `wit/inference.wit`. Any required change becomes an explicit contingent 12.X with its own justification.
4. **The M5 inference seam is unchanged.** Fourth workload not diffing the seam. Zero-line diff to `wit/inference.wit` and `crates/inference-provider-ort/`.
5. **Native e5 embedder runs end-to-end.** `crates/embed-e5-component-wasmos-host/` loads the component with a real e5-small-v2 ONNX model + tokenizer and returns a 384-dim `list<f32>`. Cosine similarity vs. Python `sentence-transformers` reference ≥ 0.9999 (§5).
6. **Every existing test still passes.** M11 nomic embed + M10 Detect + Inflect all byte-identical.
7. **`scripts/compose.sh` grows an `embed-e5` mode.** Same three-input `wac plug` recipe as M11 (embed + tokenizer + inference).
8. **Docs closed out.** `docs/milestone-12-completion.md` in the M11 shape.

Non-goals: no runtime model selection (choose at composition time — same shortcut Inflect/Detect/Embed all took); no reranker, no classifier (those are M13+); no batching; no browser demo.

---

## 2. Model selection

| Model | Params | Dim | Pool | Prefix vocab | License |
| --- | ---: | ---: | --- | --- | --- |
| **intfloat/e5-small-v2** | 33M | 384 | mean | `query:` / `passage:` | MIT |
| BAAI/bge-small-en-v1.5 | 33M | 384 | CLS | none | MIT |
| thenlper/gte-small | 33M | 384 | mean | none | MIT |

**Recommendation: e5-small-v2.** Strongest pressure on all three current WIT knobs: (a) a *different* prefix vocabulary from nomic's four-task set — forces answering "what does `classification` mean when a model wasn't trained for it?"; (b) a *fixed* dim, no matryoshka — forces answering "what does `target-dim: Some(n)` do when the model has no such structure?"; (c) still WordPiece — reuses the M11 `hf:tokenizers` provider without carrying that variable. BGE and GTE would test (b) only.

Fallback: bge-small-en-v1.5 if e5 licensing or ONNX-export surfaces bite; also validates the CLS-pool path already in `src/pool.rs`.

---

## 3. WIT-surface pressure test (the load-bearing gate)

Recommended answer: **no changes**. Reject-with-error at the boundary:

- `EmbedTask::Document` → `passage: ` prefix (e5's document-side).
- `EmbedTask::Query` → `query: ` prefix.
- `EmbedTask::Classification` → `Err(Unsupported("e5-small-v2 was not trained on the 'classification' task; use nomic-embed-text-v1.5"))`.
- `EmbedTask::Clustering` → same `Unsupported`.
- `target-dim: None` → 384.
- `target-dim: Some(384)` → 384.
- `target-dim: Some(n≠384)` → `Err(InvalidInput("e5-small-v2 dim is fixed at 384; matryoshka truncation not supported"))`.

This is the M3 discipline applied: the WIT names the general capability; each implementation documents its subset. If callers actually collide with this — e.g. an app wants portable `classification` embeddings across models — that's the signal to broaden the variant (`retrieval-source` / `retrieval-query` / generic `passthrough`, or an `option<embed-task>` for "no prefix"). Not preemptively.

Contingent 12.X only if the "no changes" answer fails empirically.

---

## 4. Component shape

Parallel to `crates/embed-component/`. `src/lib.rs` differs only in: `MODEL_NAME = "e5-small-v2"`, `EMBED_DIM = 384`, `task_prefix()` returns `passage: ` / `query: ` or `Err(Unsupported)`, `target-dim` validator accepts only `{384}`. Pool reuse: `pool::mean_pool_normalise` verbatim (e5's `1_Pooling/config.json` sets `pooling_mode_mean_tokens: true`). No new pool code.

No kernel changes — `LoadedModel::load_bert_from_dir` from M11.3 handles this bundle shape as-is.

Native embedder `crates/embed-e5-component-wasmos-host/` is a 95%-identical sibling of `crates/embed-component-wasmos-host/`: differ only in world binding, model whitelist, and reference-fixture path.

---

## 5. Correctness gate

Same shape as M11's 0.9999 cosine gate.

**Ground truth.** `crates/embed-e5-component/scripts/compute_embed_reference.py` runs `sentence-transformers/intfloat/e5-small-v2` on the fixed input `"The quick brown fox jumps over the lazy dog."` with the `query: ` prefix. Writes 384-dim vector to `tests/fixtures/reference_embedding.json`.

**Acceptance** (`crates/embed-e5-component-wasmos-host/tests/e2e.rs`):
1. Cosine similarity vs. reference ≥ 0.9999 for `(text, Query, None)`.
2. Dim equals 384.
3. `(text, Classification, None)` returns `Err(Unsupported)`.
4. `(text, Query, Some(128))` returns `Err(InvalidInput)`.
5. Determinism (byte-identical second call).

Cases 3–4 are the WIT-pressure gate; cases 1–2 are correctness.

---

## 6. Sub-tasks

Seven, chained after 12.1.

- **12.1 — WIT audit.** Read every line of `wit/embed.wit`; confirm reject-at-boundary answers §3. WIT diff = 0 or plan aborts to 12.X.
- **12.2 — Model fetch script.** `crates/embed-e5-component/scripts/fetch_model.sh` (mirrors M11's). ONNX + `tokenizer.json` + `1_Pooling/config.json` into `~/git/cognition-models/e5-small-v2/`.
- **12.3 — Component crate + reference script.** Scaffold; `compute_embed_reference.py`; commit fixtures.
- **12.4 — Pipeline + unit tests.** `task_prefix`, `target_dim` validator, pool wire-up. 3 tests for prefix mapping (incl. the two `Unsupported` cases); 2 for dim validation.
- **12.5 — Native e2e host.** `crates/embed-e5-component-wasmos-host/`. E2E test covers all five acceptance cases.
- **12.6 — Composition.** `provider-manifest.json`; `scripts/compose.sh` grows `embed-e5` full recipe.
- **12.7 — Completion doc.** `docs/milestone-12-completion.md`; update `docs/architecture.md` §14 to list the second embed implementation.

---

## 7. Risks

- **e5-small-v2 ONNX quirks.** Community ONNX exports vary in input-name conventions; verify at 12.2 via Netron.
- **`Unsupported` for `Classification`/`Clustering` may surface a real portability need.** If a caller shows up wanting portable classification embeddings mid-milestone, plan aborts to 12.X (broaden `embed-task`) — but that's a WIT-earning-its-keep event, not a regression.
- **Two components exporting the same interface** — first time in the repo. `wac plug` and `wasmos-inspect` may need per-composition disambiguation; watch during 12.6.
- **Numerical drift.** e5 uses `average_pool_last_hidden` + normalise; sentence-transformers wraps it. Verify pooling equivalence during 12.5 with a Python printout of pre-normalised intermediate.

---

## 8. Open questions

1. **Model choice.** e5-small-v2 (recommended) vs. bge-small-en-v1.5 (tests CLS-pool path instead) vs. gte-small.
2. **Reject-at-boundary vs. broaden-the-variant.** For unsupported tasks/dims: return `Err` (recommended) vs. add a `passthrough` task now vs. defer entirely.
3. **Component structure.** One-crate-per-model (recommended, mirrors detect vs. inflect) vs. one crate with a compile-time feature flag vs. one crate with runtime dispatch (would require a WIT model-selection knob — likely too far for M12).
4. **Reference input.** Pangram (unchanged from M11) vs. domain-realistic sentence.
5. **World naming.** `world embedder-e5` (recommended) vs. `world embed-e5` — WIT allows either now that `interface embed` and a same-name world would conflict.

---

## Summary of decisions

| # | Decision | Choice |
| --- | --- | --- |
| §2 | Model | e5-small-v2 (MIT, 384-dim, query/passage prefixes) |
| §3 | WIT diff | Zero; reject unsupported task/dim at the boundary |
| §4 | Pool | Reuse `mean_pool_normalise` from M11 |
| §5 | Correctness gate | Cosine ≥ 0.9999 + two rejection cases + determinism |
| §6 | Crate | New `crates/embed-e5-component/` (parallel to nomic) |
