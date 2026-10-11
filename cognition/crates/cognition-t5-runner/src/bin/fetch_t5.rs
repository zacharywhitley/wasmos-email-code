//! Fetch T5's three-file bundle (tokenizer.json + encoder_
//! model.onnx + decoder_model.onnx) from HuggingFace via
//! xet-wasm's HuggingfaceOrigin. Same URL path production
//! resolver consumers take; idempotent (existing files are
//! skipped so warm caches don't re-download).
//!
//! # Usage
//!
//! ```text
//! cognition-t5-model-fetch \
//!     --repo Xenova/t5-small \
//!     --revision main \
//!     --out /tmp/t5-model
//! ```
//!
//! Writes:
//!   * OUT/tokenizer.json
//!   * OUT/encoder_model.onnx
//!   * OUT/decoder_model.onnx
//!
//! # Model choice
//!
//! `Xenova/t5-small` is the transformers.js-style export —
//! ships the `onnx/` subdirectory used by JS + Rust
//! consumers. HF's raw t5-small repo is PyTorch-only; the
//! Xenova mirror is the reliable ONNX source for CI-side
//! use. Same pattern the whisper CMP pack uses (see the
//! auto-memory `Xenova/whisper-tiny.en fetch fallback`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use cognition_manifest::{HfRepoType, HfSource, SourceRef};
use cognition_xet::{HttpOrigin, HuggingfaceOrigin, Origin};
use futures_util::StreamExt;

struct Args {
    repo: String,
    revision: String,
    out: PathBuf,
}

fn usage() -> &'static str {
    "cognition-t5-model-fetch — fetch T5 encoder+decoder+tokenizer via cognition-xet\n\n\
     USAGE:\n  \
       cognition-t5-model-fetch --repo REPO --out OUT [--revision REV]\n\n\
     REQUIRED:\n  \
       --repo REPO         HuggingFace repository (owner/name).\n  \
       --out OUT           Destination directory (created if missing).\n\n\
     OPTIONAL:\n  \
       --revision REV      Git revision (default: main).\n  \
       -h, --help          Show this help.\n\n\
     Writes:\n  \
       OUT/tokenizer.json           (from repo root)\n  \
       OUT/encoder_model.onnx       (from repo's onnx/ dir)\n  \
       OUT/decoder_model.onnx       (from repo's onnx/ dir)\n"
}

fn parse_args() -> Result<Args> {
    let mut repo: Option<String> = None;
    let mut revision: String = "main".into();
    let mut out: Option<PathBuf> = None;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--repo" => repo = Some(it.next().context("--repo needs a value")?),
            "--revision" => revision = it.next().context("--revision needs a value")?,
            "--out" => {
                out = Some(PathBuf::from(it.next().context("--out needs a value")?));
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
        out: out.context("--out is required")?,
    })
}

async fn fetch_one(
    origin: &HuggingfaceOrigin,
    repo: &str,
    revision: &str,
    hf_path: &str,
    out_path: &Path,
) -> Result<()> {
    if out_path.is_file() {
        let size = std::fs::metadata(out_path)?.len();
        eprintln!(
            "already present at {} ({} bytes) — no fetch",
            out_path.display(),
            size
        );
        return Ok(());
    }
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create_dir_all({})", parent.display()))?;
    }

    eprintln!(
        "fetching hf://{repo}@{revision}/{hf_path} → {}",
        out_path.display()
    );
    let source = SourceRef::Huggingface(HfSource {
        repository: repo.into(),
        revision: revision.into(),
        path: hf_path.into(),
        repo_type: HfRepoType::Model,
    });
    let mut stream = origin
        .fetch(&source)
        .await
        .map_err(|e| anyhow!("HuggingfaceOrigin::fetch: {e}"))?;

    let tmp_path = out_path.with_extension("tmp");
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
    tokio::fs::rename(&tmp_path, out_path).await.with_context(|| {
        format!("rename {} -> {}", tmp_path.display(), out_path.display())
    })?;
    eprintln!("done ({total} bytes)");
    Ok(())
}

async fn run(args: Args) -> Result<()> {
    let origin = HuggingfaceOrigin::new("https://huggingface.co", HttpOrigin::with_defaults());

    // Three files, three fetches. HF path shape:
    //   tokenizer.json           at repo root
    //   onnx/encoder_model.onnx  in the onnx/ subdir (Xenova export layout)
    //   onnx/decoder_model.onnx  same
    fetch_one(
        &origin,
        &args.repo,
        &args.revision,
        "tokenizer.json",
        &args.out.join("tokenizer.json"),
    )
    .await?;
    fetch_one(
        &origin,
        &args.repo,
        &args.revision,
        "onnx/encoder_model.onnx",
        &args.out.join("encoder_model.onnx"),
    )
    .await?;
    fetch_one(
        &origin,
        &args.repo,
        &args.revision,
        "onnx/decoder_model.onnx",
        &args.out.join("decoder_model.onnx"),
    )
    .await?;
    Ok(())
}

fn main() -> ExitCode {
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
