//! ADR-0029 abstraction-side driver state for `inflect.composed.wasm`.
//!
//! Sibling shape to `detect-component-wasmos-linked/src/host/mod.rs`
//! — see that module's docstring for the shared design rationale.
//! Workload-specific bits here:
//!
//!   - Writable-scratch preopen at `/` (for
//!     `phonemizer-provider-piper` writing espeak-ng data on first
//!     call); `tempfile::TempDir` is leaked so the OS-level directory
//!     stays alive for the process. Carried forward from the
//!     pattern the retired sibling `-wasmos-host` crate used.
//!   - Dual model_dir preopens (`/models/inflect-nano` +
//!     `/models/inflect-micro`) so the wasm provider finds files
//!     under either name.
//!   - The pre-port also carried TVM scaffolding (a second
//!     `bindings_tvm` module + `add_to_linker_composed_tvm` helper).
//!     Neither main.rs nor tests/e2e.rs invoked it, so this port
//!     drops it; a follow-up can add a `HostTvmRuntime::install_on`
//!     branch to [`build_host_imports`] when a consumer needs it.

use std::path::PathBuf;
use std::sync::Arc;

use tvm_wasmtime::SharedTvmHost;
use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives::onnx::HostOrtRuntime;
use wasmos_host_primitives::tvm::HostTvmRuntime;
use wasmos_runtime_api::{HostImports, Preopen, WasiEnvironment, WitRecord, WitVariant};

// ── WIT mirror types for `tegmentum:ai/speech` ─────────────────────

/// Mirror of `tegmentum:ai/speech.synthesis-options`. Five optional
/// fields; the composed component's reference implementation applies
/// documented defaults when a field is `None`.
///
/// The pre-port CLI + tests only populate `speed`, `variation`, and
/// `seed` (voice/language default to `None`); keeping all five here
/// so a caller wanting voice/language selection can drop them in
/// without an intermediate record definition.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct SynthesisOptions {
    pub speed: Option<f32>,
    pub variation: Option<f32>,
    pub seed: Option<u64>,
    pub voice: Option<String>,
    pub language: Option<String>,
}

/// Mirror of `tegmentum:ai/speech.audio`. Uncompressed 32-bit float
/// PCM plus sample-rate + channel count.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: u32,
    pub samples: Vec<f32>,
}

/// Mirror of `tegmentum:ai/speech.speech-error`. Three arms with
/// `String` payloads.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum SpeechError {
    InvalidInput(String),
    InferenceFailed(String),
    Unsupported(String),
}

// ── Registration helpers ───────────────────────────────────────────

/// Build the [`HostImports`] the composed ORT inflect artifact
/// (`inflect.composed.wasm`) needs at runtime. Same shape as the
/// other linked embedders: ORT + artifact-service.
pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

/// Build the [`HostImports`] the composed TVM inflect artifact
/// (`inflect.composed.tvm.wasm`) needs at runtime — same shape as
/// [`build_host_imports`] but installs the Tiered-VM-capable
/// [`HostTvmRuntime`] in place of `HostOrtRuntime`, alongside
/// artifact-service.
///
/// `tvm_host` is the shared Tiered-VM state the guest reaches for
/// via `host:tvm-runtime/runtime.session.load-by-handle` /
/// `load-by-handles`; hand a fresh [`SharedTvmHost::new`] if the
/// consumer doesn't need to co-share regions across instantiations,
/// or clone one from a longer-lived owner otherwise. See the
/// pre-retirement `add_to_linker_composed_tvm` scaffolding for the
/// wire this replaces.
///
/// Consumer example (there is no `run_synthesize_tvm` in `lib.rs`
/// today; add one that mirrors `run_synthesize` but calls this
/// helper with the TVM composed artifact when a consumer materializes):
///
/// ```ignore
/// let imports = build_host_imports_tvm(model_dir.clone(), tvm_host);
/// let ctx = ExecutionContext::new().with_wasi(env).with_host_imports(imports);
/// let mut instance = runtime.instantiate(&compiled_tvm, ctx).await?;
/// let vals = instance.call_export("tegmentum:ai/speech#synthesize", &args).await?;
/// ```
pub fn build_host_imports_tvm(model_dir: PathBuf, tvm_host: SharedTvmHost) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostTvmRuntime::new().with_tiered_vm(tvm_host).install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

/// Build the [`WasiEnvironment`] the composed inflect artifact runs
/// under. Three preopens:
///
///   1. A per-instance writable scratch tempdir at `/` — for
///      `phonemizer-provider-piper` writing espeak-ng data on first
///      call. The `tempfile::TempDir` is leaked so the OS-level dir
///      stays alive for the process; OS reclaims it on exit. Carried
///      forward from the pattern the retired sibling `-wasmos-host`
///      crate used.
///   2. `model_dir` read-only at `/models/inflect-nano`.
///   3. `model_dir` read-only at `/models/inflect-micro`.
///
/// The wasm provider tries both `-nano` and `-micro` names; whichever
/// its config points at wins.
pub fn build_wasi_environment(model_dir: PathBuf) -> WasiEnvironment {
    let scratch = tempfile::tempdir().expect("phonemizer scratch tempdir");
    let scratch_path = scratch.path().to_path_buf();
    // Leak the TempDir so the OS-level directory stays alive for the
    // process; the OS reclaims it on exit. Same pattern as the
    // sibling host crate.
    let _leak: &'static tempfile::TempDir = Box::leak(Box::new(scratch));

    let mut env = WasiEnvironment::inherit_stdio();
    env.preopens.push(Preopen::read_write(scratch_path, "/"));
    env.preopens
        .push(Preopen::read_only(&model_dir, "/models/inflect-nano"));
    env.preopens
        .push(Preopen::read_only(&model_dir, "/models/inflect-micro"));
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
