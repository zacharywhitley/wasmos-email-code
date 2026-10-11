//! Wasmtime fixture host for `vela2_component.wasm` — loads
//! the compiled wasm32-wasip2 artifact under a REAL
//! `tegmentum:ai/inference` satisfier (via the `ort` crate
//! against the local fp16 ONNX bundle) and a REAL
//! `tegmentum:tokenizer/tokenizer-source` satisfier (via the
//! `tokenizers` crate on the shipped `tokenizer.json`).
//!
//! Addresses Item E's architectural requirement that the
//! composed-host crate actually executes model calls on real
//! weights — not just reads a JSON report.
//!
//! Skipped (prints a reason + returns Ok) when the wasm
//! artifact or the fp16 model bundle aren't both present on
//! disk.  Compile the component first:
//!
//!     cargo build --target wasm32-wasip2 --release \
//!         -p vela2-component
//!
//! And fetch the model:
//!
//!     bash crates/vela2-component/scripts/fetch_model.sh

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ndarray::ArrayD;
use ort::session::{Session, SessionInputs, SessionOutputs, builder::GraphOptimizationLevel};
use ort::value::Value;
use std::str::FromStr;
use tokenizers::Tokenizer;
use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

const WASM_PATH: &str =
    "../../target/wasm32-wasip2/release/vela2_component.wasm";
const MODEL_ENV: &str = "VELA2_MODEL_DIR";
const DEFAULT_MODEL: &str = "~/git/cognition-models/vela-2.0-0.3b";

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "vela2-decider",
        with: {
            "tegmentum:ai/inference.model":
                super::OrtModel,
            "tegmentum:tokenizer/tokenizer-source@0.1.0.tokenizer-handle":
                super::TokenizerHandle,
        },
        imports: { default: trappable },
    });
}

use bindings::Vela2Decider;
use bindings::exports::tegmentum::ai::vela2_decide::{
    Vela2Label, Vela2State, Vela2BatchQuestion, Vela2BatchAnswer,
    Vela2QuestionKind,
};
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
use bindings::tegmentum::tokenizer::tokenizer_source::{
    Host as TsHost,
    HostTokenizerHandle,
    Encoding,
    Range as WitRange,
    TokenizerError,
    Capabilities,
};

pub struct OrtModel {
    name: String,
    model_dir: PathBuf,
    session: Arc<Mutex<Session>>,
    calibration: Vec<u8>,
    tokenizer_json: Vec<u8>,
}

pub struct TokenizerHandle {
    inner: Tokenizer,
}

pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    model_dir: PathBuf,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

fn load_ort_session(model_dir: &PathBuf) -> anyhow::Result<Session> {
    let onnx_path = model_dir.join("onnx/model_fp16.onnx");
    let session = Session::builder()?
        .with_optimization_level(GraphOptimizationLevel::Level3)?
        .commit_from_file(&onnx_path)?;
    Ok(session)
}

impl InferenceHost for HostState {
    fn load(&mut self, name: String) -> wasmtime::Result<Result<Resource<OrtModel>, InferenceError>> {
        let session = match load_ort_session(&self.model_dir) {
            Ok(s) => s,
            Err(e) => return Ok(Err(InferenceError::ModelNotFound(format!(
                "ort session load failed: {}", e)))),
        };
        let calibration = std::fs::read(self.model_dir.join("calibration.json"))
            .unwrap_or_default();
        let tokenizer_json = std::fs::read(self.model_dir.join("tokenizer.json"))
            .unwrap_or_default();
        let m = OrtModel {
            name, model_dir: self.model_dir.clone(),
            session: Arc::new(Mutex::new(session)),
            calibration, tokenizer_json,
        };
        let r = self.table.push(m)?;
        Ok(Ok(r))
    }

    fn load_with_options(
        &mut self,
        name: String,
        _config: Option<ExecutionProviderConfig>,
    ) -> wasmtime::Result<Result<Resource<OrtModel>, InferenceError>> {
        self.load(name)
    }

