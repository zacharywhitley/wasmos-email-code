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
    #[cfg(feature = "_tpm-any")]
    fn probe_rows(&self) -> Vec<wasmos_capability::Provider>;

    /// Condense to the boot-JSON summary shape. Called with the
    /// rows [`Self::probe_rows`] just produced so both entry
    /// points share a single probe pass on a real device.
    #[cfg(feature = "_tpm-any")]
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

// ─── Vtpm software backend ───────────────────────────────────

/// Wraps [`vtpm_wasm::VtpmEngine`]. In-process libtpms software
/// TPM — no hardware needed. Available on any host with a
/// libtpms `.component.wasm` at either `WASMOS_VTPM_COMPONENT`
/// or a discoverable default path.
#[cfg(feature = "vtpm-software")]
pub struct VtpmSoftwareBackend {
    component_path: std::path::PathBuf,
}

#[cfg(feature = "vtpm-software")]
impl VtpmSoftwareBackend {
    /// Discover a libtpms component path. Precedence:
    ///
    ///   1. `WASMOS_VTPM_COMPONENT` env var (absolute path).
    ///   2. `~/git/libtpms-wasm/dist/tpm-ephemeral.component.wasm`
    ///      (sibling checkout convention).
    ///   3. In-tree
    ///      `tpm-wasm/libtpms-wasm/dist/tpm-ephemeral.component.wasm`
    ///      relative to the current working dir (dev builds).
    ///
    /// Returns `None` if no candidate resolves.
    pub fn discover() -> Option<Self> {
        if let Ok(p) = std::env::var("WASMOS_VTPM_COMPONENT") {
            let p = std::path::PathBuf::from(p);
            if p.exists() {
                return Some(Self { component_path: p });
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let p = std::path::PathBuf::from(home)
                .join("git/libtpms-wasm/dist/tpm-ephemeral.component.wasm");
            if p.exists() {
                return Some(Self { component_path: p });
            }
        }
        // Walk up from cwd looking for tpm-wasm/libtpms-wasm/dist.
        let mut p = std::env::current_dir().ok()?;
        loop {
            let candidate =
                p.join("tpm-wasm/libtpms-wasm/dist/tpm-ephemeral.component.wasm");
            if candidate.exists() {
                return Some(Self {
                    component_path: candidate,
                });
            }
            if !p.pop() {
                break;
            }
        }
        None
    }
}

#[cfg(feature = "vtpm-software")]
impl TpmBackend for VtpmSoftwareBackend {
    fn engine(&self) -> &'static str {
        "vtpm-software"
    }

    fn available(&self) -> bool {
        // Component file exists AND VtpmEngine can load + call
        // get-version (non-zero return = present). Loading the
        // engine is the expensive part; caching a single instance
        // is a future refinement (right now `available` and
        // `summarize` both instantiate).
        self.component_path.exists()
            && vtpm_wasm::VtpmEngine::new(&self.component_path)
                .and_then(|mut e| e.get_version())
                .map(|v| v != 0)
                .unwrap_or(false)
    }

    fn probe_rows(&self) -> Vec<wasmos_capability::Provider> {
        use wasmos_capability::{
            CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust,
            TrustProperty,
        };
        // libtpms's software TPM doesn't have a native
        // "provider row" concept; we synthesize one row per
        // capability class the Nanos-CRB backend advertises
        // (crypto.sign / attestation / random / seal / unseal —
        // five total) so the downstream consumer sees a uniform
        // shape regardless of backend.
        let mut version = 0u32;
        if let Ok(mut e) = vtpm_wasm::VtpmEngine::new(&self.component_path) {
            version = e.get_version().unwrap_or(0);
        }
        if version == 0 {
            return Vec::new();
        }
        let provider_id = match ProviderId::new("vtpm-libtpms-software") {
            Ok(id) => id,
            Err(_) => return Vec::new(),
        };
        let capability_names = [
            "crypto.sign",
            "crypto.attestation",
            "crypto.random",
            "crypto.seal",
            "crypto.unseal",
        ];
        let caps: Vec<CapabilityId> = capability_names
            .iter()
            .filter_map(|c| CapabilityId::new(*c).ok())
            .collect();
        if caps.is_empty() {
            return Vec::new();
        }
        // Software-tier trust — libtpms is a pure-software TPM
        // implementation. It's persistent per-instance (ephemeral
        // state is expected of the ephemeral-tpm world), extractable
        // (no hardware root of trust), and not attestable.
        let trust = ProviderTrust::only(TrustProperty::SoftwareBacked)
            .with(TrustProperty::ExtractableKey)
            .with(TrustProperty::Ephemeral);
        let version_str = format!(
            "{}.{}.{}",
            (version >> 16) & 0xFF,
            (version >> 8) & 0xFF,
            version & 0xFF
        );
        let path_str = self.component_path.display().to_string();
        caps.iter()
            .map(|primary| {
                let mut p = Provider::new(
                    provider_id.clone(),
                    primary.clone(),
                    ProviderProvenance::SoftwareFallback,
                )
                .with_trust(trust)
                .with_configuration("interface", "wasm-component")
                .with_configuration("manufacturer", "libtpms")
                .with_configuration("version", &version_str)
                .with_configuration("component_path", &path_str);
                for extra in &caps {
                    if extra != primary {
                        p = p.with_provides(extra.clone());
                    }
                }
                p
            })
            .collect()
    }

