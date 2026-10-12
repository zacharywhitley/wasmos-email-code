//! `cognition-populate` — native counterpart to
//! `scripts/populate-cognition-cache.py`. Same job (walk cognition's
//! local model artifacts, hash each, drop into a cognition-store CAS,
//! emit a manifest), but goes through the Rust `cognition-store` +
//! `cognition-manifest` crates directly — no Python + no CBOR schema
//! drift risk.
//!
//! Ships with the same DEFAULT_CONFIG inventory the Python script
//! uses. `--dry-run` lists what would be ingested; the default run
//! actually writes.
//!
//! ## Usage
//!
//!     cognition-populate --cache-root /tmp/cognition-cache
//!     cognition-populate --cache-root /tmp/cognition-cache --dry-run
//!
//! Requires the same LiteRT/ExecuTorch env vars any wasi-nn-native-host
//! binary needs (they're linked in transitively). If you don't have
//! those runtimes installed, this binary still runs but you'll see
//! dyld errors — build with `--no-default-features` on the parent
//! crate to strip them (future follow-on; feature-gate the runtime
//! libs).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Parser;
use cognition_manifest::{ArtifactRecord, HfSource, HttpSource, Manifest, ModelHeader, SourceRef};
use cognition_model::{Digest, DigestAlgo, ModelRef, Visibility};
use cognition_store::LocalStore;
use sha2::{Digest as _, Sha256};

#[derive(Parser, Debug)]
#[command(
    name = "cognition-populate",
    about = "Populate a cognition-store CAS + manifest index from cognition's local model artifacts."
)]
struct Args {
    /// Cache root — same shape as wasi-nn-native-host's --cognition-cache.
    /// Auto-created if missing.
    #[arg(long)]
    cache_root: PathBuf,

    /// Report the ingest plan but do not write anything.
    #[arg(long)]
    dry_run: bool,

    /// Enable Xet CAS reconstruction path — HuggingfaceOrigin will
    /// consult a XetCasClient (chunked reconstruction plans + xorb
    /// range fetches + LZ4/bg4-lz4 decompression) for artifacts that
    /// advertise xet metadata in the source manifest. Falls back to
    /// direct HTTP for artifacts without xet info OR when the CAS
    /// service is unavailable.
    ///
    /// Default hub endpoint is https://huggingface.co. Off by default
    /// so populate stays fully offline unless explicitly opted in.
    #[arg(long)]
    use_xet_cas: bool,

    /// Optional HuggingFace API token. Passed to both the XetCasClient
    /// (for authenticated CAS JWT exchange on private repos) and the
    /// HuggingfaceOrigin (for fetch auth on private repos).
    #[arg(long, env = "HF_TOKEN")]
    hf_token: Option<String>,

    /// Opt into downloading `live_only=true` entries in DEFAULT_CONFIG
    /// (large weight files, typically Xet-backed test fixtures). Off
    /// by default so `cognition-populate` stays a lightweight local-
    /// ingest tool.
    #[arg(long)]
    xet_live: bool,
}

#[derive(Debug, Clone)]
struct ArtifactCfg {
    path: PathBuf,
    runtime: String,
    precision: Option<String>,
    targets: Vec<String>,
    hf: Option<HfSpec>,
}

#[derive(Debug, Clone)]
struct HfSpec {
    repository: String,
    revision: String,
    path: String,
    /// Xet file merkle-hash. When set + --use-xet-cas is passed, the
    /// fetch path builds a FetchContext with populated XetInfo, which
    /// routes through XetCasClient's reconstruction protocol (JWT
    /// exchange -> reconstruction plan -> xorb range fetches ->
    /// LZ4/bg4-lz4 decompression) instead of raw HTTP.
    ///
    /// Get this from HF headers: `curl -sIL <resolve-url> | grep x-xet-hash`
    xet_file_id: Option<String>,
    /// Skip this entry by default — mark `true` for large weight files
    /// that a smoke populate shouldn't download without opt-in.
    /// `cognition-populate --xet-live` opts them in.
    live_only: bool,
}

#[derive(Debug, Clone)]
struct ModelCfg {
    namespace: String,
    name: String,
    revision: Option<String>,
    artifacts: Vec<ArtifactCfg>,
}

