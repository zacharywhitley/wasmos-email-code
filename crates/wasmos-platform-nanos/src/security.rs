//! `SecurityProbe`-shaped wrapper around the Nanos TPM syscalls.
//!
//! Phase N3 of ADR-0019. Given the two raw syscalls from
//! [`crate::syscall`], this module emits the
//! `citadel-tpm2-nanos-crb` provider row set the ADR pinned in its
//! §Phased-implementation-N3 mapping.
//!
//! ## Row shape
//!
//! On a boot where `tpm_status()` returns a status with
//! [`TpmState::Ready`], [`NanosSecurityProbe::probe`]
//! returns a `Vec<Provider>` containing one row per capability the
//! Nanos-CRB backend claims — the full §17 vocabulary less
//! `crypto.verify` (which every signer effectively cross-lists via
//! `provides`) and less `crypto.key-storage` (kept on the sibling
//! citadel providers per the design doc's split):
//!
//! * `crypto.random`
//! * `crypto.sign`
//! * `crypto.attestation`
//! * `crypto.seal`
//! * `crypto.unseal`
//!
//! Every row carries the same `id` (`citadel-tpm2-nanos-crb`), the
//! same trust set (`HardwareBacked` + `NonExtractableKey` +
//! `Attestable` + `Persistent`), and stamps `provides` with the other
//! capabilities so the resolver's cross-check pass is satisfied.
//!
//! On any other outcome — TPM absent, `ENOTSUP` from the syscall,
//! state != Ready — the probe returns an empty `Vec`. The resolver
//! then picks another `crypto.*` row (the sibling `citadel-vtpm`,
//! `citadel-mock-tpm`, or `fc-signer-sw` from `wasmos-security`'s
//! catalogue) instead. No fake success.
//!
//! ## Provenance discrimination
//!
//! Phase N3 leans on the kernel-reported
//! [`crate::syscall::DiscoverySource`] as a coarse proxy for
//! provenance until the TPM-command path is wired end to end and the
//! probe can issue a `TPM_GetCapability(TPM_PT_MANUFACTURER)` for a
//! definitive vendor tag:
//!
//! * `QemuFixed` (kernel fell back to the fixed `0xfed40000` MMIO
//!   region because no ACPI TPM2 table was present) → the deployment
//!   is unambiguously the swtpm-under-QEMU dev stack, so the row's
//!   provenance is demoted to [`ProviderProvenance::SoftwareFallback`].
//! * Any other discovery source (`Acpi`, `Platform`, `Manifest`) could
//!   still be swtpm-under-QEMU with an emulated ACPI TPM2 table OR real
//!   hardware. Phase N3 conservatively stamps
//!   [`ProviderProvenance::SoftwareFallback`] in that case too — better
//!   to under-rank a real TPM until we can identify it than to falsely
//!   claim hardware backing on a swtpm dev node. The follow-up captured
//!   inside [`provenance_for`] hooks the definitive discriminator once
//!   the `TPM_GetCapability` path lands.
//!
//! Trust properties do NOT change with provenance — swtpm still exposes
//! non-extractable-key + attestation semantics end to end through the
//! CRB transport; only the operator-UX provenance stamp flips.
//!
//! ## Testability
//!
//! The [`probe_from_status`] helper takes a
//! `Result<NanosTpmStatus, TpmSyscallError>` directly so tests can
//! inject any status shape without touching the real syscall. The
//! [`NanosSecurityProbe::probe`] entry point wires it to the real
//! `tpm_status()`.

use alloc::vec::Vec;
use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};
use wasmos_security::caps;

use crate::syscall::{self, DiscoverySource, NanosTpmStatus, TpmSyscallError};

/// Stable provider id for the Nanos-CRB row — the new entry ADR-0019
/// §Phased-implementation-N3 asked `wasmos-security`'s catalogue to
/// gain.
pub const PROVIDER_ID: &str = "citadel-tpm2-nanos-crb";

/// Stable version tag stamped on every emitted row so operator UX and
/// the audit log can identify which wire ABI a row was built against.
/// Bumped in lockstep with any wire-ABI-affecting change to
/// [`crate::syscall::NanosTpmStatusAbi`].
pub const PROVIDER_VERSION: &str = "nanos-crb-abi-v1";

