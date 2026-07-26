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
//! | Provider          | Provenance         | Trust                                                                |
//! |-------------------|--------------------|----------------------------------------------------------------------|
//! | `citadel-tpm2`    | `HardwareBacked`   | `HardwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-vtpm`    | `SoftwareFallback` | `SoftwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-mock-tpm`| `SoftwareFallback` | `SoftwareBacked + ExtractableKey + Ephemeral`                        |
//! | `fc-pkcs11`       | `HostInterface`    | `HardwareBacked + NonExtractableKey + Persistent`                    |
//! | `fc-signer-sw`    | `SoftwareFallback` | `SoftwareBacked + ExtractableKey + Ephemeral`                        |
//! | `wasmos-audit-log`| `WasmosService`    | `Persistent` (audit chain persists; trust inherits from its signer)  |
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

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Capability vocabulary (design §17)
// ---------------------------------------------------------------------

/// Namespaced capability ids Phase 7 owns.
///
/// These are the strings any resolver, policy controller, or audit
/// consumer references — kept in one module so a rename shows up in a
/// single diff. The vocabulary is exactly the one design §17
/// enumerates, plus [`AUDIT_LOG`] because Phase 7 wires the audit log's
/// signer requirement here.
pub mod caps {
    /// Cryptographically strong random bytes.
    pub const RANDOM: &str = "crypto.random";
    /// Digital signatures (any registered algorithm).
    pub const SIGN: &str = "crypto.sign";
    /// Signature verification.
    pub const VERIFY: &str = "crypto.verify";
    /// Named / persistent key material storage.
    pub const KEY_STORAGE: &str = "crypto.key-storage";
    /// TPM-style sealing under a policy.
    pub const SEAL: &str = "crypto.seal";
    /// Sealed-blob release.
    pub const UNSEAL: &str = "crypto.unseal";
    /// Remote attestation (quote generation).
    pub const ATTESTATION: &str = "crypto.attestation";
    /// Wasmos audit log capability — Phase 7 wires its `crypto.sign`
    /// requirement to whichever signer the resolver picks.
    pub const AUDIT_LOG: &str = "audit-log";
}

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

/// Which flavour of TPM the host observed, if any.
///
/// Mirrors the tiers citadel's `auto_detect_backend` walks
/// (see `~/git/citadel/src/main.rs`): hardware TPM at `/dev/tpmrm0`,
/// vTPM via libtpms-wasm, or the deterministic mock. We surface the
/// choice so [`discover_security_providers`] can stamp the correct
/// [`ProviderProvenance`] and [`ProviderTrust`] on the row it emits.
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TpmDetails {
    /// Which tier is available (mirrors [`SecurityProbe::tpm`]).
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

/// Which flavour of PKCS#11 fetcher the host installed, if any.
///
/// Fortunecookie's FC-0022 pins an embedder-supplied `SignFetcher` /
/// `CertFetcher` callback pattern because the tegmentum `pkcs11-*`
/// stack pins a different wasmtime line from `FortuneCookie` itself.
/// Presence here means "the embedder installed the fetcher pair" —
/// enriched with module URL / slot index / key list via [`Pkcs11Details`]
/// when the probe knows more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pkcs11Presence {
    /// No PKCS#11 fetcher wired in.
    Absent,
    /// Embedder wired FC-0022's `SignFetcher` + `CertFetcher`.
    Available,
}

impl Default for Pkcs11Presence {
    /// Absent is the default — matching [`TpmPresence::default`].
    fn default() -> Self {
        Self::Absent
    }
}

