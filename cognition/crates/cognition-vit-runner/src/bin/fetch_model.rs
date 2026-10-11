//! Fetch a golden ONNX model from HuggingFace via
//! `cognition-xet::HuggingfaceOrigin` + write it into a
//! target dir. Same HTTP client path xet-wasm's production
//! consumers take, so what CI validates matches what
//! resolver + certification code would fetch in prod.
//!
//! # Usage
//!
//! ```text
//! cognition-model-fetch \
//!     --repo google/mobilenet_v2_1.0_224 \
//!     --revision main \
//!     --path onnx/model.onnx \
//!     --out /tmp/vit-model/model.onnx
//! ```
//!
//! Flags:
//!   --repo REPO         HuggingFace repository (owner/name).
//!   --revision REV      Git revision (default: main).
//!   --path PATH         File path inside the repo.
//!   --out OUT           Destination file path — parent dir
//!                       is created if missing.
//!   --repo-type KIND    model | dataset | space (default: model).
//!   --help, -h          Show this usage.
//!
//! # Why not just `curl`?
//!
//! Passing through xet-wasm's HuggingfaceOrigin gives:
//!   * URL-encoding of repo + path segments (a stray slash in
//!     `path` is handled cleanly).
//!   * Same reqwest client + defaults every xet-wasm consumer
//!     uses (retries, redirect policy, connection pooling).
//!   * A migration path — the same code that fetches today
//!     via `/resolve` gains Xet chunk-dedup once
//!     `with_xet_reconstruction` is wired to a client.
//!
//! Enabled behind the `fetch` cargo feature so the plain lib
//! check stays dylib-free.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use cognition_manifest::{HfRepoType, HfSource, SourceRef};
use cognition_xet::{HttpOrigin, HuggingfaceOrigin, Origin};
use futures_util::StreamExt;

struct Args {
    repo: String,
    revision: String,
    path: String,
    out: PathBuf,
    repo_type: HfRepoType,
}

fn usage() -> &'static str {
    "cognition-model-fetch — fetch an HF model artifact via cognition-xet\n\n\
     USAGE:\n  \
       cognition-model-fetch --repo REPO --path PATH --out OUT [options]\n\n\
     REQUIRED:\n  \
       --repo REPO         HuggingFace repository (owner/name).\n  \
       --path PATH         File path inside the repo.\n  \
       --out OUT           Destination file path (parent dir created).\n\n\
     OPTIONAL:\n  \
       --revision REV      Git revision (default: main).\n  \
       --repo-type KIND    model | dataset | space (default: model).\n  \
       -h, --help          Show this help.\n"
}

fn parse_args() -> Result<Args> {
    let mut repo: Option<String> = None;
    let mut revision: String = "main".into();
    let mut path: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut repo_type = HfRepoType::Model;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--repo" => {
                repo = Some(it.next().context("--repo needs a value")?);
            }
            "--revision" => {
                revision = it.next().context("--revision needs a value")?;
            }
            "--path" => {
                path = Some(it.next().context("--path needs a value")?);
            }
            "--out" => {
                out = Some(PathBuf::from(it.next().context("--out needs a value")?));
            }
            "--repo-type" => {
                let v = it.next().context("--repo-type needs a value")?;
                repo_type = match v.as_str() {
                    "model" => HfRepoType::Model,
                    "dataset" => HfRepoType::Dataset,
                    "space" => HfRepoType::Space,
                    other => anyhow::bail!("unknown --repo-type: {other}"),
                };
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown flag {other}\n{}", usage()),
        }
    }
    Ok(Args {
        repo: repo.context("--repo is required")?,
        revision,
        path: path.context("--path is required")?,
        out: out.context("--out is required")?,
        repo_type,
    })
}

async fn run(args: Args) -> Result<()> {
    // Idempotency: if the target already exists, treat as
    // pre-populated (CI cache path). Prevents redundant downloads
    // on cache hits.
    if args.out.is_file() {
        let size = std::fs::metadata(&args.out)?.len();
        eprintln!(
            "already present at {} ({} bytes) — no fetch",
            args.out.display(),
            size
        );
        return Ok(());
    }

    if let Some(parent) = args.out.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create_dir_all({})", parent.display()))?;
    }

    let origin = HuggingfaceOrigin::new("https://huggingface.co", HttpOrigin::with_defaults());
    let source = SourceRef::Huggingface(HfSource {
        repository: args.repo.clone(),
        revision: args.revision.clone(),
        path: args.path.clone(),
        repo_type: args.repo_type,
    });

    eprintln!(
        "fetching hf://{}@{}/{} → {}",
        args.repo,
        args.revision,
        args.path,
        args.out.display()
    );

    let mut stream = origin
        .fetch(&source)
        .await
        .map_err(|e| anyhow!("HuggingfaceOrigin::fetch: {e}"))?;

    let tmp_path = args.out.with_extension("tmp");
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .with_context(|| format!("create {}", tmp_path.display()))?;
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| anyhow!("stream chunk: {e}"))?;
        total += chunk.len() as u64;
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .context("write chunk")?;
    }
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .context("flush")?;
    drop(file);

    tokio::fs::rename(&tmp_path, &args.out)
        .await
        .with_context(|| format!("rename {} -> {}", tmp_path.display(), args.out.display()))?;

    eprintln!("done ({total} bytes)");
    Ok(())
}

fn main() -> ExitCode {
    // Optional env-var-driven tracing so `RUST_LOG=debug` gets
    // HuggingfaceOrigin's internal spans.
    let _ = tracing_subscriber::fmt::try_init();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(2);
        }
    };

    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("tokio runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    match rt.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fetch failed: {e:#}");
            ExitCode::FAILURE
        }
    }
}

// Silence dead-code warnings when Path only appears in the
// module docstring's ignore block, not the running code.
#[allow(dead_code)]
fn _touch_path_type(_: &Path) {}