/// Configuration keys the probe stamps onto every emitted row. Kept
/// distinct from `wasmos-security::config_keys` so a rename shows up
/// in a single diff on the Nanos-side only.
pub mod config_keys {
    /// `crb` / `tis` / `unknown-N` — the transport backing the TPM.
    pub const INTERFACE: &str = "interface";
    /// Vendor tag for the TPM chip. Stamped as `"unknown"` in Phase N3
    /// — the kernel status snapshot no longer carries a manufacturer
    /// field, and the definitive vendor read (via
    /// `TPM_GetCapability(TPM_PT_MANUFACTURER)`) waits on the TPM
    /// command path landing. Follow-up tracked as ADR-0019 Phase N4.
    pub const MANUFACTURER: &str = "manufacturer";
    /// Kernel-reported discovery source, decoded from
    /// [`crate::syscall::DiscoverySource`]:
    /// `acpi` / `platform` / `manifest` / `qemu-fixed` / `none` /
    /// `unknown-N`. Feeds the provenance discriminator in
    /// [`provenance_for`].
    pub const DISCOVERY_SOURCE: &str = "discovery-source";
    /// The `tier` key sibling `wasmos-security::config_keys::TPM_TIER`
    /// stamps on citadel rows — kept here at the same key so operator
    /// UX can render the two sets uniformly. Value is always
    /// `"nanos-crb"` for this crate's rows.
    pub const TIER: &str = "tier";
}

/// Placeholder value stamped into the `manufacturer` configuration bag
/// entry. Phase N3 has no reliable manufacturer readout — the kernel
/// snapshot dropped the field and the definitive `TPM_GetCapability`
/// path is not wired yet — so the operator-visible tag stays honest:
/// `"unknown"` rather than a fabricated vendor string.
pub const MANUFACTURER_UNKNOWN: &str = "unknown";

/// The Nanos-CRB `SecurityProbe`.
///
/// Constructed with [`NanosSecurityProbe::new`] and consumed via
/// [`NanosSecurityProbe::probe`]. Stateless — the probe re-reads the
/// kernel status every call.
///
/// The `pkcs11()` / `tpm()` bare accessors from `wasmos-security`'s
/// [`wasmos_security::SecurityProbe`] trait are deliberately NOT
/// implemented on this type — that trait's [`wasmos_security::TpmPresence`]
/// vocabulary only enumerates `Hardware / VirtualLibtpms / Mock`, none
/// of which capture the Nanos-CRB row-shape ADR-0019 §N3 asks for. A
/// Nanos node calls [`discover_providers`] alongside
/// `wasmos_security::discover_security_providers(&StaticProbe::none())`;
/// the two produce disjoint row sets that the caller merges.
#[derive(Debug, Default, Clone, Copy)]
pub struct NanosSecurityProbe {
    // No fields today. Kept as a struct rather than a bare fn so the
    // Phase N4 attestation-graph work can attach injected transport
    // shims / manufacturer overrides without a breaking API change.
    _private: (),
}

impl NanosSecurityProbe {
    /// Construct a new probe. Zero-cost — see the type doc.
    #[must_use]
    pub const fn new() -> Self {
        Self { _private: () }
    }

    /// Read the kernel's TPM status and emit the resulting provider
    /// row set.
    ///
    /// * Ready + recognisable status → one row per capability listed
    ///   in [`nanos_crb_capabilities`], all carrying the same
    ///   `citadel-tpm2-nanos-crb` id.
    /// * Anything else → empty vector; the caller's resolver falls
    ///   through to the sibling `crypto.*` rows.
    #[must_use]
    pub fn probe(&self) -> Vec<Provider> {
        probe_from_status(syscall::tpm_status())
    }
}

/// Every capability the Nanos-CRB row claims. Matches the ADR's §N3
/// spec — `crypto.attestation` is the primary, plus `crypto.random /
/// sign / seal / unseal`. `crypto.verify` cross-lists as a `provides`
/// entry (every signer verifies its own algorithm). `crypto.key-storage`
/// stays on the sibling citadel rows because it is a persistent
/// key-material store; a TPM transport does not directly expose one.
///
/// # Panics
///
/// Only if the compile-time [`caps`] vocabulary fails
/// `CapabilityId::new` — guarded by
/// `caps_vocabulary_is_grammar_valid` in `wasmos-security`'s test
/// module, so this is a static-invariant panic, not runtime-reachable.
#[must_use]
pub fn nanos_crb_capabilities() -> Vec<CapabilityId> {
    let mk = |s: &str| CapabilityId::new(s).expect("static cap id");
    alloc::vec![
        mk(caps::ATTESTATION),
        mk(caps::SIGN),
        mk(caps::RANDOM),
        mk(caps::SEAL),
        mk(caps::UNSEAL),
    ]
}