/// One key on a PKCS#11 token, as reported by the probe.
///
/// Phase-7.3 concrete flow. Fortunecookie's `fc-signer-pkcs11` today
/// does not ship an enumeration API — the embedder loads the signing
/// key's public parameters out-of-band and constructs one
/// [`fc_signer_pkcs11::Pkcs11Signer`] per URI it wants to expose. This
/// struct is the wasmos-security-side mirror of that per-key info so
/// the discovery driver can emit one [`Provider`] row per key. Every
/// field is optional so a probe that only knows the URI can still hand
/// one out; algorithm/kid land on the row's `configuration` bag under
/// [`config_keys::PKCS11_ALGORITHM`] / [`config_keys::PKCS11_KID`].
///
/// TODO(Phase-7.3.next): fortunecookie needs to expose a probe API on
/// `fc-signer-pkcs11` (or a sibling `fc-signer-pkcs11-probe` crate) that
/// walks the token's public `CKO_PUBLIC_KEY` / `CKO_CERTIFICATE` objects
/// and returns a `Vec<{pkcs11_uri, algorithm, kid}>` — at that point
/// this struct becomes the canonical wasmos-side shape and the
/// `fc-pkcs11` aggregate row goes away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pkcs11Key {
    /// The RFC 7512 URI naming the key on the token, verbatim from
    /// `fc-signer-pkcs11`'s `Pkcs11Signer::pkcs11_uri()`.
    pub pkcs11_uri: String,
    /// COSE algorithm the key implements, symbolic form (e.g.
    /// `"EdDSA"`, `"ES256"`, `"PS256"`). `None` when the probe knows
    /// only that the key exists.
    pub algorithm: Option<String>,
    /// COSE `kid` header value, ASCII-encoded. `None` to omit it from
    /// the row's configuration bag (FC-0006 leaves `kid` optional).
    pub kid: Option<String>,
}

/// Enriched PKCS#11 presence report the probe hands back.
///
/// Phase-7.2 concrete flow. Fortunecookie's `Pkcs11Signer` records the
/// full RFC 7512 URI it was constructed with; that URI's `module=` /
/// `slot-id=` path-attributes are the load-bearing pieces the probe
/// needs to disclose here so the embedder-shim can match the row it
/// resolves against a concrete signer instance.
///
/// * `module_url` — full path to the PKCS#11 shared library the
///   embedder loaded (e.g.
///   `"file:///usr/lib/x86_64-linux-gnu/pkcs11/opensc-pkcs11.so"`).
/// * `slot_index` — decimal slot id from the URI's `slot-id=` path
///   attribute; `None` if the module only ever presents one slot.
/// * `keys` — one entry per token-resident signing key the probe
///   enumerated. Empty when only presence-of-fetcher is known — the
///   discovery driver falls back to the aggregate `fc-pkcs11` row in
///   that case (see [`pkcs11_providers_from`]).
///
/// TODO(Phase-7.2.next): fortunecookie's `Pkcs11Signer` currently only
/// exposes `pkcs11_uri()` (a full URI blob). A structured
/// `Pkcs11Signer::module_url()` / `Pkcs11Signer::slot_index()` pair
/// (parsed from the URI once, on construction) would let the embedder
/// skip its own path-attribute parser when filling this struct.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pkcs11Details {
    /// Whether the fetcher pair is available at all.
    pub presence: Pkcs11Presence,
    /// URL / path to the PKCS#11 shared library.
    pub module_url: Option<String>,
    /// Slot id from the URI's `slot-id=` attribute.
    pub slot_index: Option<u32>,
    /// Per-key enumeration (Phase-7.3). Empty is legitimate — falls
    /// back to the aggregate row.
    pub keys: Vec<Pkcs11Key>,
}

impl Pkcs11Details {
    /// Details record with only presence populated.
    #[must_use]
    pub const fn just(presence: Pkcs11Presence) -> Self {
        Self {
            presence,
            module_url: None,
            slot_index: None,
            keys: Vec::new(),
        }
    }

    /// Attach the PKCS#11 module URL (chainable).
    #[must_use]
    pub fn with_module_url(mut self, url: impl Into<String>) -> Self {
        self.module_url = Some(url.into());
        self
    }

