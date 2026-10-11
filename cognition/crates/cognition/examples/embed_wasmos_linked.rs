//! End-to-end example — `cognition::embed()` driving the
//! wasmos-linked embed stack.
//!
//! Third in the Track A backend-wire-up series (after
//! `transcribe_whisper_cpp.rs` + `detect_wasmos_linked.rs`).
//! Wraps `embed_component_wasmos_linked::run_embed` — which
//! drives `embed.composed.wasm` through
//! `wasmos_runtime_api::Runtime` — behind an [`Embedder`]
//! adapter and threads it through the `cognition::embed()`
//! verb.
//!
//! # Requirements
//!
//! - A composed `embed.composed.wasm` binary (e5 / nomic /
//!   gliner variant; the composed artifact is
//!   satisfier-family agnostic on the API side).  Build via
//!   the workspace `scripts/compose-embed*.sh` recipes.
//! - The model directory the host preopens on the composed
//!   guest's wasi:filesystem (holds the ONNX weights + any
//!   satisfier-specific config).
//! - A `--text` string or `--stdin` flag to embed.
//!
//! # Run
//!
//!     cargo run --example embed_wasmos_linked -p cognition --release -- \\
//!       --component-wasm dist/embed.composed.wasm \\
//!       --model-dir      cognition-models/e5-small \\
//!       --text           "a small dense vector, please" \\
//!       [--task document] [--target-dim 384]

use std::env;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use cognition::{embed, Embedder};
use cognition_text_types::{Embedding, Text};
use embed_component_wasmos_linked::{run_embed, EmbedRequest, EmbedTask};

/// [`Embedder`] adapter that drives the composed wasmos-
/// linked embed artifact.
///
/// Owns `component_wasm` + `model_dir` at construction; each
/// `embed()` call maps the cognition verb's arguments onto
/// an `EmbedRequest`, invokes `run_embed`, and translates
/// the returned `EmbedResult` back into a
/// `cognition_text_types::Embedding`.
///
/// The verb's `normalize` flag is a hint; the composed
/// wasmos-linked embed artifacts already emit normalized
/// vectors as their canonical behavior (see the sibling e5 /
/// nomic / gliner satisfier crates' docs), so the flag is
/// effectively pass-through today.
///
/// `task` and `target_dim` — the composed guest's WIT
/// signature carries both — default to
/// `EmbedTask::Document` / `None`.  Callers wanting other
/// values plug an [`EmbedRequestBuilder`] adaptation onto
/// this struct (out of scope for this example).
#[derive(Debug)]
struct WasmosLinkedEmbedder {
    component_wasm: PathBuf,
    model_dir: PathBuf,
    task: EmbedTask,
    target_dim: Option<u32>,
}

impl WasmosLinkedEmbedder {
    fn new(
        component_wasm: PathBuf,
        model_dir: PathBuf,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> Self {
        Self {
            component_wasm,
            model_dir,
            task,
            target_dim,
        }
    }
}

impl Embedder for WasmosLinkedEmbedder {
    fn embed(
        &self,
        text: &Text,
        model: &str,
        _normalize: bool,
    ) -> Result<Embedding, String> {
        let req = EmbedRequest {
            component_wasm: self.component_wasm.clone(),
            model_dir: self.model_dir.clone(),
            text: text.content.clone(),
            task: self.task,
            target_dim: self.target_dim,
        };
        let started = Instant::now();
        let result = run_embed(&req).map_err(|e| format!("run_embed: {e:?}"))?;
        eprintln!(
            "embed via wasmos-linked: {}-dim vector in {:.1} ms (host-side {:.1} ms)",
            result.dim,
            started.elapsed().as_secs_f64() * 1000.0,
            result.inference_seconds * 1000.0,
        );
        Ok(Embedding {
            values: result.vector,
            model: model.into(),
        })
    }
}

// ─── CLI ────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;

