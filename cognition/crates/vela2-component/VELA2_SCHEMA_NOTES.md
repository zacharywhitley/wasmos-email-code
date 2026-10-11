# Vela 2.0 schema encoding — Rust port notes

Primary reference: `vllm-sr/Vela-2.0-0.3B/vela2_inference.py` on HF
(≈ 1140 lines of Python).  This document captures what the Rust
component in `src/lib.rs` must mirror to produce numerically-correct
output.

## ONNX graph I/O

- **Inputs** (6): `input_ids`, `attention_mask`, `q_index`,
  `opt_index`, `unit_index`, `ent_index` — all int64.
- **Outputs** (2): `opt_logits` (per-option logits used by
  Choice/Noul/Set/Score), `span_logits` (per-token-per-label
  logits used by Span).

`q_index[q]       = (batch, q_pos, pool_start, pool_end)`
`opt_index[opt]   = (batch, token_pos, owning_q_index)`
`unit_index[word] = (batch, word_token_pos)`     — Span only
`ent_index[label] = (batch, label_token_pos)`    — Span only

## Prompt structure (Python `Vela2.encode`)

1. Load `config.json["marker_ids"]` — short set of special tokens
   that delimit roles / questions / options.
2. Load `tokenizer.json`, FILTER OUT any `added_token` whose
   `content` is in `marker_ids` so a literal "[Q]" the user types
   stays text.  Build the Tokenizer from the modified string.
3. For each `part` in request state (request / context / answer):
   tokenize text, record character offsets (needed by Span), and
   word-starts (first subword of each word).
4. For each `question`:
   - **Choice/Set/Score**:  `_build_question` emits option tokens
     `[name: description]` per option, with `+ 1` for the option-
     separator marker; `score`'s `levels` go through the same path
     with `names = list(q["levels"])`.
   - **Span**: emits ONE option-text per `labels` entry; the Span
     head runs over target-part token positions.
5. `assemble(markers, bos, eos, qs, span_labels, parts, max_len,
   overs, shrink)` interleaves the parts + questions into one
   id-stream within an 8192-token budget.  Parts not targeted by
   any question get `shrink`'d first; a targeted part that still
   doesn't fit gets scored in 8192-token windows with 512-token
   overlap.
6. For each option / question / span-unit / span-label, record
   (batch, token_pos) into the four index tensors.

## Post-processing (Python `Vela2._decode`)

- `opt_logits` → softmax (Choice/Noul/Score) or sigmoid (Set).
- Per-question-type temperature from `calibration.json`
  (`cal["choice_temperature"]`, etc.) divides logits before
  softmax.
- Set threshold defaults: `cal["set_default_threshold"]` (or the
  per-schema override under `cal["sets"][schema_hash]`).
- `confidence` for Choice = margin between top-two probabilities;
  for Score = `1 - normalized_variance_of_level_distribution`.
- Windowed inputs: logits averaged across windows (Choice/Score/
  Span), max-pooled for Set, then calibrated.

## Rust port shape — W3 SHIPPED 2026-10-09

The Rust component in `src/lib.rs` now mirrors `Vela2.encode` for
the single-question Choice/Noul/Set path:

- `assemble_choice()` tokenizes state + instructions + each option
  (`opt_text(name, desc)` → "name" or "name: description"), then
  interleaves ids as:
    `[BOS, Q, qtoks, O, opt0, O, opt1, …, SEP_SCHEMA, SEG_<role>, state, EOS]`
- The marker IDs match `config.json["marker_ids"]` hard-coded as
  `MK_Q, MK_O, MK_ABS, MK_SEP_SCHEMA, MK_SEG_USER, MK_SEG_ANSWER,
  MK_SEG_CONTEXT, MK_E` (= 256000-256007).
- `q_index`, `opt_index`, `unit_index`, `ent_index` built per
  the four index tensors `Vela2._forward` emits — including the
  dummy single-row for `unit_index` / `ent_index` on
  non-Span questions (matches the Python
  `np.asarray(ui or [(0, 0)], ...)` fallback).
- `run_vela2_opt_logits()` sends 6 inputs to ONNX
  (input_ids, attention_mask, q_index, opt_index, unit_index,
  ent_index), picks the `opt_logits` output tensor by name.
