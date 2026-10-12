// Wasmtime host state for `dist/trocr-ort.wasm`, wired through
// wasmos-runtime rather than raw wasmtime.
//
// Verbatim structural sibling of
// `crates/whisper-composed-host/src/host/mod.rs`; the only diffs
// are the bindgen world (`trocr-composed` vs `whisper-composed`),
// the world type name (`TrocrComposed` vs `WhisperComposed`),
// and the module doc.

use std::path::PathBuf;
use std::sync::Arc;

use wasmtime::component::{Component, HasData, Linker, ResourceTable};
use wasmtime::Engine;
use wasmtime_wasi::{FsPerms, WasiCtxBuilder, WasiCtxView, WasiView};

/// Cheap-clone probe: called by the cancel Host impl to answer
/// "should the guest stop?" Boxed so callers can plug arbitrary
/// backing (an AtomicBool, a cognition_llm::CancelSignal, a
/// shared watchdog, ...) without HostState knowing which.
///
/// Default is `|| false` — non-cancellable calls see the same
/// behavior they did before the WIT cancel import landed.
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

// bindgen! against the `trocr-composed` world in
// wit/world.wit. `with:` substitutes the imported
// `host:onnx-runtime/runtime` Layer-1 primitive with the shared
// `wasmos-host-primitives` implementation so bindgen doesn't
// re-generate the interface — it just references it. The world type
// (`TrocrComposed::instantiate_async`) and both `ocr` / `read`
// exports are still generated.
mod bindings {
    // Session-1 ONNX slice (2026-10-11): the `with:` for `host:onnx-
    // runtime/runtime` is dropped — bindgen regenerates its own
    // typed interface stubs for the import but the composed-host
    // never calls the regenerated `add_to_linker`. The ONNX import
    // is instead satisfied via `wasmos_runtime_select::sync_bridge_
    // resource::install_host_call` in `add_to_linker_composed`.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "trocr-composed",
        imports: { default: trappable },
        exports: { default: async },
    });
}

pub use bindings::TrocrComposed;
/// Pre-instantiated wrapper for the trocr-composed world.
pub use bindings::TrocrComposedPre;
pub use bindings::exports;
pub use wasmos_host_primitives_w48::OrtSession;

/// Store-attached state.  Owns the WasiCtx and the resource tables
/// backing every host interface the composed component imports.
pub struct HostState {
    /// Wasmos's own state.  Owns the `WasiCtx` (populated via
    /// `HostState::with_wasi`), the wasmos resource tables, and every
    /// linker registration `add_all_to_linker` backs.
    pub wasmos: wasmos_runtime::HostState,
    /// Resource table backing the `host:onnx-runtime/runtime.session`
    /// resource type.  Kept separate from wasmos's internal tables so
    /// a borrow of one doesn't block the other; also because wasmos's
    /// tables are private and we can't share them.
    pub ort_table: ResourceTable,
    /// Directory the composed component's `inference-provider-ort`
    /// reads model bytes from.  Retained for logging/diagnostics;
    /// the wasi preopen is what the guest actually sees.
    pub model_dir: PathBuf,
    /// Per-call cancel probe.  Guest polls this via
    /// `tegmentum:ai/cancel.is-cancelled` between decoder steps.
    /// Non-cancellable calls default to `|| false`.
    pub cancel_probe: CancelProbe,
}

impl HostState {
    /// Build a HostState wired for the composed-plug path.
    ///
    /// `model_dir` is the parent dir that holds the TrOCR bundles
    /// — `trocr-encoder/` and `trocr-decoder/` subdirectories match
    /// the two-graph convention `inference-provider-ort` resolves
    /// `load(name)` against.
    ///
    /// Read-only preopen — the composed pipeline never writes to
    /// disk (the recognition it produces comes back through the
    /// component's return, not a file).
    pub fn new_composed(model_dir: PathBuf) -> Self {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio().inherit_env();
        // Preopen `model_dir` at `/models` — inference-provider-ort's
        // `load(name)` resolves to `${INFLECT_MODEL_DIR}/<name>/`
        // (default `INFLECT_MODEL_DIR=/models`).  The TrOCR guest
        // calls `load("trocr-encoder")` + `load("trocr-decoder")` —
        // two SIBLING bundles, matching whisper's shape.
        builder
            .preopened_dir(&model_dir, "/models", FsPerms::ReadOnly)
            .expect("preopen trocr model dir");
        let wasi_ctx = builder.build();

        let wasmos = wasmos_runtime::HostState::with_wasi(wasi_ctx);

        Self {
            wasmos,
            ort_table: ResourceTable::new(),
            model_dir,
            cancel_probe: default_probe(),
        }
    }