    /// Attach the slot index (chainable).
    #[must_use]
    pub const fn with_slot_index(mut self, slot: u32) -> Self {
        self.slot_index = Some(slot);
        self
    }

    /// Push one key (chainable).
    #[must_use]
    pub fn with_key(mut self, key: Pkcs11Key) -> Self {
        self.keys.push(key);
        self
    }
}

/// Stable string keys the discovery driver stamps into
/// [`Provider::configuration`]. Grouped in one module so the citadel
/// and fortunecookie embedder-shims consume a single symbolic
/// reference; a rename shows up in a single diff on both sides.
pub mod config_keys {
    /// TPM tier stamp (`"hardware"` / `"vtpm"` / `"mock"`).
    pub const TPM_TIER: &str = "tier";
    /// TPM device path (`/dev/tpmrm0`) or vTPM state root.
    pub const TPM_DEVICE_PATH: &str = "device";
    /// TPM spec version (`"2.0"` today).
    pub const TPM_SPEC_VERSION: &str = "spec-version";
    /// Constant `"pkcs11"` scheme stamp on the aggregate + per-key rows.
    pub const PKCS11_SCHEME: &str = "scheme";
    /// PKCS#11 module URL (path or `file://` URI).
    pub const PKCS11_MODULE_URL: &str = "module-url";
    /// PKCS#11 slot index (decimal string).
    pub const PKCS11_SLOT_INDEX: &str = "slot-index";
    /// Full RFC 7512 URI of one token-resident key (per-key rows only).
    pub const PKCS11_URI: &str = "pkcs11-uri";
    /// Symbolic COSE algorithm (`"EdDSA"`, `"ES256"`, `"PS256"`, …).
    pub const PKCS11_ALGORITHM: &str = "algorithm";
    /// Symbolic COSE `kid` (per-key rows only).
    pub const PKCS11_KID: &str = "kid";
    /// Software-signer algorithm list stamp.
    pub const SW_ALGORITHMS: &str = "algorithms";
}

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

// ---------------------------------------------------------------------
// Provider constructors
// ---------------------------------------------------------------------

// Each helper below returns a `Vec<Provider>` because a real backend
// typically claims more than one capability at once (a TPM signs AND
// stores keys AND seals AND attests). The registry accepts a
// `Vec<Provider>` naturally — each entry is registered under its own
// primary capability, and `provides` cross-lists the rest.

fn tpm_tier_str(tier: TpmPresence) -> &'static str {
    match tier {
        TpmPresence::Hardware => "hardware",
        TpmPresence::VirtualLibtpms => "vtpm",
        TpmPresence::Mock => "mock",
        TpmPresence::Absent => "absent",
    }
}

/// Which capabilities a given TPM tier claims.
///
/// Hardware and vTPM claim the full §17 vocabulary; mock covers only
/// the operations the citadel mock backend actually implements
/// (see `~/git/citadel/crates/tpm-core/src/backend/mock.rs`) — it can
/// sign and provide randomness deterministically for tests, but it
/// deliberately does not pretend to attest.
fn tpm_capabilities(tier: TpmPresence) -> Vec<CapabilityId> {
    let mk = |s: &str| CapabilityId::new(s).expect("static cap id");
    match tier {
        TpmPresence::Hardware | TpmPresence::VirtualLibtpms => vec![
            mk(caps::SIGN),
            mk(caps::VERIFY),
            mk(caps::KEY_STORAGE),
            mk(caps::SEAL),
            mk(caps::UNSEAL),
            mk(caps::RANDOM),
            mk(caps::ATTESTATION),
        ],
        TpmPresence::Mock => vec![
            mk(caps::SIGN),
            mk(caps::VERIFY),
            mk(caps::KEY_STORAGE),
            mk(caps::RANDOM),
        ],
        TpmPresence::Absent => Vec::new(),
    }
}