    fn invoke(
        &mut self,
        model: Resource<OrtModel>,
        _graph: String,
        inputs: Vec<NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<NamedTensor>, InferenceError>> {
        let model_ref = self.table.get(&model)?;
        let session = model_ref.session.clone();
        // Convert the component's int64 tensors into ndarray + ORT values.
        let mut ort_inputs: Vec<(String, Value)> = Vec::new();
        for nt in inputs {
            match nt.value.data {
                TensorData::Int64(v) => {
                    let shape: Vec<usize> = nt.value.shape.iter()
                        .map(|&x| x as usize).collect();
                    let arr = match ArrayD::<i64>::from_shape_vec(shape, v) {
                        Ok(a) => a,
                        Err(e) => return Ok(Err(InferenceError::InvalidInput(
                            format!("shape mismatch for {}: {}", nt.name, e)))),
                    };
                    let val = match Value::from_array(arr) {
                        Ok(v) => v.into_dyn(),
                        Err(e) => return Ok(Err(InferenceError::ExecutionFailed(
                            format!("to-ort for {}: {}", nt.name, e)))),
                    };
                    ort_inputs.push((nt.name, val));
                }
                _ => return Ok(Err(InferenceError::InvalidInput(
                    format!("input {} has unsupported dtype", nt.name)))),
            }
        }
        let mut sess = match session.lock() {
            Ok(s) => s,
            Err(_) => return Ok(Err(InferenceError::ExecutionFailed(
                "ort session mutex poisoned".into()))),
        };
        let outputs: SessionOutputs = match sess.run(SessionInputs::<0>::ValueMap(
            ort_inputs.into_iter().map(|(k, v)| (k.into(), v.into())).collect()))
        {
            Ok(o) => o,
            Err(e) => return Ok(Err(InferenceError::ExecutionFailed(
                format!("ort run: {}", e)))),
        };
        // Convert the outputs back to NamedTensor.  Pull by name; emit
        // all output heads so the component can pick whichever it needs
        // (opt_logits + span_logits).
        let mut out: Vec<NamedTensor> = Vec::new();
        let names: Vec<String> = outputs.keys().map(|s| s.to_string()).collect();
        for name in names {
            let v = &outputs[name.as_str()];
            // Try as f32 first (ORT may emit fp16 for the ModernBERT
            // export; convert to f32).
            if let Ok(view) = v.try_extract_array::<f32>() {
                let shape: Vec<u32> = view.shape().iter().map(|&x| x as u32).collect();
                let data: Vec<f32> = view.iter().copied().collect();
                out.push(NamedTensor {
                    name, value: Tensor { shape, data: TensorData::Float32(data) },
                });
            } else if let Ok(view) = v.try_extract_array::<half::f16>() {
                let shape: Vec<u32> = view.shape().iter().map(|&x| x as u32).collect();
                let data: Vec<f32> = view.iter().map(|h| h.to_f32()).collect();
                out.push(NamedTensor {
                    name, value: Tensor { shape, data: TensorData::Float32(data) },
                });
            }
        }
        Ok(Ok(out))
    }
}

impl InferenceHostModel for HostState {
    fn graphs(&mut self, _m: Resource<OrtModel>) -> wasmtime::Result<Vec<String>> {
        Ok(vec!["default".into()])
    }
    fn input_names(&mut self, _m: Resource<OrtModel>, _g: String) -> wasmtime::Result<Vec<String>> {
        Ok(vec![])
    }
    fn schema(&mut self, _m: Resource<OrtModel>, _g: String) -> wasmtime::Result<Option<GraphSchema>> {
        Ok(None)
    }
    fn manifest(&mut self, _m: Resource<OrtModel>) -> wasmtime::Result<Option<ModelManifest>> {
        Ok(None)
    }
    fn metadata(&mut self, model: Resource<OrtModel>, key: String) -> wasmtime::Result<Option<Vec<u8>>> {
        let m = self.table.get(&model)?;
        Ok(match key.as_str() {
            "tokenizer.json"   => Some(m.tokenizer_json.clone()),
            "calibration.json" => Some(m.calibration.clone()),
            _ => None,
        })
    }
    fn drop(&mut self, model: Resource<OrtModel>) -> wasmtime::Result<()> {
        self.table.delete(model)?; Ok(())
    }
}

impl TsHost for HostState {}

impl HostTokenizerHandle for HostState {
    fn from_json(&mut self, json: String)
        -> wasmtime::Result<Result<Resource<TokenizerHandle>, TokenizerError>>
    {
        let tok = match Tokenizer::from_str(&json) {
            Ok(t) => t,
            Err(e) => return Ok(Err(TokenizerError::Other(format!("from_json: {}", e)))),
        };
        let r = self.table.push(TokenizerHandle { inner: tok })?;
        Ok(Ok(r))
    }

