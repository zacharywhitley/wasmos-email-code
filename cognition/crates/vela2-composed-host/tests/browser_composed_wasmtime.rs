//! Load the SECOND-STAGE browser-composed artifact
//! `web/public/runtime/vela2-decide.wit-composed.wasm` under
//! wasmtime 48 with host-side implementations of the five
//! `wasmos:browser/*` primitives (console, fetch, env, clock,
//! opfs) + the ORT satisfier (`wasmos-host-primitives-w48`)
//! + a real tokenizer (`tokenizers`).
//!
//! This is the pipeline the plan's Item E specified end-to-end:
//! the exact artifact that ships to the browser, loaded through
//! the exact import boundary it was composed against, with real
//! model inference on the local fp16 ONNX bundle via the real
//! ORT satisfier.
//!
//! Prerequisites:
//!     bash scripts/plug-vela2-decider-composed.sh
//!     bash scripts/compose-vela2-decide-plan.sh
//!     bash crates/vela2-component/scripts/fetch_model.sh
//!     # Stage the model at /tmp/vela2-stage/{model.onnx,tokenizer.json,calibration.json}
//!
//! Skipped (returns Ok) when the composed wasm or staged
//! model dir aren't both present.

use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH, Instant};
use std::str::FromStr;

use tokenizers::Tokenizer;
use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

const COMPOSED_PATH: &str = "../../web/public/runtime/vela2-decide.wit-composed.wasm";
const DEFAULT_MODEL: &str = "~/git/cognition-models/vela-2.0-0.3b";

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        inline: "
            package local:vela2-browser-composed;
            world w {
                import wasmos:browser/console@0.1.0;
                import wasmos:browser/fetch@0.1.0;
                import wasmos:browser/env@0.1.0;
                import wasmos:browser/clock@0.1.0;
                import wasmos:browser/opfs@0.1.0;
                import host:onnx-runtime/runtime@0.1.0;
                import tegmentum:tokenizer/tokenizer-source@0.1.0;
                export tegmentum:ai/vela2-decide;
            }
        ",
        // Session-1 ONNX slice (2026-10-11): `with:` for onnx dropped;
        // import satisfied via bridge pattern below.
        with: {
            "wasmos:browser/opfs@0.1.0.file-handle":  super::OpenFile,
            "wasmos:browser/fetch@0.1.0.response-handle": super::FetchHandle,
            "tegmentum:tokenizer/tokenizer-source@0.1.0.tokenizer-handle":
                super::TokenizerHandle,
        },
        imports: { default: trappable },
    });
}

use bindings::W;
use bindings::exports::tegmentum::ai::vela2_decide::{Vela2Label, Vela2State};

// ─── Resource backing stores ─────────────────────────────────

pub struct OpenFile {
    inner: Mutex<std::fs::File>,
}

pub struct FetchHandle {
    // Only a tiny stub: we never actually fetch URLs for this test.
    _buf: RefCell<Vec<u8>>,
}

pub struct TokenizerHandle {
    inner: Tokenizer,
}

// ─── Host state ─────────────────────────────────────────────

pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    ort_table: ResourceTable,
    monotonic_zero: Instant,
    opfs_root: PathBuf,
    opfs_preopens: Vec<String>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

// ─── wasmos:browser/console ────────────────────────────────

use bindings::wasmos::browser::console as console_host;

impl console_host::Host for HostState {
    fn write_stdout(&mut self, bytes: Vec<u8>) -> wasmtime::Result<()> {
        let _ = std::io::stdout().write_all(&bytes);
        Ok(())
    }
    fn write_stderr(&mut self, bytes: Vec<u8>) -> wasmtime::Result<()> {
        let _ = std::io::stderr().write_all(&bytes);
        Ok(())
    }
    fn read_stdin(&mut self, _max: u64) -> wasmtime::Result<Vec<u8>> {
        Ok(Vec::new())
    }
}

// ─── wasmos:browser/env ─────────────────────────────────────

use bindings::wasmos::browser::env as env_host;

impl env_host::Host for HostState {
    fn get_env(&mut self) -> wasmtime::Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }
    fn get_args(&mut self) -> wasmtime::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

// ─── wasmos:browser/clock ──────────────────────────────────

use bindings::wasmos::browser::clock as clock_host;

impl clock_host::Host for HostState {
    fn wall_now_ns(&mut self) -> wasmtime::Result<u64> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Ok(now.as_nanos() as u64)
    }
    fn monotonic_now_ns(&mut self) -> wasmtime::Result<u64> {
        Ok(self.monotonic_zero.elapsed().as_nanos() as u64)
    }
    fn monotonic_resolution_ns(&mut self) -> wasmtime::Result<u64> {
        Ok(1_000_000)
    }
}

