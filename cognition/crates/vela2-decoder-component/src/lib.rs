// Vela 2.0 DECODER-variant guest.
//
// Exports the same `tegmentum:ai/vela2-decide` world as the
// encoder (`vela2-component`) but imports
// `tegmentum:cognition-llm-engine/llm-engine@0.1.0` instead of
// `tegmentum:ai/inference`.  The release ships four variants
// — 0.3B encoder (shipped), 0.8B / 4B / 9B Qwen3.5-based
// decoders (this crate) — and callers select by model manifest
// `task` field (encoder vs. generate) in the facade.
//
// Per-qtype mapping (from `parser.rs`):
//
//   Choice:   label-set prompt → first-match-wins extractor
//   Noul:     "true"/"false" prompt → same extractor
//   Set:      comma-separated prompt → tokenised whole-word match
//   Score:    level prompt → same extractor + argmax
//   Span:     JSON-lines prompt → tolerant JSON-lines parser
//
// All five verbs are implemented (not inference-failed stubs);
// the LLM-engine call layer threads caller params through to
// `generate()`.  Needs a satisfier at runtime that provides
// `tegmentum:cognition-llm-engine/llm-engine@0.1.0`.

pub mod parser;

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "vela2-decoder",
            path: "../../wit",
            generate_all,
        });
    }

    #[used]
    #[link_section = "wasmos-provider-manifest"]
    static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
        *include_bytes!("../provider-manifest.json");

    use bindings::exports::tegmentum::ai::vela2_decide::{
        BatchIter, Guest, GuestBatchIter, Vela2BatchAnswer, Vela2BatchQuestion,
        Vela2ChoiceResult, Vela2Error, Vela2Label, Vela2QuestionKind, Vela2ScoreResult,
        Vela2SetResult, Vela2Span, Vela2State,
    };

    use super::parser;
    use std::cell::RefCell;

    use bindings::tegmentum::cognition_llm_engine::llm_engine as llme;
    use bindings::tegmentum::cognition_llm_engine::types as llmt;

    struct Component;

    pub struct Vela2BatchIter {
        answers: RefCell<std::collections::VecDeque<Vela2BatchAnswer>>,
    }

    impl GuestBatchIter for Vela2BatchIter {
        fn next(&self) -> Option<Vela2BatchAnswer> {
            self.answers.borrow_mut().pop_front()
        }
    }

    fn seg_role(over: &str) -> &'static str {
        match over {
            "answer"  => "assistant",
            "context" => "context",
            _          => "user",
        }
    }

    fn select_state_text<'a>(state: &'a Vela2State, over: &str) -> &'a str {
        match over {
            "answer"  => state.answer.as_deref().unwrap_or(""),
            "context" => state.context.as_deref().unwrap_or(""),
            _          => state.request.as_deref().unwrap_or(""),
        }
    }

    // Generate text from the imported llm-engine SPI.  Full
    // call chain: load(zero-byte artifact; the composition's
    // satisfier resolves the real weights via its own
    // model-store side channel) → create-session → generate →
    // drain generation events.  Concatenates text events into
    // one string until a `finish` event (or end-of-stream).
    fn complete_text(prompt: &str, temperature: Option<f32>) -> Result<String, Vela2Error> {
        // Phase 0 load() takes bytes inline; a composition that
        // satisfies this import by routing to a model-store
        // accepts the (empty, options) call as "use the
        // composition's shipped model" per the TRI in options.
        let model = llme::load(&[], &llmt::LoadOptions {
            tokenizer: None,
            device: None,
        }).map_err(|e| Vela2Error::InferenceFailed(format!(
            "llm-engine load failed: {:?}", e)))?;
        let session = model.create_session(llmt::SessionOptions {
            max_context: None,
            preallocate_kv: None,
            seed: None,
        }).map_err(|e| Vela2Error::InferenceFailed(format!(
            "llm-engine create-session failed: {:?}", e)))?;
        let messages = vec![llmt::Message {
            role: llmt::Role::User,
            content: vec![llmt::Content::Text(prompt.to_string())],
        }];
        let options = llmt::GenerationOptions {
            max_output_tokens: Some(512),
            temperature,
            top_p: None, top_k: None, min_p: None, seed: None,
            stop: vec![],
            repetition_penalty: None,
            grammar: None,
            response_format: None,
            tools: vec![],
        };
        let generation = session.generate(&messages, &options)
            .map_err(|e| Vela2Error::InferenceFailed(format!(
                "llm-engine generate failed: {:?}", e)))?;
        let mut out = String::new();
        loop {
            match generation.next() {
                Ok(Some(llmt::GenerationEvent::Text(t))) => out.push_str(&t.text),
                Ok(Some(llmt::GenerationEvent::Token(t))) => {
                    if let Ok(s) = std::str::from_utf8(&t.piece) {
                        out.push_str(s);
                    }
                }
                Ok(Some(llmt::GenerationEvent::Finish(_))) => break,
                Ok(Some(llmt::GenerationEvent::Usage(_))) => {}
                Ok(Some(llmt::GenerationEvent::ToolCall(_))) => {}
                Ok(None) => break,
                Err(e) => return Err(Vela2Error::InferenceFailed(format!(
                    "llm-engine generation.next failed: {:?}", e))),
            }
        }
        Ok(out)
    }

    fn softmax(xs: &[f32]) -> Vec<f32> {
        if xs.is_empty() { return Vec::new(); }
        let m = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exps: Vec<f32> = xs.iter().map(|v| (v - m).exp()).collect();
        let s: f32 = exps.iter().sum();
        if s == 0.0 { return exps; }
        exps.into_iter().map(|v| v / s).collect()
    }

    impl Guest for Component {
        type BatchIter = Vela2BatchIter;

        fn batch_stream(
            state: Vela2State,
            questions: Vec<Vela2BatchQuestion>,
        ) -> Result<BatchIter, Vela2Error> {
            let answers = <Component as Guest>::batch(state, questions)?;
            Ok(BatchIter::new(Vela2BatchIter {
                answers: RefCell::new(answers.into_iter().collect()),
            }))
        }

        fn choice(
            state: Vela2State,
            instructions: String,
            over: String,
            labels: Vec<Vela2Label>,
            temperature: Option<f32>,
        ) -> Result<Vela2ChoiceResult, Vela2Error> {
            if labels.len() < 2 {
                return Err(Vela2Error::InvalidInput(
                    "choice requires at least 2 labels".into()));
            }
            let state_text = select_state_text(&state, &over);
            let role = seg_role(&over);
            let label_keys: Vec<&str> = labels.iter().map(|l| l.key.as_str()).collect();
            let prompt = parser::build_choice_prompt(
                role, state_text, &instructions, &label_keys);
            let response = complete_text(&prompt, temperature)?;
            let picked = parser::parse_choice(&response, &label_keys)
                .ok_or_else(|| Vela2Error::InferenceFailed(format!(
                    "decoder response did not match any label (response: {:?})",
                    response)))?;
            // Decoder doesn't emit a distribution; approximate as a
            // one-hot centered on the picked label.  Confidence is
            // 1.0 for the picked label by this convention; probs
            // reflect the hard choice.
            let probs: Vec<f32> = labels.iter()
                .map(|l| if l.key == picked { 1.0 } else { 0.0 })
                .collect();
            Ok(Vela2ChoiceResult {
                choice: picked.clone(),
                confidence: 1.0,
                probabilities: labels.iter().zip(probs.iter())
                    .map(|(l, p)| (l.key.clone(), *p)).collect(),
            })
        }

        fn noul(
            state: Vela2State,
            instructions: String,
            over: String,
            temperature: Option<f32>,
        ) -> Result<f32, Vela2Error> {
            let state_text = select_state_text(&state, &over);
            let role = seg_role(&over);
            let labels = ["true", "false"];
            let prompt = parser::build_choice_prompt(
                role, state_text, &instructions, &labels);
            let response = complete_text(&prompt, temperature)?;
            let picked = parser::parse_choice(&response, &labels)
                .unwrap_or_else(|| "false".into());
            // One-hot: P(true) = 1.0 if picked == true, else 0.0.
            Ok(if picked == "true" { 1.0 } else { 0.0 })
        }

        fn set(
            state: Vela2State,
            instructions: String,
            over: String,
            labels: Vec<Vela2Label>,
            threshold: Option<f32>,
            temperature: Option<f32>,
        ) -> Result<Vela2SetResult, Vela2Error> {
            if labels.is_empty() {
                return Err(Vela2Error::InvalidInput("set requires >= 1 label".into()));
            }
            let state_text = select_state_text(&state, &over);
            let role = seg_role(&over);
            let label_keys: Vec<&str> = labels.iter().map(|l| l.key.as_str()).collect();
            let prompt = parser::build_set_prompt(
                role, state_text, &instructions, &label_keys);
            let response = complete_text(&prompt, temperature)?;
            let selected = parser::parse_set(&response, &label_keys);
            let probs: Vec<f32> = labels.iter()
                .map(|l| if selected.iter().any(|s| *s == l.key) { 1.0 } else { 0.0 })
                .collect();
            Ok(Vela2SetResult {
                selected,
                probabilities: labels.iter().zip(probs.iter())
                    .map(|(l, p)| (l.key.clone(), *p)).collect(),
                threshold: threshold.unwrap_or(0.5),
            })
        }

        fn score(
            state: Vela2State,
            instructions: String,
            over: String,
            levels: Vec<String>,
            temperature: Option<f32>,
        ) -> Result<Vela2ScoreResult, Vela2Error> {
            if levels.len() < 2 || levels.len() > 10 {
                return Err(Vela2Error::InvalidInput(format!(
                    "score requires 2..10 levels; got {}", levels.len())));
            }
            let state_text = select_state_text(&state, &over);
            let role = seg_role(&over);
            let level_keys: Vec<&str> = levels.iter().map(|s| s.as_str()).collect();
            let prompt = parser::build_choice_prompt(
                role, state_text, &instructions, &level_keys);
            let response = complete_text(&prompt, temperature)?;
            let picked = parser::parse_choice(&response, &level_keys)
                .ok_or_else(|| Vela2Error::InferenceFailed(format!(
                    "decoder response did not match any level (response: {:?})",
                    response)))?;
            let picked_idx = levels.iter().position(|l| *l == picked).unwrap_or(0) as f32;
            // One-hot distribution → variance = 0 → confidence = 1.0.
            let probs: Vec<f32> = levels.iter()
                .map(|l| if *l == picked { 1.0 } else { 0.0 })
                .collect();
            Ok(Vela2ScoreResult {
                score: picked_idx,
                confidence: 1.0,
                legend: levels.clone(),
                probabilities: levels.iter().zip(probs.iter())
                    .map(|(l, p)| (l.clone(), *p)).collect(),
            })
        }

        fn span(
            state: Vela2State,
            instructions: String,
            over: String,
            labels: Vec<Vela2Label>,
            _threshold: Option<f32>,
            temperature: Option<f32>,
        ) -> Result<Vec<Vela2Span>, Vela2Error> {
            if labels.is_empty() {
                return Err(Vela2Error::InvalidInput("span requires >= 1 label".into()));
            }
            let state_text = select_state_text(&state, &over).to_string();
            let role = seg_role(&over);
            let label_keys: Vec<&str> = labels.iter().map(|l| l.key.as_str()).collect();
            let prompt = parser::build_span_prompt(
                role, &state_text, &instructions, &label_keys);
            let response = complete_text(&prompt, temperature)?;
            let parsed = parser::parse_spans(&response, &label_keys);
            let mut out: Vec<Vela2Span> = Vec::with_capacity(parsed.len());
            for p in parsed {
                let start = p.start.min(state_text.chars().count() as u32);
                let end   = p.end  .min(state_text.chars().count() as u32);
                let text: String = state_text.chars()
                    .skip(start as usize)
                    .take((end - start) as usize)
                    .collect();
                out.push(Vela2Span {
                    label: p.label,
                    start_char: start,
                    end_char: end,
                    text,
                    confidence: 1.0,
                });
            }
            // Match the encoder's convention: spans in text order.
            out.sort_by_key(|s| (s.start_char, s.end_char));
            Ok(out)
        }

        fn batch(
            state: Vela2State,
            questions: Vec<Vela2BatchQuestion>,
        ) -> Result<Vec<Vela2BatchAnswer>, Vela2Error> {
            // Decoder's batched path: fire N completions in
            // sequence, parsing each.  A proper structured-
            // output batch would issue ONE completion asking
            // for a JSON array of N answers; that's a
            // post-ship arc.  Sequential works and is
            // semantically identical.
            let mut out: Vec<Vela2BatchAnswer> = Vec::with_capacity(questions.len());
            for q in questions {
                match q.kind {
                    Vela2QuestionKind::Choice => {
                        let r = <Component as Guest>::choice(
                            state.clone(), q.instructions, q.over,
                            q.labels, q.temperature)?;
                        out.push(Vela2BatchAnswer::Choice(r));
                    }
                    Vela2QuestionKind::Noul => {
                        let p = <Component as Guest>::noul(
                            state.clone(), q.instructions, q.over, q.temperature)?;
                        out.push(Vela2BatchAnswer::Noul(p));
                    }
                    Vela2QuestionKind::Set => {
                        let r = <Component as Guest>::set(
                            state.clone(), q.instructions, q.over,
                            q.labels, q.threshold, q.temperature)?;
                        out.push(Vela2BatchAnswer::Set(r));
                    }
                    Vela2QuestionKind::Score => {
                        let levels: Vec<String> = q.labels.iter()
                            .map(|l| l.key.clone()).collect();
                        let r = <Component as Guest>::score(
                            state.clone(), q.instructions, q.over,
                            levels, q.temperature)?;
                        out.push(Vela2BatchAnswer::Score(r));
                    }
                    Vela2QuestionKind::Span => {
                        let r = <Component as Guest>::span(
                            state.clone(), q.instructions, q.over,
                            q.labels, q.threshold, q.temperature)?;
                        out.push(Vela2BatchAnswer::Span(r));
                    }
                }
            }
            Ok(out)
        }
    }

    #[allow(dead_code)]
    const _KEEP_SOFTMAX: fn(&[f32]) -> Vec<f32> = softmax;

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