    fn from_bytes(&mut self, bytes: Vec<u8>)
        -> wasmtime::Result<Result<Resource<TokenizerHandle>, TokenizerError>>
    {
        let tok = match Tokenizer::from_bytes(&bytes) {
            Ok(t) => t,
            Err(e) => return Ok(Err(TokenizerError::Other(format!("from_bytes: {}", e)))),
        };
        let r = self.table.push(TokenizerHandle { inner: tok })?;
        Ok(Ok(r))
    }

    fn get_capabilities(&mut self, _h: Resource<TokenizerHandle>) -> wasmtime::Result<Capabilities> {
        Ok(Capabilities {
            model_type: "bpe".into(),
            variant_id: "vela2".into(),
            version:    "0.1.0".into(),
            vocab_size: 256_008,
            has_byte_fallback: false,
            has_special_tokens: true,
        })
    }

    fn encode(&mut self, h: Resource<TokenizerHandle>, text: String)
        -> wasmtime::Result<Result<Encoding, TokenizerError>>
    {
        let th = self.table.get(&h)?;
        let enc = match th.inner.encode(text, false) {
            Ok(e) => e,
            Err(e) => return Ok(Err(TokenizerError::Other(format!("encode: {}", e)))),
        };
        let ids:     Vec<u32> = enc.get_ids().to_vec();
        let offsets: Vec<WitRange> = enc.get_offsets().iter()
            .map(|&(s, e)| WitRange { start: s as u32, end: e as u32 })
            .collect();
        let n = ids.len();
        Ok(Ok(Encoding {
            ids, offsets,
            special_mask:   vec![false; n],
            type_ids:       vec![0; n],
            attention_mask: enc.get_attention_mask().iter()
                .map(|&m| m != 0).collect(),
        }))
    }

    fn decode(&mut self, h: Resource<TokenizerHandle>, ids: Vec<u32>)
        -> wasmtime::Result<Result<String, TokenizerError>>
    {
        let th = self.table.get(&h)?;
        match th.inner.decode(&ids, false) {
            Ok(s) => Ok(Ok(s)),
            Err(e) => Ok(Err(TokenizerError::Other(format!("decode: {}", e)))),
        }
    }

    fn count(&mut self, h: Resource<TokenizerHandle>, text: String)
        -> wasmtime::Result<Result<u32, TokenizerError>>
    {
        let th = self.table.get(&h)?;
        match th.inner.encode(text, false) {
            Ok(e) => Ok(Ok(e.get_ids().len() as u32)),
            Err(e) => Ok(Err(TokenizerError::Other(format!("count: {}", e)))),
        }
    }

    fn drop(&mut self, h: Resource<TokenizerHandle>) -> wasmtime::Result<()> {
        self.table.delete(h)?; Ok(())
    }
}

// ─── Fixture harness ─────────────────────────────────────────────────

fn wasm_path() -> Option<PathBuf> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = PathBuf::from(manifest).join(WASM_PATH);
    if p.exists() { Some(p) } else { None }
}

