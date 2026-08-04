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
//! [`TpmState::Ready`] and a recognisable manufacturer, [`NanosSecurityProbe::probe`]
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
//! state != Ready, ABI version mismatch — the probe returns an empty
//! `Vec`. The resolver then picks another `crypto.*` row (the sibling
//! `citadel-vtpm`, `citadel-mock-tpm`, or `fc-signer-sw` from
//! `wasmos-security`'s catalogue) instead. No fake success.
//!
//! ## Provenance discrimination
//!
//! Real TPM chips (`STMicroelectronics`, `Infineon`, `Nuvoton`, …)
//! carry a printable manufacturer tag that identifies the vendor —
//! [`is_swtpm_manufacturer`] recognises the swtpm-family tags
//! (`SWTPM`, `IBM SWTPM`) and demotes the row's provenance to
//! [`ProviderProvenance::SoftwareFallback`] so the resolver's rank
//! pass keeps a swtpm-backed dev row below a real TPM row when both
//! are visible on the same node. Trust properties do NOT change —
//! swtpm still exposes non-extractable-key + attestation semantics
//! end to end; only the operator-UX provenance stamp flips.
//!
//! ## Testability
//!
//! The [`probe_from_status`] helper takes a
//! `Result<NanosTpmStatus, TpmSyscallError>` directly so tests can
//! inject any status shape without touching the real syscall. The
//! [`NanosSecurityProbe::probe`] entry point wires it to the real
//! `tpm_status()`.

use alloc::string::String;
use alloc::vec::Vec;
use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};
use wasmos_security::caps;

use crate::syscall::{self, NanosTpmStatus, TpmSyscallError};

/// Stable provider id for the Nanos-CRB row — the new entry ADR-0019
/// §Phased-implementation-N3 asked `wasmos-security`'s catalogue to
/// gain.
pub const PROVIDER_ID: &str = "citadel-tpm2-nanos-crb";

/// Stable version tag stamped on every emitted row so operator UX and
/// the audit log can identify which wire ABI a row was built against.
/// Bumped in lockstep with
/// [`crate::syscall::NanosTpmStatusAbi::CURRENT_ABI_VERSION`].
pub const PROVIDER_VERSION: &str = "nanos-crb-abi-v1";

/// Configuration keys the probe stamps onto every emitted row. Kept
/// distinct from `wasmos-security::config_keys` so a rename shows up
/// in a single diff on the Nanos-side only.
pub mod config_keys {
    /// `crb` / `tis` / `unknown-N` — the transport backing the TPM.
    pub const INTERFACE: &str = "interface";
    /// Printable manufacturer tag from the kernel's status snapshot.
    pub const MANUFACTURER: &str = "manufacturer";
    /// ABI version of the wire snapshot. Bumps with
    /// `NanosTpmStatusAbi::CURRENT_ABI_VERSION`.
    pub const ABI_VERSION: &str = "abi-version";
    /// The `tier` key sibling `wasmos-security::config_keys::TPM_TIER`
    /// stamps on citadel rows — kept here at the same key so operator
    /// UX can render the two sets uniformly. Value is always
    /// `"nanos-crb"` for this crate's rows.
    pub const TIER: &str = "tier";
}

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

/// Manufacturer-tag → provenance discriminator per
/// `docs/design/nanos-tpm-crb-transport.md` §6.
///
/// swtpm-backed dev environments are software all the way down but
/// expose the full TPM 2.0 command set through the CRB transport, so
/// the row's *trust set* stays identical to a hardware TPM — every
/// TPM command that a real chip serves, swtpm serves — but the row's
/// *provenance* is demoted to [`ProviderProvenance::SoftwareFallback`]
/// so the resolver's rank pass distinguishes the two when both a
/// hardware Nanos node and a swtpm-backed dev node compare rows in
/// the same registry.
#[must_use]
pub fn is_swtpm_manufacturer(manufacturer: &str) -> bool {
    let trimmed = manufacturer.trim();
    // swtpm / IBM SWTPM are the two tags seen in practice. The
    // reference build (see `docs/design/nanos-tpm-crb-transport.md`
    // §7) uses the upstream swtpm daemon which stamps `SWTPM`. A
    // deployment layering an IBM-branded swtpm variant on top stamps
    // `IBM SWTPM`. Case-insensitive match keeps the discrimination
    // robust across vendor casing quirks.
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("swtpm") || lower.starts_with("ibm swtpm")
}

/// Provenance discriminator — kept as a free function so tests can
/// exercise the swtpm-vs-hardware split without materialising a full
/// [`NanosTpmStatus`].
#[must_use]
pub fn provenance_for(manufacturer: &str) -> ProviderProvenance {
    if is_swtpm_manufacturer(manufacturer) {
        ProviderProvenance::SoftwareFallback
    } else {
        ProviderProvenance::HardwareBacked
    }
}

