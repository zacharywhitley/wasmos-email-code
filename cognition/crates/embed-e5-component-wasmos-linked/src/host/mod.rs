//! ADR-0029 abstraction-side driver state for
//! `embed-e5.composed.wasm`. Same shape as
//! `embed-component-wasmos-linked/src/host/mod.rs` — the two composed
//! artifacts bind the SAME `embedder-composed` WIT world (per
//! `docs/milestone-12-completion.md` §5.3), so the WIT mirror types
//! for `tegmentum:ai/embed` are literally the same as the M11 sibling.
//! Workload-specific differences here are the preopen mount path.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives::onnx::HostOrtRuntime;
use wasmos_runtime_api::{HostImports, Preopen, WasiEnvironment, WitVariant};

// ── WIT mirror types for `tegmentum:ai/embed` ──────────────────────
//
// Structurally identical to the M11 nomic sibling — the two composed
// artifacts share the world binding. Duplicating the types here
// rather than depending on the sibling crate keeps the two linked
// embedders build-independent (they're separate binaries with
// separate release cadences).

/// Mirror of `tegmentum:ai/embed.embed-task`. WIT declares as
/// `variant` (not `enum`), 4 payloadless cases.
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

/// Build the [`HostImports`] the composed embed-e5 artifact needs at
/// runtime. Same shape as detect / embed: ORT + artifact-service.
pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

/// Build the [`WasiEnvironment`] the composed embed-e5 artifact runs
/// under.  Mounts `model_dir` read-only at `/models` (guest walks
/// into `/models/<bundle-name>/`).
///
/// **Preopen shape normalized 2026-09-26 PM** — same as the nomic
/// sibling.  The pre-normalization shape mounted `model_dir`
/// DIRECTLY at `/models/e5-small-v2`, forcing callers to pass
/// the specific bundle path rather than the parent (the same
/// anti-pattern the nomic runner was previously fixed to
/// avoid — nomic-specific `/models/nomic-embed-text-v1.5`
/// mount was retired because it "broke every non-nomic
/// embedder").  This variant flips to the parent-mount
/// convention so a downstream operator swapping in a different
/// e5-family checkpoint (e.g. e5-base, multilingual-e5) just
/// changes the `--model-dir` layout without touching the
/// runner.
///
/// The composed component's `inference-provider-ort` walks with
/// `load("e5-small-v2")`, resolving to
/// `${INFLECT_MODEL_DIR}/e5-small-v2/` (default `/models`).
/// The plugged `tokenizer-source` reads `tokenizer.json` from
/// the same mount.
pub fn build_wasi_environment(model_dir: PathBuf) -> WasiEnvironment {
    let mut env = WasiEnvironment::inherit_stdio();
    env.preopens
        .push(Preopen::read_only(model_dir, "/models"));
    env
}

/// SelectedRuntime construction — same feature-gated adapter pattern
/// as the sibling linked crates.
pub fn build_runtime() -> anyhow::Result<Arc<wasmos_runtime_select::SelectedRuntime>> {
    use wasmos_runtime_api::RuntimeConfig;
    let runtime =
        wasmos_runtime_select::SelectedRuntime::new(RuntimeConfig::default()).map_err(|e| {
            anyhow::anyhow!("wasmos-runtime-select: SelectedRuntime::new failed: {e}")
        })?;
    Ok(Arc::new(runtime))
}
