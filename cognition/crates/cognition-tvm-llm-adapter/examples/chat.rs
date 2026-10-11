//! Chat demo for the TVM LLM adapter.  Loads the file at
//! `--model`, runs one `generate()` call through the
//! [`TvmLlmEngine`] SPI, and prints the completion.
//!
//! # Backend selection
//!
//! * Default (no cargo features): [`NoopBackend`] produces a
//!   scripted stub response so the bench harness path
//!   (`scripts/bench-llm-tvm.sh`) exercises the adapter API
//!   surface end-to-end without pulling in the TVM runtime.
//! * `--features tvm-rt`: [`TvmRtBackend`] loads the TVM
//!   Relax-IR bundle via `HostSession::load` and runs real
//!   inference.  Selected automatically when the feature is
//!   on unless the caller passes `--backend=noop`.
//!
//! # Flags
//! - `--model PATH` (required) path to the model file.  With
//!   `--features tvm-rt` this is a TVM Relax-IR bundle
//!   (compiled via `inflect_tvm_kernel::HostSession::load`
//!   expectations — a `.tar` or `.so` per convention);
//!   without the feature, any file works (bytes are read
//!   to keep NoopBackend's registry wiring exercised).
//! - `--prompt STR` (required) the user message.
//! - `--max N` (optional, default 32) max output tokens.
//! - `--backend={noop,tvm-rt}` (optional) explicit backend
//!   selector.  Default: `tvm-rt` when compiled with the
//!   `tvm-rt` feature, `noop` otherwise.  Requesting `tvm-rt`
//!   without the feature errors cleanly at parse time.
//! - `--tokenizer PATH` (optional, `tvm-rt` only)
//!   HuggingFace `tokenizer.json`; loaded via
//!   `cognition-stringcheese-tokenizer::BpeTokenizerAdapter::from_hf_json_file`.
//! - `--eos-token N` (optional, `tvm-rt` only) EOS token id.

use std::fs;
use std::process::ExitCode;

use cognition_llm::{
    engine::LlmEngine, GenerationEvent, GenerationOptions, LoadOptions, Message, Role,
    SessionOptions,
};
use cognition_tvm_llm_adapter::{NoopBackend, TvmLlmEngine};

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
    #[cfg(feature = "tvm-rt")]
    TvmRt,
}

impl BackendKind {
    fn default_kind() -> Self {
        #[cfg(feature = "tvm-rt")]
        return BackendKind::TvmRt;
        #[cfg(not(feature = "tvm-rt"))]
        BackendKind::Noop
    }
}

fn run() -> Result<(), String> {
    let args = Args::parse(std::env::args().skip(1))?;
    match args.backend {
        BackendKind::Noop => run_noop(&args),
        #[cfg(feature = "tvm-rt")]
        BackendKind::TvmRt => run_tvm_rt(&args),
    }
}

fn run_noop(args: &Args) -> Result<(), String> {
    let artifact = fs::read(&args.model).map_err(|e| format!("read {}: {e}", args.model))?;
    let engine = TvmLlmEngine::new(NoopBackend::default());
    drive_generation(&engine, artifact.as_slice(), &args.prompt, args.max)
}

#[cfg(feature = "tvm-rt")]
fn run_tvm_rt(args: &Args) -> Result<(), String> {
    use std::sync::Arc;

    use cognition_llm::tokenizer::Tokenizer;
    use cognition_stringcheese_tokenizer::BpeTokenizerAdapter;
    use cognition_tvm_llm_adapter::TvmRtBackend;

    let mut backend = TvmRtBackend::new();
    if let Some(tok_path) = &args.tokenizer {
        let tok = BpeTokenizerAdapter::from_hf_json_file(tok_path)
            .map_err(|e| format!("load tokenizer {tok_path}: {e:?}"))?;
        backend = backend.with_tokenizer(Arc::new(tok) as Arc<dyn Tokenizer>);
    }
    if let Some(eos) = args.eos_token {
        backend = backend.with_eos_token(eos);
    }
    let engine = TvmLlmEngine::new(backend);
    let artifact = fs::read(&args.model).map_err(|e| format!("read {}: {e}", args.model))?;
    drive_generation(&engine, artifact.as_slice(), &args.prompt, args.max)
}

fn drive_generation<B: cognition_tvm_llm_adapter::Backend + 'static>(
    engine: &TvmLlmEngine<B>,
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

struct Args {
    model: String,
    prompt: String,
    max: u32,
    backend: BackendKind,
    #[cfg_attr(not(feature = "tvm-rt"), allow(dead_code))]
    tokenizer: Option<String>,
    #[cfg_attr(not(feature = "tvm-rt"), allow(dead_code))]
    eos_token: Option<u32>,
}

impl Args {
    fn parse(mut it: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut model = None::<String>;
        let mut prompt = None::<String>;
        let mut max: u32 = 32;
        let mut backend = BackendKind::default_kind();
        let mut tokenizer = None::<String>;
        let mut eos_token = None::<u32>;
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
                        "tvm-rt" => {
                            #[cfg(feature = "tvm-rt")]
                            { BackendKind::TvmRt }
                            #[cfg(not(feature = "tvm-rt"))]
                            return Err(
                                "--backend=tvm-rt requires --features tvm-rt at build time"
                                    .into(),
                            );
                        }
                        other => return Err(format!("unknown --backend: {other}")),
                    };
                }
                "--tokenizer" => {
                    tokenizer = Some(it.next().ok_or("--tokenizer needs a value")?);
                }
                "--eos-token" => {
                    let v = it.next().ok_or("--eos-token needs a value")?;
                    eos_token = Some(v.parse().map_err(|e| format!("--eos-token: {e}"))?);
                }
                other => return Err(format!("unknown flag: {other}")),
            }
        }
        Ok(Args {
            model: model.ok_or("--model required")?,
            prompt: prompt.ok_or("--prompt required")?,
            max,
            backend,
            tokenizer,
            eos_token,
        })
    }
}
