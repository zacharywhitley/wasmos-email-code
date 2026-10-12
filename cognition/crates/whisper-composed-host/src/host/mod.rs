// Wasmtime host state for `dist/whisper-ort.wasm`, wired through
// wasmos-runtime rather than raw wasmtime.
//
// Verbatim structural sibling of
// `crates/piper-tts-composed-host/src/host/mod.rs`; the only diffs
// are the bindgen world (`whisper-composed` vs `piper-composed`),
// the wasi preopen mount name (`/models/whisper` vs
// `/models/piper-voice`), and the module doc.
//
// Design (Path A of docs/wasmos-integration-plan.md):
//
//   - `HostState` wraps `wasmos_runtime::HostState` and adds our own
//     `ort_table` for the `host:onnx-runtime` session resources plus
//     a `model_dir` PathBuf mirroring the wasi-preopen setup.
//   - `WasiView` for our `HostState` delegates to the inner wasmos
//     view — every wasi:* call the composed component makes lands in
//     the WasiCtx wasmos built for us.
//   - `add_to_linker_composed` wires: wasmos's full linker surface
//     (`wasmos_runtime::add_all_to_linker`), wasi:preview2 via
//     `wasmtime_wasi::p2::add_to_linker_async`, the shared
//     `host:onnx-runtime/runtime@0.1.0` handler from
//     `wasmos-host-primitives`, and the
//     `host:artifact-service/service@0.2.0` handler from
//     `wasmos-artifact-service-host`.
//
// The composed component only imports `host:onnx-runtime` + wasi:*
// + `tegmentum:ai/cancel`; every wasmos-registered interface is dead
// weight at runtime.  That's fine — registering an unused import in
// the linker is free.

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

// bindgen! against the `whisper-composed` world in
// wit/world.wit. `with:` substitutes the imported
// `host:onnx-runtime/runtime` Layer-1 primitive with the shared
// `wasmos-host-primitives` implementation so bindgen doesn't
// re-generate the interface — it just references it. The world type
// (`WhisperComposed::instantiate_async`) and the `transcribe` export
// are still generated.
mod bindings {
    // Session-1 ONNX slice (2026-10-11): `with:` for onnx dropped;
    // import satisfied via the bridge pattern in `add_to_linker_composed`.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "whisper-composed",
        imports: { default: trappable },
        exports: { default: async },
    });
}

pub use bindings::WhisperComposed;
/// Pre-instantiated wrapper for the whisper-composed world.
/// Bindgen with `async: true` generates this alongside the entry
/// type; kept as an alias for callers that want to cache Linker
/// resolution across transcribe calls.
pub use bindings::WhisperComposedPre;
pub use bindings::exports;

/// Store-attached state.  See the module docstring for the field
/// split between wasmos and this crate.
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
    /// Non-cancellable calls default to `|| false`; callers wiring
    /// a real signal use [`HostState::with_cancel`].
    pub cancel_probe: CancelProbe,
}

