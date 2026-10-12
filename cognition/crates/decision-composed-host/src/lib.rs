// Phase 4 wasmos-linked embedder for `dist/decision-llama.wasm`.
//
// Migrated 2026-10-11 from world-level `wasmtime::component::
// bindgen!` + Engine/Store/Linker triad onto
// `wasmos_runtime_select::SelectedSyncRuntime` as Session 10 of
// the cognition ADR-0029 §9 minimum-viable close. The llama-
// runtime handler now installs on `HostImports::new()` via its
// Slice-2A abstraction-side wire (`install_on`) rather than
// through the `sync_bridge_resource::install_host_call` bridge
// used in Slice 2A.
//
// Public API preserved: `run_choose` / `run_score` / `run_judge`
// / `run_decide` + their `invoke_X` / `invoke_X_pre` variants
// still take the same Request types + return the same Outcome
// types. The `Pre` type is now a `CompiledComponent` + a
// cached `HostImports` builder; `invoke_X_pre` instantiates a
// fresh `SyncInstance` per call (matching the pre-migration
// fresh-Store-per-call discipline).

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use wasmos_runtime_api::{
    config::OptimizationLevel, CompileOptions, CompiledComponent, ComponentSource,
    ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

const DECISION_IFACE: &str = "tegmentum:cognition-decision/decision@0.1.0";

/// State variant — mirrors the WIT `state` shape.
#[derive(Debug, Clone)]
pub enum State {
    Text(String),
    Texts(Vec<String>),
    Json(String),
    Bytes(Vec<u8>),
}

/// One entry in the returned distribution.
#[derive(Debug, Clone)]
pub struct DistributionEntry {
    pub id: String,
    pub probability: f64,
}

/// One rung on a score scale (mirrors the WIT `score-level`).
#[derive(Debug, Clone)]
pub struct Rung {
    pub id: String,
    pub description: String,
}

pub struct ChoiceRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub instructions: String,
    pub candidates: Vec<(String, Option<String>)>,
}

#[derive(Debug, Clone)]
pub struct ChoiceOutcome {
    pub winner: String,
    pub distribution: Vec<DistributionEntry>,
    pub confidence: Option<f64>,
    pub inference_seconds: f64,
}

pub struct ScoreRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub instructions: String,
    pub rungs: Vec<Rung>,
}

#[derive(Debug, Clone)]
pub struct ScoreOutcome {
    pub expected_value: f64,
    pub distribution: Vec<DistributionEntry>,
    pub confidence: Option<f64>,
    pub inference_seconds: f64,
}

pub struct JudgeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub proposition: String,
}

#[derive(Debug, Clone)]
pub struct JudgeOutcome {
    pub p_true: f64,
    pub distribution: Vec<DistributionEntry>,
    pub confidence: Option<f64>,
    pub inference_seconds: f64,
}

#[derive(Debug, Clone)]
pub enum DecideOp {
    Choose {
        instructions: String,
        candidates: Vec<(String, Option<String>)>,
    },
    Score {
        instructions: String,
        rungs: Vec<Rung>,
    },
    Judge {
        proposition: String,
    },
    Evaluate {
        instructions: String,
        candidates: Vec<(String, Option<String>)>,
    },
}

#[derive(Debug, Clone)]
pub struct DecideSpec {
    pub key: String,
    pub op: DecideOp,
}

pub struct DecideRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub specs: Vec<DecideSpec>,
}

#[derive(Debug, Clone)]
pub enum DecideOutcome {
    Choose(ChoiceOutcome),
    Score(ScoreOutcome),
    Judge(JudgeOutcome),
    Evaluate {
        distribution: Vec<DistributionEntry>,
    },
}

#[derive(Debug, Clone)]
pub struct DecideResult {
    pub entries: Vec<(String, DecideOutcome)>,
    pub inference_seconds: f64,
}

/// Cached pre-compiled `CompiledComponent` + the runtime that
/// compiled it. `instantiate` builds a fresh `SyncInstance` per
/// `invoke_X_pre` call.
pub struct DecisionPre {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
}

// ── choose ─────────────────────────────────────────────────────

pub fn run_choose(req: &ChoiceRequest) -> Result<ChoiceOutcome> {
    let pre = make_pre(&req.component_wasm)?;
    invoke_choose_pre(&pre, req)
}

