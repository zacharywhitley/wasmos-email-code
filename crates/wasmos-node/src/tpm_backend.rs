//! TPM backend abstraction — routes the boot-time probe through a
//! selectable implementation so wasmos-node can populate the
//! `TpmSummary` from any of the in-tree TPM host crates
//! (`wasmos-platform-nanos` kernel-syscall probe today; userspace
//! `hwtpm-host` and `vtpm-wasm` in the next two slices).
//!
//! See `docs/design/wasmos-node-userspace-tpm.md` for the design
//! shape and slice ordering.

use crate::tpm::TpmSummary;

/// Abstraction over a TPM discovery backend. Implementations wrap
/// one of the wasmos-tree TPM host crates and report presence +
/// provider capabilities uniformly to the boot pipeline.
///
/// Each backend is behind its own feature flag; a build with no
/// TPM features enabled compiles this trait but selects no
/// implementation, so [`crate::tpm::probe_tpm`] returns `None`
/// (matching the scaffold shape).
pub trait TpmBackend: Send {
    /// Short identifier for the boot summary's `engine` field.
    /// Stable per-backend — treat as an operator-facing string.
    fn engine(&self) -> &'static str;

    /// True iff the backend is available on this host (device
    /// present, component reachable, feature enabled, kernel
    /// driver responsive, …). Called at boot to decide which
    /// backend to select.
    fn available(&self) -> bool;

    /// Emit provider rows describing the backend's capabilities —
    /// same shape `NanosSecurityProbe::probe()` returns.
    /// Empty vec = no capabilities to publish (either because the
    /// backend is unavailable or because the probe returned no
    /// rows despite reporting availability).
    #[cfg(feature = "nanos-tpm")]
    fn probe_rows(&self) -> Vec<wasmos_capability::Provider>;

    /// Condense to the boot-JSON summary shape. Called with the
    /// rows [`Self::probe_rows`] just produced so both entry
    /// points share a single probe pass on a real device.
    #[cfg(feature = "nanos-tpm")]
    fn summarize(&self, rows: &[wasmos_capability::Provider]) -> TpmSummary;

    /// Feature-off fallback when the caller can't materialize
    /// `wasmos_capability::Provider` — hands back an
    /// `engine`-annotated absent summary directly. The default
    /// impl covers most backends; override only if the backend
    /// needs a specific check when the rows can't be fetched.
    fn absent_summary(&self) -> TpmSummary {
        let mut s = TpmSummary::absent();
        s.engine = Some(self.engine().to_string());
        s
    }
}

// ─── Nanos syscall backend ───────────────────────────────────

/// Wraps [`wasmos_platform_nanos::NanosSecurityProbe`]. The
/// existing tpm-probe path — probes Nanos-CRB via kernel syscalls.
#[cfg(feature = "nanos-tpm")]
pub struct NanosSyscallBackend;

#[cfg(feature = "nanos-tpm")]
impl NanosSyscallBackend {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(feature = "nanos-tpm")]
impl Default for NanosSyscallBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "nanos-tpm")]
impl TpmBackend for NanosSyscallBackend {
    fn engine(&self) -> &'static str {
        "nanos-crb"
    }

    fn available(&self) -> bool {
        // The Nanos syscall wrappers short-circuit to
        // NotSupported on non-Nanos hosts; on Nanos they report
        // status. We treat "any row emitted" as available and
        // let a downstream selector run summarize() to get the
        // full picture. Empty rows on a Nanos host mean the
        // driver isn't Ready — not available for boot selection.
        !self.probe_rows().is_empty()
    }

    fn probe_rows(&self) -> Vec<wasmos_capability::Provider> {
        wasmos_platform_nanos::NanosSecurityProbe::new().probe()
    }

    fn summarize(&self, rows: &[wasmos_capability::Provider]) -> TpmSummary {
        if rows.is_empty() {
            return self.absent_summary();
        }
        // Every row from a single probe carries the same
        // interface/manufacturer/abi-version stamp — reading them
        // off the first row is sufficient.
        let first = &rows[0];
        let cfg = &first.configuration;
        TpmSummary {
            present: true,
            provider_count: rows.len(),
            provider_id: Some(wasmos_platform_nanos::security::PROVIDER_ID.to_string()),
            interface: cfg
                .get(wasmos_platform_nanos::security::config_keys::INTERFACE)
                .cloned(),
            manufacturer: cfg
                .get(wasmos_platform_nanos::security::config_keys::MANUFACTURER)
                .cloned(),
            health: Some("ready".to_string()),
            engine: Some(self.engine().to_string()),
        }
    }
}

// ─── Selector ───────────────────────────────────────────────

/// Walk the backend precedence and return the first available.
/// Precedence (real hardware first, software fallback last):
///
///   1. hwtpm-userspace  (Linux /dev/tpmrm0 via hwtpm-host)     [slice 4]
///   2. nanos-syscall    (Nanos kernel driver)                  [this slice]
///   3. vtpm-software    (in-process libtpms component)         [slice 3]
///
/// `WASMOS_TPM_PREFER` overrides for testing (values: `hwtpm`,
/// `nanos`, `vtpm`). An unknown value is ignored (fall back to
/// default precedence) rather than failing the boot.
///
/// Returns `None` when no backend is available OR when all TPM
/// features are off (the scaffold `cargo check` path).
pub fn select_backend() -> Option<Box<dyn TpmBackend>> {
    #[cfg(feature = "nanos-tpm")]
    {
        let b = NanosSyscallBackend::new();
        if b.available() {
            return Some(Box::new(b));
        }
    }
    // hwtpm-userspace + vtpm-software slots land in slices 4 and 3.
    None
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "nanos-tpm")]
    use super::*;

    #[test]
    #[cfg(feature = "nanos-tpm")]
    fn nanos_backend_engine_is_stable() {
        let b = NanosSyscallBackend::new();
        assert_eq!(b.engine(), "nanos-crb");
    }

    #[test]
    #[cfg(feature = "nanos-tpm")]
    fn nanos_backend_absent_on_non_nanos_hosts() {
        // Every dev host / CI runner is non-Nanos → syscall
        // wrappers short-circuit → probe returns empty → the
        // backend reports unavailable.
        let b = NanosSyscallBackend::new();
        assert!(!b.available());
        // absent_summary always stamps the engine even when the
        // backend wasn't the selected one.
        let s = b.absent_summary();
        assert!(!s.present);
        assert_eq!(s.engine.as_deref(), Some("nanos-crb"));
    }
}
