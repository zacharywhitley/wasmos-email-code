//! Load the ACTUAL composed artifact
//! `dist/vela2-decider.composed.wasm` (vela2-component plugged
//! with `inference-provider-ort` via `wac plug`) under wasmtime
//! 48, satisfy its imports with:
//!
//!   * `host:onnx-runtime/runtime@0.1.0` → the real ORT
//!     satisfier from `wasmos-host-primitives-w48::onnx`.
//!   * `tegmentum:tokenizer/tokenizer-source@0.1.0` → real
//!     `tokenizers::Tokenizer` on the shipped `tokenizer.json`.
//!
//! Runs real-model inference end-to-end through the composed
//! wasip2 pipeline the plan's Item E specified.
//!
//! Prerequisites:
//!
//!     cargo build --target wasm32-wasip2 --release \
//!         -p vela2-component -p inference-provider-ort
//!     mkdir -p dist && wac plug \
//!         --plug target/wasm32-wasip2/release/inference_provider_ort.wasm \
//!         target/wasm32-wasip2/release/vela2_component.wasm \
//!         -o dist/vela2-decider.composed.wasm
//!     bash crates/vela2-component/scripts/fetch_model.sh
//!     ./scripts/native-build.sh test \
//!         -p vela2-composed-host --test composed_wasmtime

use std::path::PathBuf;
use std::str::FromStr;

use tokenizers::Tokenizer;
use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmos_host_primitives_w48::onnx as ort_sat;
use std::sync::Arc;

const COMPOSED_PATH: &str = "../../dist/vela2-decider.composed.wasm";
const MODEL_ENV: &str = "VELA2_MODEL_DIR";
const DEFAULT_MODEL: &str = "~/git/cognition-models/vela-2.0-0.3b";

mod bindings {
    // Session-1 ONNX slice (2026-10-11): `with:` for onnx dropped;
    // onnx import satisfied via bridge pattern below.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "vela2-decider-composed",
        with: {
            "tegmentum:tokenizer/tokenizer-source@0.1.0.tokenizer-handle":
                super::TokenizerHandle,
        },
        imports: { default: trappable },
    });
}

use bindings::Vela2DeciderComposed;
use bindings::exports::tegmentum::ai::vela2_decide::{
    Vela2Label, Vela2State, Vela2BatchQuestion, Vela2BatchAnswer,
    Vela2QuestionKind,
};
use bindings::tegmentum::tokenizer::tokenizer_source::{
    Host as TsHost, HostTokenizerHandle, Encoding, Range as WitRange,
    TokenizerError, Capabilities,
};

pub struct TokenizerHandle { inner: Tokenizer }

pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    ort_table: ResourceTable,
    model_dir: PathBuf,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

// ── host:onnx-runtime satisfier wiring ──────────────────────

/// Minimum glue the wasmos-host-primitives-w48 ORT satisfier
/// needs: a getter for the `ResourceTable` holding `OrtSession`
/// handles.  The satisfier's `add_onnx_runtime_to_linker` takes
/// a `&mut ResourceTable` getter + a model dir and installs the
/// imports onto the linker.
impl TsHost for HostState {}

impl HostTokenizerHandle for HostState {
    fn from_json(&mut self, json: String)
        -> wasmtime::Result<Result<Resource<TokenizerHandle>, TokenizerError>>
    {
        match Tokenizer::from_str(&json) {
            Ok(t) => {
                let r = self.table.push(TokenizerHandle { inner: t })?;
                Ok(Ok(r))
            }
            Err(e) => Ok(Err(TokenizerError::Other(format!("from_json: {}", e)))),
        }
    }

    fn from_bytes(&mut self, bytes: Vec<u8>)
        -> wasmtime::Result<Result<Resource<TokenizerHandle>, TokenizerError>>
    {
        match Tokenizer::from_bytes(&bytes) {
            Ok(t) => {
                let r = self.table.push(TokenizerHandle { inner: t })?;
                Ok(Ok(r))
            }
            Err(e) => Ok(Err(TokenizerError::Other(format!("from_bytes: {}", e)))),
        }
    }

    fn get_capabilities(&mut self, _h: Resource<TokenizerHandle>) -> wasmtime::Result<Capabilities> {
        Ok(Capabilities {
            model_type: "bpe".into(), variant_id: "vela2".into(),
            version: "0.1.0".into(), vocab_size: 256_008,
            has_byte_fallback: false, has_special_tokens: true,
        })
    }

