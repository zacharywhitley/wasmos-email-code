//! `wasmos-security` — Phase 7 of the wasmos-init bootstrap
//! (ADR-0006 §17-§18).
//!
//! ## What this crate is
//!
//! A **provider catalogue**, not a crypto stack. The whole point of §17
//! is that TPM, PKCS#11, and software-fallback signers are expressed as
//! ordinary `wasmos_capability::Provider` values so the resolver
//! (Phase 5) can pick between them by the same rank/policy rules it
//! applies to any other capability. There is no `SecurityBackend`
//! trait, no crypto abstraction, no "security subsystem" — just Phase 4
//! rows.
//!
//! ## Vocabulary (design §17)
//!
//! The [`caps`] module exports the `crypto.*` capability id vocabulary
//! plus [`caps::AUDIT_LOG`]. `crypto.random`, `crypto.sign`,
//! `crypto.verify`, `crypto.key-storage`, `crypto.seal`,
//! `crypto.unseal`, and `crypto.attestation` are the seven listed in
//! §17. `audit-log` follows because Phase 7 wires it to whichever
//! `crypto.sign` provider the resolver ends up picking (see
//! [`audit_log_provider`]).
//!
//! ## Discovery
//!
//! [`discover_security_providers`] takes a [`SecurityProbe`] — a tiny
//! trait the caller implements by driving citadel's TPM auto-detect
//! (`/dev/tpmrm0`, vTPM component, mock) and fortunecookie's PKCS#11
//! side-loaded fetcher pattern (FC-0022 § Signing contract). Both are
//! inspection primitives the surrounding host already has; this crate
//! deliberately does not link the citadel or fortunecookie crates
//! itself because their dep graphs pin different wasmtime lines
//! (FC-0022) and pulling either into `no_std` bootstrap would be a
//! layering violation.
//!
//! The returned `Vec<Provider>` is ready to register into a
//! `ProviderRegistry` — the caller merges it into whatever registry
//! the boot sequence is building.
//!
//! ## Trust properties (design §18)
//!
//! Each provider carries a [`ProviderTrust`] set that pins §18's
//! trust vocabulary onto the concrete backend:
//!
//! | Provider                 | Provenance         | Trust                                                                |
//! |--------------------------|--------------------|----------------------------------------------------------------------|
//! | `citadel-tpm2`           | `HardwareBacked`   | `HardwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-tpm2-nanos-crb` | `HardwareBacked`   | `HardwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-vtpm`           | `SoftwareFallback` | `SoftwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-mock-tpm`       | `SoftwareFallback` | `SoftwareBacked + ExtractableKey + Ephemeral`                        |
//! | `fc-pkcs11`              | `HostInterface`    | `HardwareBacked + NonExtractableKey + Persistent`                    |
//! | `fc-signer-sw`           | `SoftwareFallback` | `SoftwareBacked + ExtractableKey + Ephemeral`                        |
//! | `wasmos-audit-log`       | `WasmosService`    | `Persistent` (audit chain persists; trust inherits from its signer)  |
//!
//! The `citadel-tpm2` and `fc-pkcs11` rows are emitted by this crate
//! itself — `citadel-tpm2` from a `SecurityProbe` inspecting
//! `/dev/tpmrm0`, `fc-pkcs11` from a probe reporting fortunecookie's
//! FC-0022 fetcher pair. The `citadel-tpm2-nanos-crb` row is emitted
//! by the sibling `wasmos-platform-nanos` crate (ADR-0019 Phase N3),
//! which wraps the Nanos-kernel TPM 2.0 CRB syscall into the same
//! `Provider` shape so the resolver picks it interchangeably with the
//! other `citadel-*` rows on a Nanos node. On a swtpm-backed dev node
//! that crate demotes the emitted row's provenance to
//! `SoftwareFallback` (trust set unchanged) so the resolver's rank
//! pass keeps a real hardware TPM above the dev backing when both
//! are visible.
//!
//! Software fallback is always present. TPM and PKCS#11 rows appear
//! only when the probe reports presence — no fake success.
//!
//! ## No special-cases invariant
//!
//! Design §17 is explicit: security is "expressed as capability
//! providers rather than special cases." This crate observes that by
//! producing *only* `Provider` values. There is no cross-cutting
//! `SecuritySubsystem` type the rest of the tree has to know about.
//! Downstream code — resolver, controller, audit log — reads the
//! `crypto.*` rows out of the shared registry.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;

use wasmos_capability::{CapabilityId, Provider};

// ---------------------------------------------------------------------
// Capability vocabulary (design §17)
// ---------------------------------------------------------------------

pub mod caps;