impl HostState {
    /// Build a HostState wired for the composed-plug path.
    ///
    /// `model_dir` is the parent dir that holds one or more whisper
    /// bundles — matches the convention `cognition-models/` follows.
    /// The `whisper` sub-directory of `model_dir` is what gets
    /// preopened at `/models/whisper` (matches how
    /// `inference-provider-ort` resolves `load("whisper")` →
    /// `<INFLECT_MODEL_DIR>/whisper/<file>` on the wasm side, with
    /// `INFLECT_MODEL_DIR` defaulting to `/models`).
    ///
    /// Read-only preopen — the composed pipeline never writes to
    /// disk (the transcript it produces comes back through the
    /// component's return, not a file).
    pub fn new_composed(model_dir: PathBuf) -> Self {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio().inherit_env();
        // Preopen the model_dir at /models — inference-provider-ort's
        // `load(name)` resolves to `${INFLECT_MODEL_DIR}/<name>/`
        // (default `INFLECT_MODEL_DIR=/models`).  Whisper's guest
        // calls `load("whisper-encoder")` + `load("whisper-decoder")`
        // — two SIBLING bundles, not one nested one.  Piper's inherit
        // shape (`/models/piper-voice`) was single-bundle so a
        // deeper preopen worked; the copy-from-piper scaffolding
        // carried that path through unchanged and broke the two-
        // bundle whisper resolution.  Point at model_dir directly so
        // subdirs `<model_dir>/whisper-encoder/` and `<model_dir>/
        // whisper-decoder/` surface at `/models/whisper-encoder` and
        // `/models/whisper-decoder` respectively.
        builder
            .preopened_dir(&model_dir, "/models", FsPerms::ReadOnly)
            .expect("preopen whisper model dir");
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

    /// Overwrite the cancel probe in place.  Needed by a
    /// persistent-Instance path: reusing a cached HostState across
    /// transcribe calls means each call has to swap in its own
    /// per-request probe (or clear back to default via
    /// [`Self::clear_cancel`]) before invoking the guest.  Without
    /// this setter every reused HostState would keep firing whichever
    /// probe the FIRST call installed.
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
/// Wired through `add_to_linker_composed` below.  The trappable
/// variant of bindgen (imports: { default: trappable }) puts the
/// return type in a Result; is-cancelled itself never traps, so we
/// always return Ok.
impl bindings::tegmentum::ai::cancel::Host for HostState {
    fn is_cancelled(&mut self) -> wasmtime::Result<bool> {
        Ok((self.cancel_probe)())
    }
}

/// Phantom HasData marker so `bindings::tegmentum::ai::cancel::
/// add_to_linker::<HostState, CancelData>(...)` can wire the getter.
/// Same pattern as `wasmos-host-primitives-w48::onnx::OnnxRuntimeData`.
struct CancelData;

impl HasData for CancelData {
    type Data<'a> = &'a mut HostState;
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        // Delegate to wasmos's WasiView impl — the WasiCtx and the
        // wasi_table live on `self.wasmos`, and only wasmos can hand
        // out a mutable reference to its private `wasi_table`.
        self.wasmos.ctx()
    }
}

/// Wire wasmos's full linker surface + wasi + `host:onnx-runtime` +
/// `host:artifact-service` + `tegmentum:ai/cancel` into `linker`.
/// Structurally identical to the sibling piper / detect / embed /
/// inflect wasmos-linked crates' `add_to_linker_composed`; only the
/// state type + bindgen target differ.
///
/// The artifact-service installer needs an `Engine` + `Component`
/// reference (the abstraction handler is bridged onto the wasmtime
/// linker via `sync_bridge_resource::install_host_call`, which walks
/// the component's imports to discover which resource types to wire).
///
/// `artifact_root` is the directory the FsRoot backend serves lookup
/// calls out of — the same on-disk layout `HostState.model_dir`
/// mirrors on the wasi preopen side.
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
        // Slice-2A/2B bridge pattern.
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
    // tegmentum:ai/cancel — bindgen-generated single-fn linker
    // helper.  Points at the same HostState the Host impl is on;
    // no separate ctor / table needed.
    bindings::tegmentum::ai::cancel::add_to_linker::<HostState, CancelData>(
        linker,
        |s: &mut HostState| s,
    )
    .map_err(anyhow::Error::from)?;
    Ok(())
}

/// Install the ADR-0029 abstraction-side satisfier for
/// `host:artifact-service/service@0.2.1` onto `linker`.  Bridges the
/// abstraction `HostArtifactServiceHost` (a
/// `wasmos_runtime_api::SyncHostCall`) onto the raw wasmtime linker
/// via `wasmos_runtime_select::sync_bridge_resource::install_host_call`.
///
/// Mirrors `piper-tts-composed-host::install_artifact_service_abstraction`
/// verbatim — the wiring is state-type-agnostic.
///
/// The handler is stateful (holds a side-table of resolved artifact
/// reps keyed by u32).  One handler is installed per host process
/// and shared across every Store — safe because the internal state
/// is Mutex-guarded and each guest instantiation gets fresh wasmtime
/// `ResourceAny` values that the bridge marshals through its own
/// per-store `BridgeCtx`.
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