- `Choice` returns top choice + confidence (top-two margin, Decision-
  runtime convention) + full softmax distribution.
- `Noul` wraps Choice with two labels `{true, false}` matching the
  Python reference's dict iteration order.
- `Set` applies independent sigmoids with a 0.5 threshold default
  (calibration-fit threshold from `calibration.json` is a follow-up).

## Slice C — Score + calibration (SHIPPED 2026-10-09)

- `score()` shares `assemble_choice` (levels become labels with
  empty descriptions), returns expected level in [0, n-1] and
  `confidence = 1 - normalized_variance` of the per-level
  distribution.  Variance normalized by `(n-1)²/4`, which is the
  maximum variance of a distribution on {0, …, n-1} (achieved by
  mass split 50/50 at the two ends).
- `Calibration` loaded lazily per call from the model's
  `calibration.json` metadata via a tiny `find_json_number` scanner
  (five scalar keys at the top level — not worth pulling serde_json
  into a 162 KB component).  Keys:
  `choice_temperature`, `noul_temperature`, `set_temperature`,
  `score_temperature`, `set_default_threshold`.  Missing values
  fall back to temperature = 1.0 and threshold = 0.5 (previous
  behavior).
- Choice/Noul/Score: `logits /= cal.<qtype>_temperature` before
  softmax.  Set: `logits /= cal.set_temperature` before sigmoid;
  caller-supplied threshold overrides `cal.set_default_threshold`.

## Slice B — Span (SHIPPED 2026-10-09)

- `span()` adds a sixth guest verb returning `list<vela2-span>`
  with `{label, start_char, end_char, text, confidence}`.
- `assemble_span()` builds the ids:
    `[BOS, Q, qtoks, E, lab0, E, lab1, ..., SEP_SCHEMA,
     SEG_role, state_toks, EOS]`
  with `[E]` markers (MK_E = 256006) instead of `[O]`.  The
  options pool is populated with a single dummy row so the
  model's opt head still has valid gather indices.
- Per-word first-subword detection uses the tokenizer's byte
  offsets: a new word starts whenever `offsets[i].start !=
  offsets[i-1].end` (there is a gap — whitespace — between
  tokens; subword continuations stay in the same word).  This
  matches the HuggingFace fast-tokenizer convention.
- `unit_index` entries are `(0, token_pos_in_full_seq)` for each
  word's first subword, where `token_pos_in_full_seq` adds the
  state-part offset to the state-local token index.
- `ent_index` entries are `(0, [E]_marker_pos)` for each label.
- Byte→char projection via a once-computed `byte_to_char` map
  recovers character ranges from the tokenizer's byte offsets so
  the returned spans are in the caller's original character
  frame.
- `span_logits` is interpreted as row-major `[num_words,
  num_labels]`; cell `(w,l)` → `sigmoid((logit / set_temp))`,
  thresholded against `cal.set_default_threshold` or caller.
- Adjacent cells with the same label collapse into a single
  span; the span's confidence is the mean of per-cell
  probabilities in the run.  Spans sorted by `(start_char,
  end_char)` on the way out.

## Phases 1a / 1b / 2a / 2b / 2c — windowing + batching (SHIPPED 2026-10-09)

Per `docs/vela2-windowing-and-batching-plan-2026-10-09.md`.

- **Phase 1a (opt_logits windowing).** Choice/Noul/Set/Score
  window the targeted state field with 512-token overlap and
  combine per-window logits: Average for Choice/Noul/Score,
  MaxPool for Set.  Transparent to callers that fit in one
  window.  `src/windowing.rs` holds pure logic + 11 unit tests
  (native-executable since it lives outside the
  `#[cfg(target_family="wasm")] mod component` gate).
- **Phase 1b (Span windowing).** Compute GLOBAL word structure
  once; each window's `unit_index` carries only the subset of
  global words whose first subword falls into `[tok_lo, tok_hi)`.
  Per-(global_word, label) probabilities averaged across the
  windows that saw each word.