/// The trust set the Nanos-CRB row carries. Matches the sibling
/// `citadel-tpm2` row's set as pinned in ADR-0019 §N3 and the
/// `wasmos-security` catalogue table's `citadel-tpm2` line.
#[must_use]
pub fn nanos_crb_trust() -> ProviderTrust {
    ProviderTrust::only(TrustProperty::HardwareBacked)
        .with(TrustProperty::NonExtractableKey)
        .with(TrustProperty::Attestable)
        .with(TrustProperty::Persistent)
}

/// Discovery-source → provenance discriminator per
/// `docs/design/nanos-tpm-crb-transport.md` §6.
///
/// Phase N3 uses the kernel's discovery-source tag as a coarse proxy
/// for provenance. The kernel status snapshot no longer carries a
/// manufacturer field (that lives in `TPM_GetCapability(TPM_PT_MANUFACTURER)`,
/// reachable only once the command path is wired end to end), so the
/// probe cannot yet cleanly distinguish real hardware from swtpm-under-
/// QEMU with an emulated ACPI TPM2 table. To keep the operator UX
/// honest we err on the side of `SoftwareFallback`:
///
/// * `QemuFixed` — unambiguous swtpm-under-QEMU (only the swtpm stack
///   ever exposes the fixed `0xfed40000` MMIO region without an ACPI
///   table). SoftwareFallback.
/// * `Acpi` / `Platform` / `Manifest` — could be either. SoftwareFallback
///   for now; the definitive discriminator is a
///   `TPM_GetCapability(TPM_PT_MANUFACTURER)` read once the TPM command
///   path is available.
/// * `None` / `Unknown` — no discovered TPM (the probe should not be
///   emitting rows in this branch at all; kept complete for exhaustiveness).
///   SoftwareFallback.
///
/// Trust properties are unchanged — swtpm still exposes the full
/// non-extractable-key + attestation semantics through the CRB
/// transport; only the operator-UX provenance stamp flips.
///
/// TODO: discover manufacturer via `TPM_GetCapability(TPM_PT_MANUFACTURER)`
/// once the command path is wired, and lift the `Acpi` / `Platform` /
/// `Manifest` branches back to `HardwareBacked` when the vendor tag
/// identifies a real chip.
#[must_use]
pub fn provenance_for(source: DiscoverySource) -> ProviderProvenance {
    match source {
        DiscoverySource::QemuFixed
        | DiscoverySource::Acpi
        | DiscoverySource::Platform
        | DiscoverySource::Manifest
        | DiscoverySource::None
        | DiscoverySource::Unknown(_) => ProviderProvenance::SoftwareFallback,
    }
}

/// Human-readable tag for a discovery source, stamped into the
/// configuration bag so operators can see how the kernel located the
/// TPM.
#[must_use]
pub fn discovery_source_tag(source: DiscoverySource) -> &'static str {
    match source {
        DiscoverySource::None => "none",
        DiscoverySource::Acpi => "acpi",
        DiscoverySource::Platform => "platform",
        DiscoverySource::Manifest => "manifest",
        DiscoverySource::QemuFixed => "qemu-fixed",
        DiscoverySource::Unknown(_) => "unknown",
    }
}

/// Build a Nanos-CRB provider row for the given primary capability,
/// with `provides` populated so the resolver's cross-check pass sees
/// the full capability set. Kept public so the Phase N4
/// attestation-graph work can synthesise rows for its own tests.
///
/// The manufacturer configuration entry is stamped with
/// [`MANUFACTURER_UNKNOWN`] — Phase N3 has no reliable manufacturer
/// readout (the kernel snapshot dropped the field). Operators wanting
/// the vendor tag will need to wait for the TPM-command path.
#[must_use]
pub fn build_row(
    id: &ProviderId,
    primary: &CapabilityId,
    all_caps: &[CapabilityId],
    provenance: ProviderProvenance,
    interface_str: &str,
    discovery_source_str: &str,
) -> Provider {
    let mut p = Provider::new(id.clone(), primary.clone(), provenance)
        .with_trust(nanos_crb_trust())
        .with_version(PROVIDER_VERSION)
        .with_configuration(config_keys::TIER, "nanos-crb")
        .with_configuration(config_keys::INTERFACE, interface_str)
        .with_configuration(config_keys::MANUFACTURER, MANUFACTURER_UNKNOWN)
        .with_configuration(config_keys::DISCOVERY_SOURCE, discovery_source_str);
    for extra in all_caps {
        if extra != primary {
            p = p.with_provides(extra.clone());
        }
    }
    p
}

