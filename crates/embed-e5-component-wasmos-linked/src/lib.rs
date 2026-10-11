// ADR-0029 abstraction-side embedder for `embed-e5.composed.wasm`.
// See `embed-component-wasmos-linked/src/lib.rs` (M11 nomic sibling)
// for the shared abstraction pipeline shape. This crate exposes a
// second entry point `run_embed_raw` returning `Result<Vec<f32>,
// EmbedError>` so the e2e test can positively assert on the WIT-side
// reject-at-boundary variants (Unsupported / InvalidInput) added by
// M12 acceptance cases 3 and 4.
//
// The sibling `embed-e5-component-wasmos-host` (raw-wasmtime
// regression control) was retired in the Q3 dep-discipline revisit;
// this crate is the single Embed-e5 embedder now.

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, Value};

pub use crate::host::{EmbedError, EmbedTask};
use crate::host::{build_host_imports, build_runtime, build_wasi_environment};

/// One embed() request. Shape inherited from the retired
/// embed-e5-wasmos-host's `EmbedRequest` so downstream tooling that
/// grew against the pre-Q3-revisit surface still fits.
pub struct EmbedRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub text: String,
    pub task: EmbedTask,
    pub target_dim: Option<u32>,
}

/// Result — the vector plus timing. Mirrors the sibling host's
/// `EmbedResult`.
#[derive(Debug, Clone, Serialize)]
pub struct EmbedResult {
    pub dim: usize,
    pub vector: Vec<f32>,
    pub inference_seconds: f64,
}

const EMBED_EXPORT: &str = "tegmentum:ai/embed#embed";

/// End-to-end happy path: compile the composed embed-e5 wasm, wire
/// the abstraction, invoke `embed()`, unwrap `Ok(_)` into
/// `EmbedResult`. Errors returned by `embed()` bubble as anyhow —
/// tests that expect an `Err(EmbedError::*)` should call
/// [`run_embed_raw`] instead.
pub fn run_embed(req: &EmbedRequest) -> Result<EmbedResult> {
    match run_embed_raw(req)? {
        (Ok(v), inference_seconds) => Ok(EmbedResult {
            dim: v.len(),
            vector: v,
            inference_seconds,
        }),
        (Err(e), _) => anyhow::bail!("embed() returned error: {e:?}"),
    }
}

/// Same as [`run_embed`] but returns the raw `Result<Vec<f32>,
/// EmbedError>` so the e2e test can positively assert on the WIT-side
/// reject-at-boundary variants (Unsupported / InvalidInput) added by
/// M12 acceptance cases 3 and 4.
///
/// ## Hostcall-fuel note (dropped from pre-port)
///
/// The pre-port called `store.set_hostcall_fuel(1 << 30)` to match
/// the M11 nomic sibling's raised default; e5-small-v2's ~133 MiB
/// weight is inside wasmtime-47's 128 MiB default anyway but the
/// raise made the two linked embedders exercise identical fuel
/// behaviour. wasmos-runtime-api doesn't expose that knob today —
/// see the M11 sibling's lib.rs comment for the follow-up shape.
pub fn run_embed_raw(
    req: &EmbedRequest,
) -> Result<(std::result::Result<Vec<f32>, EmbedError>, f64)> {
    let runtime = build_runtime().context("build wasmos runtime")?;
    let host_imports = build_host_imports(req.model_dir.clone());
    let wasi_env = build_wasi_environment(req.model_dir.clone());

    let source = ComponentSource::Path {
        path: req.component_wasm.clone(),
        name: Some(
            req.component_wasm
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "embed-e5.composed".into()),
        ),
    };

    let (result, inference_seconds) = block_on(async move {
        let compiled = runtime
            .compile_component(source, Default::default())
            .await
            .map_err(anyhow::Error::from)
            .context("compile composed embed-e5 wasm")?;

        let ctx = ExecutionContext::new()
            .with_wasi(wasi_env)
            .with_host_imports(host_imports);
        let mut instance = runtime
            .instantiate(&compiled, ctx)
            .await
            .map_err(anyhow::Error::from)
            .context("instantiate composed embed-e5 wasm")?;

        use wasmos_runtime_api::WitBridge;
        let args = vec![
            Value::String(req.text.clone()),
            req.task.to_value(),
            Value::Option(req.target_dim.map(|n| Box::new(Value::U32(n)))),
        ];

        let started = Instant::now();
        let vals = instance
            .call_export(EMBED_EXPORT, &args)
            .await
            .map_err(anyhow::Error::from)
            .context(format!("component trapped calling {EMBED_EXPORT}"))?;
        let inference_seconds = started.elapsed().as_secs_f64();

        let ret = vals
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("{EMBED_EXPORT} returned no values"))?;
        let raw = interpret_embed_return(ret)?;

        Ok::<_, anyhow::Error>((raw, inference_seconds))
    })?;

    Ok((result, inference_seconds))
}