    /// Install a cancel probe on this state (builder shape).
    pub fn with_cancel(mut self, probe: CancelProbe) -> Self {
        self.cancel_probe = probe;
        self
    }

    /// Overwrite the cancel probe in place — needed by a
    /// persistent-Instance path reusing a HostState across calls.
    pub fn set_cancel(&mut self, probe: CancelProbe) {
        self.cancel_probe = probe;
    }

    /// Reset the cancel probe to the always-false default.
    pub fn clear_cancel(&mut self) {
        self.cancel_probe = default_probe();
    }
}

fn default_probe() -> CancelProbe {
    Arc::new(|| false)
}

/// Satisfier for `tegmentum:ai/cancel.is-cancelled` — the guest's
/// poll returns the current value of `HostState::cancel_probe()`.
impl bindings::tegmentum::ai::cancel::Host for HostState {
    fn is_cancelled(&mut self) -> wasmtime::Result<bool> {
        Ok((self.cancel_probe)())
    }
}

/// Phantom HasData marker so `bindings::tegmentum::ai::cancel::
/// add_to_linker::<HostState, CancelData>(...)` can wire the getter.
struct CancelData;

impl HasData for CancelData {
    type Data<'a> = &'a mut HostState;
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        self.wasmos.ctx()
    }
}

/// Wire wasmos's full linker surface + wasi + `host:onnx-runtime` +
/// `host:artifact-service` + `tegmentum:ai/cancel` into `linker`.
/// Structurally identical to whisper-composed-host's
/// `add_to_linker_composed`; only the state type + bindgen target
/// differ.
pub fn add_to_linker_composed(
    engine: &Engine,
    linker: &mut Linker<HostState>,
    component: &Component,
    artifact_root: PathBuf,
) -> anyhow::Result<()> {
    wasmos_runtime::add_all_to_linker(linker, |s: &mut HostState| &mut s.wasmos)
        .map_err(anyhow::Error::from)?;
    wasmtime_wasi::p2::add_to_linker_async::<HostState>(linker)
        .map_err(anyhow::Error::from)?;
    {
        // Session-1 ONNX slice: install `HostOrtRuntime` via the
        // Slice-2A/2B bridge pattern (w48::onnx is now a thin
        // re-export of the sibling `wasmos_host_primitives::onnx`
        // abstraction — no bindgen output in-crate).
        let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
            Arc::new(wasmos_host_primitives_w48::onnx::HostOrtRuntime::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)?;
    }
    install_artifact_service_abstraction(engine, linker, component, artifact_root)?;
    bindings::tegmentum::ai::cancel::add_to_linker::<HostState, CancelData>(
        linker,
        |s: &mut HostState| s,
    )
    .map_err(anyhow::Error::from)?;
    Ok(())
}

/// Install the ADR-0029 abstraction-side satisfier for
/// `host:artifact-service/service@0.2.1` onto `linker`.  Mirrors
/// whisper-composed-host's helper verbatim — the wiring is
/// state-type-agnostic.
pub fn install_artifact_service_abstraction(
    engine: &Engine,
    linker: &mut Linker<HostState>,
    component: &Component,
    artifact_root: PathBuf,
) -> anyhow::Result<()> {
    let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> = Arc::new(
        wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::new(
            wasmos_artifact_service_host::FsRootBackend::new(artifact_root),
        ),
    );
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
        engine,
        linker,
        component,
        wasmos_artifact_service_host::abstraction::INTERFACE_NAME,
        handler,
    )
    .map_err(anyhow::Error::from)?;
    Ok(())
}