/// Pure driver: given a syscall result, produce the row set.
/// Injection point for unit tests — the runtime entry
/// [`NanosSecurityProbe::probe`] calls this with the real syscall
/// return.
///
/// The Ok/Err split maps directly onto the row-emission rule:
///
/// * `Err(...)` — any syscall failure. Empty row set. The resolver
///   picks a sibling row.
/// * `Ok(status)` with `state != Ready` — the TPM hasn't finished
///   initialising or is in a transient state we cannot safely command.
///   Empty row set.
/// * `Ok(status)` with `state == Ready` — full row set, provenance
///   determined by the kernel's discovery-source tag.
///
/// # Panics
///
/// Only if the compile-time [`PROVIDER_ID`] fails `ProviderId::new`
/// or one of the [`caps`] constants fails `CapabilityId::new` — both
/// are static-invariant panics guarded by the sibling
/// `wasmos-capability` / `wasmos-security` test suites and not
/// runtime-reachable.
#[must_use]
pub fn probe_from_status(status: Result<NanosTpmStatus, TpmSyscallError>) -> Vec<Provider> {
    let Ok(status) = status else {
        return Vec::new();
    };
    if !status.state.is_ready() {
        return Vec::new();
    }
    let id = ProviderId::new(PROVIDER_ID).expect("static provider id");
    let caps = nanos_crb_capabilities();
    let provenance = provenance_for(status.discovery_source);
    let interface_str = interface_tag(&status);
    let discovery_str = discovery_source_tag(status.discovery_source);
    caps.iter()
        .map(|primary| build_row(&id, primary, &caps, provenance, interface_str, discovery_str))
        .collect()
}

/// Human-readable interface tag for the row's `configuration` bag.
fn interface_tag(status: &NanosTpmStatus) -> &'static str {
    match status.interface {
        crate::syscall::InterfaceType::Crb => "crb",
        crate::syscall::InterfaceType::Tis => "tis",
        crate::syscall::InterfaceType::Unknown(_) => "unknown",
    }
}