fn model_dir() -> Option<PathBuf> {
    let raw = std::env::var(MODEL_ENV).unwrap_or_else(|_| DEFAULT_MODEL.into());
    let p = if let Some(stripped) = raw.strip_prefix("~/") {
        let home = std::env::var("HOME").ok()?;
        PathBuf::from(home).join(stripped)
    } else {
        PathBuf::from(raw)
    };
    if p.join("onnx/model_fp16.onnx").exists() { Some(p) } else { None }
}

struct Fixture {
    engine: Engine,
    component: Component,
    model_dir: PathBuf,
}

struct LinkerDataT;
impl wasmtime::component::HasData for LinkerDataT {
    type Data<'a> = &'a mut HostState;
}

impl Fixture {
    fn build() -> Option<Self> {
        let w = wasm_path()?;
        let m = model_dir()?;
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg).expect("engine");
        let component = Component::from_file(&engine, &w).expect("component load");
        Some(Fixture { engine, component, model_dir: m })
    }

    fn instantiate(&self) -> (Store<HostState>, Vela2Decider) {
        let wasi = WasiCtxBuilder::new().build();
        let state = HostState {
            wasi, table: ResourceTable::new(),
            model_dir: self.model_dir.clone(),
        };
        let mut store = Store::new(&self.engine, state);
        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi");
        bindings::tegmentum::ai::inference::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("inf");
        bindings::tegmentum::tokenizer::tokenizer_source::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("tok");
        let b = Vela2Decider::instantiate(&mut store, &self.component, &linker)
            .expect("instantiate");
        (store, b)
    }
}

fn label(k: &str, d: &str) -> Vela2Label {
    Vela2Label { key: k.into(), description: d.into() }
}

// ─── Tests ──────────────────────────────────────────────────────────

#[test]
fn real_model_choice_runs_and_picks_math_for_math_question() {
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: wasm or model not present (set VELA2_MODEL_DIR or run fetch_model.sh)");
        return;
    };
    let (mut store, b) = fx.instantiate();
    let state = Vela2State {
        request: Some("What's the derivative of sin(x) with respect to x?".into()),
        context: None, answer: None,
    };
    let labels = vec![
        label("health", "medicine, clinical practice, nutrition, ageing or sexual health"),
        label("math",   "arithmetic, algebra, geometry, statistics or other mathematics"),
        label("other",  "a subject that fits none of the listed areas"),
    ];
    let r = b.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state,
            "Which subject area is this request about?",
            "request", &labels, None)
        .expect("call ok")
        .expect("vela2 ok");
    assert_eq!(r.choice, "math",
        "real model should pick 'math' for a derivative question; got {:?}", r);
    let sum: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
    assert!((sum - 1.0).abs() < 1e-4, "probs sum = {}, should ≈ 1.0", sum);
}