/// Build a [`CapabilityId`] for one of the [`caps`] constants.
///
/// The [`caps`] constants are checked against `CapabilityId::new`'s
/// grammar (non-empty, no whitespace) so this helper never fails at
/// runtime — but the checked constructor is what Phase 4 exposes, so
/// we bubble its `Result` up rather than paper over it with `expect`.
///
/// # Errors
///
/// Returns [`wasmos_capability::CapabilityIdError`] verbatim from
/// [`CapabilityId::new`]; in practice the constants in [`caps`]
/// satisfy the grammar and no error is possible.
pub fn cap(id: &str) -> Result<CapabilityId, wasmos_capability::CapabilityIdError> {
    CapabilityId::new(id)
}

// ---------------------------------------------------------------------
// SecurityProbe — the discovery injection point
// ---------------------------------------------------------------------

mod tpm;
pub use tpm::{TpmDetails, TpmPresence};

mod pkcs11;
pub use pkcs11::{
    Pkcs11Details, Pkcs11Key, Pkcs11Object, Pkcs11ObjectClass, Pkcs11Presence, Pkcs11Walker,
    StaticPkcs11Walker,
};


pub mod config_keys;
pub mod pkcs11_meta;

mod probe;
pub use probe::{SecurityProbe, StaticProbe};

mod providers;
pub use providers::{
    audit_log_provider, pkcs11_providers, pkcs11_providers_from, software_providers,
    tpm_providers, tpm_providers_from,
};

// ---------------------------------------------------------------------
// Discovery entry point
// ---------------------------------------------------------------------

/// Enumerate every security provider that should be considered by the
/// resolver on this boot, in a deterministic order:
///
/// 1. Hardware / vTPM / mock TPM rows (if the probe reports TPM
///    presence).
/// 2. PKCS#11 rows (if the probe reports fetcher availability).
/// 3. Software-fallback rows (always).
/// 4. The audit-log row (always, with its `crypto.sign` requirement).
///
/// This ordering is preserved because `ProviderRegistry::register`
/// keeps insertion order within a capability, and Phase 5's resolver
/// uses insertion order as one of its deterministic tie-break axes
/// (see `wasmos_capability::ProviderRegistry` docs). Emitting the
/// strongest rows first means the resolver's default pick lands on
/// the strongest backend when policy doesn't demand otherwise.
#[must_use]
pub fn discover_security_providers<P: SecurityProbe + ?Sized>(probe: &P) -> Vec<Provider> {
    let mut out = Vec::new();
    // Phase-7.1 / 7.2 / 7.3: route through the enriched constructors
    // so probes that populated `TpmDetails` / `Pkcs11Details` get their
    // extra fields stamped into `configuration`. Probes that override
    // only the bare `tpm()` / `pkcs11()` accessors still work — the
    // default trait projections synthesise a details record.
    out.extend(tpm_providers_from(&probe.tpm_details()));
    out.extend(pkcs11_providers_from(&probe.pkcs11_details()));
    out.extend(software_providers());
    out.push(audit_log_provider());
    out
}

/// Convenience: run [`discover_security_providers`] and register every
/// row into the caller's [`wasmos_capability::ProviderRegistry`].
///
/// Returns the number of rows registered so callers can log the
/// discovery outcome without walking the registry twice.
pub fn register_discovered<P: SecurityProbe + ?Sized>(
    probe: &P,
    registry: &mut wasmos_capability::ProviderRegistry,
) -> usize {
    let rows = discover_security_providers(probe);
    let n = rows.len();
    for row in rows {
        registry.register(row);
    }
    n
}

// ---------------------------------------------------------------------
// Diagnostics helpers
// ---------------------------------------------------------------------

/// Render a discovered provider set as a human-readable summary. Not
/// stable, not machine-parseable — for `wasmos-bootstrap-log`
/// consumption and operator UX only.
#[must_use]
pub fn render_discovery(rows: &[Provider]) -> String {
    use core::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "wasmos-security discovered {} providers:", rows.len());
    for r in rows {
        let _ = writeln!(
            s,
            "  {} -> {} (provenance={}, trust=0x{:08x})",
            r.id,
            r.capability,
            r.provenance,
            r.trust.bits()
        );
    }
    s
}

