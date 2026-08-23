//! The `SecurityProbe` injection point and its workhorse `StaticProbe`
//! implementation.

use crate::{Pkcs11Details, Pkcs11Presence, TpmDetails, TpmPresence};

/// Host-supplied inspection over what security backends are available.
///
/// Kept as a trait so tests can construct a synthetic probe and real
/// embedders can wrap whatever their platform gives them — for
/// example a wasmtime embedder calling citadel's `auto_detect_backend`
/// path and checking whether fortunecookie's fetcher pair has been
/// registered. This trait is deliberately narrow: it reports
/// presence, not capabilities of specific keys — Phase 7 doesn't need
/// per-key metadata to build the initial provider set.
pub trait SecurityProbe {
    /// Which TPM tier is available on this host.
    fn tpm(&self) -> TpmPresence;
    /// Whether a PKCS#11 fetcher pair has been registered.
    fn pkcs11(&self) -> Pkcs11Presence;

    /// Enriched TPM report. Default projects the bare presence into
    /// a details record with no device/spec-version fields set —
    /// existing probes stay valid; probes that know more override
    /// this to unlock the Phase-7.1 concrete-flow information.
    fn tpm_details(&self) -> TpmDetails {
        TpmDetails::just(self.tpm())
    }

    /// Enriched PKCS#11 report. Default projects the bare presence
    /// into a details record with no module/slot/keys — probes that
    /// have enumerated the token override this to unlock Phase-7.2
    /// (module URL + slot) and Phase-7.3 (per-key rows).
    fn pkcs11_details(&self) -> Pkcs11Details {
        Pkcs11Details::just(self.pkcs11())
    }
}

/// A [`SecurityProbe`] built from two enum values. The workhorse
/// implementation — real embedders build one after they've finished
/// their platform-specific detection.
///
/// `tpm_extra` / `pkcs11_extra` carry the Phase-7.1/7.2/7.3 enriched
/// details when the caller has them; when both are `None`, the trait's
/// default `_details` projections apply and behaviour matches the
/// pre-enrichment path exactly.
#[derive(Debug, Clone, Default)]
pub struct StaticProbe {
    /// TPM presence to report.
    pub tpm: TpmPresence,
    /// PKCS#11 presence to report.
    pub pkcs11: Pkcs11Presence,
    /// Optional enriched TPM details.
    pub tpm_extra: Option<TpmDetails>,
    /// Optional enriched PKCS#11 details.
    pub pkcs11_extra: Option<Pkcs11Details>,
}

impl StaticProbe {
    /// Convenience: a probe that reports both backends absent.
    /// Software fallback still lands in the discovery output.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            tpm: TpmPresence::Absent,
            pkcs11: Pkcs11Presence::Absent,
            tpm_extra: None,
            pkcs11_extra: None,
        }
    }

    /// Attach an enriched TPM details record (chainable). Overrides
    /// [`Self::tpm`] as the source of truth for `tpm_details()`.
    #[must_use]
    pub fn with_tpm_details(mut self, details: TpmDetails) -> Self {
        self.tpm = details.presence;
        self.tpm_extra = Some(details);
        self
    }

    /// Attach an enriched PKCS#11 details record (chainable). Overrides
    /// [`Self::pkcs11`] as the source of truth for `pkcs11_details()`.
    #[must_use]
    pub fn with_pkcs11_details(mut self, details: Pkcs11Details) -> Self {
        self.pkcs11 = details.presence;
        self.pkcs11_extra = Some(details);
        self
    }
}

impl SecurityProbe for StaticProbe {
    fn tpm(&self) -> TpmPresence {
        self.tpm
    }
    fn pkcs11(&self) -> Pkcs11Presence {
        self.pkcs11
    }
    fn tpm_details(&self) -> TpmDetails {
        self.tpm_extra
            .clone()
            .unwrap_or_else(|| TpmDetails::just(self.tpm))
    }
    fn pkcs11_details(&self) -> Pkcs11Details {
        self.pkcs11_extra
            .clone()
            .unwrap_or_else(|| Pkcs11Details::just(self.pkcs11))
    }
}