/// Interpret a `Value::Result(...)` return holding `Ok(list<f32>)` or
/// `Err(embed-error)` into the raw `Result<Vec<f32>, EmbedError>` the
/// e2e test asserts on directly.
fn interpret_embed_return(
    ret: Value,
) -> Result<std::result::Result<Vec<f32>, EmbedError>> {
    use wasmos_runtime_api::WitBridge;
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            let list = match *boxed {
                Value::List(items) => items,
                other => anyhow::bail!(
                    "{EMBED_EXPORT} Ok payload: expected list, got {other:?}"
                ),
            };
            let mut out = Vec::with_capacity(list.len());
            for item in list {
                match item {
                    Value::F32(f) => out.push(f),
                    other => anyhow::bail!(
                        "{EMBED_EXPORT} list item: expected F32, got {other:?}"
                    ),
                }
            }
            Ok(Ok(out))
        }
        Value::Result(Ok(None)) => anyhow::bail!(
            "{EMBED_EXPORT}: Ok arm returned no payload (WIT declares list<f32>)"
        ),
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow::anyhow!(
                    "{EMBED_EXPORT}: Err arm returned no payload (WIT declares embed-error)"
                )
            })?;
            let err = EmbedError::from_value(*err_val)
                .map_err(|e| anyhow::anyhow!("lifting EmbedError from Value: {e}"))?;
            Ok(Err(err))
        }
        other => anyhow::bail!(
            "{EMBED_EXPORT} returned unexpected shape (expected Value::Result): {other:?}"
        ),
    }
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(fut)),
        Err(_) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build tokio current-thread runtime");
            rt.block_on(fut)
        }
    }
}

pub fn write_json_to(path: &Path, result: &EmbedResult) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let json = serde_json::to_vec_pretty(&serde_json::json!({
        "dim": result.dim,
        "inference_seconds": result.inference_seconds,
        "vector": result.vector,
    }))?;
    std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Cosine similarity of two equal-length vectors — kept verbatim
/// from pre-port; L2-normalised vectors reduce this to dot product.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len(), "cosine_similarity length mismatch");
    let mut dot = 0f32;
    let mut na = 0f32;
    let mut nb = 0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    let denom = (na.sqrt() * nb.sqrt()).max(1e-12);
    dot / denom
}

/// Parse a CLI-side task name into the WIT variant.
pub fn parse_task(s: &str) -> Result<EmbedTask, String> {
    match s.to_ascii_lowercase().as_str() {
        "document" => Ok(EmbedTask::Document),
        "query" => Ok(EmbedTask::Query),
        "classification" => Ok(EmbedTask::Classification),
        "clustering" => Ok(EmbedTask::Clustering),
        other => Err(format!(
            "unknown task '{other}'; expected one of: document, query, \
             classification, clustering"
        )),
    }
}

/// Proof-of-manifest-parse smoke test. Delegates to the extracted
/// wasmos-provider-manifest leaf crate.
pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<
    wasmos_provider_manifest::ProviderManifest,
    wasmos_provider_manifest::BootError,
> {
    wasmos_provider_manifest::parse_manifest_from_wasm(bytes)
}
