//! TPM presence enum and enriched details record — the Phase-7.1
//! injection point for citadel's `auto_detect_backend` output.

use alloc::string::String;

/// Which flavour of TPM the host observed, if any.
///
/// Mirrors the tiers citadel's `auto_detect_backend` walks
/// (see `~/git/citadel/src/main.rs`): hardware TPM at `/dev/tpmrm0`,
/// vTPM via libtpms-wasm, or the deterministic mock. We surface the
/// choice so [`discover_security_providers`] can stamp the correct
/// [`ProviderProvenance`] and [`ProviderTrust`] on the row it emits.
///
/// [`discover_security_providers`]: crate::discover_security_providers
/// [`ProviderProvenance`]: wasmos_capability::ProviderProvenance
/// [`ProviderTrust`]: wasmos_capability::ProviderTrust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TpmPresence {
    /// No TPM backend detected.
    Absent,
    /// Hardware TPM 2.0 at `/dev/tpmrm0` (citadel `HardwareBackend`).
    Hardware,
    /// Software vTPM via libtpms-wasm (citadel `VtpmBackend`).
    VirtualLibtpms,
    /// In-memory deterministic mock (citadel `MockBackend`).
    ///
    /// The mock is a valid provider for tests and CI — it produces a
    /// `crypto.sign` row so tooling can round-trip, but it carries
    /// `SoftwareFallback` provenance and a strictly weakened trust
    /// set so the resolver's rank pass keeps it below any real
    /// backend.
    Mock,
}

impl Default for TpmPresence {
    /// Absent is the default — a probe that hasn't finished detection
    /// yet reports nothing rather than claiming a backend.
    fn default() -> Self {
        Self::Absent
    }
}

/// Enriched TPM presence report the probe can hand back to the
/// discovery driver (Phase-7.1 concrete flow).
///
/// The bare [`TpmPresence`] enum only names the tier — enough to stamp
/// provenance / trust, not enough for the citadel embedder-shim to
/// instantiate the matching `tpm-core::TpmBackend`. `TpmDetails` widens
/// the report with the two fields the shim needs off the provider
/// `configuration` map after the resolver picks a row:
///
/// * `device_path` — character device for hardware TPMs
///   (`/dev/tpmrm0`), state root for vTPM (`~/.local/state/citadel/vtpm/`),
///   or `None` for mock which stores no state.
/// * `spec_version` — the TPM spec version citadel's `BackendStatus`
///   reported (`"2.0"` today; `"1.2"` once citadel's `SpecVersion::Tpm12`
///   support lands per `citadel/docs/design/tpm12-and-20-support.md`).
///
/// The fields are `Option` so a bare-bones probe can still hand out a
/// details record without lying about what it observed. The
/// [`discover_security_providers`] driver stamps whatever it received
/// into the provider's `configuration` bag under stable keys — see
/// [`config_keys::TPM_DEVICE_PATH`] and [`config_keys::TPM_SPEC_VERSION`].
///
/// [`discover_security_providers`]: crate::discover_security_providers
/// [`config_keys::TPM_DEVICE_PATH`]: crate::config_keys::TPM_DEVICE_PATH
/// [`config_keys::TPM_SPEC_VERSION`]: crate::config_keys::TPM_SPEC_VERSION
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TpmDetails {
    /// Which tier is available (mirrors [`SecurityProbe::tpm`]).
    ///
    /// [`SecurityProbe::tpm`]: crate::SecurityProbe::tpm
    pub presence: TpmPresence,
    /// Backend device path (hardware) or state root (vTPM).
    pub device_path: Option<String>,
    /// TPM spec version the probe observed.
    pub spec_version: Option<String>,
}

impl TpmDetails {
    /// Details record with only presence populated. The chainable
    /// setters below add the optional fields.
    #[must_use]
    pub const fn just(presence: TpmPresence) -> Self {
        Self {
            presence,
            device_path: None,
            spec_version: None,
        }
    }

    /// Attach a device path (chainable).
    #[must_use]
    pub fn with_device_path(mut self, path: impl Into<String>) -> Self {
        self.device_path = Some(path.into());
        self
    }

    /// Attach the TPM spec version (chainable).
    #[must_use]
    pub fn with_spec_version(mut self, version: impl Into<String>) -> Self {
        self.spec_version = Some(version.into());
        self
    }
}
