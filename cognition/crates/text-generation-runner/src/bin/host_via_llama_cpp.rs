//! Host the composed text-generation guest through
//! [`text_generation_runner::host::ComposedGuestHost`] with the
//! `host:llama-runtime@0.1.0` satisfier wired, invoke
//! `tegmentum:ai/text-generation.generate(<prompt>)`, and print
//! each streamed event.
//!
//! Fourth-in-family host bin — mirrors `host-via-mock` but with
//! a real GGUF model backing the generate loop instead of the
//! mock echo backend.  This is what makes Generate the D-arc's
//! sixth REAL-inference capability (Classify + Transcribe +
//! Embed + Ner + Detect + Generate).
//!
//! Prerequisites:
//!
//!     cargo component build --release --target wasm32-wasip2 \
//!       -p text-generation-llm-adapter \
//!       -p llama-cpp-llm-runtime-component
//!     cargo run -p text-generation-runner --bin compose-via-llama-cpp --release
//!
//! Then, with a GGUF model dir + optional prompt:
//!
//!     cargo run -p text-generation-runner --bin host-via-llama-cpp \
//!         --release --features llama-runtime -- \
//!         --model-dir /path/to/gguf-bundle \
//!         --prompt "Write a haiku about Rust."
//!
//! The composed binary imports `host:llama-runtime` — the
//! satisfier is `LlamaRuntimeHost::install_on(HostImports)`
//! (ADR-0029 abstraction path) gated behind the `llama-runtime`
//! feature on this crate (default: off, since it turns on the C++
//! compile in `cognition-ggml-adapter`).

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};

use text_generation_runner::host::{ComposedGuestHost, Event, SamplingOptions, StopReason};

struct Args {
    composed: PathBuf,
    model_dir: PathBuf,
    prompt: String,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
}

fn parse_args() -> Result<Args> {
    let workspace_root = env_workspace_root()?;
    let default_composed = workspace_root
        .join("dist")
        .join("text-generation.via-llama-cpp.composed.wasm");

    let mut composed = default_composed;
    let mut model_dir: Option<PathBuf> = None;
    let mut prompt = "Write a haiku about Rust.".to_string();
    let mut max_tokens: Option<u32> = None;
    let mut temperature: Option<f32> = None;

    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--component" | "--composed" => {
                composed = PathBuf::from(it.next().context("--composed needs a value")?);
            }
            "--model-dir" => {
                model_dir = Some(PathBuf::from(it.next().context("--model-dir needs a value")?));
            }
            "--prompt" => {
                prompt = it.next().context("--prompt needs a value")?;
            }
            "--max-tokens" => {
                max_tokens = Some(
                    it.next()
                        .context("--max-tokens needs a value")?
                        .parse::<u32>()
                        .context("--max-tokens: not a u32")?,
                );
            }
            "--temperature" => {
                temperature = Some(
                    it.next()
                        .context("--temperature needs a value")?
                        .parse::<f32>()
                        .context("--temperature: not an f32")?,
                );
            }
            "-h" | "--help" => {
                eprintln!(
                    "usage: host-via-llama-cpp [--composed <path>] --model-dir <path> \
                     [--prompt <text>] [--max-tokens <n>] [--temperature <f>]"
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown arg: {other}"),
        }
    }

    let model_dir = model_dir.context(
        "--model-dir is required — pass a directory containing a .gguf file",
    )?;
    Ok(Args {
        composed,
        model_dir,
        prompt,
        max_tokens,
        temperature,
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("host-via-llama-cpp: {e:#}");
            return ExitCode::FAILURE;
        }
    };

    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("host-via-llama-cpp: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<()> {
    let composed_wasm = fs::read(&args.composed)
        .with_context(|| format!("read {}", args.composed.display()))?;
    println!(
        "hosting composed guest:\n  path  = {}\n  size  = {} bytes\n  model = {}\n  prompt = {:?}",
        args.composed.display(),
        composed_wasm.len(),
        args.model_dir.display(),
        args.prompt,
    );

    let host = ComposedGuestHost::new_with_model_dir(&composed_wasm, args.model_dir.clone())?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("tokio runtime")?;

    rt.block_on(async move {
        let events = host
            .generate(
                &args.prompt,
                &SamplingOptions {
                    max_tokens: args.max_tokens,
                    temperature: args.temperature,
                    top_p: None,
                    top_k: None,
                    seed: None,
                    stop_sequences: None,
                },
            )
            .await?;

        // Stream tokens as they arrive — for a real LLM the
        // full response is many tokens; print each on its own
        // line so the reader can watch it happen even though
        // ComposedGuestHost currently batches through into a
        // Vec.  Future slice: async-stream the events instead
        // of block-collect.
        let mut text = String::new();
        for ev in &events {
            match ev {
                Event::Token(t) => {
                    print!("{t}");
                    text.push_str(t);
                }
                Event::Done(reason) => {
                    println!();
                    println!(
                        "\n[done: {}, {} tokens, {} chars]",
                        match reason {
                            StopReason::StopToken => "stop-token",
                            StopReason::MaxTokens => "max-tokens",
                            StopReason::Cancelled => "cancelled",
                            StopReason::OutOfCache => "out-of-cache",
                        },
                        events.iter().filter(|e| matches!(e, Event::Token(_))).count(),
                        text.len(),
                    );
                }
                Event::Error(m) => {
                    anyhow::bail!("guest returned error: {m}");
                }
            }
        }
        anyhow::Ok(())
    })
}

fn env_workspace_root() -> Result<PathBuf> {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .context("CARGO_MANIFEST_DIR not set (must run under cargo)")?;
    let mut p = PathBuf::from(manifest_dir);
    p.pop();
    p.pop();
    Ok(p)
}