- **Phase 2a (batching, opt-head only).** New `batch(state,
  questions)` WIT verb — all N questions share one state + one
  forward pass; each returns its own answer sliced from
  `opt_logits`.  Labels become `[O]` markers.  Questions must
  share the same `over` field for now (multi-segment layout is
  a future Phase 2a.1).
- **Phase 2b (Span inside batches).** Mix `[E]` + `[O]` markers
  in caller order.  `ent_index` concatenates `[E]` positions
  across all span questions; each span question gets an
  `ent_slice` into the batched `span_logits`.
- **Phase 2c (batching × windowing).** Window the shared state
  field across the batched schema.  Per-opt-head-question
  logits are accumulated and combined with the question's
  calibration-correct combiner (Average/MaxPool); span
  per-(global_word, label) probabilities fold the same way as
  Phase 1b but keyed by batch-wide ent columns.

Validation that landed:

- `src/windowing.rs`: 11 pure-logic unit tests over
  `compute_windows` + `combine` (edge cases + a sweep across
  (n, max, overlap) parameter grid).
- `src/schema.rs`: 7 pure-logic unit tests over
  `assemble_schema` covering the plan's Phase 2a validation
  checklist (2-question Choice+Set shape, 3-question
  Choice+Noul+Score opt_slices + own_q_idx, mixed opt+span
  marker separation, single-question prefix contract,
  span-window word filtering, overflow + empty-span errors).
- `tests/wit_surface.rs`: 2 integration tests that invoke
  `wasm-tools component wit` on the compiled wasip2 artifact
  and assert every verb + record + the exported world name
  are present.  Catches regressions where a WIT edit silently
  drops a verb or record.  Skips gracefully (prints a reason)
  when the wasm hasn't been built or wasm-tools isn't on
  PATH.
- `tests/wasmtime_integration.rs`: 4 end-to-end wasip2
  integration tests that load the compiled component into
  wasmtime 48 with a DETERMINISTIC MOCK host implementing
  `tegmentum:ai/inference` + `tegmentum:tokenizer/
  tokenizer-source`.  Covers the plan's Phase 1a / 2a
  wasip2 fixture checklist:
    * `choice_short_state_single_window` — one invoke call,
      softmax probabilities sum to 1.
    * `choice_long_state_triggers_multiple_windows` — a
      ~12 000-token state (>> 8192 budget) triggers ≥ 2
      invoke calls; the combined probabilities still sum to
      1 (per-qtype combiner shipping correctly).
    * `batch_single_invoke_slices_opt_logits_correctly` — a
      3-question (Choice + Noul + Score) batch makes exactly
      ONE forward pass and each question's `opt_logits`
      slice resolves to the right range.
    * `batch_single_vs_three_single_calls_drift_tolerance` —
      compares a batched run against three single-question
      calls on the same state; asserts per-question
      probabilities agree within a configurable drift
      tolerance.  Mock-backed tolerance is 0 (same logits by
      construction); real-model drift (~2-5% per cell from
      sibling attention) is noted in the WIT doc comment but
      only measurable against actual weights.

Validation gap the plan called out, PARTIALLY addressed:

- The wasmtime integration tests exercise the plumbing
  claims the plan's wasip2 fixtures were specified to
  prove (window count, prob sums, batch slicing, batch vs.
  single comparison).  They do NOT exercise the real
  ModernBERT backbone's attention — the model's sibling-
  attention-driven drift between batch and single-question
  modes is a property of weights, not of the wiring.  A
  model-execution fixture against the real 623 MB fp16
  bundle would need a composed artifact via
  `scripts/compose-vela2-decide-plan.sh` + a wasmtime
  fixture host sibling of `crates/decision-composed-host/`.
  Status: the plumbing claims the plan listed are now
  covered end-to-end under wasmtime; model-quality
  validation (drift measurement) remains a separate arc.

Current implementation constraints (NOT part of the plan;
these are my simplifications, not planned future work):

- **One `over` per batch.**  `batch` returns `InvalidInput`
  when questions in the batch target different state fields
  (request vs. answer vs. context).  Lifting this would need
  multi-segment state assembly and per-question
  `pool_start` / `pool_end` reflecting the matching SEG range.
  The Python reference supports it; the plan does not call
  it out.
