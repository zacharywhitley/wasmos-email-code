// Phase 4 wasmos-linked embedder for `dist/decision-llama.wasm`.
//
// Loads the composed decision-guest-llama artifact (produced by
// `cargo build -p cognition-decision-guest --features
// real-backend --target wasm32-wasip2 --release` + a wasmos
// compose step), wires
// `cognition-llama-runtime-host::add_llama_runtime_to_linker`
// into the linker, and dispatches the four decision ops
// (evaluate / choose / score / judge) plus batch `decide` to
// the guest.
//
// The guest's real-backend lane self-loads a GGUF from
// `${MODEL_PATH:-/models/llm/model.gguf}` — the preopen we
// mount at `/models` decides which model responds.  Same
// contract `cognition-text-generation-component-llama` uses.

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

use host::exports::tegmentum::cognition_decision::decision as wit;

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

/// One evaluate-shape request the runner accepts.  Maps to
/// the WIT `evaluate` / `choose` verbs.
pub struct ChoiceRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub instructions: String,
    /// (id, optional description) tuples.  Runner builds a
    /// `wit::Question` internally.
    pub candidates: Vec<(String, Option<String>)>,
}

/// Runner-side echo of the WIT `choice-result`.
#[derive(Debug, Clone)]
pub struct ChoiceOutcome {
    pub winner: String,
    pub distribution: Vec<DistributionEntry>,
    pub confidence: Option<f64>,
    pub inference_seconds: f64,
}

/// Score request — instructions + ordered rungs.
pub struct ScoreRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub instructions: String,
    pub rungs: Vec<Rung>,
}

/// Runner-side echo of the WIT `score-result`.
#[derive(Debug, Clone)]
pub struct ScoreOutcome {
    pub expected_value: f64,
    pub distribution: Vec<DistributionEntry>,
    pub confidence: Option<f64>,
    pub inference_seconds: f64,
}

/// Judge request — proposition over a `{false, true}`
/// implicit candidate set.
pub struct JudgeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub proposition: String,
}

/// Runner-side echo of the WIT `judge-result`.
#[derive(Debug, Clone)]
pub struct JudgeOutcome {
    pub p_true: f64,
    pub distribution: Vec<DistributionEntry>,
    pub confidence: Option<f64>,
    pub inference_seconds: f64,
}

/// One entry in a batch request (mirrors WIT `decision-spec`).
///
/// Op-kind decides which projection the guest runs — the
/// `Question` / `(instructions, rungs)` / `proposition`
/// payload lives inside the variant.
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

/// One entry in a batch — caller-supplied key + op.
#[derive(Debug, Clone)]
pub struct DecideSpec {
    pub key: String,
    pub op: DecideOp,
}

/// Batch request — one shared state, N specs.
pub struct DecideRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub state: State,
    pub specs: Vec<DecideSpec>,
}

/// Per-spec outcome — variants echo the four op-kinds.
#[derive(Debug, Clone)]
pub enum DecideOutcome {
    Choose(ChoiceOutcome),
    Score(ScoreOutcome),
    Judge(JudgeOutcome),
    Evaluate {
        distribution: Vec<DistributionEntry>,
    },
}

/// Batch result — one entry per input spec, plus total time.
#[derive(Debug, Clone)]
pub struct DecideResult {
    pub entries: Vec<(String, DecideOutcome)>,
    pub inference_seconds: f64,
}

/// End-to-end helper — load the wasm, wire the linker, and
/// run `choose` against the guest.  Callers that want to reuse
/// the parsed Component across many calls should invoke
/// [`invoke_choose`] directly.
pub fn run_choose(req: &ChoiceRequest) -> Result<ChoiceOutcome> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_choose(&engine, &component, req)
}

pub fn invoke_choose(
    engine: &Engine,
    component: &Component,
    req: &ChoiceRequest,
) -> Result<ChoiceOutcome> {
    invoke_choose_pre(engine, &make_pre(engine, component)?, req)
}