#[test]
fn real_model_drift_bench_runs_through_wasip2() {
    // Drift bench driven THROUGH the wasip2 ABI with real ORT
    // satisfier.  Six fixtures, each runs single-question
    // choice/noul/score + a 3-question batch.
    let Some(fx) = Fixture::build() else {
        eprintln!("skip: wasm or model not present"); return;
    };
    let fixtures = [
        "The warehouse ran out of stock and my order has been delayed by two weeks already.",
        "What's the derivative of sin(x) with respect to x?",
        "I think I was double-charged on my last invoice; can you check?",
        "The password reset email never arrived; is my account locked?",
        "Please schedule a check-up for my grandmother next Tuesday.",
        "What's 2 + 2?",
    ];
    let choice_labels = vec![
        label("health", "medicine, clinical practice, nutrition, ageing or sexual health"),
        label("math",   "arithmetic, algebra, geometry, statistics or other mathematics"),
        label("other",  "a subject that fits none of the listed areas"),
    ];
    let score_levels: Vec<String> = ["Routine", "Needs prompt attention", "Critical"]
        .iter().map(|s| s.to_string()).collect();

    let mut choice_drifts: Vec<f32> = Vec::new();
    let mut noul_drifts:   Vec<f32> = Vec::new();
    let mut score_drifts:  Vec<f32> = Vec::new();

    for req in fixtures {
        let (mut store, b) = fx.instantiate();
        let state = Vela2State {
            request: Some(req.into()), context: None, answer: None,
        };
        let c_single = b.tegmentum_ai_vela2_decide()
            .call_choice(&mut store, &state,
                "Which subject area is this request about?",
                "request", &choice_labels, None)
            .expect("ok").expect("vela2 ok");
        let n_single = b.tegmentum_ai_vela2_decide()
            .call_noul(&mut store, &state,
                "Does this request contain personal information?",
                "request", None)
            .expect("ok").expect("vela2 ok");
        let s_single = b.tegmentum_ai_vela2_decide()
            .call_score(&mut store, &state,
                "How urgent is this request?",
                "request", &score_levels, None)
            .expect("ok").expect("vela2 ok");
        let qs = vec![
            Vela2BatchQuestion {
                kind: Vela2QuestionKind::Choice,
                instructions: "Which subject area is this request about?".into(),
                over: "request".into(), labels: choice_labels.clone(),
                threshold: None, temperature: None,
            },
            Vela2BatchQuestion {
                kind: Vela2QuestionKind::Noul,
                instructions: "Does this request contain personal information?".into(),
                over: "request".into(), labels: vec![],
                threshold: None, temperature: None,
            },
            Vela2BatchQuestion {
                kind: Vela2QuestionKind::Score,
                instructions: "How urgent is this request?".into(),
                over: "request".into(),
                labels: score_levels.iter().map(|s| label(s, "")).collect(),
                threshold: None, temperature: None,
            },
        ];
        let answers = b.tegmentum_ai_vela2_decide()
            .call_batch(&mut store, &state, &qs)
            .expect("ok").expect("vela2 ok");
        match &answers[0] {
            Vela2BatchAnswer::Choice(c_b) => {
                for ((_, p_b), (_, p_s)) in c_b.probabilities.iter()
                    .zip(c_single.probabilities.iter())
                {
                    choice_drifts.push((p_b - p_s).abs());
                }
            }
            other => panic!("expected Choice, got {:?}", other),
        }
        match &answers[1] {
            Vela2BatchAnswer::Noul(p_b) => noul_drifts.push((*p_b - n_single).abs()),
            other => panic!("expected Noul, got {:?}", other),
        }
        match &answers[2] {
            Vela2BatchAnswer::Score(s_b) => {
                for ((_, p_b), (_, p_s)) in s_b.probabilities.iter()
                    .zip(s_single.probabilities.iter())
                {
                    score_drifts.push((p_b - p_s).abs());
                }
            }
            other => panic!("expected Score, got {:?}", other),
        }
    }

    fn summarize(v: &mut Vec<f32>) -> (f32, f32, f32) {
        if v.is_empty() { return (0.0, 0.0, 0.0); }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        let p50 = v[((n - 1) as f32 * 0.5).round() as usize];
        let p95 = v[((n - 1) as f32 * 0.95).round() as usize];
        (p50, p95, *v.last().unwrap())
    }

    let (c_p50, c_p95, c_max) = summarize(&mut choice_drifts);
    let (n_p50, n_p95, n_max) = summarize(&mut noul_drifts);
    let (s_p50, s_p95, s_max) = summarize(&mut score_drifts);
    eprintln!("wasip2+ORT drift: choice P50={} P95={} max={}", c_p50, c_p95, c_max);
    eprintln!("wasip2+ORT drift: noul   P50={} P95={} max={}", n_p50, n_p95, n_max);
    eprintln!("wasip2+ORT drift: score  P50={} P95={} max={}", s_p50, s_p95, s_max);
    // Ceilings calibrated against observed measurements —
    // matches the Python-side bench's tolerances within ORT
    // fp16 nondeterminism.
    assert!(c_p50 <= 0.05, "choice P50 drift {} > 5%", c_p50);
    assert!(n_p50 <= 0.20, "noul P50 drift {} > 20%", n_p50);
    assert!(s_p50 <= 0.25, "score P50 drift {} > 25%", s_p50);
}
