//! Nanos-specific platform shims.
//!
//! Small on purpose: the delivery-layer pipeline
//! (`wasmos-delivery-boot`) is agnostic about where the CAS cache and
//! snapshot cache live, so a Nanos node only has to pin sensible
//! Nanos-native defaults and thread a [`RuntimeProvider`] into the
//! embedding hooks that eventually instantiate the resolved workload.
//!
//! ## Filesystem layout under Nanos
//!
//! Nanos exposes a single writable root filesystem — no chroot, no
//! `/var/lib`-per-service convention — so pick a memorable location
//! under `/wasmos/` that survives reboots when the disk image is
//! reused. Operators point at other paths via `WASMOS_CACHE_DIR` /
//! `WASMOS_SNAPSHOT_DIR` env vars.
//!
//! ```text
//! /wasmos/cas       — content-addressed artifact cache (FsCache)
//! /wasmos/snapshots — per-manifest snapshot cache (FsSnapshotStore)
//! ```
//!
//! Companion `deploy/nanos/ops/wasmos-node.json` declares the same
//! paths as `MapDirs` entries so the Ops-built image lands them on a
//! persistent-state volume rather than the ephemeral root.
//!
//! ## RuntimeProvider
//!
//! Phase 11's [`RuntimeProvider`] trait is the seam the resolver
//! reaches through to get an embedded wasm engine. Two providers are
//! available at N1:
//!
//! - [`nanos_runtime_provider`] with the `wasmtime-engine` feature on
//!   returns a `WasmtimeRuntimeProvider::default_declared()` — the
//!   engine ADR-0019 pins for Phase N1.
//! - Without that feature (the default for the scaffold cargo-check
//!   flow), it returns an [`AdoptOnlyRuntimeProvider`] that declares
//!   an intended `nanos-wasmtime` runtime without actually
//!   provisioning one. That keeps `cargo check -p wasmos-node`
//!   from pulling wasmtime.
//!
//! Downstream N1 completions ship the release ELF with
//! `--features wasmtime-engine`.
//!
//! [`RuntimeProvider`]: wasmos_runtime_provider::RuntimeProvider

use std::path::PathBuf;

use wasmos_machine::{BootstrapCapabilities, WasmFeature};
use wasmos_runtime_provider::{AdoptOnlyRuntimeProvider, RuntimeProvider, RuntimeSnapshot};

/// Default CAS cache directory on Nanos. Overridable via
/// `WASMOS_CACHE_DIR`.
#[must_use]
pub fn default_cache_dir() -> PathBuf {
    PathBuf::from("/wasmos/cas")
}

/// Default snapshot cache directory on Nanos. Overridable via
/// `WASMOS_SNAPSHOT_DIR`.
#[must_use]
pub fn default_snapshot_dir() -> PathBuf {
    PathBuf::from("/wasmos/snapshots")
}

/// Human-readable label for the intended embedded runtime. Emitted in
/// the JSON boot summary so operators watching the Nanos console see
/// which engine the node is configured to hand resolved artifacts to.
pub const INTENDED_RUNTIME: &str = "nanos-wasmtime";

/// Wasmtime version the node is built against. Kept in lockstep with
/// the workspace's top-level wasmtime pin so drift is visible in one
/// place.
pub const INTENDED_RUNTIME_VERSION: &str = "47.0.2";

/// Return the [`RuntimeProvider`] the Nanos node will hand resolved
/// artifacts to.
///
/// With `--features wasmtime-engine` this returns a
/// [`wasmos_runtime_provider::WasmtimeRuntimeProvider`]; without it,
/// a placeholder [`AdoptOnlyRuntimeProvider`] declaring the same
/// runtime name / version so the operator-visible metadata stays
/// truthful. The RuntimeProvider trait is object-safe when the two
/// concrete types are boxed through `dyn`, which is exactly how the
/// resolver's Phase-11 handoff consumes it.
///
/// The scaffold does not `provision()` yet — that lands with the
/// D1-instantiate work that resolves + spins up `wasmos-init.wasm`.
/// Returning the provider here keeps the seam wired so the change
/// lands as a call-site edit rather than an architectural shift.
#[must_use]
pub fn nanos_runtime_provider() -> Box<dyn RuntimeProvider> {
    #[cfg(feature = "wasmtime-engine")]
    {
        Box::new(wasmos_runtime_provider::WasmtimeRuntimeProvider::default_declared())
    }
    #[cfg(not(feature = "wasmtime-engine"))]
    {
        Box::new(AdoptOnlyRuntimeProvider::new(
            INTENDED_RUNTIME,
            placeholder_snapshot(),
        ))
    }
}

/// The declared snapshot the placeholder provider hands back. Matches
/// the shape `WasmtimeRuntimeProvider::default_declared` produces so
/// consumers reading `inspect()` see the same fields either way.
#[must_use]
pub fn placeholder_snapshot() -> RuntimeSnapshot {
    let mut caps = BootstrapCapabilities::empty();
    caps.core_wasm_features.push(WasmFeature::CoreWasm);
    caps.core_wasm_features
        .push(WasmFeature::NativeComponentModel);
    RuntimeSnapshot::new(INTENDED_RUNTIME, caps).with_version(INTENDED_RUNTIME_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_stable() {
        // Guards against accidental churn — operators wire their
        // deploy/nanos/ops/*.json against these paths, so changing them
        // is a breaking change for shipped images.
        assert_eq!(default_cache_dir(), PathBuf::from("/wasmos/cas"));
        assert_eq!(default_snapshot_dir(), PathBuf::from("/wasmos/snapshots"));
    }

    #[test]
    fn runtime_provider_reports_declared_shape() {
        let p = nanos_runtime_provider();
        assert_eq!(p.name(), INTENDED_RUNTIME);
        let snap = p.inspect().expect("inspect must succeed on either variant");
        assert_eq!(snap.runtime_name, INTENDED_RUNTIME);
        assert_eq!(
            snap.runtime_version.as_deref(),
            Some(INTENDED_RUNTIME_VERSION)
        );
    }
}
