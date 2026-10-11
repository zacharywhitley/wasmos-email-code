//! Chat demo for the ORT LLM adapter.  Loads the file at
//! `--model`, runs one `generate()` call through
//! [`OrtLlmEngine`], and prints the completion.
//!
//! # Backend selection
//!
//! * Default (no cargo features): [`NoopBackend`] produces a
//!   scripted stub response so the bench harness path
//!   (`scripts/bench-llm-ort.sh`) exercises the adapter API
//!   surface end-to-end without requiring an ORT dylib.
//! * `--features ort-rt`: [`OrtRtBackend`] loads the model via
//!   `ort::Session::commit_from_file` and runs real inference.
//!   Selected automatically when the feature is on unless the
//!   caller passes `--backend=noop`.
//!
//! # Flags
//! - `--model PATH` (required) path to any file.  With
//!   `--features ort-rt` this is a real ONNX file (HuggingFace
//!   canonical export or an ORT-GenAI bundle); without the
//!   feature it can be any file (bytes are read to keep the
//!   NoopBackend's registry wiring exercised).
//! - `--prompt STR` (required) the user message.
//! - `--max N` (optional, default 32) max output tokens.
//! - `--backend={noop,ort-rt}` (optional) explicit backend
//!   selector.  Default: `ort-rt` when compiled with the
//!   `ort-rt` feature, `noop` otherwise.  Requesting `ort-rt`
//!   without the feature errors cleanly at parse time.
//! - `--convention={relay,past-kv}` (optional, `ort-rt` only)
//!   selects the decode convention.  Default: `relay` (no KV
//!   cache, O(n²) but no `past_key_values` plumbing).  Pick
//!   `past-kv` for HuggingFace's `use_cache=True` exports.

use std::fs;
use std::process::ExitCode;

use cognition_llm::{
    engine::LlmEngine, GenerationEvent, GenerationOptions, LoadOptions, Message, Role,
    SessionOptions,
};
use cognition_ort_llm_adapter::{NoopBackend, OrtLlmEngine};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BackendKind {
    Noop,
    #[cfg(feature = "ort-rt")]
    OrtRt,
}

impl BackendKind {
    fn default_kind() -> Self {
        #[cfg(feature = "ort-rt")]
        return BackendKind::OrtRt;
        #[cfg(not(feature = "ort-rt"))]
        BackendKind::Noop
    }
}

fn run() -> Result<(), String> {
    let args = Args::parse(std::env::args().skip(1))?;

    match args.backend {
        BackendKind::Noop => run_noop(&args),
        #[cfg(feature = "ort-rt")]
        BackendKind::OrtRt => run_ort_rt(&args),
    }
}

fn run_noop(args: &Args) -> Result<(), String> {
    let artifact = fs::read(&args.model).map_err(|e| format!("read {}: {e}", args.model))?;
    let engine = OrtLlmEngine::new(NoopBackend::default());
    drive_generation(&engine, artifact.as_slice(), &args.prompt, args.max)
}

#[cfg(feature = "ort-rt")]
fn run_ort_rt(args: &Args) -> Result<(), String> {
    use std::sync::Arc;

    use cognition_llm::{tokenizer::Tokenizer, FileArtifact};
    use cognition_ort_llm_adapter::{OrtConvention, OrtRtBackend};
    use cognition_stringcheese_tokenizer::BpeTokenizerAdapter;

    let mut backend = OrtRtBackend::new();
    if let Convention::PastKv = args.convention {
        backend = backend
            .with_convention(OrtConvention::PastKv)
            // LLaMA / Mistral RotaryEmbedding requires the
            // `position_ids` input.  Non-Rotary architectures
            // can override via `--position-ids-name=""` to skip
            // (future arg).
            .with_position_ids_name("position_ids");
    }
    if let Some(n) = args.num_layers {
        backend = backend.with_num_layers(n);
    }
    if let (Some(h), Some(d)) = (args.num_kv_heads, args.head_dim) {
        backend = backend.with_kv_geometry(h, d);
    }
    if let Some(tok_path) = &args.tokenizer {
        let tok = BpeTokenizerAdapter::from_hf_json_file(tok_path)
            .map_err(|e| format!("load tokenizer {tok_path}: {e:?}"))?;
        backend = backend.with_tokenizer(Arc::new(tok) as Arc<dyn Tokenizer>);
    }
    if let Some(eos) = args.eos_token {
        backend = backend.with_eos_token(eos);
    }
    let engine = OrtLlmEngine::new(backend);

    // Prefer the zero-copy path — `FileArtifact` snapshots the
    // file's length metadata and lets `OrtRtBackend::load_from_path`
    // mmap the .onnx file directly rather than pulling all bytes
    // into memory first.  Non-file paths fall back to fs::read +
    // in-memory load.
    let path = std::path::Path::new(&args.model);
    let info = engine.inspect();
    if path.is_file() {
        eprintln!(
            "engine: {} v{} → device: {:?} (mmap path)",
            info.id, info.version, info.devices
        );
        let art = FileArtifact::open(path.to_path_buf(), args.model.clone())
            .map_err(|e| format!("open {}: {e}", args.model))?;
        let model = engine
            .load_lazy(&art, &LoadOptions::default())
            .map_err(|e| format!("load model: {e}"))?;
        let mut session = model
            .create_session(&SessionOptions::default())
            .map_err(|e| format!("open session: {e}"))?;
        drive_session(&mut *session, &args.prompt, args.max)
    } else {
        let artifact = fs::read(&args.model).map_err(|e| format!("read {}: {e}", args.model))?;
        drive_generation(&engine, artifact.as_slice(), &args.prompt, args.max)
    }
}

