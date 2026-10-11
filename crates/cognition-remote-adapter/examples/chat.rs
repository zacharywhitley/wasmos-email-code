//! Minimal chat demo for the Remote LLM adapter — mirrors the ggml
//! sibling's shape. Runs one `generate()` call through
//! [`RemoteEngine`].
//!
//! Two modes:
//! * With `--url URL` and `--features openai` on the build: uses
//!   [`OpenAiTransport`] against a real endpoint. Reads
//!   `OPENAI_API_KEY` from the environment.
//! * Without `--url` (default): uses [`ScriptedTransport`] with a
//!   deterministic offline response — proves the SPI plumbing
//!   without network access.
//!
//! Flags:
//! - `--url URL`      (optional) real endpoint base URL; enables
//!                    the OpenAI transport path (requires the
//!                    `openai` cargo feature).
//! - `--model NAME`   (optional) model identifier passed to
//!                    `load()`. Defaults to `remote-demo-model`.
//! - `--prompt STR`   (required) the user message.
//! - `--max N`        (optional, default 32) max output tokens.

use std::process::ExitCode;

use cognition_llm::{
    engine::LlmEngine, FinishReason, GenerationEvent, GenerationOptions, LoadOptions, Message,
    Role, SessionOptions,
};
use cognition_remote_adapter::{RemoteEngine, ScriptedResponse, ScriptedTransport, Transport};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args = Args::parse(std::env::args().skip(1))?;

    if let Some(url) = args.url.as_deref() {
        run_with_transport(build_openai(url)?, &args)
    } else {
        run_with_transport(build_scripted(&args), &args)
    }
}

fn run_with_transport<T: Transport + 'static>(transport: T, args: &Args) -> Result<(), String> {
    let engine = RemoteEngine::new(transport);
    let info = engine.inspect();
    eprintln!("engine: {} v{}", info.id, info.version);

    let model = engine
        .load(args.model.as_bytes(), &LoadOptions::default())
        .map_err(|e| format!("load: {e}"))?;
    let mut session = model
        .create_session(&SessionOptions::default())
        .map_err(|e| format!("open session: {e}"))?;

    let messages = vec![Message::text(Role::User, args.prompt.clone())];
    let opts = GenerationOptions {
        max_output_tokens: Some(args.max),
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

fn build_scripted(args: &Args) -> ScriptedTransport {
    let transport = ScriptedTransport::new("chat-demo");
    transport.enqueue(ScriptedResponse {
        text_chunks: vec![format!("[scripted-response to: {}]", args.prompt)],
        input_tokens: args.prompt.split_whitespace().count() as u64,
        output_tokens: 1,
        finish: FinishReason::Stop,
    });
    transport
}

#[cfg(feature = "openai")]
fn build_openai(url: &str) -> Result<cognition_remote_adapter::OpenAiTransport, String> {
    let api_key = std::env::var("OPENAI_API_KEY")
        .map_err(|_| "OPENAI_API_KEY environment variable is required with --url".to_string())?;
    Ok(cognition_remote_adapter::OpenAiTransport::new(url).with_api_key(api_key))
}

#[cfg(not(feature = "openai"))]
fn build_openai(_url: &str) -> Result<ScriptedTransport, String> {
    Err(
        "--url requires the `openai` cargo feature; rebuild with \
         --features openai to enable the real transport"
            .to_string(),
    )
}

struct Args {
    url: Option<String>,
    model: String,
    prompt: String,
    max: u32,
}

impl Args {
    fn parse(mut it: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut url = None::<String>;
        let mut model = None::<String>;
        let mut prompt = None::<String>;
        let mut max: u32 = 32;
        while let Some(a) = it.next() {
            match a.as_str() {
                "--url" => url = Some(it.next().ok_or("--url needs a value")?),
                "--model" => model = Some(it.next().ok_or("--model needs a value")?),
                "--prompt" => prompt = Some(it.next().ok_or("--prompt needs a value")?),
                "--max" => {
                    max = it
                        .next()
                        .ok_or("--max needs a value")?
                        .parse()
                        .map_err(|e| format!("--max: {e}"))?
                }
                other => return Err(format!("unknown flag: {other}")),
            }
        }
        Ok(Args {
            url,
            model: model.unwrap_or_else(|| "remote-demo-model".into()),
            prompt: prompt.ok_or("--prompt required")?,
            max,
        })
    }
}