/// Providers exposed by citadel's hardware / vTPM / mock backends.
///
/// Convenience shim over [`tpm_providers_from`] for callers that only
/// know the tier — the enriched Phase-7.1 flow uses
/// [`tpm_providers_from`] directly so the citadel embedder-shim can
/// read `device` / `spec-version` out of each row's `configuration`.
///
/// # Panics
///
/// Only if the compile-time [`caps`] vocabulary or the static provider
/// id `"citadel-*"` fails `CapabilityId::new` / `ProviderId::new`.
/// Guarded by [`caps_vocabulary_is_grammar_valid`] in the test module,
/// so this is a static-invariant panic, not runtime-reachable.
///
/// [`caps_vocabulary_is_grammar_valid`]: tests::caps_vocabulary_is_grammar_valid
#[must_use]
pub fn tpm_providers(tier: TpmPresence) -> Vec<Provider> {
    tpm_providers_from(&TpmDetails::just(tier))
}

/// Enriched Phase-7.1 constructor. Emits the same row shape as
/// [`tpm_providers`] but stamps `configuration[device]` and
/// `configuration[spec-version]` when the probe supplied them, so the
/// citadel embedder-shim can pick the matching `tpm-core::TpmBackend`
/// variant off a single provider row rather than re-running its own
/// auto-detect after the resolver has already committed.
///
/// The rule for the two extra keys:
///
/// * `device`         — value comes from [`TpmDetails::device_path`];
///   skipped when `None`.
/// * `spec-version`   — value comes from [`TpmDetails::spec_version`];
///   defaults to `"2.0"` for hardware/vTPM (citadel's `SpecVersion::Tpm20`),
///   `"mock"` for the mock backend, and is left off entirely when the
///   probe explicitly says `None` and the tier isn't mock.
///
/// The defaults keep the rendered rows self-describing for operator UX
/// without forcing every probe to fill both fields — a hardware TPM row
/// with no probe-supplied device path still says `"tier=hardware,
/// spec-version=2.0"`, and citadel's `auto_detect_backend` can pick
/// `/dev/tpmrm0` as it does today.
///
/// # Panics
///
/// See [`tpm_providers`].
#[must_use]
pub fn tpm_providers_from(details: &TpmDetails) -> Vec<Provider> {
    let tier = details.presence;
    if tier == TpmPresence::Absent {
        return Vec::new();
    }

    let (id, provenance, trust, version) = match tier {
        TpmPresence::Hardware => (
            "citadel-tpm2",
            ProviderProvenance::HardwareBacked,
            ProviderTrust::only(TrustProperty::HardwareBacked)
                .with(TrustProperty::NonExtractableKey)
                .with(TrustProperty::Attestable)
                .with(TrustProperty::Persistent),
            "tpm2.0",
        ),
        TpmPresence::VirtualLibtpms => (
            "citadel-vtpm",
            // vTPM is software-shaped but still models the full TPM 2.0
            // command set including attestation quotes over persisted
            // PCRs — see citadel README §Backends. Provenance stays
            // SoftwareFallback because the trust root isn't a physical
            // chip; the trust set keeps NonExtractableKey + Attestable
            // + Persistent because the vTPM contract preserves those
            // properties end-to-end.
            ProviderProvenance::SoftwareFallback,
            ProviderTrust::only(TrustProperty::SoftwareBacked)
                .with(TrustProperty::NonExtractableKey)
                .with(TrustProperty::Attestable)
                .with(TrustProperty::Persistent),
            "libtpms-wasm",
        ),
        TpmPresence::Mock => (
            "citadel-mock-tpm",
            ProviderProvenance::SoftwareFallback,
            ProviderTrust::only(TrustProperty::SoftwareBacked)
                .with(TrustProperty::ExtractableKey)
                .with(TrustProperty::Ephemeral),
            "mock",
        ),
        TpmPresence::Absent => unreachable!("guarded above"),
    };

    let id = ProviderId::new(id).expect("static provider id");
    let all_caps: Vec<CapabilityId> = tpm_capabilities(tier);

    // Precompute the configuration deltas Phase-7.1 wants stamped on
    // every row for this tier.
    let device_path = details.device_path.clone();
    let spec_version = details.spec_version.clone().or_else(|| match tier {
        TpmPresence::Hardware | TpmPresence::VirtualLibtpms => Some(String::from("2.0")),
        TpmPresence::Mock => Some(String::from("mock")),
        TpmPresence::Absent => None,
    });

    // Register once per capability the row primarily claims; the
    // registry keys on `capability`, so we emit one Provider per
    // (id, capability) pair. `provides` on each row mirrors the
    // full set so the resolver can cross-check.
    let mut out = Vec::with_capacity(all_caps.len());
    for primary in &all_caps {
        let mut p = Provider::new(id.clone(), primary.clone(), provenance)
            .with_trust(trust)
            .with_version(version)
            .with_configuration(config_keys::TPM_TIER, tpm_tier_str(tier));
        if let Some(path) = device_path.as_deref() {
            p = p.with_configuration(config_keys::TPM_DEVICE_PATH, path);
        }
        if let Some(spec) = spec_version.as_deref() {
            p = p.with_configuration(config_keys::TPM_SPEC_VERSION, spec);
        }
        for extra in &all_caps {
            if extra != primary {
                p = p.with_provides(extra.clone());
            }
        }
        // A TPM signer optionally consumes `crypto.random` (nonce
        // material for attestation). Marking it optional lets the
        // resolver rank a TPM+RNG boot above a TPM-only boot without
        // rejecting either.
        if primary.as_str() == caps::SIGN {
            p = p.with_optional_requires(
                CapabilityId::new(caps::RANDOM).expect("static cap id"),
            );
        }
        out.push(p);
    }
    out
}

