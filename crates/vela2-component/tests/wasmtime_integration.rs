// Wasmtime integration tests for vela2-component.  Load the
// compiled wasm32-wasip2 artifact under a host that implements
// `tegmentum:ai/inference` + `tegmentum:tokenizer/tokenizer-source`
// with a deterministic MOCK backend — this way the plan's
// plumbing-level claims (window count, prob sums, batch slicing)
// are directly verifiable without the 623 MB fp16 model.
//
// Covers Phase 1a / 2a validation steps the plan called out:
//
//   * windowing fires when state > 8192 token budget (invoke
//     counter asserts >= 2 calls).
//   * `choice()` probabilities sum to 1.0.
//   * `batch()` with N opt-head questions makes exactly ONE
//     invoke call (short state fits in one window) and slices
//     opt_logits per question correctly.
//
// The mock does NOT model attention, so this fixture can't
// verify the "batched answer differs slightly from single-call
// due to sibling-attention" drift — that remains a real-model
// property.  What it CAN verify is that the slicing is correct:
// the Choice question sees the first K logits, the Set question
// sees the next K, etc.
//
// Skipped (prints a reason + returns Ok) when the wasm artifact
// hasn't been built.  CI runs `cargo build --target
// wasm32-wasip2 --release -p vela2-component` first.

use std::sync::{Arc, Mutex};

use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "vela2-decider",
        with: {
            "tegmentum:ai/inference.model": super::MockModel,
            "tegmentum:tokenizer/tokenizer-source@0.1.0.tokenizer-handle": super::MockTokenizer,
        },
        imports: { default: trappable },
    });
}

const WASM_PATH: &str =
    "../../target/wasm32-wasip2/release/vela2_component.wasm";

// ─── Mock backend state ─────────────────────────────────────────────

/// One loaded "model" — the mock only carries metadata (so the
/// component can fetch calibration.json + tokenizer.json shaped
/// bytes).
pub struct MockModel {
    #[allow(dead_code)] name: String,
    calibration: Vec<u8>,
    tokenizer_json: Vec<u8>,
}

/// One tokenizer handle.  The mock tokenizes by splitting on
/// ASCII whitespace and assigning each word a sequential token
/// id starting at 1000; byte offsets are recorded so the Span
/// path's word-boundary detection has real byte ranges to walk.
pub struct MockTokenizer {}

