# Vela 2.0 — windowing + multi-question batching plan

Date: 2026-10-09.  Author: Zachary Whitley.

Follow-up to the five-slice Vela 2.0 integration landed in
`crates/vela2-component` (Choice / Noul / Set / Score / Span,
calibration temperatures, 8192-token guard).  Two remaining
forward-looking items from `VELA2_SCHEMA_NOTES.md`:

1. Window inputs > 8192 tokens, with per-question-type logit
   combining (avg for Choice/Noul/Score/Span, max-pool for Set).
2. Multi-question-per-request batching, matching the SystemOne
   contract the Python reference exposes.

Both are self-contained but share one refactor — factoring assemble
out of tokenization — so Phase 1a lands first and feeds both.

---

## Item 1 — Windowing for inputs > 8192 tokens

### Reference

Python `Vela2.encode` + `_decode`: when the assembled sequence
exceeds `max_length`, window the TARGETED state field with
512-token overlap, run inference per window, and combine
per-window logits:

- Choice / Noul / Score / Span: **average** logits across windows.
- Set: **max-pool** logits across windows (any window seeing a
  label counts).

### Refactor shape — `crates/vela2-component/src/lib.rs`

Factor `assemble_choice` into two:

- `tokenize_pieces(tok, instructions, labels, state_text) ->
   (qtoks, opt_toks, state_toks, state_offsets)` — one-pass
  tokenization that caller runs ONCE for a windowed loop.
- `assemble_choice_from_tokens(qtoks, opt_toks,
   state_toks_window, over, labels) -> AssembledInputs` — pure
  assembly, no tokenizer calls.

Add window machinery:

```rust
fn compute_windows(
    num_state_toks: usize,
    max_window: usize,
    overlap: usize,
) -> Vec<(usize, usize)>;

enum LogitCombiner { Average, MaxPool }

fn combine(windows: &[Vec<f32>], method: LogitCombiner) -> Vec<f32>;
```

Edge cases for `compute_windows`:

- `num_state_toks <= max_window` → single window `(0,
  num_state_toks)`.
- `num_state_toks == max_window + 1` → two windows with
  `overlap` tokens shared.
- Overlap applies only between consecutive windows, not at the
  outer edges.

### New entry — `run_opt_logits_windowed`

```rust
fn run_opt_logits_windowed(
    tok: &TokenizerHandle,
    state: &Vela2State,
    instructions: &str,
    over: &str,
    labels: &[Vela2Label],
    combiner: LogitCombiner,
) -> Result<Vec<f32>, Vela2Error>;
```

Behavior:

1. `tokenize_pieces` once.
2. Compute `prefix_len = 2 + qtoks.len() + Σ(1 + opt_toks[i].len())
   + 2`, `suffix_len = 1`, `max_window = MAX_SEQ_LEN - prefix_len
   - suffix_len`.
3. If `max_window <= 0` → `InvalidInput`.  Schema itself blows the
   8192 budget (too many long-description options); windowing can
   not fix this — error must name the prefix size.
4. `compute_windows(state_toks.len(), max_window, 512)`.
5. For each window: `assemble_choice_from_tokens` → `run_vela2_outputs`
   → `pick_f32_output(OUT_OPT_LOGITS)`.
6. `combine(window_logits, combiner)` → return.

Call sites — Choice / Noul / Score use `Average`, Set uses
`MaxPool`.  Semantics identical to the current single-shot path
when state fits in one window.

### Phase 1b — Span windowing (land separately)

`span_logits` is `[num_words, num_labels]` per window, and
overlapped words get tagged twice.  Approach:

1. Compute the global word structure once over the FULL state
   tokens (reuse `tokens_to_words` on `state_offsets`).
2. Each window maps its `state_toks[w0..w1]` range to a
   `[global_word_start..global_word_end]` slice — the subset of
   global words whose first-subword position falls inside
   `[w0..w1]`.
3. Per-window inference emits `window_span_logits[w × num_labels]`.
4. For each `(global_word, label)` cell, average the probabilities
   across windows that saw that word (overlap words → 2-window
   average, interior-only words → 1-window).
5. Run the existing adjacent-same-label-collapse decoder on the
   averaged per-word probabilities.

Edge: a word straddling a window boundary (first subword in window
N, continuations in window N-1) — assign to the window containing
its first subword.  512 overlap is ~5× typical word length, so
adjacent windows will usually both see most words.

### Validation

- Native unit tests for `compute_windows` + `combine`.  Put the
  helpers in a sibling module (NOT inside `#[cfg(target_family =
  "wasm")] mod component`) so they compile and test everywhere.
- Wasip2 fixture: synthesize a > 8192-token state (repeat the
  default test request N× until over), run through `choice()`,
  assert the number of windows logged is > 1 and the probabilities
  sum to 1.

### Risks

- **Schema-prefix inflation.**  Many long-description options can
  push `prefix_len` past 8192 by itself.  Explicit error named for
  the triggering size.
- **Attention over sliced state.**  Each window sees a different
  slice of the state — a Set question that depends on
  cross-window co-occurrence loses that signal.  Max-pool
  mitigates by letting any window's "yes" survive.  Document.

### Scope — Phase 1a

~250 LoC in `lib.rs`.  No WIT changes.  No facade changes.
Transparent to callers that currently fit in one window.

### Scope — Phase 1b

~150 LoC on top of 1a.  No WIT changes.  No facade changes.

---

## Item 2 — Multi-question-per-request batching

### Reference

Python `Vela2.encode` interleaves N `(Q, options…)` blocks between
BOS and SEP_SCHEMA, with one `q_index` row per question and
`opt_index` rows carrying `own_q_idx` to key options back to their
question.  `opt_logits[0..total_num_options]` is sliced across
question boundaries by position.