    fn encode(&mut self, h: Resource<TokenizerHandle>, text: String)
        -> wasmtime::Result<Result<Encoding, TokenizerError>>
    {
        let th = self.table.get(&h)?;
        match th.inner.encode(text, false) {
            Ok(enc) => {
                let ids: Vec<u32> = enc.get_ids().to_vec();
                let offsets: Vec<WitRange> = enc.get_offsets().iter()
                    .map(|&(s, e)| WitRange { start: s as u32, end: e as u32 })
                    .collect();
                let n = ids.len();
                Ok(Ok(Encoding {
                    ids, offsets,
                    special_mask: vec![false; n], type_ids: vec![0; n],
                    attention_mask: enc.get_attention_mask().iter().map(|&m| m != 0).collect(),
                }))
            }
            Err(e) => Ok(Err(TokenizerError::Other(format!("encode: {}", e)))),
        }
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

fn composed_path() -> Option<PathBuf> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = PathBuf::from(manifest).join(COMPOSED_PATH);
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

struct LinkerDataT;
impl wasmtime::component::HasData for LinkerDataT {
    type Data<'a> = &'a mut HostState;
}


fn label(k: &str, d: &str) -> Vela2Label {
    Vela2Label { key: k.into(), description: d.into() }
}

fn instantiate() -> Option<(Store<HostState>, Vela2DeciderComposed)> {
    let composed = composed_path()?;
    let model = model_dir()?;
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg).expect("engine");
    let component = Component::from_file(&engine, &composed).expect("component load");
    // Stage the model bundle at /models/vela2-decide inside the
    // guest's WASI fs so the ORT provider's `graph::load` sees
    // the standard bundle layout (model.onnx + tokenizer.json +
    // calibration.json).
    let stage = std::path::Path::new("/tmp/vela2-stage");
    if !stage.join("model.onnx").exists() {
        eprintln!("skip: /tmp/vela2-stage missing — run the staging \
                   step: `mkdir -p /tmp/vela2-stage && \
                   ln -sf ~/git/cognition-models/vela-2.0-0.3b/onnx/model_fp16.onnx \
                   /tmp/vela2-stage/model.onnx && \
                   ln -sf ~/git/cognition-models/vela-2.0-0.3b/tokenizer.json \
                   /tmp/vela2-stage/tokenizer.json && \
                   ln -sf ~/git/cognition-models/vela-2.0-0.3b/calibration.json \
                   /tmp/vela2-stage/calibration.json`");
        return None;
    }
    let mut builder = WasiCtxBuilder::new();
    builder.inherit_stdio()
        .preopened_dir(stage, "/models/vela2-decide", FsPerms::ReadOnly)
        .expect("preopen staged model dir");
    let wasi = builder.build();
    let state = HostState {
        wasi, table: ResourceTable::new(),
        ort_table: ResourceTable::new(),
        model_dir: model,
    };
    let mut store = Store::new(&engine, state);
    // Model is 623 MB; default 128 MiB hostcall fuel traps during
    // the ORT provider's graph::load.  Bump to 2 GiB.
    store.set_hostcall_fuel(2 * 1024 * 1024 * 1024);
    let mut linker = Linker::<HostState>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi");
    {
        // Session-1 ONNX slice: install `HostOrtRuntime` via bridge.
        let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
            Arc::new(ort_sat::HostOrtRuntime::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            &engine,
            &mut linker,
            &component,
            ort_sat::INTERFACE_NAME,
            handler,
        )
        .expect("ort satisfier via bridge");
    }
    bindings::tegmentum::tokenizer::tokenizer_source::add_to_linker::<_, LinkerDataT>(
        &mut linker, |s| s).expect("tokenizer");
    let b = Vela2DeciderComposed::instantiate(&mut store, &component, &linker)
        .expect("instantiate");
    Some((store, b))
}

// ─── Tests ────────────────────────────────────────────────────────

#[test]
fn composed_artifact_choice_runs_through_real_ort_satisfier() {
    let Some((mut store, b)) = instantiate() else {
        eprintln!("skip: composed wasm or model not present (run \
                   `wac plug --plug \
                   target/wasm32-wasip2/release/inference_provider_ort.wasm \
                   target/wasm32-wasip2/release/vela2_component.wasm \
                   -o dist/vela2-decider.composed.wasm`)");
        return;
    };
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
        "composed artifact + real ORT must pick 'math' for a derivative question; got {:?}",
        r);
    let sum: f32 = r.probabilities.iter().map(|(_, p)| p).sum();
    assert!((sum - 1.0).abs() < 1e-4, "probs sum = {}, should ≈ 1.0", sum);
}