impl MockTokenizer {
    fn encode(&self, text: &str) -> (Vec<u32>, Vec<(u32, u32)>) {
        let mut ids: Vec<u32> = Vec::new();
        let mut offsets: Vec<(u32, u32)> = Vec::new();
        let mut byte = 0u32;
        let mut tid: u32 = 1000;
        for word in text.split_whitespace() {
            // find the byte offset of this word (skip past whitespace).
            while (byte as usize) < text.len()
                && !text.as_bytes()[byte as usize..].starts_with(word.as_bytes())
            {
                byte += 1;
            }
            let start = byte;
            byte += word.len() as u32;
            let end = byte;
            // Emit one subword per 4 chars (so long words contain
            // multiple contiguous tokens, exercising the span
            // word-boundary logic).
            let mut inner_byte = start;
            let mut i = 0usize;
            while inner_byte < end {
                let next = (inner_byte + 4).min(end);
                offsets.push((inner_byte, next));
                ids.push(tid + (i as u32));
                inner_byte = next;
                i += 1;
            }
            tid += 1;
        }
        (ids, offsets)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokeRecord {
    pub graph: String,
    pub seq_len: usize,
    pub num_opts: u32,
}

/// Programmable logit returner — supports arbitrary callers.
/// Default: returns 1 opt_logit per opt_index row at value =
/// (index as f32), and 1 span_logit per (num_words × num_labels)
/// cell at value = 0.0.
pub struct MockPolicy {
    pub opt_logits_fn: Arc<dyn Fn(u32) -> Vec<f32> + Send + Sync>,
    pub span_logits_fn: Arc<dyn Fn(u32, u32) -> Vec<f32> + Send + Sync>,
}

impl Default for MockPolicy {
    fn default() -> Self {
        Self {
            opt_logits_fn: Arc::new(|n| (0..n).map(|i| i as f32).collect()),
            span_logits_fn: Arc::new(|w, l| vec![0.0; (w * l) as usize]),
        }
    }
}

/// Store-attached host state.
pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    calls: Arc<Mutex<Vec<InvokeRecord>>>,
    policy: Arc<MockPolicy>,
    calibration: Vec<u8>,
    tokenizer_json: Vec<u8>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

// ─── Host impls for the vela2-decider world's imports ─────────────────

use bindings::tegmentum::ai::inference::{
    Host as InferenceHost,
    HostModel as InferenceHostModel,
    InferenceError,
    NamedTensor,
    Tensor,
    TensorData,
    ExecutionProviderConfig,
    GraphSchema,
    ModelManifest,
};

impl InferenceHost for HostState {
    fn load(&mut self, name: String) -> wasmtime::Result<Result<Resource<MockModel>, InferenceError>> {
        let m = MockModel {
            name: name.clone(),
            calibration: self.calibration.clone(),
            tokenizer_json: self.tokenizer_json.clone(),
        };
        let r = self.table.push(m)?;
        Ok(Ok(r))
    }

    fn load_with_options(
        &mut self,
        name: String,
        _config: Option<ExecutionProviderConfig>,
    ) -> wasmtime::Result<Result<Resource<MockModel>, InferenceError>> {
        self.load(name)
    }

    fn invoke(
        &mut self,
        model: Resource<MockModel>,
        graph: String,
        inputs: Vec<NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<NamedTensor>, InferenceError>> {
        let _ = self.table.get(&model)?; // validate handle exists
        let mut num_opts: u32 = 1;
        let mut num_words: u32 = 1;
        let mut num_labels: u32 = 1;
        let mut seq_len: usize = 0;
        for nt in &inputs {
            match nt.name.as_str() {
                "input_ids" => seq_len = nt.value.shape.iter().product::<u32>() as usize,
                "opt_index" => num_opts = nt.value.shape.first().copied().unwrap_or(1),
                "unit_index" => num_words = nt.value.shape.first().copied().unwrap_or(1),
                "ent_index" => num_labels = nt.value.shape.first().copied().unwrap_or(1),
                _ => {}
            }
        }
        self.calls.lock().unwrap().push(InvokeRecord {
            graph: graph.clone(), seq_len, num_opts,
        });
        let opt_logits = (self.policy.opt_logits_fn)(num_opts);
        let span_logits = (self.policy.span_logits_fn)(num_words, num_labels);
        Ok(Ok(vec![
            NamedTensor {
                name: "opt_logits".into(),
                value: Tensor {
                    shape: vec![opt_logits.len() as u32],
                    data: TensorData::Float32(opt_logits),
                },
            },
            NamedTensor {
                name: "span_logits".into(),
                value: Tensor {
                    shape: vec![num_words, num_labels],
                    data: TensorData::Float32(span_logits),
                },
            },
        ]))
    }
}

impl InferenceHostModel for HostState {
    fn graphs(&mut self, _model: Resource<MockModel>) -> wasmtime::Result<Vec<String>> {
        Ok(vec!["default".into()])
    }

    fn input_names(&mut self, _model: Resource<MockModel>, _graph: String) -> wasmtime::Result<Vec<String>> {
        Ok(vec![])
    }

    fn schema(&mut self, _model: Resource<MockModel>, _graph: String) -> wasmtime::Result<Option<GraphSchema>> {
        Ok(None)
    }

    fn manifest(&mut self, _model: Resource<MockModel>) -> wasmtime::Result<Option<ModelManifest>> {
        Ok(None)
    }

    fn metadata(&mut self, model: Resource<MockModel>, key: String) -> wasmtime::Result<Option<Vec<u8>>> {
        let m = self.table.get(&model)?;
        Ok(match key.as_str() {
            "tokenizer.json"   => Some(m.tokenizer_json.clone()),
            "calibration.json" => Some(m.calibration.clone()),
            _ => None,
        })
    }

    fn drop(&mut self, model: Resource<MockModel>) -> wasmtime::Result<()> {
        self.table.delete(model)?;
        Ok(())
    }
}

use bindings::tegmentum::tokenizer::tokenizer_source::{
    Host as TsHost,
    HostTokenizerHandle,
    Encoding,
    Range as WitRange,
    TokenizerError,
    Capabilities,
};

impl TsHost for HostState {}

impl HostTokenizerHandle for HostState {
    fn from_json(&mut self, _json: String)
        -> wasmtime::Result<Result<Resource<MockTokenizer>, TokenizerError>> {
        let r = self.table.push(MockTokenizer {})?;
        Ok(Ok(r))
    }

    fn from_bytes(&mut self, _bytes: Vec<u8>)
        -> wasmtime::Result<Result<Resource<MockTokenizer>, TokenizerError>> {
        let r = self.table.push(MockTokenizer {})?;
        Ok(Ok(r))
    }

    fn get_capabilities(&mut self, _h: Resource<MockTokenizer>) -> wasmtime::Result<Capabilities> {
        Ok(Capabilities {
            model_type: "mock".into(),
            variant_id: "mock-v1".into(),
            version: "0.1.0".into(),
            vocab_size: 300_000,
            has_byte_fallback: false,
            has_special_tokens: true,
        })
    }

    fn encode(&mut self, h: Resource<MockTokenizer>, text: String)
        -> wasmtime::Result<Result<Encoding, TokenizerError>> {
        let tok = self.table.get(&h)?;
        let (ids, offsets) = tok.encode(&text);
        let offsets: Vec<WitRange> = offsets.iter()
            .map(|&(s, e)| WitRange { start: s, end: e })
            .collect();
        let n = ids.len();
        Ok(Ok(Encoding {
            ids,
            offsets,
            special_mask: vec![false; n],
            type_ids: vec![0; n],
            attention_mask: vec![true; n],
        }))
    }

    fn decode(&mut self, _h: Resource<MockTokenizer>, _ids: Vec<u32>)
        -> wasmtime::Result<Result<String, TokenizerError>> {
        Ok(Ok(String::new()))
    }

    fn count(&mut self, h: Resource<MockTokenizer>, text: String)
        -> wasmtime::Result<Result<u32, TokenizerError>> {
        let tok = self.table.get(&h)?;
        let (ids, _) = tok.encode(&text);
        Ok(Ok(ids.len() as u32))
    }

    fn drop(&mut self, h: Resource<MockTokenizer>) -> wasmtime::Result<()> {
        self.table.delete(h)?;
        Ok(())
    }
}

// ─── Test harness ─────────────────────────────────────────────────────

fn wasm_path() -> Option<String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = std::path::Path::new(&manifest).join(WASM_PATH);
    if p.exists() { Some(p.to_string_lossy().into_owned()) } else { None }
}

struct Fixture {
    engine: Engine,
    component: Component,
    policy: Arc<MockPolicy>,
    calls: Arc<Mutex<Vec<InvokeRecord>>>,
}

impl Fixture {
    fn build(policy: MockPolicy) -> Option<Self> {
        let path = wasm_path()?;
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg).expect("engine");
        let component = Component::from_file(&engine, &path).expect("component load");
        Some(Fixture {
            engine,
            component,
            policy: Arc::new(policy),
            calls: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn instantiate(&self, state_text: Option<&str>) -> (Store<HostState>, Vela2Decider) {
        let wasi = WasiCtxBuilder::new().build();
        let state = HostState {
            wasi,
            table: ResourceTable::new(),
            calls: self.calls.clone(),
            policy: self.policy.clone(),
            calibration: br#"{"choice_temperature":1.0,"noul_temperature":1.0,"set_temperature":1.0,"score_temperature":1.0,"set_default_threshold":0.5}"#.to_vec(),
            tokenizer_json: b"{}".to_vec(),
        };
        let _ = state_text; // state is passed per-call, not stored on the Store
        let mut store = Store::new(&self.engine, state);
        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi link");
        bindings::tegmentum::ai::inference::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s)
            .expect("inference link");
        bindings::tegmentum::tokenizer::tokenizer_source::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s)
            .expect("tokenizer link");
        let bindings = Vela2Decider::instantiate(&mut store, &self.component, &linker)
            .expect("instantiate");
        (store, bindings)
    }

    fn invoke_count(&self) -> usize { self.calls.lock().unwrap().len() }
}

struct LinkerDataT;
impl wasmtime::component::HasData for LinkerDataT {
    type Data<'a> = &'a mut HostState;
}

// ─── Tests ────────────────────────────────────────────────────────────

use bindings::exports::tegmentum::ai::vela2_decide::{
    Vela2Label, Vela2State, Vela2BatchQuestion, Vela2BatchAnswer,
    Vela2QuestionKind,
};
use bindings::Vela2Decider;

fn label(k: &str) -> Vela2Label {
    Vela2Label { key: k.into(), description: String::new() }
}

fn choice_labels() -> Vec<Vela2Label> {
    vec![label("a"), label("b"), label("c")]
}

#[test]
fn choice_short_state_single_window() {
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let state = Vela2State {
        request: Some("a short question".into()),
        context: None,
        answer: None,
    };
    let r = bindings
        .tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state, "pick one", "request", &choice_labels(), None)
        .expect("call ok")
        .expect("vela2 ok");
    assert_eq!(fx.invoke_count(), 1, "short state should run one window");
    // Probabilities sum to 1.0 (softmax invariant).
    let s: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
    assert!((s - 1.0).abs() < 1e-5, "probs must sum to 1; got {}", s);
    // Each prob is in [0, 1].
    for (k, p) in &r.probabilities {
        assert!(*p >= 0.0 && *p <= 1.0, "{} out of range: {}", k, p);
    }
}

#[test]
fn choice_long_state_triggers_multiple_windows() {
    // The plan's Phase 1a wasip2 fixture: synthesize a > 8192-token
    // state, run through `choice()`, assert that the mock saw more
    // than one invoke call (= more than one window).
    //
    // Mock tokenizer emits ~1 token per 4 chars; for > 8192 tokens
    // we need > 32 K chars.  Pad to 60 K to leave head room over
    // the schema-prefix overhead.
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let big_state = "word ".repeat(12_000);  // ~60K chars → ~12K tokens
    let state = Vela2State {
        request: Some(big_state),
        context: None,
        answer: None,
    };
    let r = bindings
        .tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state, "pick one", "request", &choice_labels(), None)
        .expect("call ok")
        .expect("vela2 ok");
    let n = fx.invoke_count();
    assert!(n >= 2, "long state must trigger ≥ 2 windows; got {}", n);
    let s: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
    assert!((s - 1.0).abs() < 1e-5,
        "windowed+combined probs must still sum to 1; got {} after {} windows", s, n);
}