### WIT additions — `wit/vela2-decide.wit`

```wit
enum vela2-question-kind { choice, noul, set, score, span }

record vela2-batch-question {
    kind: vela2-question-kind,
    instructions: string,
    over: string,
    labels: list<vela2-label>,     // empty for noul
    levels: list<string>,          // only for score
    threshold: option<f32>,        // only for set/span
}

variant vela2-batch-answer {
    choice(vela2-choice-result),
    noul(f32),
    set(vela2-set-result),
    score(vela2-score-result),
    span(list<vela2-span>),
}

batch: func(state: vela2-state, questions: list<vela2-batch-question>)
    -> result<list<vela2-batch-answer>, vela2-error>;
```

### Guest shape — `crates/vela2-component/src/lib.rs`

```rust
struct AssembledMultiInputs {
    input_ids: Vec<i64>,
    attention: Vec<i64>,
    q_index:   Vec<i64>,   // flat [4 × N]
    opt_index: Vec<i64>,   // concat with correct own_q_idx
    unit_index: Vec<i64>,  // span-only; dummy row if no span qs
    ent_index:  Vec<i64>,  // span-only; dummy row if no span qs
    opt_slices: Vec<(usize, usize)>, // (start, len) per question
    num_opts: usize,
    num_words: usize,
    num_labels: usize,
}

fn assemble_multi(
    tok: &TokenizerHandle,
    state: &Vela2State,
    questions: &[Vela2BatchQuestion],
) -> Result<AssembledMultiInputs, Vela2Error>;
```

The `batch` impl:

1. `assemble_multi` builds one sequence with every question
   interleaved before SEP_SCHEMA.
2. Single `run_vela2_outputs` call.
3. Dispatch each question's qtype to its post-processor on its
   `opt_logits[opt_slices[i].0 .. opt_slices[i].0 +
   opt_slices[i].1]` slice.
4. Return parallel `list<vela2-batch-answer>`.

### Scope split

- **Phase 2a — homogeneous opt-head batching.**  Choice / Noul /
  Set / Score only.  All use `[O]` markers.  Error out if any
  question has `kind == span`.  ~400 LoC.  First commit.
- **Phase 2b — Span inside batches.**  Mix `[E]` markers alongside
  `[O]`; populate `ent_index` per span question + `unit_index`
  from the shared target state field.  Emit all opt-head
  questions FIRST, then all span-head questions, so the model
  never alternates marker families mid-prefix.  ~200 LoC.
  Independent of 2a shipping but builds on it.
- **Phase 2c — batching × windowing.**  Windowing operates on
  logit slices and the batch defines the slices, so once 1a + 2a
  exist the composition is ~80 LoC: inside the windowed loop,
  `assemble_multi` instead of single-question assemble, and
  combine per question using that question's qtype combiner.

### JS facade — `web/src/runtime/cognition.js`

```js
async function vela2Batch(state, questions, { modelRef } = {})
```

`'batch'` added to the methods map; `vela2Batch` exported.

### Validation

- Native unit test on `assemble_multi` for a 2-question
  (Choice + Set) batch.  Assert:
  - `q_index` has 2 rows.
  - `opt_index[*].own_q_idx` are correct (0 for Choice options,
    1 for Set options).
  - Prefix order matches question order.
  - `opt_slices[0] = (0, 3)` for a 3-label Choice; `opt_slices[1]
    = (3, 2)` for a 2-label Set.
- Wasip2 fixture: run a 3-question batch (Choice + Noul + Score)
  and three single-question calls on the same state; compare
  per-question probabilities.  Expect close-but-not-equal
  (attention sees siblings) — document the drift tolerance
  (likely 2-5% per probability cell).

### Risks

- **Semantic drift between batched and single answers.**  Same
  ModernBERT backbone sees sibling questions in the batched
  schema; a batched answer need not equal a single-question
  answer.  Python reference accepts this as the design.
  Document in `VELA2_SCHEMA_NOTES.md`.
- **Prefix balloon.**  N questions × labels × tokens can itself
  exceed 8192 before any state is added.  The max-length guard
  still fires; Phase 2c windowing then narrows the state field.
- **Span + ent_index collisions.**  Each Span question gets its
  own set of `[E]` marker positions; `ent_index` grows
  accordingly.  Opt-head-first ordering keeps the marker families
  separable.

### Dependencies

- Phase 2a is independent — can land before 1a.
- Phase 2c depends on both 1a and 2a.
- Phase 2b is independent of windowing.

---

## Suggested landing order

| # | Phase | LoC | Depends on | Payoff |
|---|-------|-----|-----------|--------|
| 1 | 1a — opt_logits windowing     | ~250 | —        | long-state routing |
| 2 | 2a — homogeneous batch        | ~400 | —        | N× throughput, Python-contract parity |
| 3 | 1b — Span windowing           | ~150 | 1a       | long-state entity extraction |
| 4 | 2b — Span in batches          | ~200 | 2a       | mixed-qtype SystemOne requests |
| 5 | 2c — batch × windowing        |  ~80 | 1a + 2a  | the compound case |

Each phase is a single commit, independently reviewable, no WIT
breakage after 2a lands (the one WIT change is additive).

---

## Out-of-scope follow-ups (noted for after both items)

- Per-question `temperature` overrides in the batch WIT — currently
  calibration is uniform per qtype.
- Streaming per-question answers as they resolve from a single
  forward pass (would need a WIT `stream<vela2-batch-answer>`;
  requires wasi:io integration and is a different arc).
- Decoder-model Vela 2.0 variants (0.8B / 4B / 9B) — share this
  WIT but route through the LLM-engine SPI instead of
  host:onnx-runtime.