#[test]
fn composed_artifact_batch_runs_end_to_end() {
    let Some((mut store, b)) = instantiate() else {
        eprintln!("skip: composed wasm or model not present"); return;
    };
    let state = Vela2State {
        request: Some("Please schedule a check-up for my grandmother next Tuesday.".into()),
        context: None, answer: None,
    };
    let choice_labels = vec![
        label("health", "medicine, clinical practice, nutrition, ageing or sexual health"),
        label("math",   "arithmetic, algebra, geometry, statistics or other mathematics"),
        label("other",  "a subject that fits none of the listed areas"),
    ];
    let qs = vec![
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Choice,
            instructions: "Which subject area is this request about?".into(),
            over: "request".into(), labels: choice_labels,
            threshold: None, temperature: None,
        },
        Vela2BatchQuestion {
            kind: Vela2QuestionKind::Noul,
            instructions: "Does this request contain personal information?".into(),
            over: "request".into(), labels: vec![],
            threshold: None, temperature: None,
        },
    ];
    let answers = b.tegmentum_ai_vela2_decide()
        .call_batch(&mut store, &state, &qs)
        .expect("call ok").expect("vela2 ok");
    assert_eq!(answers.len(), 2);
    match &answers[0] {
        Vela2BatchAnswer::Choice(r) => assert_eq!(r.choice, "health"),
        other => panic!("expected Choice, got {:?}", other),
    }
    match &answers[1] {
        Vela2BatchAnswer::Noul(_) => {}
        other => panic!("expected Noul, got {:?}", other),
    }
}

#[test]
fn composed_artifact_drift_bench_runs_through_wasip2_ort() {
    // Full-pipeline drift bench: load the ACTUAL composed artifact
    // (vela2-component plugged with inference-provider-ort via
    // `wac plug`), satisfy its `host:onnx-runtime` + tokenizer-source
    // imports with real backends, run a 6-fixture drift bench
    // through the wasip2 ABI, assert measured drift within bounds.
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
        let Some((mut store, b)) = instantiate() else {
            eprintln!("skip: composed wasm or model not present"); return;
        };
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
    let n_choice = choice_drifts.len();
    let n_noul   = noul_drifts.len();
    let n_score  = score_drifts.len();
    let (c_p50, c_p95, c_max) = summarize(&mut choice_drifts);
    let (n_p50, n_p95, n_max) = summarize(&mut noul_drifts);
    let (s_p50, s_p95, s_max) = summarize(&mut score_drifts);
    eprintln!("composed+ORT drift: choice P50={} P95={} max={}", c_p50, c_p95, c_max);
    eprintln!("composed+ORT drift: noul   P50={} P95={} max={}", n_p50, n_p95, n_max);
    eprintln!("composed+ORT drift: score  P50={} P95={} max={}", s_p50, s_p95, s_max);

    // Write the measurements out as a committed report artifact,
    // parallel to `drift-report.json` (which came from the
    // Python side).  The two reports should agree within the
    // ORT fp16 nondeterminism window.
    let report = serde_json::json!({
        "schema":    "vela2-drift-report-composed-wasip2@v1",
        "pipeline":  "vela2_component.wasm + wac plug inference-provider-ort \
                     + wasmtime + wasmos-host-primitives-w48::onnx + tokenizers",
        "composed_artifact": "dist/vela2-decider.composed.wasm",
        "fixtures":  6,
        "choice":    {"p50": c_p50, "p95": c_p95, "max": c_max, "cells": n_choice},
        "noul":      {"p50": n_p50, "p95": n_p95, "max": n_max, "cells": n_noul},
        "score":     {"p50": s_p50, "p95": s_p95, "max": s_max, "cells": n_score},
    });
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("drift-report-composed-wasip2.json");
    std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap() + "\n")
        .expect("write report");
    eprintln!("wrote {}", out.display());

    assert!(c_p50 <= 0.05, "choice P50 drift {} > 5%", c_p50);
    assert!(n_p50 <= 0.20, "noul P50 drift {} > 20%", n_p50);
    assert!(s_p50 <= 0.25, "score P50 drift {} > 25%", s_p50);
}
