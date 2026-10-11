// Wasmtime integration tests for the vela2-decoder-component.
//
// Drives the compiled wasm32-wasip2 artifact under wasmtime 48
// with:
//   * A MOCK llm-engine host (full resource surface: load /
//     engine-model / session / generation + their methods).
//     The mock accepts any (empty) artifact bytes, returns a
//     dummy session, and emits pre-canned completions.
//   * A thin tokenizer-source satisfier (not actually called
//     by the decoder, but the import must link).
//
// The mock lets us exercise the FULL decoder path:
//     prompt builder → llme::load → create_session → generate →
//     drain generation events → response parser → structured
//     answer.
//
// Each test fixes the mock's canned completion for its qtype
// and asserts the parsed structured answer.
//
// Skipped (prints a reason) when the wasm artifact hasn't
// been built.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "vela2-decoder",
        with: {
            "tegmentum:cognition-llm-engine/types@0.1.0.engine-model": super::MockEngineModel,
            "tegmentum:cognition-llm-engine/types@0.1.0.session":      super::MockSession,
            "tegmentum:cognition-llm-engine/types@0.1.0.generation":   super::MockGeneration,
            "tegmentum:tokenizer/tokenizer-source@0.1.0.tokenizer-handle": super::MockTokenizer,
        },
        imports: { default: trappable },
    });
}

use bindings::Vela2Decoder;
use bindings::exports::tegmentum::ai::vela2_decide::{
    Vela2Label, Vela2State,
};

const WASM_PATH: &str =
    "../../target/wasm32-wasip2/release/vela2_decoder_component.wasm";

// ─── Mock backend state ─────────────────────────────────────────────

pub struct MockEngineModel {}

pub struct MockSession {}

pub struct MockGeneration {
    // Pending completion text events to emit; drained one at a
    // time by `next()`, then a Finish event, then None.
    events: RefCell<VecDeque<String>>,
    done: RefCell<bool>,
}

pub struct MockTokenizer {}

#[derive(Clone, Default)]
struct CompletionQueue(Arc<Mutex<VecDeque<String>>>);

impl CompletionQueue {
    fn push(&self, s: &str) { self.0.lock().unwrap().push_back(s.to_string()); }
    fn pop(&self) -> Option<String> { self.0.lock().unwrap().pop_front() }
}

pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    completions: CompletionQueue,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

// ─── Host impls for llm-engine ──────────────────────────────────────

use bindings::tegmentum::cognition_llm_engine::llm_engine as llme_host;
use bindings::tegmentum::cognition_llm_engine::types as llmt_host;

impl llme_host::Host for HostState {
    fn inspect(&mut self) -> wasmtime::Result<llmt_host::EngineInfo> {
        Ok(llmt_host::EngineInfo {
            id: "mock".into(),
            version: "0.1.0".into(),
            formats: vec![],
            architectures: vec!["mock".into()],
            devices: vec![llmt_host::DeviceKind::Cpu],
            features: vec![],
        })
    }

    fn supports(
        &mut self,
        _model: llmt_host::ModelRef,
        _req: llmt_host::ExecutionRequirements,
    ) -> wasmtime::Result<llmt_host::SupportResult> {
        Ok(llmt_host::SupportResult::Supported(llmt_host::SupportDetail {
            score: 100,
            device: llmt_host::DeviceKind::Cpu,
            estimated_memory: None,
            features: vec![],
        }))
    }

    fn load(
        &mut self,
        _artifact: Vec<u8>,
        _options: llmt_host::LoadOptions,
    ) -> wasmtime::Result<Result<Resource<MockEngineModel>, llmt_host::EngineError>> {
        let r = self.table.push(MockEngineModel {})?;
        Ok(Ok(r))
    }
}

impl llmt_host::Host for HostState {}

impl llmt_host::HostEngineModel for HostState {
    fn create_session(
        &mut self,
        model: Resource<MockEngineModel>,
        _options: llmt_host::SessionOptions,
    ) -> wasmtime::Result<Result<Resource<MockSession>, llmt_host::EngineError>> {
        let _ = self.table.get(&model)?;
        let r = self.table.push(MockSession {})?;
        Ok(Ok(r))
    }