    fn summarize(&self, rows: &[wasmos_capability::Provider]) -> TpmSummary {
        if rows.is_empty() {
            return self.absent_summary();
        }
        let first = &rows[0];
        TpmSummary {
            present: true,
            provider_count: rows.len(),
            provider_id: Some(first.id.as_str().to_string()),
            interface: first.configuration.get("interface").cloned(),
            manufacturer: first.configuration.get("manufacturer").cloned(),
            health: Some("ready".to_string()),
            engine: Some(self.engine().to_string()),
        }
    }
}

// ─── Hwtpm userspace backend ─────────────────────────────────

/// Wraps [`hwtpm_host::HwTpmEngine`]. Userspace TPM host that
/// pass-throughs to a real hardware TPM device via
/// [`hwtpm_host::LinuxTpmDevice`] (Linux `/dev/tpmrm0` by
/// default). Available on Linux with the device present +
/// accessible + the hwtpm-wasm cdylib artifact discoverable.
#[cfg(feature = "hwtpm-userspace")]
pub struct HwtpmUserspaceBackend {
    device_path: std::path::PathBuf,
    component_path: std::path::PathBuf,
}

#[cfg(feature = "hwtpm-userspace")]
impl HwtpmUserspaceBackend {
    /// Discover a device + hwtpm-wasm cdylib. Precedence for
    /// each:
    ///
    /// - Device: `WASMOS_HWTPM_DEVICE` env var → `/dev/tpmrm0`.
    /// - Component:
    ///   1. `WASMOS_HWTPM_COMPONENT` env var (absolute).
    ///   2. `$HOME/git/wasmos/tpm-wasm/hwtpm-wasm/target/wasm32-wasip2/release/hwtpm_wasm.wasm`.
    ///   3. In-tree same path relative to a walk up from cwd.
    ///   4. `/usr/lib/wasmos/hwtpm_wasm.wasm` (install location).
    ///
    /// Returns `None` if either can't be resolved.
    pub fn discover() -> Option<Self> {
        let device_path = std::path::PathBuf::from(
            std::env::var("WASMOS_HWTPM_DEVICE")
                .unwrap_or_else(|_| "/dev/tpmrm0".to_string()),
        );
        if !device_path.exists() {
            return None;
        }
        let component_path = Self::discover_component()?;
        Some(Self {
            device_path,
            component_path,
        })
    }

    fn discover_component() -> Option<std::path::PathBuf> {
        if let Ok(p) = std::env::var("WASMOS_HWTPM_COMPONENT") {
            let p = std::path::PathBuf::from(p);
            if p.exists() {
                return Some(p);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let p = std::path::PathBuf::from(home).join(
                "git/wasmos/tpm-wasm/hwtpm-wasm/target/wasm32-wasip2/release/hwtpm_wasm.wasm",
            );
            if p.exists() {
                return Some(p);
            }
        }
        let mut p = std::env::current_dir().ok()?;
        loop {
            let candidate = p
                .join("tpm-wasm/hwtpm-wasm/target/wasm32-wasip2/release/hwtpm_wasm.wasm");
            if candidate.exists() {
                return Some(candidate);
            }
            if !p.pop() {
                break;
            }
        }
        let install = std::path::PathBuf::from("/usr/lib/wasmos/hwtpm_wasm.wasm");
        if install.exists() {
            Some(install)
        } else {
            None
        }
    }
}

#[cfg(feature = "hwtpm-userspace")]
impl TpmBackend for HwtpmUserspaceBackend {
    fn engine(&self) -> &'static str {
        "hwtpm-host"
    }

    fn available(&self) -> bool {
        // Device file readable + HwTpmEngine loads + init opens
        // the device + get-version returns non-zero. The init
        // opens /dev/tpmrm0 through the mock/real device
        // handler; if the caller lacks permission (typical for
        // non-root on Linux) the open fails and we're not
        // available.
        if !self.device_path.exists() {
            return false;
        }
        let device = Box::new(hwtpm_host::LinuxTpmDevice::new(&self.device_path));
        let engine = hwtpm_host::HwTpmEngine::new_with_device(&self.component_path, device);
        let Ok(mut engine) = engine else {
            return false;
        };
        engine.init_tpm().ok().is_some()
            && engine.get_version().map(|v| v != 0).unwrap_or(false)
    }