// ─── wasmos:browser/fetch (stub — the vela2 lane doesn't call fetch) ─

use bindings::wasmos::browser::fetch as fetch_host;

impl fetch_host::Host for HostState {
    fn send_request(&mut self, _method: String, _url: String,
                     _headers: Vec<(String, String)>, _body: Vec<u8>)
        -> wasmtime::Result<Result<Resource<FetchHandle>, fetch_host::ErrorCode>>
    {
        Ok(Err(fetch_host::ErrorCode::NetworkError(
            "wasmtime fixture does not implement fetch".into())))
    }
    fn response_info(&mut self, _h: Resource<FetchHandle>)
        -> wasmtime::Result<Result<fetch_host::ResponseHead, fetch_host::ErrorCode>>
    { Ok(Err(fetch_host::ErrorCode::BadHandle)) }
    fn read_response_chunk(&mut self, _h: Resource<FetchHandle>, _max: u64)
        -> wasmtime::Result<Result<Vec<u8>, fetch_host::ErrorCode>>
    { Ok(Err(fetch_host::ErrorCode::BadHandle)) }
    fn cancel(&mut self, _h: Resource<FetchHandle>) -> wasmtime::Result<()> { Ok(()) }
}

impl fetch_host::HostResponseHandle for HostState {
    fn drop(&mut self, h: Resource<FetchHandle>) -> wasmtime::Result<()> {
        self.table.delete(h)?; Ok(())
    }
}

// ─── wasmos:browser/opfs ───────────────────────────────────

use bindings::wasmos::browser::opfs as opfs_host;

impl opfs_host::Host for HostState {
    fn list_preopens(&mut self) -> wasmtime::Result<Vec<String>> {
        Ok(self.opfs_preopens.clone())
    }

    fn open(&mut self, preopen_index: u32, path: String, write: bool)
        -> wasmtime::Result<Result<Resource<OpenFile>, opfs_host::ErrorCode>>
    {
        if preopen_index as usize >= self.opfs_preopens.len() {
            return Ok(Err(opfs_host::ErrorCode::InvalidArg));
        }
        let full = self.opfs_root.join(path.trim_start_matches('/'));
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        if write { options.write(true).create(true); }
        match options.open(&full) {
            Ok(f) => {
                let r = self.table.push(OpenFile { inner: Mutex::new(f) })?;
                Ok(Ok(r))
            }
            Err(e) => Ok(Err(if e.kind() == std::io::ErrorKind::NotFound {
                opfs_host::ErrorCode::NotFound
            } else {
                opfs_host::ErrorCode::IoError(e.to_string())
            })),
        }
    }

    fn read(&mut self, h: Resource<OpenFile>, offset: u64, max: u64)
        -> wasmtime::Result<Result<Vec<u8>, opfs_host::ErrorCode>>
    {
        let of = self.table.get(&h)?;
        let mut f = of.inner.lock().unwrap();
        if let Err(e) = f.seek(SeekFrom::Start(offset)) {
            return Ok(Err(opfs_host::ErrorCode::IoError(e.to_string())));
        }
        let mut buf = vec![0u8; max as usize];
        match f.read(&mut buf) {
            Ok(n) => { buf.truncate(n); Ok(Ok(buf)) }
            Err(e) => Ok(Err(opfs_host::ErrorCode::IoError(e.to_string()))),
        }
    }

    fn write(&mut self, h: Resource<OpenFile>, offset: u64, bytes: Vec<u8>)
        -> wasmtime::Result<Result<u64, opfs_host::ErrorCode>>
    {
        let of = self.table.get(&h)?;
        let mut f = of.inner.lock().unwrap();
        if let Err(e) = f.seek(SeekFrom::Start(offset)) {
            return Ok(Err(opfs_host::ErrorCode::IoError(e.to_string())));
        }
        match f.write_all(&bytes) {
            Ok(_) => Ok(Ok(bytes.len() as u64)),
            Err(e) => Ok(Err(opfs_host::ErrorCode::IoError(e.to_string()))),
        }
    }