    fn memory_usage(&mut self, _m: Resource<MockEngineModel>)
        -> wasmtime::Result<llmt_host::MemoryInfo>
    {
        Ok(llmt_host::MemoryInfo {
            weights: Some(1024 * 1024 * 100),
            kernels: None, kv_cache: None, temporary: None,
            gpu_buffers: None, tokenizer: None,
        })
    }

    fn tokenizer(&mut self, _m: Resource<MockEngineModel>)
        -> wasmtime::Result<llmt_host::TokenizerRef>
    {
        Ok(llmt_host::TokenizerRef { tri: "tg:tokenizer/mock".into() })
    }

    fn drop(&mut self, m: Resource<MockEngineModel>) -> wasmtime::Result<()> {
        self.table.delete(m)?;
        Ok(())
    }
}

impl llmt_host::HostSession for HostState {
    fn generate(
        &mut self,
        session: Resource<MockSession>,
        _messages: Vec<llmt_host::Message>,
        _options: llmt_host::GenerationOptions,
    ) -> wasmtime::Result<Result<Resource<MockGeneration>, llmt_host::GenerationError>> {
        let _ = self.table.get(&session)?;
        // Pull one completion from the queue; emit it as a
        // single text event.
        let text = self.completions.pop().unwrap_or_default();
        let mut events = VecDeque::new();
        events.push_back(text);
        let gen = MockGeneration {
            events: RefCell::new(events),
            done: RefCell::new(false),
        };
        let r = self.table.push(gen)?;
        Ok(Ok(r))
    }

    fn reset(&mut self, _s: Resource<MockSession>) -> wasmtime::Result<()> { Ok(()) }

    fn stats(&mut self, _s: Resource<MockSession>) -> wasmtime::Result<llmt_host::SessionStats> {
        Ok(llmt_host::SessionStats {
            input_tokens: 0, output_tokens: 0,
            load_duration_ns: None,
            prefill_duration_ns: 0, decode_duration_ns: 0,
            first_token_duration_ns: None,
            peak_memory: None,
        })
    }

    fn drop(&mut self, s: Resource<MockSession>) -> wasmtime::Result<()> {
        self.table.delete(s)?;
        Ok(())
    }
}

impl llmt_host::HostGeneration for HostState {
    fn next(&mut self, g: Resource<MockGeneration>)
        -> wasmtime::Result<Result<Option<llmt_host::GenerationEvent>, llmt_host::GenerationError>>
    {
        let gen = self.table.get(&g)?;
        if *gen.done.borrow() {
            return Ok(Ok(None));
        }
        if let Some(text) = gen.events.borrow_mut().pop_front() {
            return Ok(Ok(Some(llmt_host::GenerationEvent::Text(
                llmt_host::TextEvent { text },
            ))));
        }
        *gen.done.borrow_mut() = true;
        Ok(Ok(Some(llmt_host::GenerationEvent::Finish(llmt_host::FinishReason::Stop))))
    }

    fn cancel(&mut self, _g: Resource<MockGeneration>) -> wasmtime::Result<()> { Ok(()) }

    fn drop(&mut self, g: Resource<MockGeneration>) -> wasmtime::Result<()> {
        self.table.delete(g)?;
        Ok(())
    }
}

// ─── Host impls for tokenizer-source (not called by decoder) ────────

use bindings::tegmentum::tokenizer::tokenizer_source as tok_host;

impl tok_host::Host for HostState {}

impl tok_host::HostTokenizerHandle for HostState {
    fn from_json(&mut self, _json: String)
        -> wasmtime::Result<Result<Resource<MockTokenizer>, tok_host::TokenizerError>>
    {
        let r = self.table.push(MockTokenizer {})?;
        Ok(Ok(r))
    }

    fn from_bytes(&mut self, _bytes: Vec<u8>)
        -> wasmtime::Result<Result<Resource<MockTokenizer>, tok_host::TokenizerError>>
    {
        let r = self.table.push(MockTokenizer {})?;
        Ok(Ok(r))
    }

