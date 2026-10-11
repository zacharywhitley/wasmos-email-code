# Cognition Decision Models

> **Typed probabilistic decision inference for the Cognition
> substrate.** A new semantic capability alongside
> classification, embedding, generation, and detection.

## §0 Motivation

Generative models return tokens.  Classifiers return labels.
A **decision model** returns a probability distribution over
a caller-declared solution space.

```text
generative:  state → tokens
decision:    state × question × answer-space → distribution
```

The caller specifies the allowable space up front — a set of
candidates, an ordered scale, a proposition.  The model
evaluates that space and returns probabilities over it,
never text the caller must then parse.

## §1 Design goals

1. **Typed answers.**  No prose to parse; no failure modes
   from string-matching the model's output.
2. **Calibrated probabilities.**  A raw softmax over token
   logits is not a calibrated probability.  Every model
   advertises its calibration shape; consumers gate on it.
3. **One primitive, three projections.**  `evaluate` is what
   backends implement; `choose` / `score` / `judge` are
   projections that share a single semantic core.
4. **Batch across a shared state.**  Multi-question dispatch
   over one context — backends that share KV cache benefit
   without changing the surface.
5. **Jev-compatible.**  Open-Jev is the reference
   implementation.  Terminology inside the Cognition stack
   is neutral (`judge`); the `judge ↔ noul` mapping lives in
   a compatibility adapter at the outer boundary.

## §2 Terminology

- **State** — evidence the model reasons over (text, JSON,
  bytes).
- **Question** — instructions + candidate set.
- **Candidate** — one alternative in the solution space; has
  an id (returned) and optional description (prompt-side).
- **Score rung** — the ordered version of a candidate; index
  in the caller's rung list is the score value.
- **Distribution** — `list<(candidate-id, probability)>`
  satisfying §11 invariants.

## §3 Operations

- **choose** — argmax over unordered candidates.  Returns
  winner + full distribution + optional confidence.
- **score** — expected value over ordered rungs.  Returns
  `Σ i · P(rung_i)` + distribution + confidence.
- **judge** — P(true) over a proposition.  Returns scalar
  `p_true` + `{false, true}` distribution + confidence.

## §4 Score projection

Rung index in the caller's list is the score value.  Callers
control the numeric scheme by choosing what to pass in
(0..N-1, 1..5, custom).  The expected value is
`Σ i · P(rung_i)` iterated in declared order.

## §5 Canonical primitive

```text
    evaluate(state, question, candidates) → distribution
```

Everything else derives from this.  A backend implements
`evaluate`; `choose` / `score` / `judge` are default
methods.  A backend that natively supports one operation
(e.g. a dedicated binary judge head) overrides the default.

## §6 Projections

- `choose(dist)` — argmax + confidence.
- `score(dist, rungs)` — `Σ i · P(cᵢ)` + confidence.
- `judge(dist)` — `dist.get("true")` + verify both
  `{false, true}` entries present + confidence.

## §7 Batch

`decide` runs a list of `DecisionSpec` over one shared
state.  Each spec carries a `DecisionOp` that names which
projection to perform.  No cross-question constraints in
this phase — future extensions may add chained-choice.

## §8 Strategies

- **NativeHead** — model-native decision head (Open-Jev
  Phase 3).
- **CandidateLogits** — generic over any base LLM that
  exposes logits (Phase 2).
- **GeneratedLogprobs** — parse candidates out of a sampled
  response (fallback for locked-down APIs).
- **Remote** — Jev-compatible HTTP endpoint.

## §9 Capabilities

Static description advertised by every backend:

```text
Capabilities {
    id, name,
    max_candidates,
    supports_judge_native,
    calibration,
    calibration_method,
    confidence_method,
}
```

Callers consult this before dispatch to gate on
`max_candidates` and calibration.

## §10 Calibration

- `None` — raw softmax (honest default).
- `Temperature { t }` — logits scaled by `1/t`.
- `Platt { a, b }` — `1/(1 + exp(a·x + b))` binary fit.
- `Isotonic` — monotone piecewise-linear over lookup table.
- `ModelNative` — head trained with calibration loss.

`CalibrationMethod` is the recipe name (stable identifier
for evaluation aggregation); `Calibration` is the parameters
after fitting.

## §11 Invariants

Every returned distribution satisfies:

1. Every `p` in `[0, 1]`.
2. `|Σp - 1| ≤ SUM_EPSILON` (1e-6).
3. Every winner is in the caller's candidate set.
4. Score projections stay within the declared ordinal scale.

Backends producing output that violates these surface
`InvalidDistribution` rather than silently renormalizing.

## §21 Error taxonomy

- **Caller mistakes** — `InvalidQuestion`, `InvalidCandidates`,
  `TooManyCandidates`, `InvalidScale`.
- **Backend mistakes** — `InvalidDistribution`,
  `CalibrationFailed`.
- **Transient / environmental** — `Backend`, `Timeout`,
  `Cancelled`.

## §22 Confidence

`Option<f64>` with a declared method:

- `TopProbability` — `max p_i`.
- `Margin` — `p_(1) - p_(2)`.
- `Entropy` — `-Σ p_i log p_i`.
- `ModelNative` — backend emits its own scalar; projection
  layer returns `None`.

Never manufactured silently — a model without a declared
method returns `confidence: None`.

## §30 Phases

- **0-1 Semantic core** — types + invariants + projections
  + mock backend + tests.  **LANDED** at `c30b1da6`
  (2026-09-22).
- **2 Candidate-logits strategy** — generic backend over any
  LLM that exposes logprob-of-string-given-context.
- **3 Open-Jev native head** — Qwen base + LoRA + decision
  head with calibration loss.  Reference implementation.
- **4 WIT / component boundary** — wire
  `tegmentum:cognition/decision@0.1.0` into wasmos-compose;
  first satisfier is CandidateLogits-over-ggml-webgpu.
- **5 JavaScript API** — `choose` / `score` / `judge` /
  `decide` in `@tegmentum/cognition`.
- **6 Browser / WebGPU** — native-head strategy compiled to
  wasm with WebGPU delegate.
- **7 Jev compatibility** — `@tegmentum/cognition-jev`
  shim; `judge ↔ noul` mapping.
- **8 Evaluation harness** — ECE / MCE / Brier score against
  Open-Jev-labeled datasets; differential test vs OpenJev
  and Jevify.

## §32 WIT slot

`tegmentum:cognition/decision@0.1.0` at
`crates/cognition-decision/wit/decision.wit`.  Additive-
semver; future ops (chained-choice, dependent-scoring)
extend rather than replace.

## §33 Compatibility target

Jev / System One semantics; Open-Jev is the phase-3
reference implementation.  OpenJev + Jevify serve as
differential-test oracles in Phase 8.