    let content = match (&args.text, args.stdin) {
        (Some(t), _) => t.clone(),
        (None, true) => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .context("read stdin")?;
            buf
        }
        (None, false) => {
            return Err(anyhow!(
                "one of --text <string> or --stdin is required"
            ));
        }
    };
    eprintln!(
        "input: {} bytes, task={:?}, target_dim={:?}",
        content.len(),
        args.task,
        args.target_dim
    );

    let text = Text {
        content,
        language: String::new(),
    };
    let backend = Arc::new(WasmosLinkedEmbedder::new(
        args.component_wasm,
        args.model_dir,
        args.task,
        args.target_dim,
    ));

    let mut builder = embed().backend(backend).text(text);
    if let Some(m) = args.model {
        builder = builder.model(m);
    }
    if let Some(n) = args.normalize {
        builder = builder.normalize(n);
    }

    let vec = builder.run().await?;
    println!("--- embedding ---");
    println!("model: {}", vec.model);
    println!("dim:   {}", vec.dim());
    // Print the first 8 components so the caller can eyeball
    // that we got real floats out — full-vector dump is left
    // as a follow-on when a caller wants JSON output.
    let head: Vec<String> = vec
        .values
        .iter()
        .take(8)
        .map(|v| format!("{v:+.4}"))
        .collect();
    println!("head:  [{}, …]", head.join(", "));
    Ok(())
}

struct CliArgs {
    component_wasm: PathBuf,
    model_dir: PathBuf,
    text: Option<String>,
    stdin: bool,
    task: EmbedTask,
    target_dim: Option<u32>,
    model: Option<String>,
    normalize: Option<bool>,
}

fn parse_args() -> Result<CliArgs> {
    let mut it = env::args().skip(1);
    let mut component_wasm: Option<PathBuf> = None;
    let mut model_dir: Option<PathBuf> = None;
    let mut text: Option<String> = None;
    let mut stdin = false;
    let mut task = EmbedTask::Document;
    let mut target_dim: Option<u32> = None;
    let mut model: Option<String> = None;
    let mut normalize: Option<bool> = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--component-wasm" => {
                component_wasm = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| anyhow!("--component-wasm requires a path"))?,
                ))
            }
            "--model-dir" => {
                model_dir = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--model-dir requires a path"))?,
                ))
            }
            "--text" => text = it.next(),
            "--stdin" => stdin = true,
            "--task" => {
                let s = it.next().ok_or_else(|| anyhow!("--task requires a value"))?;
                task = match s.as_str() {
                    "document" => EmbedTask::Document,
                    "query" => EmbedTask::Query,
                    "classification" => EmbedTask::Classification,
                    "clustering" => EmbedTask::Clustering,
                    other => return Err(anyhow!(
                        "--task must be document|query|classification|clustering, got {other:?}"
                    )),
                };
            }
            "--target-dim" => {
                target_dim = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--target-dim requires a value"))?
                        .parse()
                        .context("parse --target-dim")?,
                )
            }
            "--model" => model = it.next(),
            "--normalize" => normalize = Some(true),
            "--no-normalize" => normalize = Some(false),
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown arg: {other}")),
        }
    }
    Ok(CliArgs {
        component_wasm: component_wasm
            .ok_or_else(|| anyhow!("--component-wasm is required"))?,
        model_dir: model_dir.ok_or_else(|| anyhow!("--model-dir is required"))?,
        text,
        stdin,
        task,
        target_dim,
        model,
        normalize,
    })
}

fn print_help() {
    eprintln!(
        "embed_wasmos_linked — cognition::embed() driving the wasmos-linked embed stack

USAGE:
    embed_wasmos_linked --component-wasm <path> --model-dir <path>
                        (--text <string> | --stdin)
                        [--task <document|query|classification|clustering>]
                        [--target-dim <u32>] [--model <name>]
                        [--normalize | --no-normalize]

OPTIONS:
    --component-wasm      Composed embed.composed.wasm binary.
    --model-dir           Embedding model + config dir (host preopens it).
    --text <string>       Input text (verbatim).
    --stdin               Read the input text from stdin.
    --task                Task hint the composed guest reads — defaults
                          to `document`.
    --target-dim          Requested output dim (some backends truncate).
    --model               Model coordinate for the resulting Embedding.model.
    --normalize           Hint to the backend (most wasmos-linked
                          embed satisfiers normalize by default anyway).
    --no-normalize        Opposite hint.
    -h, --help            Show this help.

BUILD:
    cargo build --example embed_wasmos_linked -p cognition --release"
    );
}