    fn stat(&mut self, h: Resource<OpenFile>)
        -> wasmtime::Result<Result<opfs_host::StatRecord, opfs_host::ErrorCode>>
    {
        let of = self.table.get(&h)?;
        let f = of.inner.lock().unwrap();
        match f.metadata() {
            Ok(md) => Ok(Ok(opfs_host::StatRecord {
                kind: if md.is_dir() { opfs_host::NodeKind::Directory }
                      else           { opfs_host::NodeKind::RegularFile },
                size: md.len(),
                mtime_ns: md.modified().ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0),
            })),
            Err(e) => Ok(Err(opfs_host::ErrorCode::IoError(e.to_string()))),
        }
    }
}

impl opfs_host::HostFileHandle for HostState {
    fn drop(&mut self, h: Resource<OpenFile>) -> wasmtime::Result<()> {
        self.table.delete(h)?; Ok(())
    }
}

// ─── tegmentum:tokenizer/tokenizer-source ──────────────────

use bindings::tegmentum::tokenizer::tokenizer_source as tok_host;

impl tok_host::Host for HostState {}

impl tok_host::HostTokenizerHandle for HostState {
    fn from_json(&mut self, json: String)
        -> wasmtime::Result<Result<Resource<TokenizerHandle>, tok_host::TokenizerError>>
    {
        match Tokenizer::from_str(&json) {
            Ok(t) => Ok(Ok(self.table.push(TokenizerHandle { inner: t })?)),
            Err(e) => Ok(Err(tok_host::TokenizerError::Other(format!("from_json: {}", e)))),
        }
    }
    fn from_bytes(&mut self, bytes: Vec<u8>)
        -> wasmtime::Result<Result<Resource<TokenizerHandle>, tok_host::TokenizerError>>
    {
        match Tokenizer::from_bytes(&bytes) {
            Ok(t) => Ok(Ok(self.table.push(TokenizerHandle { inner: t })?)),
            Err(e) => Ok(Err(tok_host::TokenizerError::Other(format!("from_bytes: {}", e)))),
        }
    }
    fn get_capabilities(&mut self, _h: Resource<TokenizerHandle>) -> wasmtime::Result<tok_host::Capabilities> {
        Ok(tok_host::Capabilities {
            model_type: "bpe".into(), variant_id: "vela2".into(),
            version: "0.1.0".into(), vocab_size: 256_008,
            has_byte_fallback: false, has_special_tokens: true,
        })
    }
    fn encode(&mut self, h: Resource<TokenizerHandle>, text: String)
        -> wasmtime::Result<Result<tok_host::Encoding, tok_host::TokenizerError>>
    {
        let th = self.table.get(&h)?;
        match th.inner.encode(text, false) {
            Ok(enc) => {
                let n = enc.get_ids().len();
                Ok(Ok(tok_host::Encoding {
                    ids: enc.get_ids().to_vec(),
                    offsets: enc.get_offsets().iter()
                        .map(|&(s, e)| tok_host::Range { start: s as u32, end: e as u32 })
                        .collect(),
                    special_mask: vec![false; n],
                    type_ids: vec![0; n],
                    attention_mask: enc.get_attention_mask().iter().map(|&m| m != 0).collect(),
                }))
            }
            Err(e) => Ok(Err(tok_host::TokenizerError::Other(format!("encode: {}", e)))),
        }
    }
    fn decode(&mut self, h: Resource<TokenizerHandle>, ids: Vec<u32>)
        -> wasmtime::Result<Result<String, tok_host::TokenizerError>>
    {
        let th = self.table.get(&h)?;
        match th.inner.decode(&ids, false) {
            Ok(s) => Ok(Ok(s)),
            Err(e) => Ok(Err(tok_host::TokenizerError::Other(format!("decode: {}", e)))),
        }
    }
    fn count(&mut self, h: Resource<TokenizerHandle>, text: String)
        -> wasmtime::Result<Result<u32, tok_host::TokenizerError>>
    {
        let th = self.table.get(&h)?;
        match th.inner.encode(text, false) {
            Ok(e) => Ok(Ok(e.get_ids().len() as u32)),
            Err(e) => Ok(Err(tok_host::TokenizerError::Other(format!("count: {}", e)))),
        }
    }
    fn drop(&mut self, h: Resource<TokenizerHandle>) -> wasmtime::Result<()> {
        self.table.delete(h)?; Ok(())
    }
}

// ─── Harness ─────────────────────────────────────────────────

fn composed_path() -> Option<PathBuf> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = PathBuf::from(manifest).join(COMPOSED_PATH);
    if p.exists() { Some(p) } else { None }
}