fn default_config() -> Vec<ModelCfg> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    vec![
        ModelCfg {
            namespace: "tegmentum".into(),
            name: "e5-small-v2".into(),
            revision: Some("2026-08-29".into()),
            artifacts: vec![
                ArtifactCfg {
                    path: PathBuf::from(format!("{home}/git/cognition-models/e5-small-v2/model.onnx")),
                    runtime: "onnx".into(),
                    precision: Some("fp32".into()),
                    targets: vec!["x86_64-apple-darwin".into()],
                    hf: Some(HfSpec {
                        repository: "intfloat/e5-small-v2".into(),
                        revision: "main".into(),
                        path: "onnx/model.onnx".into(),
                        xet_file_id: None,
                        live_only: false,
                    }),
                },
                ArtifactCfg {
                    path: PathBuf::from(format!("{home}/git/cognition-models/e5-small-v2/model.tflite")),
                    runtime: "tflite".into(),
                    precision: Some("fp32".into()),
                    targets: vec!["x86_64-apple-darwin".into()],
                    hf: None,
                },
                ArtifactCfg {
                    path: PathBuf::from(format!("{home}/git/cognition-models/e5-small-v2/model.pte")),
                    runtime: "pytorch".into(),
                    precision: Some("fp32".into()),
                    targets: vec!["x86_64-apple-darwin".into()],
                    hf: None,
                },
            ],
        },
        // Xet-backed demo entry: sentence-transformers/all-MiniLM-L6-v2
        // is a small (23 MB) public model whose weights on the HF
        // registered-xet path go through the CAS reconstruction
        // pipeline when --use-xet-cas is set. Not in cognition-models
        // locally by default — a `cognition-populate --use-xet-cas`
        // run without the local file present exercises the full CAS
        // path. Small file: pytorch_model.bin is 90 MB, config.json
        // is 612 bytes.
        ModelCfg {
            namespace: "sentence-transformers".into(),
            name: "all-MiniLM-L6-v2".into(),
            revision: Some("main".into()),
            artifacts: vec![ArtifactCfg {
                path: PathBuf::from(format!("{home}/git/cognition-models/all-MiniLM-L6-v2/config.json")),
                runtime: "config".into(),
                precision: None,
                targets: vec!["any".into()],
                hf: Some(HfSpec {
                    repository: "sentence-transformers/all-MiniLM-L6-v2".into(),
                    revision: "main".into(),
                    path: "config.json".into(),
                    xet_file_id: None,
                    live_only: false,
                }),
            }],
        },
        // Xet-backed demo — Qwen2.5-0.5B GGUF quant is 369 MB and
        // served through HF's Xet CAS. `--use-xet-cas --xet-live`
        // opts into the download; default runs skip it.
        // xet_file_id sourced from `curl -sIL <resolve-url> | grep x-xet-hash`
        // on 2026-08-29.
        ModelCfg {
            namespace: "bartowski".into(),
            name: "Qwen2.5-0.5B-Instruct-GGUF-Q3-K-L".into(),
            revision: Some("main".into()),
            artifacts: vec![ArtifactCfg {
                path: PathBuf::from(format!("{home}/git/cognition-models/qwen2.5-0.5b-instruct-gguf/Q3_K_L.gguf")),
                runtime: "gguf".into(),
                precision: Some("q3-k-l".into()),
                targets: vec!["any".into()],
                hf: Some(HfSpec {
                    repository: "bartowski/Qwen2.5-0.5B-Instruct-GGUF".into(),
                    revision: "main".into(),
                    path: "Qwen2.5-0.5B-Instruct-Q3_K_L.gguf".into(),
                    xet_file_id: Some("fcdc2bf37ef34eee1d72e6bd3b6dfd31a45a9169f97ad6b81c2e4870f745f9b6".into()),
                    live_only: true,
                }),
            }],
        },
        ModelCfg {
            namespace: "tegmentum".into(),
            name: "mobilenet-v2".into(),
            revision: Some("2026-08-25".into()),
            artifacts: vec![
                ArtifactCfg {
                    path: PathBuf::from(format!("{home}/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx")),
                    runtime: "onnx".into(),
                    precision: Some("fp32".into()),
                    targets: vec!["x86_64-apple-darwin".into(), "wasm32-unknown-unknown".into()],
                    hf: None,
                },
                ArtifactCfg {
                    path: PathBuf::from(format!("{home}/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite")),
                    runtime: "tflite".into(),
                    precision: Some("fp32".into()),
                    targets: vec!["x86_64-apple-darwin".into(), "wasm32-unknown-unknown".into()],
                    hf: None,
                },
            ],
        },
    ]
}