/// Render the enumerated PKCS#11 object inventory as a human-readable
/// summary (Phase-7.3.next). Sibling of [`render_discovery`] — not
/// stable, not machine-parseable, feeds `wasmos-bootstrap-log`
/// consumption and operator UX only.
///
/// Order matches the walker's — no sorting, since deterministic
/// walkers already emit in a stable order and re-sorting here would
/// destroy that signal for operators inspecting a real token.
#[must_use]
pub fn render_pkcs11_objects(objects: &[Pkcs11Object]) -> String {
    use core::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "wasmos-security pkcs11 objects: {}", objects.len());
    for o in objects {
        let label = o.label.as_deref().unwrap_or("<unlabeled>");
        let uri = o.pkcs11_uri.as_deref().unwrap_or("<no-uri>");
        // Render CKA_ID as lowercase hex when present — that's the
        // conventional operator-UX form (RFC 7512 percent-encoding is
        // for URIs, not diagnostics).
        let mut id_str = String::new();
        if let Some(bytes) = o.id.as_ref() {
            id_str.push_str(" id=");
            if bytes.is_empty() {
                id_str.push_str("<empty>");
            } else {
                for b in bytes {
                    let _ = write!(id_str, "{b:02x}");
                }
            }
        }
        let _ = writeln!(s, "  [{}] {label}{id_str} uri={uri}", o.class.tag());
    }
    s
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::ProviderRegistry;

    fn cid(s: &str) -> CapabilityId {
        CapabilityId::new(s).unwrap()
    }

    // A tiny mock probe used across the discovery tests. Distinct from
    // `StaticProbe` so its uses are grep-able and future test-only
    // knobs (per-call counters, etc.) can land on it without churning
    // the production shape.
    struct MockProbe {
        tpm: TpmPresence,
        pkcs11: Pkcs11Presence,
    }

    impl SecurityProbe for MockProbe {
        fn tpm(&self) -> TpmPresence {
            self.tpm
        }
        fn pkcs11(&self) -> Pkcs11Presence {
            self.pkcs11
        }
    }

    #[test]
    fn caps_vocabulary_is_grammar_valid() {
        // Every constant must round-trip through CapabilityId::new —
        // if we accidentally introduced whitespace or an empty entry
        // in the vocabulary, the resolver would blow up at boot time.
        for c in [
            caps::RANDOM,
            caps::SIGN,
            caps::VERIFY,
            caps::KEY_STORAGE,
            caps::SEAL,
            caps::UNSEAL,
            caps::ATTESTATION,
            caps::AUDIT_LOG,
        ] {
            assert!(CapabilityId::new(c).is_ok(), "{c} rejected by CapabilityId");
        }
    }

    #[test]
    fn software_fallback_is_always_present() {
        // Whatever the probe says, discovery must always include a
        // software-backed signer and RNG so the resolver has *some*
        // row to pick from.
        for tpm in [
            TpmPresence::Absent,
            TpmPresence::Mock,
            TpmPresence::VirtualLibtpms,
            TpmPresence::Hardware,
        ] {
            for p in [Pkcs11Presence::Absent, Pkcs11Presence::Available] {
                let rows = discover_security_providers(&MockProbe { tpm, pkcs11: p });
                let sw_sign = rows.iter().any(|r| {
                    r.id.as_str() == "fc-signer-sw" && r.capability == cid(caps::SIGN)
                });
                let sw_rng = rows.iter().any(|r| {
                    r.id.as_str() == "wasmos-getrandom"
                        && r.capability == cid(caps::RANDOM)
                });
                assert!(sw_sign, "software signer missing (tpm={tpm:?}, pkcs11={p:?})");
                assert!(sw_rng, "software RNG missing (tpm={tpm:?}, pkcs11={p:?})");
            }
        }
    }

    #[test]
    fn tpm_absent_emits_no_tpm_rows() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::Absent,
            pkcs11: Pkcs11Presence::Absent,
        });
        assert!(
            rows.iter().all(|r| !r.id.as_str().contains("tpm")),
            "TPM row appeared without TPM presence"
        );
    }

    #[test]
    fn hardware_tpm_carries_full_trust_set() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::Hardware,
            pkcs11: Pkcs11Presence::Absent,
        });
        let sign = rows
            .iter()
            .find(|r| r.id.as_str() == "citadel-tpm2" && r.capability == cid(caps::SIGN))
            .expect("hardware TPM sign row");
        assert_eq!(sign.provenance, ProviderProvenance::HardwareBacked);
        assert!(sign.trust.contains(TrustProperty::HardwareBacked));
        assert!(sign.trust.contains(TrustProperty::NonExtractableKey));
        assert!(sign.trust.contains(TrustProperty::Attestable));
        assert!(sign.trust.contains(TrustProperty::Persistent));
        // Sanity: hardware TPM must NOT carry ExtractableKey — that's
        // the whole point of a TPM.
        assert!(!sign.trust.contains(TrustProperty::ExtractableKey));
    }

    #[test]
    fn mock_tpm_is_software_provenance_and_weak_trust() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::Mock,
            pkcs11: Pkcs11Presence::Absent,
        });
        let sign = rows
            .iter()
            .find(|r| r.id.as_str() == "citadel-mock-tpm" && r.capability == cid(caps::SIGN))
            .expect("mock TPM sign row");
        assert_eq!(sign.provenance, ProviderProvenance::SoftwareFallback);
        assert!(sign.trust.contains(TrustProperty::SoftwareBacked));
        assert!(sign.trust.contains(TrustProperty::ExtractableKey));
        assert!(sign.trust.contains(TrustProperty::Ephemeral));
        // Mock deliberately does not claim attestation — see
        // tpm_capabilities().
        let attestation = rows.iter().any(|r| {
            r.id.as_str() == "citadel-mock-tpm" && r.capability == cid(caps::ATTESTATION)
        });
        assert!(!attestation, "mock TPM must not claim attestation");
    }

    #[test]
    fn vtpm_claims_attestation_but_software_provenance() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::VirtualLibtpms,
            pkcs11: Pkcs11Presence::Absent,
        });
        let attest = rows
            .iter()
            .find(|r| {
                r.id.as_str() == "citadel-vtpm" && r.capability == cid(caps::ATTESTATION)
            })
            .expect("vTPM attestation row");
        assert_eq!(attest.provenance, ProviderProvenance::SoftwareFallback);
        assert!(attest.trust.contains(TrustProperty::Attestable));
        assert!(attest.trust.contains(TrustProperty::SoftwareBacked));
    }

    #[test]
    fn pkcs11_absent_emits_no_pkcs11_rows() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::Absent,
            pkcs11: Pkcs11Presence::Absent,
        });
        assert!(
            rows.iter().all(|r| r.id.as_str() != "fc-pkcs11"),
            "PKCS#11 row appeared without probe presence"
        );
    }

    #[test]
    fn pkcs11_available_carries_hardware_backed_host_interface() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::Absent,
            pkcs11: Pkcs11Presence::Available,
        });
        let sign = rows
            .iter()
            .find(|r| r.id.as_str() == "fc-pkcs11" && r.capability == cid(caps::SIGN))
            .expect("PKCS#11 sign row");
        assert_eq!(sign.provenance, ProviderProvenance::HostInterface);
        assert!(sign.trust.contains(TrustProperty::HardwareBacked));
        assert!(sign.trust.contains(TrustProperty::NonExtractableKey));
        assert!(sign.trust.contains(TrustProperty::Persistent));
        assert_eq!(sign.configuration.get("scheme").map(String::as_str), Some("pkcs11"));
    }

    #[test]
    fn audit_log_row_requires_crypto_sign() {
        let rows = discover_security_providers(&StaticProbe::none());
        let audit = rows
            .iter()
            .find(|r| r.capability == cid(caps::AUDIT_LOG))
            .expect("audit-log row");
        assert_eq!(audit.provenance, ProviderProvenance::WasmosService);
        assert!(audit.requires.iter().any(|c| *c == cid(caps::SIGN)));
        assert!(audit
            .optional_requires
            .iter()
            .any(|c| *c == cid(caps::RANDOM)));
        assert!(audit.trust.contains(TrustProperty::Persistent));
    }

    #[test]
    fn discovery_order_is_deterministic_and_registration_preserves_it() {
        let probe = MockProbe {
            tpm: TpmPresence::Hardware,
            pkcs11: Pkcs11Presence::Available,
        };
        let a = discover_security_providers(&probe);
        let b = discover_security_providers(&probe);
        assert_eq!(a, b, "discovery must be deterministic");

        // Insertion order into ProviderRegistry preserves the
        // ordering we emit, so the strongest sign provider
        // (hardware TPM) lands ahead of PKCS#11 and software.
        let mut reg = ProviderRegistry::new();
        let n = register_discovered(&probe, &mut reg);
        assert_eq!(n, a.len());
        let signers = reg.providers_for(&cid(caps::SIGN));
        assert_eq!(signers.first().map(|p| p.id.as_str()), Some("citadel-tpm2"));
        // Software signer is present but *last* — the resolver's
        // insertion-order tie-break makes the strongest signer the
        // default pick.
        assert_eq!(
            signers.last().map(|p| p.id.as_str()),
            Some("fc-signer-sw"),
            "software fallback must be the last-resort signer",
        );
    }

    #[test]
    fn register_discovered_returns_row_count() {
        let mut reg = ProviderRegistry::new();
        let probe = StaticProbe::none();
        let n = register_discovered(&probe, &mut reg);
        // Software fallback: sign + verify + random == 3. Plus the
        // audit-log row. TPM/PKCS#11 absent. So exactly 4.
        assert_eq!(n, 4);
        assert!(reg.has_provider_for(&cid(caps::SIGN)));
        assert!(reg.has_provider_for(&cid(caps::VERIFY)));
        assert!(reg.has_provider_for(&cid(caps::RANDOM)));
        assert!(reg.has_provider_for(&cid(caps::AUDIT_LOG)));
    }

    // -----------------------------------------------------------------
    // Phase-7.1 concrete flow — TpmDetails plumbing.
    // -----------------------------------------------------------------
    #[test]
    fn tpm_details_stamps_device_and_spec_version_on_every_row() {
        // Hardware tier + probe-supplied device path + probe-supplied
        // spec version — every row this tier emits must carry all three
        // configuration keys so the citadel embedder-shim can pick a
        // TpmBackend variant off a single row without going back to the
        // probe.
        let details = TpmDetails::just(TpmPresence::Hardware)
            .with_device_path("/dev/tpmrm0")
            .with_spec_version("2.0");
        let rows = tpm_providers_from(&details);
        assert!(!rows.is_empty(), "hardware tier must emit rows");
        for r in &rows {
            assert_eq!(
                r.configuration.get(config_keys::TPM_TIER).map(String::as_str),
                Some("hardware"),
            );
            assert_eq!(
                r.configuration
                    .get(config_keys::TPM_DEVICE_PATH)
                    .map(String::as_str),
                Some("/dev/tpmrm0"),
            );
            assert_eq!(
                r.configuration
                    .get(config_keys::TPM_SPEC_VERSION)
                    .map(String::as_str),
                Some("2.0"),
            );
        }
    }

    #[test]
    fn tpm_details_defaults_spec_version_when_probe_left_it_off() {
        // Probe knows the tier is vTPM but hasn't populated
        // spec_version. The enriched constructor defaults to "2.0" for
        // hardware/vTPM tiers — the citadel-shim needs *something*
        // consistent to key off.
        let details = TpmDetails::just(TpmPresence::VirtualLibtpms);
        let rows = tpm_providers_from(&details);
        for r in &rows {
            assert_eq!(
                r.configuration
                    .get(config_keys::TPM_SPEC_VERSION)
                    .map(String::as_str),
                Some("2.0"),
                "vTPM tier defaults spec-version=2.0",
            );
            // No device_path stamped because probe didn't supply one.
            assert!(
                !r.configuration.contains_key(config_keys::TPM_DEVICE_PATH),
                "device key must not appear when probe left it None",
            );
        }
    }

    #[test]
    fn tpm_providers_wrapper_matches_details_default() {
        // The convenience shim must be byte-equal to the enriched
        // constructor with a bare `just(tier)` details record — that's
        // the whole point of keeping both entry points.
        for tier in [
            TpmPresence::Hardware,
            TpmPresence::VirtualLibtpms,
            TpmPresence::Mock,
            TpmPresence::Absent,
        ] {
            assert_eq!(
                tpm_providers(tier),
                tpm_providers_from(&TpmDetails::just(tier)),
                "shim diverged from details path for tier {tier:?}",
            );
        }
    }

    // -----------------------------------------------------------------
    // Phase-7.2 concrete flow — module URL / slot on aggregate row.
    // -----------------------------------------------------------------
    #[test]
    fn pkcs11_details_stamps_module_url_and_slot_on_aggregate_rows() {
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_module_url("file:///usr/lib/pkcs11/opensc-pkcs11.so")
            .with_slot_index(3);
        let rows = pkcs11_providers_from(&details);
        assert_eq!(rows.len(), 3, "aggregate rows: sign+verify+key-storage");
        for r in &rows {
            assert_eq!(r.id.as_str(), "fc-pkcs11");
            assert_eq!(
                r.configuration
                    .get(config_keys::PKCS11_MODULE_URL)
                    .map(String::as_str),
                Some("file:///usr/lib/pkcs11/opensc-pkcs11.so"),
            );
            assert_eq!(
                r.configuration
                    .get(config_keys::PKCS11_SLOT_INDEX)
                    .map(String::as_str),
                Some("3"),
            );
        }
    }

    // -----------------------------------------------------------------
    // Phase-7.3 concrete flow — one row per token-resident key.
    // -----------------------------------------------------------------
    #[test]
    fn pkcs11_details_with_keys_emits_one_row_per_key() {
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_module_url("file:///usr/lib/pkcs11/opensc-pkcs11.so")
            .with_slot_index(1)
            .with_key(Pkcs11Key {
                pkcs11_uri: String::from(
                    "pkcs11:token=Prod%20HSM;object=signer-a;type=private",
                ),
                algorithm: Some(String::from("EdDSA")),
                kid: Some(String::from("kid-a")),
            })
            .with_key(Pkcs11Key {
                pkcs11_uri: String::from(
                    "pkcs11:token=Prod%20HSM;object=signer-b;type=private",
                ),
                algorithm: Some(String::from("ES256")),
                kid: None,
            });
        let rows = pkcs11_providers_from(&details);
        assert_eq!(rows.len(), 2, "one row per key");

        // Aggregate row must be suppressed — enumeration wins.
        assert!(rows.iter().all(|r| r.id.as_str() != "fc-pkcs11"));

        // Each per-key row carries a stable numeric-suffix id.
        assert_eq!(rows[0].id.as_str(), "fc-pkcs11-key-0");
        assert_eq!(rows[1].id.as_str(), "fc-pkcs11-key-1");

        // The URI is stamped verbatim.
        assert_eq!(
            rows[0]
                .configuration
                .get(config_keys::PKCS11_URI)
                .map(String::as_str),
            Some("pkcs11:token=Prod%20HSM;object=signer-a;type=private"),
        );
        // Optional algorithm / kid appear only when supplied.
        assert_eq!(
            rows[0]
                .configuration
                .get(config_keys::PKCS11_ALGORITHM)
                .map(String::as_str),
            Some("EdDSA"),
        );
        assert_eq!(
            rows[0]
                .configuration
                .get(config_keys::PKCS11_KID)
                .map(String::as_str),
            Some("kid-a"),
        );
        assert!(
            !rows[1].configuration.contains_key(config_keys::PKCS11_KID),
            "kid must not appear when the key had none",
        );

        // Module URL + slot repeat on every per-key row so the
        // embedder-shim can pick a matching Pkcs11Signer instance
        // without cross-referencing the aggregate row.
        for r in &rows {
            assert_eq!(
                r.configuration
                    .get(config_keys::PKCS11_MODULE_URL)
                    .map(String::as_str),
                Some("file:///usr/lib/pkcs11/opensc-pkcs11.so"),
            );
            assert_eq!(
                r.configuration
                    .get(config_keys::PKCS11_SLOT_INDEX)
                    .map(String::as_str),
                Some("1"),
            );
            // Per-key rows carry sign (primary) + verify (via provides)
            // but never key-storage — that stays on the aggregate.
            assert_eq!(r.capability, cid(caps::SIGN));
            assert!(r.provides.iter().any(|c| *c == cid(caps::VERIFY)));
            assert!(!r.provides.iter().any(|c| *c == cid(caps::KEY_STORAGE)));
            assert_eq!(r.provenance, ProviderProvenance::HostInterface);
        }
    }

    #[test]
    fn pkcs11_details_falls_back_to_aggregate_when_keys_empty() {
        // No enumerated keys → aggregate rows (Phase-7.2 shape).
        let details = Pkcs11Details::just(Pkcs11Presence::Available);
        let rows = pkcs11_providers_from(&details);
        assert!(rows.iter().all(|r| r.id.as_str() == "fc-pkcs11"));
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn static_probe_carries_enriched_details_through_discovery() {
        // End-to-end: build a StaticProbe with enriched details and
        // verify the discovery driver stamps them onto the emitted
        // rows. This is the shape the wasmos-init phase will use.
        let probe = StaticProbe::none()
            .with_tpm_details(
                TpmDetails::just(TpmPresence::Hardware)
                    .with_device_path("/dev/tpmrm0")
                    .with_spec_version("2.0"),
            )
            .with_pkcs11_details(
                Pkcs11Details::just(Pkcs11Presence::Available)
                    .with_module_url("file:///opt/hsm/mod.so")
                    .with_slot_index(7),
            );
        let rows = discover_security_providers(&probe);

        // Hardware TPM rows carry device + spec version.
        let tpm_sign = rows
            .iter()
            .find(|r| r.id.as_str() == "citadel-tpm2" && r.capability == cid(caps::SIGN))
            .expect("hardware TPM sign row");
        assert_eq!(
            tpm_sign
                .configuration
                .get(config_keys::TPM_DEVICE_PATH)
                .map(String::as_str),
            Some("/dev/tpmrm0"),
        );

        // PKCS#11 aggregate rows carry module + slot.
        let pk_sign = rows
            .iter()
            .find(|r| r.id.as_str() == "fc-pkcs11" && r.capability == cid(caps::SIGN))
            .expect("fc-pkcs11 sign row");
        assert_eq!(
            pk_sign
                .configuration
                .get(config_keys::PKCS11_MODULE_URL)
                .map(String::as_str),
            Some("file:///opt/hsm/mod.so"),
        );
        assert_eq!(
            pk_sign
                .configuration
                .get(config_keys::PKCS11_SLOT_INDEX)
                .map(String::as_str),
            Some("7"),
        );
    }

    #[test]
    fn render_discovery_contains_every_row() {
        let rows = discover_security_providers(&MockProbe {
            tpm: TpmPresence::Hardware,
            pkcs11: Pkcs11Presence::Available,
        });
        let rendered = render_discovery(&rows);
        for r in &rows {
            let needle = alloc::format!("{} -> {}", r.id, r.capability);
            assert!(
                rendered.contains(&needle),
                "render_discovery missing row {needle} in:\n{rendered}"
            );
        }
    }

    // -----------------------------------------------------------------
    // Phase-7.2.next — typed accessors over Provider::configuration.
    // -----------------------------------------------------------------
    #[test]
    fn pkcs11_meta_reads_module_url_and_slot_from_aggregate_row() {
        // A resolver caller has one of the aggregate rows in hand and
        // wants module URL + slot back without knowing the string
        // keys. The accessors satisfy that read path.
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_module_url("file:///usr/lib/pkcs11/opensc-pkcs11.so")
            .with_slot_index(42);
        let rows = pkcs11_providers_from(&details);
        for r in &rows {
            assert_eq!(
                pkcs11_meta::module_url(r),
                Some("file:///usr/lib/pkcs11/opensc-pkcs11.so"),
            );
            assert_eq!(pkcs11_meta::slot_index(r), Some(42));
            // Aggregate rows don't carry per-key stamps.
            assert_eq!(pkcs11_meta::uri(r), None);
            assert_eq!(pkcs11_meta::algorithm(r), None);
            assert_eq!(pkcs11_meta::kid(r), None);
        }
    }

    #[test]
    fn pkcs11_meta_reads_uri_algorithm_kid_from_per_key_row() {
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_module_url("file:///opt/hsm/mod.so")
            .with_slot_index(1)
            .with_key(Pkcs11Key {
                pkcs11_uri: String::from(
                    "pkcs11:token=Prod;object=signer;type=private",
                ),
                algorithm: Some(String::from("EdDSA")),
                kid: Some(String::from("kid-xyz")),
            });
        let rows = pkcs11_providers_from(&details);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(pkcs11_meta::module_url(r), Some("file:///opt/hsm/mod.so"));
        assert_eq!(pkcs11_meta::slot_index(r), Some(1));
        assert_eq!(
            pkcs11_meta::uri(r),
            Some("pkcs11:token=Prod;object=signer;type=private"),
        );
        assert_eq!(pkcs11_meta::algorithm(r), Some("EdDSA"));
        assert_eq!(pkcs11_meta::kid(r), Some("kid-xyz"));
    }

    #[test]
    fn pkcs11_meta_returns_none_on_non_pkcs11_rows() {
        // Presence-enum-absent path: the accessors are total and must
        // report absence rather than panic when handed rows from other
        // subsystems.
        let sw = software_providers();
        for r in &sw {
            assert_eq!(pkcs11_meta::module_url(r), None);
            assert_eq!(pkcs11_meta::slot_index(r), None);
            assert_eq!(pkcs11_meta::uri(r), None);
            assert_eq!(pkcs11_meta::algorithm(r), None);
            assert_eq!(pkcs11_meta::kid(r), None);
            assert_eq!(pkcs11_meta::object_count_public_key(r), None);
            assert_eq!(pkcs11_meta::object_count_certificate(r), None);
        }

        let audit = audit_log_provider();
        assert_eq!(pkcs11_meta::module_url(&audit), None);
        assert_eq!(pkcs11_meta::slot_index(&audit), None);
    }

    #[test]
    fn pkcs11_meta_slot_index_reports_none_on_malformed_config() {
        // The presence-enum contract says the config bag is opaque
        // pass-through — a malformed value must not blow up the
        // resolver caller; it reports as absence instead.
        let details = Pkcs11Details::just(Pkcs11Presence::Available);
        let rows = pkcs11_providers_from(&details);
        let mut broken = rows.into_iter().next().unwrap();
        broken
            .configuration
            .insert(String::from(config_keys::PKCS11_SLOT_INDEX), String::from("not-a-number"));
        assert_eq!(pkcs11_meta::slot_index(&broken), None);
    }

    #[test]
    fn pkcs11_meta_module_url_absent_when_probe_left_it_off() {
        // Probe reported presence but did not fill in a module URL —
        // the accessor reports None rather than an empty string.
        let details = Pkcs11Details::just(Pkcs11Presence::Available);
        let rows = pkcs11_providers_from(&details);
        for r in &rows {
            assert_eq!(pkcs11_meta::module_url(r), None);
            assert_eq!(pkcs11_meta::slot_index(r), None);
        }
    }

    // -----------------------------------------------------------------
    // Phase-7.3.next — PKCS#11 object walk.
    // -----------------------------------------------------------------
    #[test]
    fn static_walker_returns_pre_collected_objects() {
        let walker = StaticPkcs11Walker::default()
            .with(
                Pkcs11Object::new(Pkcs11ObjectClass::PublicKey)
                    .with_label("signer-a")
                    .with_id(alloc::vec![0x01, 0xab]),
            )
            .with(
                Pkcs11Object::new(Pkcs11ObjectClass::Certificate).with_label("cert-a"),
            );
        let out = walker.walk();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].class, Pkcs11ObjectClass::PublicKey);
        assert_eq!(out[0].label.as_deref(), Some("signer-a"));
        assert_eq!(out[0].id.as_deref(), Some(&[0x01u8, 0xab][..]));
        assert_eq!(out[1].class, Pkcs11ObjectClass::Certificate);
    }

    #[test]
    fn walk_with_populates_objects_field() {
        let walker = StaticPkcs11Walker::new(alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey).with_label("pub-1"),
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate).with_label("cert-1"),
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey).with_label("pub-2"),
        ]);
        let details = Pkcs11Details::just(Pkcs11Presence::Available).walk_with(&walker);
        assert_eq!(details.objects.len(), 3);
        assert_eq!(details.object_count(Pkcs11ObjectClass::PublicKey), 2);
        assert_eq!(details.object_count(Pkcs11ObjectClass::Certificate), 1);
    }

    #[test]
    fn aggregate_rows_stamp_object_counts_when_walker_ran() {
        let walker = StaticPkcs11Walker::new(alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey),
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey),
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate),
        ]);
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_module_url("file:///opt/hsm/mod.so")
            .with_slot_index(0)
            .walk_with(&walker);
        let rows = pkcs11_providers_from(&details);
        assert_eq!(rows.len(), 3, "aggregate branch — no per-key rows");
        for r in &rows {
            assert_eq!(pkcs11_meta::object_count_public_key(r), Some(2));
            assert_eq!(pkcs11_meta::object_count_certificate(r), Some(1));
        }
    }

    #[test]
    fn per_key_rows_stamp_object_counts_when_walker_ran() {
        let walker = StaticPkcs11Walker::new(alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey),
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate),
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate),
        ]);
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_key(Pkcs11Key {
                pkcs11_uri: String::from("pkcs11:object=signer"),
                algorithm: None,
                kid: None,
            })
            .walk_with(&walker);
        let rows = pkcs11_providers_from(&details);
        assert_eq!(rows.len(), 1, "per-key branch — one row per key");
        for r in &rows {
            assert_eq!(pkcs11_meta::object_count_public_key(r), Some(1));
            assert_eq!(pkcs11_meta::object_count_certificate(r), Some(2));
        }
    }

    #[test]
    fn rows_omit_object_count_when_walker_did_not_run() {
        // Distinct from "walker ran, returned zero of a class": if no
        // walker ran, no count stamp appears at all so operators can
        // tell the two apart.
        let details = Pkcs11Details::just(Pkcs11Presence::Available);
        let rows = pkcs11_providers_from(&details);
        for r in &rows {
            assert_eq!(pkcs11_meta::object_count_public_key(r), None);
            assert_eq!(pkcs11_meta::object_count_certificate(r), None);
            assert!(
                !r.configuration
                    .contains_key(config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY),
                "no-walker path must not stamp public-key count",
            );
            assert!(
                !r.configuration
                    .contains_key(config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE),
                "no-walker path must not stamp certificate count",
            );
        }
    }

    #[test]
    fn walker_that_returned_zero_of_a_class_stamps_zero() {
        // "Walker ran, none present" is a legitimate operator-UX
        // signal — the config bag stamps `"0"` for the missing class
        // so operators know the walk did happen.
        let walker = StaticPkcs11Walker::new(alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey),
        ]);
        let details = Pkcs11Details::just(Pkcs11Presence::Available).walk_with(&walker);
        let rows = pkcs11_providers_from(&details);
        for r in &rows {
            assert_eq!(pkcs11_meta::object_count_public_key(r), Some(1));
            assert_eq!(pkcs11_meta::object_count_certificate(r), Some(0));
        }
    }

    #[test]
    fn render_pkcs11_objects_covers_every_entry() {
        let objects = alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey)
                .with_label("signer-a")
                .with_id(alloc::vec![0xde, 0xad, 0xbe, 0xef])
                .with_uri("pkcs11:object=signer-a"),
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate).with_label("cert-b"),
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey),
        ];
        let rendered = render_pkcs11_objects(&objects);
        assert!(rendered.contains("pkcs11 objects: 3"));
        assert!(rendered.contains("[public-key] signer-a"));
        assert!(
            rendered.contains("id=deadbeef"),
            "CKA_ID must render lowercase hex; got:\n{rendered}"
        );
        assert!(rendered.contains("uri=pkcs11:object=signer-a"));
        assert!(rendered.contains("[certificate] cert-b"));
        assert!(
            rendered.contains("<unlabeled>"),
            "missing-label sentinel; got:\n{rendered}"
        );
        assert!(
            rendered.contains("<no-uri>"),
            "missing-uri sentinel; got:\n{rendered}"
        );
    }

    #[test]
    fn render_pkcs11_objects_empty_id_bytes_show_as_empty_sentinel() {
        let objects = alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate).with_id(alloc::vec![]),
        ];
        let rendered = render_pkcs11_objects(&objects);
        assert!(
            rendered.contains("id=<empty>"),
            "zero-length CKA_ID must render as <empty>, got:\n{rendered}"
        );
    }

    #[test]
    fn discover_carries_walker_output_end_to_end() {
        // End-to-end: probe supplies enriched details with a walker
        // result; the discovery driver produces rows carrying the
        // stamped counts, and pkcs11_meta reads them back.
        let walker = StaticPkcs11Walker::new(alloc::vec![
            Pkcs11Object::new(Pkcs11ObjectClass::PublicKey),
            Pkcs11Object::new(Pkcs11ObjectClass::Certificate),
        ]);
        let details = Pkcs11Details::just(Pkcs11Presence::Available)
            .with_module_url("file:///opt/hsm/mod.so")
            .with_slot_index(9)
            .walk_with(&walker);
        let probe = StaticProbe::none().with_pkcs11_details(details);
        let rows = discover_security_providers(&probe);
        let pk = rows
            .iter()
            .find(|r| r.id.as_str() == "fc-pkcs11" && r.capability == cid(caps::SIGN))
            .expect("aggregate pkcs11 sign row");
        assert_eq!(pkcs11_meta::module_url(pk), Some("file:///opt/hsm/mod.so"));
        assert_eq!(pkcs11_meta::slot_index(pk), Some(9));
        assert_eq!(pkcs11_meta::object_count_public_key(pk), Some(1));
        assert_eq!(pkcs11_meta::object_count_certificate(pk), Some(1));
    }
}