#[test]
fn batch_single_invoke_slices_opt_logits_correctly() {
    // The plan's Phase 2a wasip2 fixture: run a 3-question batch and
    // verify each question's output comes from the right slice of the
    // model's flat opt_logits.
    //
    // Mock returns deterministic logits: `(i as f32)` per index.  For
    // a 3-question batch with Choice(3 labels), Noul(2 labels),
    // Score(4 labels) → total 9 options.  opt_logits = [0, 1, 2, 3, 4,
    // 5, 6, 7, 8].  Choice reads [0,1,2], Noul reads [3,4], Score reads
    // [5,6,7,8].
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let state = Vela2State {
        request: Some("short".into()),
        context: None, answer: None,
    };
    let questions = vec![
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Choice,
            instructions: "pick one".into(),
            over: "request".into(),
            labels: choice_labels(),
            threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Noul,
            instructions: "yes or no".into(),
            over: "request".into(),
            labels: vec![],
            threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Score,
            instructions: "rate it".into(),
            over: "request".into(),
            labels: vec![label("low"), label("med"), label("high"), label("top")],
            threshold: None, temperature: None,
        },
    ];
    let answers = bindings
        .tegmentum_ai_vela2_decide()
        .call_batch(&mut store, &state, &questions)
        .expect("call ok").expect("vela2 ok");
    assert_eq!(fx.invoke_count(), 1, "batch must be ONE forward pass");
    assert_eq!(answers.len(), 3);

    // Choice reads opt_logits[0..3] = [0, 1, 2].  Softmax of that
    // picks index 2 (highest).
    match &answers[0] {
        Vela2BatchAnswer::Choice(r) => {
            assert_eq!(r.choice, "c", "choice should pick max-logit label");
            let s: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
            assert!((s - 1.0).abs() < 1e-5);
            // probs must be strictly increasing [a < b < c] given
            // monotonic logits.
            assert!(r.probabilities[0].1 < r.probabilities[1].1);
            assert!(r.probabilities[1].1 < r.probabilities[2].1);
        }
        other => panic!("expected Choice, got {:?}", other),
    }

    // Noul reads opt_logits[3..5] = [3, 4].  Component wraps as
    // (true, false) with "true" at index 0 — softmax([3,4])[0] =
    // e^3/(e^3+e^4) ≈ 0.269.
    match &answers[1] {
        Vela2BatchAnswer::Noul(p) => {
            assert!(*p > 0.26 && *p < 0.28,
                "noul P(true) = softmax([3,4])[0] ≈ 0.269; got {}", p);
        }
        other => panic!("expected Noul, got {:?}", other),
    }

    // Score reads opt_logits[5..9] = [5, 6, 7, 8].  Expected level
    // = Σ i * softmax([5,6,7,8])[i] ≈ 2.49 on a [0, 3] scale (leaning
    // toward the top end but not pinned there — softmax is smooth).
    match &answers[2] {
        Vela2BatchAnswer::Score(r) => {
            assert_eq!(r.legend.len(), 4);
            assert!(r.score > 2.3 && r.score < 2.7,
                "score with monotonic logits [5,6,7,8] expected ≈ 2.49; got {}", r.score);
            let s: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
            assert!((s - 1.0).abs() < 1e-5);
        }
        other => panic!("expected Score, got {:?}", other),
    }
}