pub fn invoke_choose(req: &ChoiceRequest) -> Result<ChoiceOutcome> {
    invoke_choose_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_choose_pre(pre: &DecisionPre, req: &ChoiceRequest) -> Result<ChoiceOutcome> {
    let mut instance = instantiate(pre, &req.model_dir)?;
    let state_val = val_state(&req.state);
    let question_val = val_question(&req.instructions, &req.candidates);
    let t = Instant::now();
    let out = instance
        .call_export(
            &method_name("choose"),
            &[state_val, question_val],
        )
        .map_err(|e| anyhow!("call_export(choose): {e}"))?;
    let elapsed = t.elapsed();
    let inner = unwrap_result_ok(single_return(out, "choose")?, "choose")?;
    let (winner, dist, conf) = parse_choice_result(&inner)?;
    Ok(ChoiceOutcome {
        winner,
        distribution: dist,
        confidence: conf,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── score ──────────────────────────────────────────────────────

pub fn run_score(req: &ScoreRequest) -> Result<ScoreOutcome> {
    invoke_score_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_score(req: &ScoreRequest) -> Result<ScoreOutcome> {
    invoke_score_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_score_pre(pre: &DecisionPre, req: &ScoreRequest) -> Result<ScoreOutcome> {
    let mut instance = instantiate(pre, &req.model_dir)?;
    let state_val = val_state(&req.state);
    let rungs_val = Value::List(req.rungs.iter().map(val_rung).collect());
    let t = Instant::now();
    let out = instance
        .call_export(
            &method_name("score"),
            &[state_val, Value::String(req.instructions.clone()), rungs_val],
        )
        .map_err(|e| anyhow!("call_export(score): {e}"))?;
    let elapsed = t.elapsed();
    let inner = unwrap_result_ok(single_return(out, "score")?, "score")?;
    let (expected_value, dist, conf) = parse_score_result(&inner)?;
    Ok(ScoreOutcome {
        expected_value,
        distribution: dist,
        confidence: conf,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── judge ──────────────────────────────────────────────────────

pub fn run_judge(req: &JudgeRequest) -> Result<JudgeOutcome> {
    invoke_judge_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_judge(req: &JudgeRequest) -> Result<JudgeOutcome> {
    invoke_judge_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_judge_pre(pre: &DecisionPre, req: &JudgeRequest) -> Result<JudgeOutcome> {
    let mut instance = instantiate(pre, &req.model_dir)?;
    let state_val = val_state(&req.state);
    let t = Instant::now();
    let out = instance
        .call_export(
            &method_name("judge"),
            &[state_val, Value::String(req.proposition.clone())],
        )
        .map_err(|e| anyhow!("call_export(judge): {e}"))?;
    let elapsed = t.elapsed();
    let inner = unwrap_result_ok(single_return(out, "judge")?, "judge")?;
    let (p_true, dist, conf) = parse_judge_result(&inner)?;
    Ok(JudgeOutcome {
        p_true,
        distribution: dist,
        confidence: conf,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── decide (batch) ─────────────────────────────────────────────

pub fn run_decide(req: &DecideRequest) -> Result<DecideResult> {
    invoke_decide_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_decide(req: &DecideRequest) -> Result<DecideResult> {
    invoke_decide_pre(&make_pre(&req.component_wasm)?, req)
}

pub fn invoke_decide_pre(pre: &DecisionPre, req: &DecideRequest) -> Result<DecideResult> {
    let mut instance = instantiate(pre, &req.model_dir)?;
    let state_val = val_state(&req.state);
    let specs_val = Value::List(req.specs.iter().map(val_decision_spec).collect());
    let t = Instant::now();
    let out = instance
        .call_export(
            &method_name("decide"),
            &[state_val, specs_val],
        )
        .map_err(|e| anyhow!("call_export(decide): {e}"))?;
    let elapsed = t.elapsed();
    let inner = unwrap_result_ok(single_return(out, "decide")?, "decide")?;
    let entries = parse_decide_entries(&inner)?;
    Ok(DecideResult {
        entries,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── shared helpers ─────────────────────────────────────────────

pub fn make_pre(component_wasm: &PathBuf) -> Result<DecisionPre> {
    let bytes = std::fs::read(component_wasm)
        .with_context(|| format!("reading component {}", component_wasm.display()))?;
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(bytes),
                name: Some("decision-composed-llama".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;
    Ok(DecisionPre { runtime, component })
}

fn instantiate(
    pre: &DecisionPre,
    model_dir: &PathBuf,
) -> Result<wasmos_runtime_select::SelectedSyncInstance> {
    let imports = host::build_host_imports();
    let wasi = host::build_wasi(model_dir.clone());
    let ctx = ExecutionContext::new().with_wasi(wasi).with_host_imports(imports);
    pre.runtime
        .instantiate(&pre.component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))
}

// ── Val constructors ──────────────────────────────────────────

fn method_name(verb: &str) -> String {
    format!("{DECISION_IFACE}#{verb}")
}

fn val_state(state: &State) -> Value {
    let (disc, payload) = match state {
        State::Text(s) => ("text", Some(Box::new(Value::String(s.clone())))),
        State::Texts(ts) => (
            "texts",
            Some(Box::new(Value::List(
                ts.iter().map(|s| Value::String(s.clone())).collect(),
            ))),
        ),
        State::Json(j) => ("json", Some(Box::new(Value::String(j.clone())))),
        State::Bytes(b) => (
            "bytes",
            Some(Box::new(Value::List(b.iter().map(|&byte| Value::U8(byte)).collect()))),
        ),
    };
    Value::Variant {
        discriminant: disc.into(),
        payload,
    }
}

fn val_candidate(id: &str, description: &Option<String>) -> Value {
    let desc_val = description
        .as_ref()
        .map(|s| Box::new(Value::String(s.clone())));
    Value::Record(vec![
        ("id".into(), Value::String(id.into())),
        ("description".into(), Value::Option(desc_val)),
    ])
}

fn val_question(instructions: &str, candidates: &[(String, Option<String>)]) -> Value {
    Value::Record(vec![
        ("instructions".into(), Value::String(instructions.into())),
        (
            "candidates".into(),
            Value::List(candidates.iter().map(|(id, d)| val_candidate(id, d)).collect()),
        ),
    ])
}

fn val_rung(rung: &Rung) -> Value {
    Value::Record(vec![
        ("id".into(), Value::String(rung.id.clone())),
        ("description".into(), Value::String(rung.description.clone())),
    ])
}

fn val_decision_op(op: &DecideOp) -> Value {
    let (disc, payload): (&str, Option<Box<Value>>) = match op {
        DecideOp::Choose { instructions, candidates } => (
            "choose",
            Some(Box::new(val_question(instructions, candidates))),
        ),
        DecideOp::Score { instructions, rungs } => (
            "score",
            Some(Box::new(Value::Tuple(vec![
                Value::String(instructions.clone()),
                Value::List(rungs.iter().map(val_rung).collect()),
            ]))),
        ),
        DecideOp::Judge { proposition } => (
            "judge",
            Some(Box::new(Value::String(proposition.clone()))),
        ),
        DecideOp::Evaluate { instructions, candidates } => (
            "evaluate",
            Some(Box::new(val_question(instructions, candidates))),
        ),
    };
    Value::Variant {
        discriminant: disc.into(),
        payload,
    }
}

fn val_decision_spec(spec: &DecideSpec) -> Value {
    Value::Record(vec![
        ("key".into(), Value::String(spec.key.clone())),
        ("op".into(), val_decision_op(&spec.op)),
    ])
}

// ── Val extractors ────────────────────────────────────────────

fn single_return(mut vs: Vec<Value>, where_: &str) -> Result<Value> {
    if vs.len() != 1 {
        return Err(anyhow!("{where_}: expected 1 return, got {}", vs.len()));
    }
    Ok(vs.remove(0))
}

fn unwrap_result_ok(v: Value, where_: &str) -> Result<Value> {
    match v {
        Value::Result(Ok(Some(inner))) => Ok(*inner),
        Value::Result(Ok(None)) => {
            Err(anyhow!("{where_}: result<ok=()> returned ok but harness expected a payload"))
        }
        Value::Result(Err(Some(err))) => {
            Err(anyhow!("{where_}: wit error variant: {err:?}"))
        }
        Value::Result(Err(None)) => Err(anyhow!("{where_}: wit error (payload-less)")),
        other => Err(anyhow!("{where_}: expected Value::Result, got {other:?}")),
    }
}

fn as_record<'a>(v: &'a Value, where_: &str) -> Result<&'a Vec<(String, Value)>> {
    match v {
        Value::Record(fields) => Ok(fields),
        other => Err(anyhow!("{where_}: expected Value::Record, got {other:?}")),
    }
}

fn get_field<'a>(fields: &'a [(String, Value)], name: &str, where_: &str) -> Result<&'a Value> {
    fields
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
        .ok_or_else(|| anyhow!("{where_}: missing field `{name}`"))
}

fn as_string(v: &Value, where_: &str) -> Result<String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        other => Err(anyhow!("{where_}: expected Value::String, got {other:?}")),
    }
}

fn as_f64(v: &Value, where_: &str) -> Result<f64> {
    match v {
        Value::F64(f) => Ok(*f),
        other => Err(anyhow!("{where_}: expected Value::F64, got {other:?}")),
    }
}

fn as_option_f64(v: &Value, where_: &str) -> Result<Option<f64>> {
    match v {
        Value::Option(None) => Ok(None),
        Value::Option(Some(inner)) => Ok(Some(as_f64(inner, where_)?)),
        other => Err(anyhow!("{where_}: expected Value::Option(f64), got {other:?}")),
    }
}

fn as_distribution(v: &Value, where_: &str) -> Result<Vec<DistributionEntry>> {
    match v {
        Value::List(items) => items
            .iter()
            .map(|item| {
                let fields = as_record(item, where_)?;
                let id = as_string(get_field(fields, "id", where_)?, where_)?;
                let probability = as_f64(get_field(fields, "probability", where_)?, where_)?;
                Ok(DistributionEntry { id, probability })
            })
            .collect(),
        other => Err(anyhow!("{where_}: expected Value::List, got {other:?}")),
    }
}

fn parse_choice_result(v: &Value) -> Result<(String, Vec<DistributionEntry>, Option<f64>)> {
    let fields = as_record(v, "choice-result")?;
    let winner = as_string(get_field(fields, "winner", "choice-result")?, "choice-result")?;
    let distribution = as_distribution(
        get_field(fields, "distribution", "choice-result")?,
        "choice-result",
    )?;
    let confidence =
        as_option_f64(get_field(fields, "confidence", "choice-result")?, "choice-result")?;
    Ok((winner, distribution, confidence))
}

fn parse_score_result(v: &Value) -> Result<(f64, Vec<DistributionEntry>, Option<f64>)> {
    let fields = as_record(v, "score-result")?;
    let expected_value = as_f64(get_field(fields, "expected-value", "score-result")?, "score-result")?;
    let distribution = as_distribution(
        get_field(fields, "distribution", "score-result")?,
        "score-result",
    )?;
    let confidence =
        as_option_f64(get_field(fields, "confidence", "score-result")?, "score-result")?;
    Ok((expected_value, distribution, confidence))
}

fn parse_judge_result(v: &Value) -> Result<(f64, Vec<DistributionEntry>, Option<f64>)> {
    let fields = as_record(v, "judge-result")?;
    let p_true = as_f64(get_field(fields, "p-true", "judge-result")?, "judge-result")?;
    let distribution = as_distribution(
        get_field(fields, "distribution", "judge-result")?,
        "judge-result",
    )?;
    let confidence =
        as_option_f64(get_field(fields, "confidence", "judge-result")?, "judge-result")?;
    Ok((p_true, distribution, confidence))
}

fn parse_decide_entries(v: &Value) -> Result<Vec<(String, DecideOutcome)>> {
    let items = match v {
        Value::List(items) => items,
        other => return Err(anyhow!("decide: expected Value::List, got {other:?}")),
    };
    items
        .iter()
        .map(|item| {
            let fields = as_record(item, "decide-entry")?;
            let key = as_string(get_field(fields, "key", "decide-entry")?, "decide-entry")?;
            let outcome_val = get_field(fields, "outcome", "decide-entry")?;
            let outcome = parse_decide_outcome(outcome_val)?;
            Ok((key, outcome))
        })
        .collect()
}

fn parse_decide_outcome(v: &Value) -> Result<DecideOutcome> {
    let (disc, payload) = match v {
        Value::Variant { discriminant, payload } => (discriminant.as_str(), payload),
        other => return Err(anyhow!("decide-outcome: expected Value::Variant, got {other:?}")),
    };
    let payload = payload
        .as_deref()
        .ok_or_else(|| anyhow!("decide-outcome: variant {disc} missing payload"))?;
    Ok(match disc {
        "choose" => {
            let (winner, distribution, confidence) = parse_choice_result(payload)?;
            DecideOutcome::Choose(ChoiceOutcome {
                winner,
                distribution,
                confidence,
                inference_seconds: 0.0,
            })
        }
        "score" => {
            let (expected_value, distribution, confidence) = parse_score_result(payload)?;
            DecideOutcome::Score(ScoreOutcome {
                expected_value,
                distribution,
                confidence,
                inference_seconds: 0.0,
            })
        }
        "judge" => {
            let (p_true, distribution, confidence) = parse_judge_result(payload)?;
            DecideOutcome::Judge(JudgeOutcome {
                p_true,
                distribution,
                confidence,
                inference_seconds: 0.0,
            })
        }
        "evaluate" => DecideOutcome::Evaluate {
            distribution: as_distribution(payload, "evaluate")?,
        },
        other => return Err(anyhow!("decide-outcome: unknown variant {other}")),
    })
}