    fn probe_rows(&self) -> Vec<wasmos_capability::Provider> {
        use wasmos_capability::{
            CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust,
            TrustProperty,
        };
        let device = Box::new(hwtpm_host::LinuxTpmDevice::new(&self.device_path));
        let mut engine = match hwtpm_host::HwTpmEngine::new_with_device(
            &self.component_path,
            device,
        ) {
            Ok(e) => e,
            Err(_) => return Vec::new(),
        };
        if engine.init_tpm().is_err() {
            return Vec::new();
        }
        let version = engine.get_version().unwrap_or(0);
        let _ = engine.terminate();
        if version == 0 {
            return Vec::new();
        }
        let provider_id = match ProviderId::new("hwtpm-linux") {
            Ok(id) => id,
            Err(_) => return Vec::new(),
        };
        // Hardware TPM subset: pass-through supports lifecycle +
        // commands + TIS surface (no state/config exports per
        // hardware-tpm world). We report sign / attestation /
        // random as the primary crypto capabilities the hardware
        // provides; a downstream consumer can enumerate finer
        // detail via TPM_GetCapability.
        let capability_names = ["crypto.sign", "crypto.attestation", "crypto.random"];
        let caps: Vec<CapabilityId> = capability_names
            .iter()
            .filter_map(|c| CapabilityId::new(*c).ok())
            .collect();
        if caps.is_empty() {
            return Vec::new();
        }
        let trust = ProviderTrust::only(TrustProperty::HardwareBacked)
            .with(TrustProperty::NonExtractableKey)
            .with(TrustProperty::Attestable)
            .with(TrustProperty::Persistent);
        let device_str = self.device_path.display().to_string();
        let component_str = self.component_path.display().to_string();
        let version_str = format!("0x{:08X}", version);
        caps.iter()
            .map(|primary| {
                let mut p = Provider::new(
                    provider_id.clone(),
                    primary.clone(),
                    ProviderProvenance::HardwareBacked,
                )
                .with_trust(trust)
                .with_configuration("interface", "device-pass-through")
                .with_configuration("manufacturer", "unknown")
                .with_configuration("device", &device_str)
                .with_configuration("component_path", &component_str)
                .with_configuration("version", &version_str);
                for extra in &caps {
                    if extra != primary {
                        p = p.with_provides(extra.clone());
                    }
                }
                p
            })
            .collect()
    }

    fn summarize(&self, rows: &[wasmos_capability::Provider]) -> TpmSummary {
        if rows.is_empty() {
            return self.absent_summary();
        }
        let first = &rows[0];
        TpmSummary {
            present: true,
            provider_count: rows.len(),
            provider_id: Some(first.id.as_str().to_string()),
            interface: first.configuration.get("interface").cloned(),
            manufacturer: first.configuration.get("manufacturer").cloned(),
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
/// `nanos`, `vtpm`, `none`). `none` short-circuits to `None`
/// unconditionally — useful for forcing the absent-summary path
/// in tests even on hosts where a userspace backend would
/// otherwise succeed. Any other unknown value is ignored (fall
/// back to default precedence) rather than failing the boot.
///
/// Returns `None` when no backend is available OR when all TPM
/// features are off (the scaffold `cargo check` path).
pub fn select_backend() -> Option<Box<dyn TpmBackend>> {
    #[cfg(feature = "_tpm-any")]
    let preference = std::env::var("WASMOS_TPM_PREFER").ok();
    #[cfg(feature = "_tpm-any")]
    if matches!(preference.as_deref(), Some("none")) {
        return None;
    }

    // Explicit preference — try just the named backend. On a
    // failure to select, fall through to the default precedence
    // (so a wrong-host `PREFER=hwtpm` doesn't silently strand a
    // real Nanos boot).
    #[cfg(feature = "hwtpm-userspace")]
    if matches!(preference.as_deref(), Some("hwtpm")) {
        if let Some(b) = HwtpmUserspaceBackend::discover() {
            if b.available() {
                return Some(Box::new(b));
            }
        }
    }
    #[cfg(feature = "nanos-tpm")]
    if matches!(preference.as_deref(), Some("nanos")) {
        let b = NanosSyscallBackend::new();
        if b.available() {
            return Some(Box::new(b));
        }
    }
    #[cfg(feature = "vtpm-software")]
    if matches!(preference.as_deref(), Some("vtpm")) {
        if let Some(b) = VtpmSoftwareBackend::discover() {
            if b.available() {
                return Some(Box::new(b));
            }
        }
    }

    // Default precedence — hardware first, then Nanos syscall,
    // then software.
    #[cfg(feature = "hwtpm-userspace")]
    {
        if let Some(b) = HwtpmUserspaceBackend::discover() {
            if b.available() {
                return Some(Box::new(b));
            }
        }
    }
    #[cfg(feature = "nanos-tpm")]
    {
        let b = NanosSyscallBackend::new();
        if b.available() {
            return Some(Box::new(b));
        }
    }
    #[cfg(feature = "vtpm-software")]
    {
        if let Some(b) = VtpmSoftwareBackend::discover() {
            if b.available() {
                return Some(Box::new(b));
            }
        }
    }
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