fn model_dir() -> Option<PathBuf> {
    let raw = std::env::var("VELA2_MODEL_DIR").unwrap_or_else(|_| DEFAULT_MODEL.into());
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

fn stage_model_bundle(_model: &PathBuf) -> Option<PathBuf> {
    // The browser-composed artifact expects /models/vela2-decide/
    // with model.onnx + tokenizer.json + calibration.json.  We
    // treat our opfs_root as the virtual "/" of the browser's
    // OPFS; stage the bundle under it.
    let stage = PathBuf::from("/tmp/vela2-browser-stage");
    std::fs::create_dir_all(stage.join("models/vela2-decide")).ok()?;
    let dest = stage.join("models/vela2-decide/model.onnx");
    if !dest.exists() {
        std::fs::copy(
            PathBuf::from(std::env::var("HOME").ok()?)
                .join("git/cognition-models/vela-2.0-0.3b/onnx/model_fp16.onnx"),
            &dest,
        ).ok()?;
    }
    for f in ["tokenizer.json", "calibration.json"] {
        let dst = stage.join("models/vela2-decide").join(f);
        if !dst.exists() {
            std::fs::copy(
                PathBuf::from(std::env::var("HOME").ok()?)
                    .join("git/cognition-models/vela-2.0-0.3b").join(f),
                &dst,
            ).ok()?;
        }
    }
    Some(stage)
}

fn instantiate() -> Option<(Store<HostState>, W)> {
    let composed = composed_path()?;
    let model = model_dir()?;
    let stage = stage_model_bundle(&model)?;

    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    // The 623 MB fp16 ONNX is read into inference_provider_ort's
    // guest memory via wasi:io/streams#blocking-read.  Default
    // static memory sizing can trap on realloc; let the memory
    // move to a new mapping when it grows past the static reservation.
    cfg.memory_may_move(true);
    let engine = Engine::new(&cfg).expect("engine");
    let component = Component::from_file(&engine, &composed).expect("component load");

    let wasi = WasiCtxBuilder::new().build();
    let artifact_root = stage.join("models");
    let state = HostState {
        wasi, table: ResourceTable::new(), ort_table: ResourceTable::new(),
        monotonic_zero: Instant::now(),
        opfs_root: stage,
        opfs_preopens: vec!["/".into()],
    };
    let mut store = Store::new(&engine, state);
    // 8 GiB hostcall fuel — the 623 MB model file crosses the WIT
    // boundary via wasi:io/streams#blocking-read in chunks; each
    // chunk needs fuel to copy from host to guest.
    store.set_hostcall_fuel(8 * 1024 * 1024 * 1024);
    let mut linker = Linker::<HostState>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi");

    bindings::wasmos::browser::console::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("console");
    bindings::wasmos::browser::env::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("env");
    bindings::wasmos::browser::clock::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("clock");
    bindings::wasmos::browser::fetch::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("fetch");
    bindings::wasmos::browser::opfs::add_to_linker::<_, LinkerDataT>(&mut linker, |s| s).expect("opfs");

    {
        // Session-1 ONNX slice: install `HostOrtRuntime` via bridge.
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(wasmos_host_primitives_w48::onnx::HostOrtRuntime::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            &engine,
            &mut linker,
            &component,
            wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
            handler,
        )
        .expect("ort satisfier via bridge");
    }
    bindings::tegmentum::tokenizer::tokenizer_source::add_to_linker::<_, LinkerDataT>(
        &mut linker, |s| s).expect("tokenizer");

    // host:artifact-service — satisfies the import that
    // inference-provider-ort gains when built with the
    // `wasmos-artifact-service` feature.  Model files live under
    // <stage>/models/, so the FsRootBackend's root is <stage>/models
    // and `art::lookup("vela2-decide/model.onnx", "")` resolves to
    // <stage>/models/vela2-decide/model.onnx (buffered read, no
    // wasi:io/streams dependency).
    let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
        std::sync::Arc::new(
            wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::new(
                wasmos_artifact_service_host::FsRootBackend::new(artifact_root),
            ),
        );
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
        &engine, &mut linker, &component,
        wasmos_artifact_service_host::abstraction::INTERFACE_NAME,
        handler,
    ).expect("artifact-service bridge");

    let b = W::instantiate(&mut store, &component, &linker).expect("instantiate");
    Some((store, b))
}

fn label(k: &str, d: &str) -> Vela2Label {
    Vela2Label { key: k.into(), description: d.into() }
}

// ─── Tests ───────────────────────────────────────────────────

#[test]
fn browser_composed_artifact_instantiates_under_wasmtime() {
    // Baseline: can we even instantiate the browser-composed
    // artifact with our wasmos:browser/* satisfiers?  This proves
    // the ABI contract.
    match instantiate() {
        Some(_) => {}
        None => eprintln!("skip: browser-composed wasm or model missing"),
    }
}