    fn get_capabilities(&mut self, _h: Resource<MockTokenizer>) -> wasmtime::Result<tok_host::Capabilities> {
        Ok(tok_host::Capabilities {
            model_type: "mock".into(), variant_id: "mock".into(),
            version: "0.1.0".into(), vocab_size: 32_000,
            has_byte_fallback: false, has_special_tokens: false,
        })
    }

    fn encode(&mut self, _h: Resource<MockTokenizer>, text: String)
        -> wasmtime::Result<Result<tok_host::Encoding, tok_host::TokenizerError>>
    {
        let n = text.len();
        Ok(Ok(tok_host::Encoding {
            ids: (0..n as u32).collect(),
            offsets: vec![],
            special_mask: vec![false; n],
            type_ids: vec![0; n],
            attention_mask: vec![true; n],
        }))
    }

    fn decode(&mut self, _h: Resource<MockTokenizer>, _ids: Vec<u32>)
        -> wasmtime::Result<Result<String, tok_host::TokenizerError>>
    { Ok(Ok(String::new())) }

    fn count(&mut self, _h: Resource<MockTokenizer>, text: String)
        -> wasmtime::Result<Result<u32, tok_host::TokenizerError>>
    { Ok(Ok(text.len() as u32)) }

    fn drop(&mut self, h: Resource<MockTokenizer>) -> wasmtime::Result<()> {
        self.table.delete(h)?; Ok(())
    }
}

// ─── Fixture harness ────────────────────────────────────────────────

fn wasm_path() -> Option<String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = std::path::Path::new(&manifest).join(WASM_PATH);
    if p.exists() { Some(p.to_string_lossy().into_owned()) } else { None }
}

struct Fixture {
    engine: Engine,
    component: Component,
    completions: CompletionQueue,
}

impl Fixture {
    fn build() -> Option<Self> {
        let path = wasm_path()?;
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg).expect("engine");
        let component = Component::from_file(&engine, &path).expect("component load");
        Some(Fixture {
            engine, component, completions: CompletionQueue::default(),
        })
    }

    fn with_response(self, text: &str) -> Self {
        self.completions.push(text);
        self
    }

    fn with_responses(self, texts: &[&str]) -> Self {
        for t in texts { self.completions.push(t); }
        self
    }

    fn instantiate(&self) -> (Store<HostState>, Vela2Decoder) {
        let wasi = WasiCtxBuilder::new().build();
        let state = HostState {
            wasi, table: ResourceTable::new(),
            completions: self.completions.clone(),
        };
        let mut store = Store::new(&self.engine, state);
        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi");
        bindings::tegmentum::cognition_llm_engine::llm_engine::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("llme");
        bindings::tegmentum::cognition_llm_engine::types::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("llmt");
        bindings::tegmentum::tokenizer::tokenizer_source::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("tok");
        let b = Vela2Decoder::instantiate(&mut store, &self.component, &linker)
            .expect("instantiate");
        (store, b)
    }
}

struct LinkerDataT;
impl wasmtime::component::HasData for LinkerDataT {
    type Data<'a> = &'a mut HostState;
}

fn label(k: &str) -> Vela2Label {
    Vela2Label { key: k.into(), description: String::new() }
}

// ─── Tests ──────────────────────────────────────────────────────────

#[test]
fn choice_decodes_mock_completion() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let fx = fx.with_response("math");
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("1 + 2 = ?".into()),
        context: None, answer: None,
    };
    let labels = vec![label("health"), label("math"), label("other")];
    let r = b.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state, "which subject?", "request", &labels, None)
        .expect("ok").expect("vela2 ok");
    assert_eq!(r.choice, "math");
    assert!(r.probabilities.iter().any(|(k, p)| k == "math" && *p == 1.0));
}

#[test]
fn noul_true_response_yields_prob_one() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let fx = fx.with_response("true");
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("The sky is blue.".into()),
        context: None, answer: None,
    };
    let p = b.tegmentum_ai_vela2_decide()
        .call_noul(&mut store, &state, "Is this a factual statement?", "request", None)
        .expect("ok").expect("vela2 ok");
    assert_eq!(p, 1.0);
}