/// Build a Nanos-CRB provider row for the given primary capability,
/// with `provides` populated so the resolver's cross-check pass sees
/// the full capability set. Kept public so the Phase N4
/// attestation-graph work can synthesise rows for its own tests.
#[must_use]
pub fn build_row(
    id: &ProviderId,
    primary: &CapabilityId,
    all_caps: &[CapabilityId],
    provenance: ProviderProvenance,
    interface_str: &str,
    manufacturer: &str,
) -> Provider {
    let mut p = Provider::new(id.clone(), primary.clone(), provenance)
        .with_trust(nanos_crb_trust())
        .with_version(PROVIDER_VERSION)
        .with_configuration(config_keys::TIER, "nanos-crb")
        .with_configuration(config_keys::INTERFACE, interface_str)
        .with_configuration(config_keys::MANUFACTURER, manufacturer)
        .with_configuration(
            config_keys::ABI_VERSION,
            itoa_u32(syscall::NanosTpmStatusAbi::CURRENT_ABI_VERSION),
        );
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
///   determined by the manufacturer tag.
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
    let manufacturer = String::from(status.manufacturer_str());
    let provenance = provenance_for(&manufacturer);
    let interface_str = interface_tag(&status);
    caps.iter()
        .map(|primary| build_row(&id, primary, &caps, provenance, interface_str, &manufacturer))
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

/// Tiny `u32 -> String` conversion. Kept local so the crate does not
/// pull in `alloc::fmt` at the callsite when it only needs a decimal
/// stamp. Not `no_std` — this crate is std today.
fn itoa_u32(n: u32) -> String {
    // Simple decimal render — 10 digits max for u32.
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    let mut v = n;
    if v == 0 {
        return String::from("0");
    }
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    core::str::from_utf8(&buf[i..])
        .expect("decimal digits are ASCII")
        .into()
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
    use crate::syscall::{InterfaceType, NanosTpmStatus, TpmState, TpmSyscallError};
    use core::time::Duration;

    fn status(state: TpmState, manufacturer: &str) -> NanosTpmStatus {
        let mut buf = [0u8; 16];
        let bytes = manufacturer.as_bytes();
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        NanosTpmStatus {
            state,
            interface: InterfaceType::Crb,
            last_success: Duration::from_nanos(0),
            last_error_class: 0,
            max_command_size: 4096,
            max_response_size: 4096,
            manufacturer: buf,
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
            let rows = probe_from_status(Ok(status(state, "STMicro")));
            assert!(rows.is_empty(), "state={state:?} must produce no rows");
        }
    }

    #[test]
    fn ready_hardware_manufacturer_emits_hardware_backed_rows() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, "STMicro")));
        assert!(!rows.is_empty(), "ready + hardware manufacturer must emit rows");

        // Every row carries the pinned id and version.
        for r in &rows {
            assert_eq!(r.id.as_str(), PROVIDER_ID);
            assert_eq!(r.version.as_deref(), Some(PROVIDER_VERSION));
            assert_eq!(r.provenance, ProviderProvenance::HardwareBacked);
            // Trust set matches the sibling `citadel-tpm2` row.
            assert!(r.trust.contains(TrustProperty::HardwareBacked));
            assert!(r.trust.contains(TrustProperty::NonExtractableKey));
            assert!(r.trust.contains(TrustProperty::Attestable));
            assert!(r.trust.contains(TrustProperty::Persistent));
            assert!(!r.trust.contains(TrustProperty::ExtractableKey));
            // Interface + manufacturer stamped on the configuration bag.
            assert_eq!(
                r.configuration.get(config_keys::INTERFACE).map(String::as_str),
                Some("crb"),
            );
            assert_eq!(
                r.configuration.get(config_keys::MANUFACTURER).map(String::as_str),
                Some("STMicro"),
            );
            assert_eq!(
                r.configuration.get(config_keys::TIER).map(String::as_str),
                Some("nanos-crb"),
            );
        }
    }

    #[test]
    fn ready_swtpm_manufacturer_downgrades_provenance_only() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, "SWTPM")));
        assert!(!rows.is_empty());
        for r in &rows {
            // Provenance flips to SoftwareFallback so the resolver
            // ranks a real hardware TPM above the swtpm dev backing
            // when both are visible.
            assert_eq!(r.provenance, ProviderProvenance::SoftwareFallback);
            // Trust set does NOT change — swtpm still exposes the
            // full TPM 2.0 semantics through CRB.
            assert!(r.trust.contains(TrustProperty::HardwareBacked));
            assert!(r.trust.contains(TrustProperty::NonExtractableKey));
            assert!(r.trust.contains(TrustProperty::Attestable));
            assert!(r.trust.contains(TrustProperty::Persistent));
        }
    }

    #[test]
    fn ready_ibm_swtpm_manufacturer_also_detected() {
        // Case variance — the accessor lower-cases before comparing.
        let rows = probe_from_status(Ok(status(TpmState::Ready, "ibm swtpm")));
        assert!(!rows.is_empty());
        for r in &rows {
            assert_eq!(r.provenance, ProviderProvenance::SoftwareFallback);
        }
    }

    #[test]
    fn row_set_covers_every_declared_capability_once() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, "STMicro")));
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
        let rows = probe_from_status(Ok(status(TpmState::Ready, "STMicro")));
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
    fn swtpm_detection_edge_cases() {
        // Empty / bare / hardware manufacturers stay on hardware.
        assert!(!is_swtpm_manufacturer(""));
        assert!(!is_swtpm_manufacturer("STMicro"));
        assert!(!is_swtpm_manufacturer("Infineon"));
        assert!(!is_swtpm_manufacturer("NUVOTON"));
        // swtpm variants recognised.
        assert!(is_swtpm_manufacturer("SWTPM"));
        assert!(is_swtpm_manufacturer("swtpm"));
        assert!(is_swtpm_manufacturer("IBM SWTPM"));
        assert!(is_swtpm_manufacturer("  SWTPM  ")); // trimmed
    }

    #[test]
    fn abi_version_stamped_on_every_row_matches_wire_version() {
        let rows = probe_from_status(Ok(status(TpmState::Ready, "STMicro")));
        for r in &rows {
            let stamped = r
                .configuration
                .get(config_keys::ABI_VERSION)
                .map(String::as_str);
            let expected = alloc::format!("{}", crate::syscall::NanosTpmStatusAbi::CURRENT_ABI_VERSION);
            assert_eq!(stamped, Some(expected.as_str()));
        }
    }
}
