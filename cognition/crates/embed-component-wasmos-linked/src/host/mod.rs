//! ADR-0029 abstraction-side driver state for `embed.composed.wasm`.
//!
//! Sibling shape to `detect-component-wasmos-linked/src/host/mod.rs`
//! — see that module's docstring for the shared design rationale.
//! This module ships only the workload-specific bits (embedder-composed
//! world's WIT surface, model_dir preopen path).

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives::onnx::HostOrtRuntime;
use wasmos_runtime_api::{HostImports, Preopen, WasiEnvironment, WitVariant};

// ── WIT mirror types for `tegmentum:ai/embed` ──────────────────────

/// Mirror of `tegmentum:ai/embed.embed-task`. WIT declares this as a
/// `variant` with four payloadless cases (not an `enum` — see
/// `wit/embed.wit`); we mirror the `variant` shape so the wire lift
/// stays exact.
#[derive(Debug, Clone, Copy, PartialEq, WitVariant)]
pub enum EmbedTask {
    Document,
    Query,
    Classification,
    Clustering,
}

/// Mirror of `tegmentum:ai/embed.embed-error`. Three arms with
/// `String` payloads.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum EmbedError {
    InvalidInput(String),
    InferenceFailed(String),
    Unsupported(String),
}

// ── Registration helpers ───────────────────────────────────────────

/// Build the [`HostImports`] the composed embed artifact needs at
/// runtime. Same shape as the detect sibling: ORT + artifact-service,
/// nothing else.
pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

/// Build the [`WasiEnvironment`] the composed embed artifact runs
/// under. Mounts `model_dir` read-only at `/models` — the composed
/// component's `inference-provider-ort` resolves `load(name)` to
/// `${INFLECT_MODEL_DIR}/<name>/` (default `/models`).
///
/// Historically this crate was nomic-specific and preopened at
/// `/models/nomic-embed-text-v1.5` directly.  That hardcoded shape
/// broke every non-nomic embedder (MiniLM / mpnet / e5 / gte),
/// which resolve to different bundle names.  Mirror whisper-
/// composed-host's `801289e5` fix: preopen at `/models` and let
/// each embedder's guest name its own bundle subdir.  The caller
/// lays out `<model_dir>/<bundle-name>/{model.onnx,tokenizer.json}`
/// per the guest crate's `load(...)` call.  No writable scratch
/// preopen (the composed component's on-CPU inference is pure).
pub fn build_wasi_environment(model_dir: PathBuf) -> WasiEnvironment {
    let mut env = WasiEnvironment::inherit_stdio();
    env.preopens
        .push(Preopen::read_only(model_dir, "/models"));
    env
}

/// SelectedRuntime construction — same shape as detect. Feature-
/// gated adapter (wasmtime-lts by default).
pub fn build_runtime() -> anyhow::Result<Arc<wasmos_runtime_select::SelectedRuntime>> {
    use wasmos_runtime_api::RuntimeConfig;
    let runtime =
        wasmos_runtime_select::SelectedRuntime::new(RuntimeConfig::default()).map_err(|e| {
            anyhow::anyhow!("wasmos-runtime-select: SelectedRuntime::new failed: {e}")
        })?;
    Ok(Arc::new(runtime))
}
