//! ADR-0029 abstraction-side driver state for `dist/piper.static-table.wasm`.
//!
//! Migrated 2026-10-11 (cognition ADR-0029 arc) from
//! `wasmtime::component::bindgen!` + `wasmtime::component::Linker<
//! HostState>` + `wasmos_runtime::add_all_to_linker` onto the
//! ADR-0029 abstraction surface — `HostImports` + `WasiEnvironment`
//! + a `#[host_iface(sync)]` cancel satisfier. Mirrors the
//! `whisper-composed-host` sibling (same host surface, inverse WIT
//! direction).
//!
//! Host surface the composed piper artifact actually imports:
//!
//!   - `host:onnx-runtime/runtime@0.1.0` via
//!     [`wasmos_host_primitives_w48::onnx::HostOrtRuntime::install_on`]
//!     (the w48 shim re-exports the abstraction-side handler landed in
//!     the Session-1 ONNX slice).
//!   - `host:artifact-service/service@0.2.1` via
//!     [`wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::install_on`].
//!   - `tegmentum:ai/cancel@0.1.0` via [`CancelHost`] below — a
//!     `#[host_iface(sync)]` handler owning a cheap-poll
//!     [`CancelProbe`] via a [`CancelProbeSlot`].
//!   - `wasi:*` via `ExecutionContext::with_wasi(WasiEnvironment)`.
//!
//! The umbrella `wasmos_runtime::add_all_to_linker` (which installed
//! a broader `host:*`/`wasmos:host/*` set that the composed piper
//! guest never imported) retired in the migration — dead weight for
//! this workload.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::wasi::{Preopen, WasiEnvironment};
use wasmos_runtime_api::{host_iface, HostCallContext, HostImports, RuntimeResult};

/// Cheap-clone probe: called by the cancel `#[host_iface(sync)]`
/// handler to answer "should the guest stop?". Boxed so callers can
/// plug arbitrary backing (an AtomicBool, a
/// cognition_llm::CancelSignal, a shared watchdog, ...).
///
/// Default via [`default_cancel_probe`] is `|| false` — non-
/// cancellable calls see the same behavior they did before the WIT
/// cancel import landed.
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

/// WIT interface the [`CancelHost`] satisfier installs under.
///
/// Matches the composed component's import name — same shape as the
/// pre-migration bindgen target (`bindings::tegmentum::ai::cancel`).
pub const CANCEL_INTERFACE: &str = "tegmentum:ai/cancel@0.1.0";

/// Swappable probe slot used by [`CancelHost`]. Cheap-clonable
/// (Arc inside). Callers hold a copy to swap the backing per
/// request without rebuilding the handler.
///
/// Two methods — [`Self::set`] and [`Self::clear`] — mirror the
/// pre-migration `HostState::set_cancel` / `clear_cancel` builders
/// that the `#794` prerequisites added.
#[derive(Clone)]
pub struct CancelProbeSlot {
    inner: Arc<Mutex<CancelProbe>>,
}

impl CancelProbeSlot {
    /// Build a slot starting out with [`default_cancel_probe`]'s
    /// always-false probe.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(default_cancel_probe())),
        }
    }

    /// Build a slot pre-populated with `probe`. Equivalent to
    /// `Self::new()` followed by `set(probe)`.
    pub fn with_probe(probe: CancelProbe) -> Self {
        Self {
            inner: Arc::new(Mutex::new(probe)),
        }
    }

    /// Overwrite the current probe. The next guest poll sees the
    /// new backing. Mirrors the pre-migration
    /// `HostState::set_cancel`.
    pub fn set(&self, probe: CancelProbe) {
        *self.inner.lock().unwrap() = probe;
    }

    /// Reset the probe to the always-false default. Mirrors the
    /// pre-migration `HostState::clear_cancel`.
    pub fn clear(&self) {
        *self.inner.lock().unwrap() = default_cancel_probe();
    }

    /// Poll the current probe. Used by [`CancelHost::is_cancelled`].
    pub fn is_cancelled(&self) -> bool {
        let guard = self.inner.lock().unwrap();
        (guard)()
    }
}

impl Default for CancelProbeSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// `#[host_iface(sync)]` satisfier for [`CANCEL_INTERFACE`]. Holds
/// a [`CancelProbeSlot`] so callers can swap the backing probe per
/// request without rebuilding the handler.
///
/// Cheap poll — `is-cancelled` just dereferences the slot.
pub struct CancelHost {
    slot: CancelProbeSlot,
}

impl CancelHost {
    /// Wrap `slot` in a fresh handler. The caller usually holds a
    /// clone of the same slot to swap probes per request.
    pub fn new(slot: CancelProbeSlot) -> Self {
        Self { slot }
    }

