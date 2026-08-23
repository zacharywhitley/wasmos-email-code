//! Provider constructors — every helper below returns a
//! `Vec<Provider>` because a real backend typically claims more than
//! one capability at once (a TPM signs AND stores keys AND seals AND
//! attests). The registry accepts a `Vec<Provider>` naturally — each
//! entry is registered under its own primary capability, and `provides`
//! cross-lists the rest.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

use crate::{
    caps, config_keys, Pkcs11Details, Pkcs11ObjectClass, Pkcs11Presence, TpmDetails, TpmPresence,
};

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
/// [`caps_vocabulary_is_grammar_valid`]: crate::tests::caps_vocabulary_is_grammar_valid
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
///
/// [`Pkcs11Key`]: crate::Pkcs11Key
#[must_use]
pub fn pkcs11_providers_from(details: &Pkcs11Details) -> Vec<Provider> {
    if details.presence == Pkcs11Presence::Absent {
        return Vec::new();
    }

    if details.keys.is_empty() {
        return pkcs11_aggregate_rows(details);
    }

    // Precomputed object-class counts. `None` when the probe did not
    // run a walker; a real walker that returned zero of a class stamps
    // "0" — the distinction between "walker ran, none present" and
    // "walker did not run" is preserved.
    let (pub_ct, cert_ct) = pkcs11_object_counts(details);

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
        if let Some(c) = pub_ct {
            sign = sign.with_configuration(
                config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY,
                format!("{c}"),
            );
        }
        if let Some(c) = cert_ct {
            sign = sign.with_configuration(
                config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE,
                format!("{c}"),
            );
        }
        out.push(sign);
    }
    out
}

/// Return the (public-key, certificate) object counts to stamp onto an
/// emitted PKCS#11 row, or `(None, None)` when the probe did not run a
/// walker. A walker that ran but returned zero of a class stamps `"0"`
/// — the "walker ran, none present" vs "walker did not run"
/// distinction is preserved so operator UX can tell them apart.
fn pkcs11_object_counts(details: &Pkcs11Details) -> (Option<usize>, Option<usize>) {
    if details.objects.is_empty() {
        (None, None)
    } else {
        (
            Some(details.object_count(Pkcs11ObjectClass::PublicKey)),
            Some(details.object_count(Pkcs11ObjectClass::Certificate)),
        )
    }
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
    let (pub_ct, cert_ct) = pkcs11_object_counts(details);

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
        if let Some(c) = pub_ct {
            p = p.with_configuration(
                config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY,
                format!("{c}"),
            );
        }
        if let Some(c) = cert_ct {
            p = p.with_configuration(
                config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE,
                format!("{c}"),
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