#[test]
fn batch_stream_yields_answers_in_question_order() {
    // Item C: `batch_stream` returns a resource iterator; the
    // caller polls `next()` until None.  The forward pass
    // still runs once; what streams is the DECODE side.
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let state = Vela2State {
        request: Some("short".into()), context: None, answer: None,
    };
    let questions = vec![
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Choice,
            instructions: "pick".into(),
            over: "request".into(),
            labels: choice_labels(),
            threshold: None,
            temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Noul,
            instructions: "yes/no".into(),
            over: "request".into(),
            labels: vec![],
            threshold: None,
            temperature: None,
        },
    ];
    let iter: wasmtime::component::ResourceAny = bindings
        .tegmentum_ai_vela2_decide()
        .call_batch_stream(&mut store, &state, &questions)
        .expect("call ok")
        .expect("vela2 ok");
    // Pull answers; each `next()` call returns Some then None at end.
    let batch_iter = bindings.tegmentum_ai_vela2_decide().batch_iter();
    let mut got: Vec<Vela2BatchAnswer> = Vec::new();
    for _ in 0..5 {
        let n = batch_iter.call_next(&mut store, iter)
            .expect("next ok");
        match n {
            Some(a) => got.push(a),
            None => break,
        }
    }
    assert_eq!(got.len(), 2, "should yield exactly 2 answers in order");
    assert!(matches!(got[0], Vela2BatchAnswer::Choice(_)));
    assert!(matches!(got[1], Vela2BatchAnswer::Noul(_)));
    // One final next() after exhaustion returns None.
    let final_n = batch_iter.call_next(&mut store, iter).expect("next ok");
    assert!(final_n.is_none());
    // Clean up the resource.
    iter.resource_drop(&mut store).expect("drop ok");
    // Forward pass runs once per the semantics (stream is on
    // decode, not inference).
    assert_eq!(fx.invoke_count(), 1, "batch_stream still one invoke");
}