fn drive_generation<B: cognition_ort_llm_adapter::Backend + 'static>(
    engine: &OrtLlmEngine<B>,
    artifact: &[u8],
    prompt: &str,
    max: u32,
) -> Result<(), String> {
    let info = engine.inspect();
    eprintln!(
        "engine: {} v{} ({} bytes → device: {:?})",
        info.id,
        info.version,
        artifact.len(),
        info.devices
    );

    let model = engine
        .load(artifact, &LoadOptions::default())
        .map_err(|e| format!("load model: {e}"))?;
    let mut session = model
        .create_session(&SessionOptions::default())
        .map_err(|e| format!("open session: {e}"))?;
    drive_session(&mut *session, prompt, max)
}

fn drive_session(
    session: &mut dyn cognition_llm::engine::Session,
    prompt: &str,
    max: u32,
) -> Result<(), String> {
    let messages = vec![Message::text(Role::User, prompt.to_string())];
    let opts = GenerationOptions {
        max_output_tokens: Some(max),
        ..GenerationOptions::default()
    };

    let mut generation = session
        .generate(&messages, &opts)
        .map_err(|e| format!("start generate: {e}"))?;

    loop {
        match generation.next().map_err(|e| format!("stream error: {e}"))? {
            Some(GenerationEvent::Token(t)) => {
                if let Ok(s) = std::str::from_utf8(&t.piece) {
                    print!("{s}");
                }
            }
            Some(GenerationEvent::Text(t)) => print!("{}", t.text),
            Some(GenerationEvent::Usage(_))
            | Some(GenerationEvent::Finish(_))
            | Some(GenerationEvent::ToolCall(_))
            | Some(GenerationEvent::ToolCallDelta(_)) => {}
            None => break,
        }
    }
    println!();
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Convention {
    Relay,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    PastKv,
}

struct Args {
    model: String,
    prompt: String,
    max: u32,
    backend: BackendKind,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    convention: Convention,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    tokenizer: Option<String>,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    eos_token: Option<u32>,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    num_layers: Option<usize>,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    num_kv_heads: Option<u32>,
    #[cfg_attr(not(feature = "ort-rt"), allow(dead_code))]
    head_dim: Option<u32>,
}

impl Args {
    fn parse(mut it: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut model = None::<String>;
        let mut prompt = None::<String>;
        let mut max: u32 = 32;
        let mut backend = BackendKind::default_kind();
        let mut convention = Convention::Relay;
        let mut tokenizer = None::<String>;
        let mut eos_token = None::<u32>;
        let mut num_layers = None::<usize>;
        let mut num_kv_heads = None::<u32>;
        let mut head_dim = None::<u32>;
        while let Some(a) = it.next() {
            match a.as_str() {
                "--model" => model = Some(it.next().ok_or("--model needs a value")?),
                "--prompt" => prompt = Some(it.next().ok_or("--prompt needs a value")?),
                "--max" => {
                    max = it
                        .next()
                        .ok_or("--max needs a value")?
                        .parse()
                        .map_err(|e| format!("--max: {e}"))?
                }
                "--backend" => {
                    let v = it.next().ok_or("--backend needs a value")?;
                    backend = match v.as_str() {
                        "noop" => BackendKind::Noop,
                        "ort-rt" => {
                            #[cfg(feature = "ort-rt")]
                            { BackendKind::OrtRt }
                            #[cfg(not(feature = "ort-rt"))]
                            return Err(
                                "--backend=ort-rt requires --features ort-rt at build time"
                                    .into(),
                            );
                        }
                        other => return Err(format!("unknown --backend: {other}")),
                    };
                }
                "--convention" => {
                    let v = it.next().ok_or("--convention needs a value")?;
                    convention = match v.as_str() {
                        "relay" => Convention::Relay,
                        "past-kv" => Convention::PastKv,
                        other => return Err(format!("unknown --convention: {other}")),
                    };
                }
                "--tokenizer" => {
                    tokenizer = Some(it.next().ok_or("--tokenizer needs a value")?);
                }
                "--eos-token" => {
                    let v = it.next().ok_or("--eos-token needs a value")?;
                    eos_token = Some(v.parse().map_err(|e| format!("--eos-token: {e}"))?);
                }
                "--num-layers" => {
                    let v = it.next().ok_or("--num-layers needs a value")?;
                    num_layers = Some(v.parse().map_err(|e| format!("--num-layers: {e}"))?);
                }
                "--num-kv-heads" => {
                    let v = it.next().ok_or("--num-kv-heads needs a value")?;
                    num_kv_heads = Some(v.parse().map_err(|e| format!("--num-kv-heads: {e}"))?);
                }
                "--head-dim" => {
                    let v = it.next().ok_or("--head-dim needs a value")?;
                    head_dim = Some(v.parse().map_err(|e| format!("--head-dim: {e}"))?);
                }
                other => return Err(format!("unknown flag: {other}")),
            }
        }
        Ok(Args {
            model: model.ok_or("--model required")?,
            prompt: prompt.ok_or("--prompt required")?,
            max,
            backend,
            convention,
            tokenizer,
            eos_token,
            num_layers,
            num_kv_heads,
            head_dim,
        })
    }
}