/// PKCS#11 rows exposed via fortunecookie's fetcher-callback pattern
/// (FC-0022 § Signing contract).
///
/// Convenience shim over [`pkcs11_providers_from`] for callers that
/// only know presence-of-the-pair.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see [`tpm_providers`].
#[must_use]
pub fn pkcs11_providers(present: Pkcs11Presence) -> Vec<Provider> {
    pkcs11_providers_from(&Pkcs11Details::just(present))
}

/// Enriched Phase-7.2 / Phase-7.3 constructor.
///
/// * When [`Pkcs11Details::keys`] is empty, emits the aggregate
///   `fc-pkcs11` rows the pre-enrichment path produced, with
///   `configuration[module-url]` and `configuration[slot-index]`
///   stamped in when the probe supplied them (Phase-7.2 concrete flow).
/// * When [`Pkcs11Details::keys`] is non-empty, emits one row per key
///   under a stable per-key `fc-pkcs11-key-{n}` provider id (Phase-7.3
///   concrete flow). Each per-key row carries `pkcs11-uri`, optional
///   `algorithm`, and optional `kid` in its configuration bag so the
///   fortunecookie embedder-shim can look up the matching
///   `Pkcs11Signer` instance without re-parsing the URI.
///
/// The two branches are exclusive — with per-key enumeration the
/// aggregate row would double-count in the resolver's rank pass. Once
/// fortunecookie ships a probe API the aggregate branch becomes
/// vestigial (see [`Pkcs11Key`]'s TODO).
///
/// Provenance is always [`ProviderProvenance::HostInterface`]: the host
/// promises to satisfy the interface, but key material lives on a
/// token this crate never touches directly.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see [`tpm_providers`].
#[must_use]
pub fn pkcs11_providers_from(details: &Pkcs11Details) -> Vec<Provider> {
    if details.presence == Pkcs11Presence::Absent {
        return Vec::new();
    }

    if details.keys.is_empty() {
        return pkcs11_aggregate_rows(details);
    }

    let mut out = Vec::with_capacity(details.keys.len());
    for (n, key) in details.keys.iter().enumerate() {
        // Per-key provider id — bounded by the enumerated index rather
        // than any URI bytes, so it always satisfies `ProviderId::new`'s
        // grammar (which forbids whitespace, empties, etc.) regardless
        // of what the URI carries.
        let id = ProviderId::new(format!("fc-pkcs11-key-{n}"))
            .expect("bounded numeric provider id");
        let trust = ProviderTrust::only(TrustProperty::HardwareBacked)
            .with(TrustProperty::NonExtractableKey)
            .with(TrustProperty::Persistent);

        // Per-key rows advertise sign+verify (the two operations
        // fortunecookie's Pkcs11Signer supports per key) and cross-
        // reference each other. key-storage stays on the aggregate
        // row's semantics — a single key row isn't a general key store.
        let mut sign = Provider::new(
            id.clone(),
            CapabilityId::new(caps::SIGN).expect("static cap id"),
            ProviderProvenance::HostInterface,
        )
        .with_trust(trust)
        .with_version("fc-0022")
        .with_configuration(config_keys::PKCS11_SCHEME, "pkcs11")
        .with_configuration(config_keys::PKCS11_URI, key.pkcs11_uri.as_str())
        .with_provides(CapabilityId::new(caps::VERIFY).expect("static cap id"));

        if let Some(alg) = key.algorithm.as_deref() {
            sign = sign.with_configuration(config_keys::PKCS11_ALGORITHM, alg);
        }
        if let Some(kid) = key.kid.as_deref() {
            sign = sign.with_configuration(config_keys::PKCS11_KID, kid);
        }
        if let Some(url) = details.module_url.as_deref() {
            sign = sign.with_configuration(config_keys::PKCS11_MODULE_URL, url);
        }
        if let Some(slot) = details.slot_index {
            sign = sign.with_configuration(
                config_keys::PKCS11_SLOT_INDEX,
                format!("{slot}"),
            );
        }
        out.push(sign);
    }
    out
}