#[test]
fn noul_false_response_yields_prob_zero() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let fx = fx.with_response("false");
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("random".into()),
        context: None, answer: None,
    };
    let p = b.tegmentum_ai_vela2_decide()
        .call_noul(&mut store, &state, "yes?", "request", None)
        .expect("ok").expect("vela2 ok");
    assert_eq!(p, 0.0);
}

#[test]
fn set_decodes_comma_separated_response() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let fx = fx.with_response("billing, shipping");
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("My order got charged twice and never arrived.".into()),
        context: None, answer: None,
    };
    let labs = vec![label("billing"), label("shipping"), label("login")];
    let r = b.tegmentum_ai_vela2_decide()
        .call_set(&mut store, &state, "which issues?", "request", &labs, None, None)
        .expect("ok").expect("vela2 ok");
    assert_eq!(r.selected, vec!["billing".to_string(), "shipping".to_string()]);
}

#[test]
fn score_picks_level_from_response() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let fx = fx.with_response("critical");
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("Server down, all users affected.".into()),
        context: None, answer: None,
    };
    let levels: Vec<String> = ["routine", "needs prompt attention", "critical"]
        .iter().map(|s| s.to_string()).collect();
    let r = b.tegmentum_ai_vela2_decide()
        .call_score(&mut store, &state, "urgency?", "request", &levels, None)
        .expect("ok").expect("vela2 ok");
    // "critical" is index 2 → score == 2.0.
    assert_eq!(r.score, 2.0);
    assert_eq!(r.legend, levels);
}

#[test]
fn span_parses_json_lines_response() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    let resp = r#"{"label": "email", "start": 7, "end": 24}
{"label": "name", "start": 0, "end": 3}"#;
    let fx = fx.with_response(resp);
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("Tom (tom@example.com) wrote in.".into()),
        context: None, answer: None,
    };
    let labs = vec![label("name"), label("email"), label("phone")];
    let spans = b.tegmentum_ai_vela2_decide()
        .call_span(&mut store, &state, "find pii", "request", &labs, None, None)
        .expect("ok").expect("vela2 ok");
    assert_eq!(spans.len(), 2);
    // Spans sorted by start_char.
    assert_eq!(spans[0].label, "name");
    assert_eq!(spans[0].start_char, 0);
    assert_eq!(spans[0].end_char, 3);
    assert_eq!(spans[1].label, "email");
    assert_eq!(spans[1].start_char, 7);
    assert_eq!(spans[1].end_char, 24);
}

#[test]
fn batch_fires_sequential_completions() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: {} not built", WASM_PATH); return;
    };
    // Batch of 3: pre-canned responses in question order.
    let fx = fx.with_responses(&["math", "true", "critical"]);
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("short".into()),
        context: None, answer: None,
    };
    use bindings::exports::tegmentum::ai::vela2_decide::{
        Vela2BatchQuestion, Vela2BatchAnswer, Vela2QuestionKind,
    };
    let levels: Vec<String> = ["routine", "needs prompt attention", "critical"]
        .iter().map(|s| s.to_string()).collect();
    let qs = vec![
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Choice,
            instructions: "subject?".into(), over: "request".into(),
            labels: vec![label("health"), label("math"), label("other")],
            threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Noul,
            instructions: "yes?".into(), over: "request".into(),
            labels: vec![], threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Score,
            instructions: "urgency?".into(), over: "request".into(),
            labels: levels.iter().map(|s| label(s)).collect(),
            threshold: None, temperature: None,
        },
    ];
    let answers = b.tegmentum_ai_vela2_decide()
        .call_batch(&mut store, &state, &qs)
        .expect("ok").expect("vela2 ok");
    assert_eq!(answers.len(), 3);
    match &answers[0] {
        Vela2BatchAnswer::Choice(c) => assert_eq!(c.choice, "math"),
        other => panic!("expected Choice, got {:?}", other),
    }
    match &answers[1] {
        Vela2BatchAnswer::Noul(p) => assert_eq!(*p, 1.0),
        other => panic!("expected Noul, got {:?}", other),
    }
    match &answers[2] {
        Vela2BatchAnswer::Score(s) => assert_eq!(s.score, 2.0),
        other => panic!("expected Score, got {:?}", other),
    }
}