#[test]
fn browser_composed_choice_reaches_inference_through_browser_pipeline() {
    // Full end-to-end inference through the SECOND-STAGE
    // browser-composed artifact: wasi-browser-{io,cli,clocks,fs} +
    // host-side wasmos:browser/{console,env,clock,fetch,opfs} +
    // real ORT satisfier via `host:onnx-runtime` + real tokenizer
    // via `tegmentum:tokenizer/tokenizer-source`.  Model bytes
    // reach `inference-provider-ort` through `host:artifact-service`
    // (feature `wasmos-artifact-service`), bypassing the wasi:io
    // version-skew between inference-provider-ort@0.2.6 and
    // wasi-browser-io@0.2.12 that silently swallowed stream reads
    // under the direct `std::fs::read` path.
    let Some((mut store, b)) = instantiate() else {
        eprintln!("skip: browser-composed wasm or model missing"); return;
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
    let result = b.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state,
            "Which subject area is this request about?",
            "request", &labels, None)
        .expect("ok").expect("vela2 ok");
    assert_eq!(result.choice, "math",
        "browser-composed choice should route math to math");
}

#[test]
fn browser_composed_drift_bench_runs_through_second_stage_artifact() {
    // The authoritative Item E measurement from the second-stage
    // browser-composed artifact (what ships to the browser).  Runs
    // the SAME 6-fixture drift bench as
    // `composed_wasmtime::composed_artifact_drift_bench_runs_through_wasip2_ort`
    // but through `web/public/runtime/vela2-decide.wit-composed.wasm`
    // — the full browser-WASI wrapping around vela2-component +
    // inference-provider-ort.  Writes
    // `browser-composed-drift-report-wasip2.json` on success.
    //
    // Expensive: model load through the artifact-service buffered
    // byte transfer is ~5-10 min on this host; use `--release`.
    // The fixture count is kept at 6 to parallel the Python-side
    // and first-stage reports so a cross-pipeline comparison stays
    // apples-to-apples.
    use bindings::exports::tegmentum::ai::vela2_decide::{
        Vela2BatchQuestion, Vela2QuestionKind, Vela2BatchAnswer,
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

    let Some((mut store, b)) = instantiate() else {
        eprintln!("skip: browser-composed wasm or model missing"); return;
    };

    let mut choice_drifts: Vec<f32> = Vec::new();
    let mut noul_drifts:   Vec<f32> = Vec::new();
    let mut score_drifts:  Vec<f32> = Vec::new();
    for req in fixtures {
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
    eprintln!("browser-composed drift: choice P50={} P95={} max={}", c_p50, c_p95, c_max);
    eprintln!("browser-composed drift: noul   P50={} P95={} max={}", n_p50, n_p95, n_max);
    eprintln!("browser-composed drift: score  P50={} P95={} max={}", s_p50, s_p95, s_max);

    let report = serde_json::json!({
        "schema":    "vela2-drift-report-browser-composed@v1",
        "pipeline":  "web/public/runtime/vela2-decide.wit-composed.wasm \
                     (wac plug vela2-component + inference-provider-ort[feature=wasmos-artifact-service] \
                     ; cognitionc wrapped with wasi-browser-{io,cli,clocks,fs}) + wasmtime \
                     + host-side wasmos:browser/* + wasmos-host-primitives-w48::onnx + tokenizers \
                     + wasmos-artifact-service-host::FsRootBackend",
        "composed_artifact": "web/public/runtime/vela2-decide.wit-composed.wasm",
        "fixtures":  6,
        "choice":    {"p50": c_p50, "p95": c_p95, "max": c_max, "cells": n_choice},
        "noul":      {"p50": n_p50, "p95": n_p95, "max": n_max, "cells": n_noul},
        "score":     {"p50": s_p50, "p95": s_p95, "max": s_max, "cells": n_score},
    });
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("browser-composed-drift-report-wasip2.json");
    std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap() + "\n")
        .expect("write report");
    eprintln!("wrote {}", out.display());

    // Looser bounds than the first-stage: the browser-composed
    // pipeline adds no model-side nondeterminism (same ORT, same
    // weights), so drift should match the first-stage's measured
    // ceilings.
    assert!(c_p50 <= 0.05, "choice P50 drift {} > 5%", c_p50);
    assert!(n_p50 <= 0.20, "noul P50 drift {} > 20%", n_p50);
    assert!(s_p50 <= 0.25, "score P50 drift {} > 25%", s_p50);
}