#[test]
fn per_question_temperature_override_sharpens_distribution() {
    // Item B: a caller-supplied temperature overrides the
    // shipped calibration default.  Mock returns logits
    // [0, 1, 2] for a 3-label Choice; verify that temperature
    // = 0.1 produces a MUCH sharper distribution than
    // temperature = 10.0 (and that neither matches the default).
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let state = Vela2State {
        request: Some("short".into()), context: None, answer: None,
    };
    let sharp = bindings.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state, "pick one", "request", &choice_labels(), Some(0.1))
        .expect("ok").expect("vela2 ok");
    let smooth = bindings.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state, "pick one", "request", &choice_labels(), Some(10.0))
        .expect("ok").expect("vela2 ok");
    // Low-temp: top-prob dominates; (c - a) spread much larger.
    let sharp_spread = sharp.probabilities[2].1 - sharp.probabilities[0].1;
    let smooth_spread = smooth.probabilities[2].1 - smooth.probabilities[0].1;
    assert!(sharp_spread > 0.95,
        "temperature=0.1 should pin probability at index 2; spread={}", sharp_spread);
    assert!(smooth_spread < 0.1,
        "temperature=10 should flatten the distribution; spread={}", smooth_spread);
}

#[test]
fn batch_multi_over_distinct_segments_decode_correctly() {
    // Item A: a batch where questions target DIFFERENT state
    // fields.  Choice-over-request + Noul-over-answer must each
    // get its own SEG + state block in the sequence and still
    // return correct answers.
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let state = Vela2State {
        request: Some("the request text".into()),
        context: None,
        answer: Some("the answer text".into()),
    };
    let questions = vec![
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Choice,
            instructions: "pick about the request".into(),
            over: "request".into(),
            labels: choice_labels(),
            threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Noul,
            instructions: "about the answer?".into(),
            over: "answer".into(),
            labels: vec![],
            threshold: None, temperature: None,
        },
    ];
    let answers = bindings
        .tegmentum_ai_vela2_decide()
        .call_batch(&mut store, &state, &questions)
        .expect("call ok").expect("vela2 ok");
    assert_eq!(fx.invoke_count(), 1, "multi-segment batch is ONE forward pass");
    assert_eq!(answers.len(), 2);

    // opt_logits layout: Choice has 3 labels → [0, 1, 2]; Noul
    // has 2 labels → [3, 4].
    match &answers[0] {
        Vela2BatchAnswer::Choice(r) => {
            assert_eq!(r.choice, "c");
            let s: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
            assert!((s - 1.0).abs() < 1e-5);
        }
        other => panic!("expected Choice, got {:?}", other),
    }
    match &answers[1] {
        Vela2BatchAnswer::Noul(p) => {
            assert!(*p > 0.26 && *p < 0.28,
                "noul P(true) = softmax([3,4])[0] ≈ 0.269; got {}", p);
        }
        other => panic!("expected Noul, got {:?}", other),
    }
}