/// Convenience: run [`NanosSecurityProbe::probe`] against a fresh
/// probe. This is the top-level entry the Nanos-node bootstrap calls.
///
/// The Nanos-node's bootstrap composes this crate's row set with the
/// standard `wasmos_security::discover_security_providers(...)` output
/// (which handles the sibling `citadel-*` / `fc-*` rows). The two
/// paths are disjoint by construction — the standard discovery does
/// not emit a `citadel-tpm2-nanos-crb` row, and this crate does not
/// emit any of the sibling ids — so the merged registry stays
/// duplicate-free.
#[must_use]
pub fn discover_providers() -> Vec<Provider> {
    NanosSecurityProbe::new().probe()
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syscall::{DiscoverySource, InterfaceType, NanosTpmStatus, TpmState, TpmSyscallError};
    use core::time::Duration;

    fn status(state: TpmState, discovery_source: DiscoverySource) -> NanosTpmStatus {
        NanosTpmStatus {
            state,
            interface: InterfaceType::Crb,
            last_success: Duration::from_nanos(0),
            last_error_class: 0,
            max_command_size: 4096,
            max_response_size: 4096,
            discovery_source,
        }
    }

    #[test]
    fn absent_syscall_produces_empty_row_set() {
        // Any syscall error path — the resolver picks another
        // `crypto.*` row from the sibling catalogue.
        for err in [
            TpmSyscallError::NotSupported,
            TpmSyscallError::TimedOut,
            TpmSyscallError::Io,
            TpmSyscallError::Again,
            TpmSyscallError::InvalidArgument,
            TpmSyscallError::Unknown(-999),
        ] {
            let rows = probe_from_status(Err(err.clone()));
            assert!(rows.is_empty(), "err={err:?} must produce no rows");
        }
    }

    #[test]
    fn non_ready_states_produce_empty_row_set() {
        for state in [
            TpmState::Uninitialized,
            TpmState::Discovered,
            TpmState::Starting,
            TpmState::Busy,
            TpmState::Failed,
            TpmState::Shutdown,
            TpmState::Unknown(42),
        ] {
            let rows = probe_from_status(Ok(status(state, DiscoverySource::Acpi)));
            assert!(rows.is_empty(), "state={state:?} must produce no rows");
        }
    }

    #[test]
    fn ready_acpi_discovery_emits_rows_with_stable_configuration() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, DiscoverySource::Acpi)));
        assert!(!rows.is_empty(), "ready state must emit rows");

        // Every row carries the pinned id and version.
        for r in &rows {
            assert_eq!(r.id.as_str(), PROVIDER_ID);
            assert_eq!(r.version.as_deref(), Some(PROVIDER_VERSION));
            // Phase N3 conservatively stamps SoftwareFallback for ACPI
            // discovery — see `provenance_for`'s doc for the TODO to
            // lift this once TPM_GetCapability(MANUFACTURER) lands.
            assert_eq!(r.provenance, ProviderProvenance::SoftwareFallback);
            // Trust set matches the sibling `citadel-tpm2` row and does
            // NOT change with provenance — swtpm still exposes the full
            // TPM 2.0 semantics through CRB.
            assert!(r.trust.contains(TrustProperty::HardwareBacked));
            assert!(r.trust.contains(TrustProperty::NonExtractableKey));
            assert!(r.trust.contains(TrustProperty::Attestable));
            assert!(r.trust.contains(TrustProperty::Persistent));
            assert!(!r.trust.contains(TrustProperty::ExtractableKey));
            // Interface, discovery source, and (placeholder) manufacturer
            // stamped on the configuration bag.
            assert_eq!(
                r.configuration.get(config_keys::INTERFACE).map(String::as_str),
                Some("crb"),
            );
            assert_eq!(
                r.configuration.get(config_keys::DISCOVERY_SOURCE).map(String::as_str),
                Some("acpi"),
            );
            assert_eq!(
                r.configuration.get(config_keys::MANUFACTURER).map(String::as_str),
                Some(MANUFACTURER_UNKNOWN),
            );
            assert_eq!(
                r.configuration.get(config_keys::TIER).map(String::as_str),
                Some("nanos-crb"),
            );
        }
    }

    #[test]
    fn ready_qemu_fixed_discovery_stays_software_fallback() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, DiscoverySource::QemuFixed)));
        assert!(!rows.is_empty());
        for r in &rows {
            assert_eq!(r.provenance, ProviderProvenance::SoftwareFallback);
            assert_eq!(
                r.configuration.get(config_keys::DISCOVERY_SOURCE).map(String::as_str),
                Some("qemu-fixed"),
            );
        }
    }

    #[test]
    fn row_set_covers_every_declared_capability_once() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, DiscoverySource::Acpi)));
        let expected = nanos_crb_capabilities();
        assert_eq!(rows.len(), expected.len());
        for cap in &expected {
            let matches: Vec<_> = rows
                .iter()
                .filter(|r| &r.capability == cap)
                .collect();
            assert_eq!(
                matches.len(),
                1,
                "capability {cap} must appear as primary on exactly one row",
            );
        }
    }

    #[test]
    fn every_row_cross_lists_the_other_capabilities_as_provides() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, DiscoverySource::Acpi)));
        let expected = nanos_crb_capabilities();
        for r in &rows {
            // provides always contains the primary (from Provider::new)
            assert!(r.provides.contains(&r.capability));
            // ...plus every other capability the row-set claims.
            for cap in &expected {
                if cap != &r.capability {
                    assert!(
                        r.provides.contains(cap),
                        "row primary={} must cross-list {}",
                        r.capability,
                        cap,
                    );
                }
            }
        }
    }

    #[test]
    fn discover_providers_top_level_calls_probe() {
        // Every current host is not Nanos, so the real syscall reports
        // NotSupported and `discover_providers` yields an empty vec.
        // This asserts the top-level entry is wired through — not
        // that the empty result is universal.
        let rows = discover_providers();
        assert!(rows.is_empty());
    }

    #[test]
    fn provenance_for_stays_conservative_across_every_source() {
        // Phase N3: every discovery source yields SoftwareFallback
        // until the TPM_GetCapability(MANUFACTURER) path lands. This
        // test pins that conservative default so a future edit that
        // lifts one branch back to HardwareBacked ships together with
        // the manufacturer readout that justifies it.
        for src in [
            DiscoverySource::None,
            DiscoverySource::Acpi,
            DiscoverySource::Platform,
            DiscoverySource::Manifest,
            DiscoverySource::QemuFixed,
            DiscoverySource::Unknown(99),
        ] {
            assert_eq!(
                provenance_for(src),
                ProviderProvenance::SoftwareFallback,
                "src={src:?} must be SoftwareFallback in Phase N3",
            );
        }
    }

    #[test]
    fn discovery_source_tag_covers_every_variant() {
        assert_eq!(discovery_source_tag(DiscoverySource::None), "none");
        assert_eq!(discovery_source_tag(DiscoverySource::Acpi), "acpi");
        assert_eq!(discovery_source_tag(DiscoverySource::Platform), "platform");
        assert_eq!(discovery_source_tag(DiscoverySource::Manifest), "manifest");
        assert_eq!(discovery_source_tag(DiscoverySource::QemuFixed), "qemu-fixed");
        assert_eq!(discovery_source_tag(DiscoverySource::Unknown(7)), "unknown");
    }
}