    /// Register `self` on `imports` under [`CANCEL_INTERFACE`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(CANCEL_INTERFACE, self)
    }
}

#[host_iface(sync)]
impl CancelHost {
    /// `is-cancelled: func() -> bool` — the WIT seam the composed
    /// piper guest polls between sentence chunks. Cheap read of the
    /// backing slot.
    #[method("is-cancelled")]
    fn is_cancelled(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<bool> {
        Ok(self.slot.is_cancelled())
    }
}

/// Default "never cancel" probe used by non-cancellable callers.
pub fn default_cancel_probe() -> CancelProbe {
    Arc::new(|| false)
}

/// Build the [`HostImports`] the composed piper artifact needs at
/// runtime. Three interfaces:
///
///   - `host:onnx-runtime/runtime@0.1.0` — the C++-edge ORT
///     primitive the composed guest's `inference-provider-ort`
///     imports.
///   - `host:artifact-service/service@0.2.1` — the runtime name →
///     bytes primitive `inference-provider-ort` uses to load the
///     piper voice bundle. Backed by an [`FsRootBackend`] rooted at
///     `artifact_root`.
///   - `tegmentum:ai/cancel@0.1.0` — the cooperative-cancel probe
///     the sentence-chunk loop polls between sentences. `slot`
///     plugs the backing — pass [`CancelProbeSlot::new`] for the
///     always-false default.
///
/// `wasi:*` is installed by the adapter automatically via
/// `ExecutionContext::with_wasi(...)`; every other `host:*` or
/// `wasmos:*` interface the pre-migration umbrella registered is
/// dead weight for the composed piper artifact.
pub fn build_host_imports(artifact_root: PathBuf, slot: CancelProbeSlot) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(artifact_root)).install_on(imports);
    imports = CancelHost::new(slot).install_on(imports);
    imports
}

/// Build the [`WasiEnvironment`] the composed piper artifact runs
/// under. Mounts `<model_dir>/piper-voice` read-only at
/// `/models/piper-voice` — matches how `inference-provider-ort`
/// resolves `load("piper-voice")` → `${INFLECT_MODEL_DIR:-/models}/
/// piper-voice/<file>`.
///
/// Inherits stdio + env so the composed component's logging + its
/// `INFERENCE_PROVIDER_ORT_EP` / `ORT_EP` env-var picks reach it.
pub fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    let voice_dir = model_dir.join("piper-voice");
    WasiEnvironment::default()
        .with_preopen(Preopen::read_only(voice_dir, "/models/piper-voice"))
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn probe(flag: Arc<AtomicBool>) -> CancelProbe {
        Arc::new(move || flag.load(Ordering::Relaxed))
    }

    #[test]
    fn set_overwrites_prior_probe() {
        // Mirrors the pre-migration `HostState::set_cancel` test
        // (#794 prerequisite): reusing the slot across calls must
        // not keep the FIRST call's probe live after a swap.
        let a = Arc::new(AtomicBool::new(false));
        let b = Arc::new(AtomicBool::new(false));
        let slot = CancelProbeSlot::new();
        slot.set(probe(a.clone()));
        assert!(!slot.is_cancelled(), "initial: A=false");
        a.store(true, Ordering::Relaxed);
        assert!(slot.is_cancelled(), "A=true");
        slot.set(probe(b.clone()));
        assert!(!slot.is_cancelled(), "after swap: B=false");
        a.store(false, Ordering::Relaxed);
        b.store(true, Ordering::Relaxed);
        assert!(slot.is_cancelled(), "B=true");
    }

    #[test]
    fn clear_resets_to_default_false() {
        let flag = Arc::new(AtomicBool::new(true));
        let slot = CancelProbeSlot::new();
        slot.set(probe(flag.clone()));
        assert!(slot.is_cancelled(), "before clear: probe fires");
        slot.clear();
        assert!(!slot.is_cancelled(), "after clear: default false");
        flag.store(false, Ordering::Relaxed);
        assert!(!slot.is_cancelled());
    }

    #[test]
    fn with_probe_and_set_agree() {
        // Builder-shape and in-place setter produce observably
        // identical state.
        let flag_a = Arc::new(AtomicBool::new(true));
        let flag_b = Arc::new(AtomicBool::new(true));
        let via_ctor = CancelProbeSlot::with_probe(probe(flag_a));
        let via_setter = CancelProbeSlot::new();
        via_setter.set(probe(flag_b));
        assert!(via_ctor.is_cancelled());
        assert!(via_setter.is_cancelled());
    }
}