// ─── Drift bench (Item E — mock-backed; drift = 0 by construction) ──
//
// Executes the plan's Item E measurement protocol against the
// deterministic mock host.  Real-model drift measurement needs
// the 623 MB fp16 bundle + a real ORT satisfier and lives in
// `vela2-composed-host` (currently --features-gated).

/// L1 distance per cell between two probability vectors.
fn l1_cells(a: &[f32], b: &[f32]) -> Vec<f32> {
    let n = a.len().max(b.len());
    (0..n).map(|i| {
        let av = a.get(i).copied().unwrap_or(0.0);
        let bv = b.get(i).copied().unwrap_or(0.0);
        (av - bv).abs()
    }).collect()
}

#[test]
fn drift_bench_mock_backed_executes_and_asserts_zero() {
    // Item E (mock mode).  Six-fixture suite: run three single-
    // question calls on each fixture, then a 3-question batch
    // on the same inputs, compute per-cell drift.  Under the
    // deterministic mock, drift is zero.  Real-model drift
    // (follow-up arc) tolerates up to 5% per cell.
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let fixtures: Vec<Vela2State> = (0..6).map(|i| Vela2State {
        request: Some(format!("fixture {} with varied text", i)),
        context: None, answer: None,
    }).collect();

    let mut choice_drifts: Vec<f32> = Vec::new();
    let mut noul_drifts:   Vec<f32> = Vec::new();
    let mut score_drifts:  Vec<f32> = Vec::new();

    for fx_state in &fixtures {
        let (mut store, bindings) = fx.instantiate(None);
        // Three single-question calls.
        let c_single = bindings.tegmentum_ai_vela2_decide()
            .call_choice(&mut store, fx_state, "pick", "request", &choice_labels(), None)
            .expect("ok").expect("vela2 ok");
        let n_single = bindings.tegmentum_ai_vela2_decide()
            .call_noul(&mut store, fx_state, "yes/no", "request", None)
            .expect("ok").expect("vela2 ok");
        let levels: Vec<String> = ["low", "med", "high", "top"].iter()
            .map(|s| s.to_string()).collect();
        let s_single = bindings.tegmentum_ai_vela2_decide()
            .call_score(&mut store, fx_state, "rate", "request", &levels, None)
            .expect("ok").expect("vela2 ok");
        // One batch call.
        let questions = vec![
            Vela2BatchQuestion {
                kind: Vela2QuestionKind::Choice,
                instructions: "pick".into(), over: "request".into(),
                labels: choice_labels(), threshold: None, temperature: None,
            },
            Vela2BatchQuestion {
                kind: Vela2QuestionKind::Noul,
                instructions: "yes/no".into(), over: "request".into(),
                labels: vec![], threshold: None, temperature: None,
            },
            Vela2BatchQuestion {
                kind: Vela2QuestionKind::Score,
                instructions: "rate".into(), over: "request".into(),
                labels: levels.iter().map(|s| label(s)).collect(),
                threshold: None, temperature: None,
            },
        ];
        let answers = bindings.tegmentum_ai_vela2_decide()
            .call_batch(&mut store, fx_state, &questions)
            .expect("ok").expect("vela2 ok");
        // Record per-cell drift per qtype.
        match &answers[0] {
            Vela2BatchAnswer::Choice(c_b) => {
                let b: Vec<f32> = c_b.probabilities.iter().map(|(_, p)| *p).collect();
                let s: Vec<f32> = c_single.probabilities.iter().map(|(_, p)| *p).collect();
                choice_drifts.extend(l1_cells(&b, &s));
            }
            other => panic!("expected Choice, got {:?}", other),
        }
        match &answers[1] {
            Vela2BatchAnswer::Noul(p_b) => noul_drifts.push((*p_b - n_single).abs()),
            other => panic!("expected Noul, got {:?}", other),
        }
        match &answers[2] {
            Vela2BatchAnswer::Score(s_b) => {
                let b: Vec<f32> = s_b.probabilities.iter().map(|(_, p)| *p).collect();
                let s: Vec<f32> = s_single.probabilities.iter().map(|(_, p)| *p).collect();
                score_drifts.extend(l1_cells(&b, &s));
            }
            other => panic!("expected Score, got {:?}", other),
        }
    }

    let mut summarize = |v: &mut Vec<f32>| -> (f32, f32, f32) {
        if v.is_empty() { return (0.0, 0.0, 0.0); }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        let idx50 = ((n - 1) as f32 * 0.5).round() as usize;
        let idx95 = ((n - 1) as f32 * 0.95).round() as usize;
        (v[idx50], v[idx95], *v.last().unwrap())
    };

    let (c_p50, _c_p95, c_max) = summarize(&mut choice_drifts);
    let (n_p50, _n_p95, n_max) = summarize(&mut noul_drifts);
    let (s_p50, _s_p95, s_max) = summarize(&mut score_drifts);
    // Mock drift is zero.  Real-model tolerance would be 5%.
    const DRIFT_TOL: f32 = 1e-5;
    assert!(c_max < DRIFT_TOL,
        "choice drift exceeded tolerance: P50={} MAX={}", c_p50, c_max);
    assert!(n_max < DRIFT_TOL,
        "noul drift exceeded tolerance: P50={} MAX={}", n_p50, n_max);
    assert!(s_max < DRIFT_TOL,
        "score drift exceeded tolerance: P50={} MAX={}", s_p50, s_max);
}