/// Aggregate `fc-pkcs11` rows — the pre-Phase-7.3 shape. Kept as a
/// dedicated helper so [`pkcs11_providers_from`] can dispatch cleanly
/// on whether the probe has per-key enumeration.
fn pkcs11_aggregate_rows(details: &Pkcs11Details) -> Vec<Provider> {
    let id = ProviderId::new("fc-pkcs11").expect("static provider id");
    let trust = ProviderTrust::only(TrustProperty::HardwareBacked)
        .with(TrustProperty::NonExtractableKey)
        .with(TrustProperty::Persistent);

    let module_url = details.module_url.clone();
    let slot_index = details.slot_index;

    // fortunecookie's PKCS#11 pair covers signing, verifying, and key
    // storage — the fetcher pattern deliberately does not surface
    // seal / unseal / attestation, so we don't claim those.
    let claim = |primary: &str, extras: &[&str]| -> Provider {
        let cap_p = CapabilityId::new(primary).expect("static cap id");
        let mut p = Provider::new(id.clone(), cap_p, ProviderProvenance::HostInterface)
            .with_trust(trust)
            .with_version("fc-0022")
            .with_configuration(config_keys::PKCS11_SCHEME, "pkcs11");
        if let Some(url) = module_url.as_deref() {
            p = p.with_configuration(config_keys::PKCS11_MODULE_URL, url);
        }
        if let Some(slot) = slot_index {
            p = p.with_configuration(
                config_keys::PKCS11_SLOT_INDEX,
                format!("{slot}"),
            );
        }
        for e in extras {
            p = p.with_provides(CapabilityId::new(*e).expect("static cap id"));
        }
        p
    };

    vec![
        claim(caps::SIGN, &[caps::VERIFY, caps::KEY_STORAGE]),
        claim(caps::VERIFY, &[caps::SIGN, caps::KEY_STORAGE]),
        claim(caps::KEY_STORAGE, &[caps::SIGN, caps::VERIFY]),
    ]
}