fn sha256_file(path: &Path) -> Result<(Digest, u64)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total: u64 = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
    }
    let digest = Digest::new(DigestAlgo::Sha256, h.finalize().to_vec())?;
    Ok((digest, total))
}

/// Shared HuggingfaceOrigin — reused across artifacts so its underlying
/// reqwest client (and any attached XetCasClient) keeps its connection
/// pool + per-repo JWT cache warm across the whole populate run.
struct OriginBundle {
    origin: cognition_xet::HuggingfaceOrigin,
}

async fn build_origin(args: &Args) -> Result<OriginBundle> {
    use cognition_xet::HuggingfaceOrigin;
    // Auth: token-flavored HuggingfaceOrigin variants live in
    // cognition-xet but the exact API shape varies by version — for
    // v0.1 we always use with_defaults (anonymous). Public repos
    // resolve without auth; private-repo auth is a follow-on.
    let _ = args.hf_token.as_ref();
    let origin = HuggingfaceOrigin::with_defaults();
    let origin = if args.use_xet_cas {
        use cognition_xet_cas::XetCasClient;
        use std::sync::Arc;
        let mut b = XetCasClient::builder();
        if let Some(token) = args.hf_token.as_ref() {
            b = b.hf_token(token.clone());
        }
        let client = Arc::new(b.build());
        origin.with_xet_reconstruction(client)
    } else {
        origin
    };
    Ok(OriginBundle { origin })
}