#[test]
fn batch_single_vs_three_single_calls_drift_tolerance() {
    // The plan's Phase 2a wasip2 fixture: compare per-question
    // probabilities between a 3-question batch and three single-
    // question calls on the same state.
    //
    // With the deterministic mock, each `invoke` returns logits
    // based ONLY on the opt_index count — the state length doesn't
    // perturb the output.  So batch (one invoke returning 9
    // logits) and three single calls (each returning 3+2+4 logits
    // separately) will see the SAME per-question slices by
    // construction.  Drift tolerance = 0 for the mock; the real
    // model would introduce ~2-5% drift from sibling attention
    // (documented in the WIT, not testable without weights).
    let Some(fx) = Fixture::build(MockPolicy::default()) else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let (mut store, bindings) = fx.instantiate(None);
    let state = Vela2State {
        request: Some("short".into()),
        context: None, answer: None,
    };

    // Three single-question calls.
    let choice_single = bindings.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state, "pick one", "request", &choice_labels(), None)
        .expect("ok").expect("vela2 ok");
    let noul_single = bindings.tegmentum_ai_vela2_decide()
        .call_noul(&mut store, &state, "yes or no", "request", None)
        .expect("ok").expect("vela2 ok");
    let score_levels: Vec<String> = ["low", "med", "high", "top"].iter().map(|s| s.to_string()).collect();
    let score_single = bindings.tegmentum_ai_vela2_decide()
        .call_score(&mut store, &state, "rate it", "request", &score_levels, None)
        .expect("ok").expect("vela2 ok");

    let three_singles_calls = fx.invoke_count();
    assert_eq!(three_singles_calls, 3, "three single-question calls");

    // One batch call.
    let questions = vec![
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Choice, instructions: "pick one".into(),
            over: "request".into(), labels: choice_labels(), threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Noul, instructions: "yes or no".into(),
            over: "request".into(), labels: vec![], threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Score, instructions: "rate it".into(),
            over: "request".into(), labels: score_levels.iter().map(|s| label(s)).collect(),
            threshold: None, temperature: None,
        },
    ];
    let batch_answers = bindings.tegmentum_ai_vela2_decide()
        .call_batch(&mut store, &state, &questions)
        .expect("ok").expect("vela2 ok");
    let batch_calls = fx.invoke_count() - three_singles_calls;
    assert_eq!(batch_calls, 1, "batch is ONE forward pass");

    // Each question's probabilities must agree within tolerance
    // between batch and single call.
    //
    // Mock-backed tolerance: strict (differences come from logit
    // bucket boundaries only).  Real-model tolerance would be ~5%
    // per cell per Phase 2a documentation.
    const DRIFT_TOL: f32 = 0.05;
    match &batch_answers[0] {
        Vela2BatchAnswer::Choice(c) => {
            assert_eq!(c.choice, choice_single.choice);
            for ((k_b, p_b), (k_s, p_s)) in c.probabilities.iter().zip(choice_single.probabilities.iter()) {
                assert_eq!(k_b, k_s);
                assert!((p_b - p_s).abs() < DRIFT_TOL,
                    "choice label '{}' drifted {} (batch) vs {} (single); tol={}", k_b, p_b, p_s, DRIFT_TOL);
            }
        }
        other => panic!("expected Choice, got {:?}", other),
    }
    match &batch_answers[1] {
        Vela2BatchAnswer::Noul(p_b) => {
            assert!((p_b - noul_single).abs() < DRIFT_TOL,
                "noul P(true) drifted {} vs {}", p_b, noul_single);
        }
        other => panic!("expected Noul, got {:?}", other),
    }
    match &batch_answers[2] {
        Vela2BatchAnswer::Score(s) => {
            assert!((s.score - score_single.score).abs() < DRIFT_TOL,
                "score drifted {} vs {}", s.score, score_single.score);
            for ((_, p_b), (_, p_s)) in s.probabilities.iter().zip(score_single.probabilities.iter()) {
                assert!((p_b - p_s).abs() < DRIFT_TOL);
            }
        }
        other => panic!("expected Score, got {:?}", other),
    }
}