/// Software-fallback rows — always present. These are the last-resort
/// providers the resolver picks when nothing better claims the
/// capability.
///
/// The concrete implementations are fortunecookie's `fc-signer-software`
/// (Ed25519 / ES256 / ES384 / PS256) for `crypto.sign`+`crypto.verify`
/// and an unspecified `getrandom`-shaped source for `crypto.random`.
/// Provenance is [`ProviderProvenance::SoftwareFallback`] and the
/// trust set carries only `SoftwareBacked` + `ExtractableKey` +
/// `Ephemeral` — the resolver's rank pass MUST prefer any
/// hardware-backed row when one is present.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`tpm_providers`].
#[must_use]
pub fn software_providers() -> Vec<Provider> {
    let trust = ProviderTrust::only(TrustProperty::SoftwareBacked)
        .with(TrustProperty::ExtractableKey)
        .with(TrustProperty::Ephemeral);

    let signer_id = ProviderId::new("fc-signer-sw").expect("static provider id");
    let rng_id = ProviderId::new("wasmos-getrandom").expect("static provider id");

    let sign = Provider::new(
        signer_id.clone(),
        CapabilityId::new(caps::SIGN).expect("static cap id"),
        ProviderProvenance::SoftwareFallback,
    )
    .with_trust(trust)
    .with_version("fc-0006")
    .with_provides(CapabilityId::new(caps::VERIFY).expect("static cap id"))
    .with_configuration(config_keys::SW_ALGORITHMS, "ed25519,es256,es384,ps256");

    let verify = Provider::new(
        signer_id,
        CapabilityId::new(caps::VERIFY).expect("static cap id"),
        ProviderProvenance::SoftwareFallback,
    )
    .with_trust(trust)
    .with_version("fc-0006")
    .with_provides(CapabilityId::new(caps::SIGN).expect("static cap id"))
    .with_configuration(config_keys::SW_ALGORITHMS, "ed25519,es256,es384,ps256");

    let random = Provider::new(
        rng_id,
        CapabilityId::new(caps::RANDOM).expect("static cap id"),
        ProviderProvenance::SoftwareFallback,
    )
    .with_trust(trust)
    .with_version("getrandom");

    vec![sign, verify, random]
}

/// The wasmos audit-log row, wired to whichever `crypto.sign` provider
/// the resolver picks (design §16, §17 last paragraph).
///
/// The audit-log capability is not a signer — it's a *consumer* of
/// `crypto.sign`. Phase 7's design principle is that this dependency
/// is expressed through the ordinary requires-graph and satisfied by
/// the ordinary resolver pass, rather than by any hand-wired
/// glue-code in the audit log itself.
///
/// Trust: [`TrustProperty::Persistent`] because the audit chain
/// persists across boots; the effective trust of the log inherits
/// from the signer the resolver ends up picking, and the audit
/// consumer records both provenance and trust of that signer at
/// segment-close time so the log explains itself under §14.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`tpm_providers`].
#[must_use]
pub fn audit_log_provider() -> Provider {
    let id = ProviderId::new("wasmos-audit-log").expect("static provider id");
    Provider::new(
        id,
        CapabilityId::new(caps::AUDIT_LOG).expect("static cap id"),
        ProviderProvenance::WasmosService,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Persistent))
    .with_version("0.1.0")
    // The load-bearing wire per design §17: audit-log requires a
    // signer. The resolver picks a `crypto.sign` provider and this
    // row consumes it.
    .with_requires(CapabilityId::new(caps::SIGN).expect("static cap id"))
    // Random is nice-to-have (nonce material for chain heads) but
    // an audit log can chain deterministically without it, so it's
    // optional. This is what lets the resolver rank a TPM+RNG boot
    // above a TPM-only boot.
    .with_optional_requires(CapabilityId::new(caps::RANDOM).expect("static cap id"))
}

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
}
