# Vela 2.0 integration plan — 2026-10-09

Add comprehensive Vela 2.0 support to cognition.  Vela 2.0 is
vLLM-SR's "open foundation routing model" family (apache-2.0,
multilingual, long-context).  The 0.3B variant is a 22-layer
ModernBERT encoder with ONNX export and five question types that
share one request/response shape:

| Type | Meaning | Output |
| --- | --- | --- |
| **Choice** | Pick one of 2–255 supplied options | `{choice, confidence, probabilities}` |
| **Noul**  | Yes/no condition check              | `{P(yes)}` |
| **Score** | Rate against 2–10 ordered levels    | `{expected_level, distribution}` |
| **Span**  | Extract labelled text spans         | `[{label, text, start, end, probability}]` |
| **Set**   | Select 0+ labels independently      | `{selected, probabilities, threshold}` |

Position in cognition's layer stack: Vela 2.0 is a **semantic-routing
decision model**, sibling of `inflect` / `gliner` / `embed`.  It's an
encoder-only classification stack running through the existing
`host:onnx-runtime` Layer-1 primitive — no new engine port needed.

Upstream:
- Model: `https://huggingface.co/vllm-sr/Vela-2.0-0.3B`
- Pipelines: zero-shot-classification, span extraction
- ONNX: `onnx/model.onnx` (1.24 GB fp32) + `onnx/model_fp16.onnx`
  (623 MB fp16).  Both export the same op signature.

## Target lanes

Three cognition slices, descending priority:

### Slice A — `tegmentum:ai/vela2-decide` (ships first)

Browser-runnable zero-shot classifier.  Covers Choice/Noul/Set
(same output head: logit distribution over per-question labels).

- Semantic WIT: `vela2-decide` capability (one verb per question
  type to keep argument shape unambiguous).
- Component crate: `crates/vela2-component/` imports
  `host:onnx-runtime/session@0.3.0` + `tegmentum:tokenizer/
  tokenizer-source@0.1.0` and exports `tegmentum:ai/vela2-decide`.
- Browser lane plumbing: cognition.js facade + `Vela2Panel.jsx` +
  plan-composition producing `web/public/runtime/vela2-decide.
  wit-composed.wasm`.

### Slice B — `tegmentum:ai/vela2-span` (follows A)

Span extraction (PII, hallucination-detection) with character
offsets.  Reuses the same ONNX model + a different head readout.

### Slice C — `tegmentum:ai/vela2-score` (deferred)

Ordered-level scoring with 2–10 levels.  Niche; defer until a
caller needs it.

## WIT shape (Slice A)

```wit
package tegmentum:ai@0.1.0;

interface vela2-decide {
    use speech.{};  // nothing from speech; placeholder import removed

    enum vela2-error {
        model-not-loaded,
        invalid-input,
        too-many-labels,         // > 255 labels in a question
        inference-failed,
    }

    record vela2-label {
        key: string,              // label key the caller supplies
        description: string,      // natural-language description
    }

    record vela2-state {
        request: option<string>,
        context: option<string>,
        answer:  option<string>,
    }

    /// Pick one of 2–255 labels; return the top choice + full distribution.
    record vela2-choice-result {
        choice: string,
        confidence: f32,
        probabilities: list<tuple<string, f32>>,
    }

    choice: func(
        state: vela2-state,
        instructions: string,
        over: string,                       // "request" | "context" | "answer"
        labels: list<vela2-label>,
    ) -> result<vela2-choice-result, vela2-error>;

    /// Yes/no (Noul).  Returns P(yes).
    noul: func(
        state: vela2-state,
        instructions: string,
        over: string,
    ) -> result<f32, vela2-error>;

    /// Set: 0+ labels can apply; per-label probabilities + threshold.
    record vela2-set-result {
        selected: list<string>,
        probabilities: list<tuple<string, f32>>,
        threshold: f32,
    }

    set: func(
        state: vela2-state,
        instructions: string,
        over: string,
        labels: list<vela2-label>,
        threshold: option<f32>,              // override default calibration
    ) -> result<vela2-set-result, vela2-error>;
}
```

## Phase W0-W6

| Phase | Deliverable |
|-------|-------------|
| W0 | WIT world + capability interface in `wit/world.wit` + `wit/vela2.wit`; dep tree fanout |
| W1 | Component crate `crates/vela2-component/` imports host:onnx-runtime, exports tegmentum:ai/vela2-decide; stub bodies that return `inference-failed` |
| W2 | Fetch script `crates/vela2-component/scripts/fetch_model.sh` downloads `onnx/model_fp16.onnx` + `tokenizer.json` + `calibration.json` from HF via xet-model-fetch |
| W3 | Real ONNX session: load model_fp16.onnx; implement tokenizer prompt-build (state + instructions + labels encoded as ModernBERT input via the same scheme the Python reference uses from configuration_vela2.py); run session; parse output logits per question type |
| W4 | cognition.js facade helpers: `cognition.vela2Choice`, `cognition.vela2Noul`, `cognition.vela2Set` |
| W5 | `web/src/Vela2Panel.jsx` with 3 tabs (choice / noul / set) exercising the lane end-to-end in the browser |
| W6 | Plan-composition `scripts/plan-composition/vela2-decide-browser/` + `scripts/compose-vela2-decide-plan.sh` producing `web/public/runtime/vela2-decide.wit-composed.wasm` |

## Status gate

Each phase closes at: compiles clean on wasm32-wasip1, passes a
smoke test (encoded prompt matches reference tokens for a known
input), browser-compose produces a valid `.wit-composed.wasm`
with only `wasi:*` + `wasmos:browser/*` imports remaining.

Memory note gets written on each phase ship.
