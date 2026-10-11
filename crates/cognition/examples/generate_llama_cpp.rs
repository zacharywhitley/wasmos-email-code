//! End-to-end example — `cognition::generate()` driving a
//! real llama.cpp-backed `LlmEngine`.
//!
//! Third sibling in the `generate()` engine gallery.  Same
//! verb, same `Cognition::from_registry(engine, resolver)`
//! seam, same session API — but the engine is
//! `GgmlEngine<LlamaCppBackend>`, loading GGUF weights via
//! the `llama-cpp-2` crate.
//!
//! - `generate_mock.rs` — in-process `MockEngine`.
//! - `generate_openrouter.rs` — network-backed
//!   `OpenRouterEngine`.
//! - **this file** — local llama.cpp GGUF inference.
//!
//! # Requirements
//!
//! - A GGUF file (e.g. from
//!   `https://huggingface.co/TheBloke` or an
//!   `optimum-cli`-exported / llama.cpp-converted model).
//! - Build with the `generate-llama-cpp` feature — this
//!   turns on the C++ compile in `cognition-ggml-adapter`.
//!
//! # Run
//!
//!     cargo run --example generate_llama_cpp -p cognition \\
//!       --features generate-llama-cpp --release -- \\
//!       --model /path/to/model.gguf \\
//!       [--prompt <string>] [--system <string>] [--max-tokens <u32>]
//!
//! Defaults:
//!   --prompt     = `Say hello in one short sentence.`
//!   --system     = (empty)
//!   --max-tokens = 64

use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use cognition::generate;
use cognition_ggml_adapter::{GgmlEngine, LlamaCppBackend};
use cognition_llm::{Cognition, MapResolver, Registry};

const DEFAULT_PROMPT: &str = "Say hello in one short sentence.";
const DEFAULT_MAX_TOKENS: u32 = 64;

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;

    // Load the GGUF file into memory — the ggml-adapter's
    // llama.cpp path expects the artifact bytes to be spooled
    // to a temp file internally, so we just hand it the raw
    // bytes.
    let bytes = std::fs::read(&args.model)
        .map_err(|e| anyhow!("read {}: {e}", args.model.display()))?;
    let backend = LlamaCppBackend::new()
        .map_err(|e| anyhow!("init llama.cpp backend: {e:?}"))?;
    let engine = Arc::new(GgmlEngine::new(backend));

    // Match the caller's `.model(...)` tri to the GGUF bytes
    // via a small MapResolver.  Any tri works — we just need
    // the resolver to hand the engine the same bytes when
    // load() runs.
    let mut resolver = MapResolver::new();
    let tri = format!(
        "tg:model/local/{}",
        args.model
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("gguf")
    );
    resolver.insert(&tri, bytes);
    let runtime = Arc::new(Cognition::from_registry(Registry::new(
        engine,
        Arc::new(resolver),
    )));

    let mut chat_builder = generate()
        .runtime(runtime)
        .model(&tri)
        .max_tokens(args.max_tokens);
    if let Some(system) = &args.system {
        chat_builder = chat_builder.system(system.clone());
    }
    let mut chat = chat_builder.session().await?;

    eprintln!(
        "llama.cpp chat: model = {}, max_tokens = {}{}",
        args.model.display(),
        args.max_tokens,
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
    model: PathBuf,
    prompt: String,
    system: Option<String>,
    max_tokens: u32,
}

fn parse_args() -> Result<CliArgs> {
    let mut it = env::args().skip(1);
    let mut model: Option<PathBuf> = None;
    let mut prompt: Option<String> = None;
    let mut system: Option<String> = None;
    let mut max_tokens: Option<u32> = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--model" => {
                model = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| anyhow!("--model requires a path"))?,
                ));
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
            "--max-tokens" => {
                max_tokens = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--max-tokens requires a value"))?
                        .parse()
                        .map_err(|e| anyhow!("parse --max-tokens: {e}"))?,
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
        model: model.ok_or_else(|| anyhow!("--model is required"))?,
        prompt: prompt.unwrap_or_else(|| DEFAULT_PROMPT.into()),
        system,
        max_tokens: max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
    })
}

fn print_help() {
    eprintln!(
        "generate_llama_cpp — cognition::generate() driving llama.cpp GGUF inference

USAGE:
    generate_llama_cpp --model <path> [--prompt <string>]
                       [--system <string>] [--max-tokens <u32>]

OPTIONS:
    --model         GGUF file (e.g. llama-3.2-1b-instruct.Q4_K_M.gguf).
    --prompt        User turn text (default: a short hello prompt).
    --system        System prompt (default: none).
    --max-tokens    Cap on decoded tokens (default: 64).
    -h, --help      Show this help.

BUILD (required-features enables the C++ compile):
    cargo build --example generate_llama_cpp -p cognition \\
      --features generate-llama-cpp --release"
    );
}