pub fn invoke_choose_pre(
    engine: &Engine,
    pre: &host::DecisionComposedLlamaPre<host::HostState>,
    req: &ChoiceRequest,
) -> Result<ChoiceOutcome> {
    let mut store = new_store(engine, req.model_dir.clone());

    let guest = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate decision-composed-llama under wasmos-runtime")?;

    let decision = guest.tegmentum_cognition_decision_decision();

    let wit_state = state_to_wit(&req.state);
    let wit_question = wit::Question {
        instructions: req.instructions.clone(),
        candidates: req
            .candidates
            .iter()
            .map(|(id, desc)| wit::Candidate {
                id: id.clone(),
                description: desc.clone(),
            })
            .collect(),
    };

    let t = Instant::now();
    let result = block_on(async {
        decision.call_choose(&mut store, &wit_state, &wit_question).await
    })
    .map_err(anyhow::Error::from)
    .context("guest.decision.call_choose")?;
    let elapsed = t.elapsed();

    let choice = result
        .map_err(|e| anyhow::anyhow!("guest returned decision-error: {e:?}"))?;
    Ok(ChoiceOutcome {
        winner: choice.winner,
        distribution: wit_dist_to_out(choice.distribution),
        confidence: choice.confidence,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── score ──────────────────────────────────────────────────────

pub fn run_score(req: &ScoreRequest) -> Result<ScoreOutcome> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_score(&engine, &component, req)
}

pub fn invoke_score(
    engine: &Engine,
    component: &Component,
    req: &ScoreRequest,
) -> Result<ScoreOutcome> {
    invoke_score_pre(engine, &make_pre(engine, component)?, req)
}

pub fn invoke_score_pre(
    engine: &Engine,
    pre: &host::DecisionComposedLlamaPre<host::HostState>,
    req: &ScoreRequest,
) -> Result<ScoreOutcome> {
    let mut store = new_store(engine, req.model_dir.clone());
    let guest = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate decision-composed-llama under wasmos-runtime")?;
    let decision = guest.tegmentum_cognition_decision_decision();

    let wit_state = state_to_wit(&req.state);
    let wit_rungs: Vec<wit::ScoreLevel> = req
        .rungs
        .iter()
        .map(|r| wit::ScoreLevel {
            id: r.id.clone(),
            description: r.description.clone(),
        })
        .collect();

    let t = Instant::now();
    let result = block_on(async {
        decision
            .call_score(&mut store, &wit_state, &req.instructions, &wit_rungs)
            .await
    })
    .map_err(anyhow::Error::from)
    .context("guest.decision.call_score")?;
    let elapsed = t.elapsed();

    let score = result.map_err(|e| anyhow::anyhow!("guest returned decision-error: {e:?}"))?;
    Ok(ScoreOutcome {
        expected_value: score.expected_value,
        distribution: wit_dist_to_out(score.distribution),
        confidence: score.confidence,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── judge ──────────────────────────────────────────────────────

pub fn run_judge(req: &JudgeRequest) -> Result<JudgeOutcome> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_judge(&engine, &component, req)
}

pub fn invoke_judge(
    engine: &Engine,
    component: &Component,
    req: &JudgeRequest,
) -> Result<JudgeOutcome> {
    invoke_judge_pre(engine, &make_pre(engine, component)?, req)
}

pub fn invoke_judge_pre(
    engine: &Engine,
    pre: &host::DecisionComposedLlamaPre<host::HostState>,
    req: &JudgeRequest,
) -> Result<JudgeOutcome> {
    let mut store = new_store(engine, req.model_dir.clone());
    let guest = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate decision-composed-llama under wasmos-runtime")?;
    let decision = guest.tegmentum_cognition_decision_decision();

    let wit_state = state_to_wit(&req.state);

    let t = Instant::now();
    let result = block_on(async {
        decision.call_judge(&mut store, &wit_state, &req.proposition).await
    })
    .map_err(anyhow::Error::from)
    .context("guest.decision.call_judge")?;
    let elapsed = t.elapsed();

    let judge = result.map_err(|e| anyhow::anyhow!("guest returned decision-error: {e:?}"))?;
    Ok(JudgeOutcome {
        p_true: judge.p_true,
        distribution: wit_dist_to_out(judge.distribution),
        confidence: judge.confidence,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── decide (batch) ─────────────────────────────────────────────

pub fn run_decide(req: &DecideRequest) -> Result<DecideResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_decide(&engine, &component, req)
}

pub fn invoke_decide(
    engine: &Engine,
    component: &Component,
    req: &DecideRequest,
) -> Result<DecideResult> {
    invoke_decide_pre(engine, &make_pre(engine, component)?, req)
}

pub fn invoke_decide_pre(
    engine: &Engine,
    pre: &host::DecisionComposedLlamaPre<host::HostState>,
    req: &DecideRequest,
) -> Result<DecideResult> {
    let mut store = new_store(engine, req.model_dir.clone());
    let guest = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate decision-composed-llama under wasmos-runtime")?;
    let decision = guest.tegmentum_cognition_decision_decision();

    let wit_state = state_to_wit(&req.state);
    let wit_specs: Vec<wit::DecisionSpec> = req
        .specs
        .iter()
        .map(|s| wit::DecisionSpec {
            key: s.key.clone(),
            op: decide_op_to_wit(&s.op),
        })
        .collect();

    let t = Instant::now();
    let result = block_on(async {
        decision.call_decide(&mut store, &wit_state, &wit_specs).await
    })
    .map_err(anyhow::Error::from)
    .context("guest.decision.call_decide")?;
    let elapsed = t.elapsed();

    let entries = result.map_err(|e| anyhow::anyhow!("guest returned decision-error: {e:?}"))?;
    let entries: Vec<(String, DecideOutcome)> = entries
        .into_iter()
        .map(|e| {
            let outcome = match e.outcome {
                wit::DecisionOutcome::Choose(c) => DecideOutcome::Choose(ChoiceOutcome {
                    winner: c.winner,
                    distribution: wit_dist_to_out(c.distribution),
                    confidence: c.confidence,
                    inference_seconds: 0.0,
                }),
                wit::DecisionOutcome::Score(s) => DecideOutcome::Score(ScoreOutcome {
                    expected_value: s.expected_value,
                    distribution: wit_dist_to_out(s.distribution),
                    confidence: s.confidence,
                    inference_seconds: 0.0,
                }),
                wit::DecisionOutcome::Judge(j) => DecideOutcome::Judge(JudgeOutcome {
                    p_true: j.p_true,
                    distribution: wit_dist_to_out(j.distribution),
                    confidence: j.confidence,
                    inference_seconds: 0.0,
                }),
                wit::DecisionOutcome::Evaluate(d) => DecideOutcome::Evaluate {
                    distribution: wit_dist_to_out(d),
                },
            };
            (e.key, outcome)
        })
        .collect();

    Ok(DecideResult {
        entries,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

// ── shared helpers ─────────────────────────────────────────────

/// Build a linker + register every host satisfier + turn the
/// component into a `Pre`.  Shared by every `invoke_*` entry
/// point so linker registration lives in exactly one place.
fn make_pre(
    engine: &Engine,
    component: &Component,
) -> Result<host::DecisionComposedLlamaPre<host::HostState>> {
    let mut linker = wasmtime::component::Linker::<host::HostState>::new(engine);
    host::add_to_linker_composed(engine, component, &mut linker)?;
    host::DecisionComposedLlamaPre::new(
        linker
            .instantiate_pre(component)
            .map_err(anyhow::Error::from)?,
    )
    .map_err(anyhow::Error::from)
}

fn new_store(engine: &Engine, model_dir: PathBuf) -> Store<host::HostState> {
    let state = host::HostState::new_composed(model_dir);
    let mut store = Store::new(engine, state);
    // Default hostcall fuel is 128 MiB; a ≥128MB GGUF trips
    // "too much data is being copied between the host and the
    // guest" when the guest reads the model file. Same fix
    // pattern as wasi-nn native lanes' 1 GiB bump.
    store.set_hostcall_fuel(1 << 30);
    store
}

fn state_to_wit(state: &State) -> wit::State {
    match state {
        State::Text(t) => wit::State::Text(t.clone()),
        State::Texts(ts) => wit::State::Texts(ts.clone()),
        State::Json(j) => wit::State::Json(j.clone()),
        State::Bytes(b) => wit::State::Bytes(b.clone()),
    }
}

fn wit_dist_to_out(dist: Vec<wit::DistributionEntry>) -> Vec<DistributionEntry> {
    dist.into_iter()
        .map(|e| DistributionEntry {
            id: e.id,
            probability: e.probability,
        })
        .collect()
}

fn decide_op_to_wit(op: &DecideOp) -> wit::DecisionOp {
    match op {
        DecideOp::Choose { instructions, candidates } => {
            wit::DecisionOp::Choose(wit::Question {
                instructions: instructions.clone(),
                candidates: candidates
                    .iter()
                    .map(|(id, desc)| wit::Candidate {
                        id: id.clone(),
                        description: desc.clone(),
                    })
                    .collect(),
            })
        }
        DecideOp::Score { instructions, rungs } => wit::DecisionOp::Score((
            instructions.clone(),
            rungs
                .iter()
                .map(|r| wit::ScoreLevel {
                    id: r.id.clone(),
                    description: r.description.clone(),
                })
                .collect(),
        )),
        DecideOp::Judge { proposition } => wit::DecisionOp::Judge(proposition.clone()),
        DecideOp::Evaluate { instructions, candidates } => {
            wit::DecisionOp::Evaluate(wit::Question {
                instructions: instructions.clone(),
                candidates: candidates
                    .iter()
                    .map(|(id, desc)| wit::Candidate {
                        id: id.clone(),
                        description: desc.clone(),
                    })
                    .collect(),
            })
        }
    }
}

pub fn build_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.wasm_gc(true);
    Engine::new(&cfg).map_err(anyhow::Error::from)
}

fn block_on<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime for block_on");
    rt.block_on(fut)
}
