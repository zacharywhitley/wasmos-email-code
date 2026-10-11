//! End-to-end example — `cognition::generate()` driving
//! `cognition_openrouter_adapter::OpenRouterEngine` for a
//! real chat completion round-trip against OpenRouter's
//! HTTP endpoint.
//!
//! Real-inference sibling to `generate_mock.rs`.  Same verb
//! surface, same `Cognition::from_registry(engine, resolver)`
//! seam, same `.model(...).system(...).session().await?
//! .user(...).await?` call chain — but the engine is a
//! network-backed `LlmEngine` impl that POSTs to
//! `https://openrouter.ai/api/v1/chat/completions`.
//!
//! # Requirements
//!
//! - `OPENROUTER_API_KEY` in the environment.  Get one at
//!   <https://openrouter.ai/settings/keys>.  The example
//!   exits with an actionable message if unset.
//! - Network access to OpenRouter.
//!
//! # Run
//!
//!     OPENROUTER_API_KEY=sk-or-... \\
//!       cargo run --example generate_openrouter -p cognition --release -- \\
//!       [--model <openrouter-model-id>] [--prompt <string>] [--system <string>]
//!
//! Defaults:
//!   --model  = `openai/gpt-4o-mini`
//!   --prompt = `Say hello in one short sentence.`
//!   --system = (empty)
//!
//! # What this demonstrates
//!
//! Diff this file against `generate_mock.rs`.  The setup
//! block differs — `MockEngine` swaps for `OpenRouterEngine`
//! + a `StaticResolver` returning the openrouter model id as
//! bytes.  Everything from `.session().await?` onward is
//! byte-identical: the verb surface has no engine leak.
//!
//! Same substrate story `transcribe_whisper_{cpp,ort}.rs`
//! demonstrates for STT, applied to LLM generation.

use std::env;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use cognition::generate;
use cognition_llm::{Cognition, Registry, StaticResolver};
use cognition_openrouter_adapter::{OpenRouterConfig, OpenRouterEngine};

const DEFAULT_MODEL: &str = "openai/gpt-4o-mini";
const DEFAULT_PROMPT: &str = "Say hello in one short sentence.";

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;

    let api_key = env::var("OPENROUTER_API_KEY").map_err(|_| {
        anyhow!(
            "OPENROUTER_API_KEY not set.  Get one at \
             https://openrouter.ai/settings/keys and export it \
             before rerunning."
        )
    })?;

    let config = OpenRouterConfig::default()
        .with_api_key(api_key)
        .with_app_name("cognition-example");
    let engine = Arc::new(OpenRouterEngine::new(config));

    // `StaticResolver` returns the model id bytes verbatim on
    // every `resolve()` call.  OpenRouterEngine::load()
    // interprets its artifact bytes as a UTF-8 model id, so
    // returning the openrouter model id string as bytes
    // hands the engine exactly what it wants.
    let resolver = Arc::new(StaticResolver::new(args.model.clone().into_bytes()));

    let runtime = Arc::new(Cognition::from_registry(Registry::new(engine, resolver)));

    let mut chat_builder = generate().runtime(runtime).model(&args.model);
    if let Some(system) = &args.system {
        chat_builder = chat_builder.system(system.clone());
    }
    let mut chat = chat_builder.session().await?;

    eprintln!(
        "openrouter chat: model = {}{}",
        args.model,
        if args.system.is_some() {
            " (with system prompt)"
        } else {
            ""
        }
    );
    eprintln!("user: {}", args.prompt);

    let reply = chat.user(&args.prompt).await?;
    println!("--- assistant ---");
    println!("{reply}");
    Ok(())
}

struct CliArgs {
    model: String,
    prompt: String,
    system: Option<String>,
}

fn parse_args() -> Result<CliArgs> {
    let mut it = env::args().skip(1);
    let mut model: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut system: Option<String> = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--model" => {
                model = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--model requires a value"))?,
                );
            }
            "--prompt" => {
                prompt = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--prompt requires a value"))?,
                );
            }
            "--system" => {
                system = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--system requires a value"))?,
                );
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown arg: {other}")),
        }
    }
    Ok(CliArgs {
        model: model.unwrap_or_else(|| DEFAULT_MODEL.into()),
        prompt: prompt.unwrap_or_else(|| DEFAULT_PROMPT.into()),
        system,
    })
}

fn print_help() {
    eprintln!(
        "generate_openrouter — cognition::generate() driving OpenRouter's HTTP endpoint

USAGE:
    generate_openrouter [--model <id>] [--prompt <string>] [--system <string>]

OPTIONS:
    --model     OpenRouter model id, e.g. `anthropic/claude-3.5-sonnet`
                or `openai/gpt-4o` (default: `openai/gpt-4o-mini`).
    --prompt    User turn text (default: a short hello prompt).
    --system    System prompt (default: none).
    -h, --help  Show this help.

ENVIRONMENT:
    OPENROUTER_API_KEY  Required.  Get one at
                        https://openrouter.ai/settings/keys.

BUILD:
    cargo build --example generate_openrouter -p cognition --release"
    );
}