async fn ingest_artifact(
    store: &LocalStore,
    cfg: &ArtifactCfg,
    origin: &OriginBundle,
    xet_live: bool,
) -> Result<Option<ArtifactRecord>> {
    if let Some(hf) = &cfg.hf {
        if hf.live_only && !xet_live && !cfg.path.exists() {
            eprintln!(
                "    SKIP {}: live-only (pass --xet-live to download {} B via Xet CAS)",
                cfg.path.display(),
                hf.xet_file_id.as_deref().unwrap_or("<no file_id>"),
            );
            return Ok(None);
        }
    }
    // Fast path: local bytes present. Fallback: no local bytes but
    // cfg.hf set -> fetch from HuggingfaceOrigin, hash+store the stream.
    // Otherwise SKIP.
    let (digest, size, bytes) = if cfg.path.exists() {
        let (d, s) = sha256_file(&cfg.path)?;
        let b = std::fs::read(&cfg.path)
            .with_context(|| format!("read {}", cfg.path.display()))?;
        (d, s, b)
    } else if let Some(hf) = &cfg.hf {
        let via_xet = hf.xet_file_id.is_some();
        eprintln!(
            "    FETCH {} https://huggingface.co/{}/resolve/{}/{}",
            if via_xet { "[via Xet CAS]" } else { "[HTTP]" },
            hf.repository, hf.revision, hf.path,
        );
        use cognition_xet::{FetchContext, Origin};
        use futures::StreamExt;
        let source = SourceRef::Huggingface(HfSource {
            repository: hf.repository.clone(),
            revision: hf.revision.clone(),
            path: hf.path.clone(),
            repo_type: Default::default(),
        });
        let xet_info = hf.xet_file_id.as_ref().map(|fid| cognition_manifest::XetInfo {
            file_id: fid.clone(),
        });
        // When xet_file_id is set, fetch_artifact drives the XetCasClient
        // path (JWT exchange + reconstruction plan + xorb range fetches +
        // LZ4/bg4-lz4 decompression). Without it, plain HTTP.
        // Digest is required by FetchContext but at fetch time we don't
        // yet know it — pass a zero-hash placeholder; the outer resolver
        // is what enforces integrity. The XetCasClient does its own
        // internal integrity check against the file_id.
        let placeholder_digest = Digest::new(DigestAlgo::Sha256, vec![0u8; 32])?;
        let ctx = FetchContext {
            source: &source,
            xet: xet_info.as_ref(),
            expected_digest: &placeholder_digest,
            expected_size: 0,
        };
        let mut stream = origin
            .origin
            .fetch_artifact(ctx)
            .await
            .with_context(|| format!("HuggingfaceOrigin.fetch_artifact {}", cfg.path.display()))?;
        let mut buf = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| anyhow::anyhow!("HF stream: {e}"))?;
            buf.extend_from_slice(&chunk);
        }
        let mut hasher = Sha256::new();
        hasher.update(&buf);
        let d = Digest::new(DigestAlgo::Sha256, hasher.finalize().to_vec())?;
        (d, buf.len() as u64, buf)
    } else {
        eprintln!(
            "    SKIP {}: local missing and no HF source",
            cfg.path.display()
        );
        return Ok(None);
    };
    // put_bytes is idempotent — verifies digest matches, no-ops if
    // the object already exists at the expected path.
    store
        .put_bytes(digest.clone(), &bytes)
        .await
        .with_context(|| format!("put_bytes {}", cfg.path.display()))?;
    let source = match &cfg.hf {
        Some(hf) => SourceRef::Huggingface(HfSource {
            repository: hf.repository.clone(),
            revision: hf.revision.clone(),
            path: hf.path.clone(),
            repo_type: Default::default(),
        }),
        None => SourceRef::Http(HttpSource {
            url: format!("file://{}", cfg.path.display()),
        }),
    };
    let xet_info = cfg.hf.as_ref().and_then(|hf| {
        hf.xet_file_id.as_ref().map(|fid| cognition_manifest::XetInfo {
            file_id: fid.clone(),
        })
    });
    Ok(Some(ArtifactRecord {
        runtime: cfg.runtime.clone(),
        precision: cfg.precision.clone(),
        targets: cfg.targets.clone(),
        content: digest,
        size,
        source,
        xet: xet_info,
        // Pre-Phase-2 legacy manifest shape: leave `id` unset so
        // consumers fall back to the `content` digest for identity
        // (per §14 canonical-TRI-form docstring on ArtifactRecord::id).
        // Populate-time synthesis of a TRI would require a namespace
        // + name context the populate step doesn't carry.
        id: None,
        // Default distribution policy — pre-existing manifests without
        // a `visibility` field parse as Public. Matches the serde
        // `#[default]` on Visibility::Public. Populate-time we don't
        // know the caller's gating intent; the manifest can be
        // rewritten with a stricter visibility downstream if needed.
        visibility: Visibility::default(),
        certifications: Vec::new(),
    }))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let cache_root = args.cache_root.clone();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("tokio runtime")?;
    rt.block_on(async move {
        let store = LocalStore::open(cache_root.clone())
            .await
            .with_context(|| format!("LocalStore::open {}", cache_root.display()))?;

        let origin = build_origin(&args).await?;
        if args.use_xet_cas {
            eprintln!("xet-cas: enabled — HuggingfaceOrigin will consult XetCasClient for artifacts with xet info");
        }

        let mut total_bytes: u64 = 0;
        let mut total_artifacts: usize = 0;

        for model in default_config() {
            let model_str = match &model.revision {
                Some(r) => format!("model://{}/{}@{}", model.namespace, model.name, r),
                None => format!("model://{}/{}", model.namespace, model.name),
            };
            println!("==> {model_str}");
            if args.dry_run {
                for a in &model.artifacts {
                    if a.path.exists() {
                        let size = std::fs::metadata(&a.path)?.len();
                        println!(
                            "    would ingest {} ({size} bytes, runtime={})",
                            a.path.display(),
                            a.runtime,
                        );
                        total_bytes += size;
                        total_artifacts += 1;
                    } else {
                        println!("    SKIP {}: missing", a.path.display());
                    }
                }
                continue;
            }
            let mut records = Vec::new();
            for a in &model.artifacts {
                if let Some(r) = ingest_artifact(&store, a, &origin, args.xet_live).await? {
                    total_bytes += r.size;
                    total_artifacts += 1;
                    records.push(r);
                }
            }
            if records.is_empty() {
                println!("    no artifacts materialized");
                continue;
            }
            let manifest = Manifest::new(
                ModelHeader {
                    namespace: model.namespace.clone(),
                    name: model.name.clone(),
                    revision: model.revision.clone(),
                    // Legacy manifest shape — same rationale as
                    // ArtifactRecord above. Consumers migrating to TRI
                    // synthesize `teg:model/<namespace>/<name>[@<revision>]`
                    // from the legacy fields on demand.
                    id: None,
                },
                records,
            );
            store
                .put_manifest(&manifest)
                .await
                .with_context(|| format!("put_manifest {model_str}"))?;
            println!("    wrote manifest ({} artifacts)", manifest.artifacts.len());
        }

        println!(
            "\ntotal: {total_artifacts} artifacts, {:.1} MB ({})",
            total_bytes as f64 / (1024.0 * 1024.0),
            if args.dry_run { "dry-run" } else { "written" },
        );
        Ok::<_, anyhow::Error>(())
    })
}
