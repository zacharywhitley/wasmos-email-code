//! Wave-25 retrofit of the wave-24 `ChainMetadata` surfacing tests.
//!
//! The two behaviours locked in here are the same wire-format
//! invariants the crate's own `src/lib.rs` test module first asserted
//! when wave 24 landed the resolver-fallback pipeline:
//!
//! * `resolver_chain_metadata_lands_on_verification` — an entry
//!   admitted through the resolver fallback path carries the resolver's
//!   [`fc_principal_resolver::ChainMetadata`] into
//!   [`fc_verify::Verification::chain_metadata`], byte for byte.
//! * `pinned_key_path_leaves_chain_metadata_none` — an entry admitted
//!   through the pinned-key path (`trusted_signer_key`) leaves the
//!   corresponding `chain_metadata[i]` slot at `None`, even when the
//!   same principal is also served by a chain-metadata-producing
//!   resolver.
//!
//! Where the wave-24 tests hand-rolled a bespoke `ChainStubResolver`
//! plus a hard-coded `ChainMetadata`, this retrofit routes the whole
//! setup through the fc-testing shared helpers:
//!
//! * [`fc_testing::MockPrincipalResolver`] carries the canned resolver
//!   response.
//! * [`fc_testing::PrincipalResolverRegistryBuilder`] assembles the
//!   `Arc<PrincipalResolverRegistry>` handed to the verifier.
//! * [`fc_testing::fixture_ed25519_resolved_principal`] and
//!   [`fc_testing::fixture_chain_metadata`] supply the
//!   [`ResolvedPrincipal`] and [`ChainMetadata`] shapes so the fixture
//!   values are the ones documented in the fc-testing module rather
//!   than each downstream test's own literals. The resolved
//!   principal's `key` is overridden with the real signer's Ed25519
//!   public key so cryptographic verification through the resolver
//!   fallback path admits the signature.

use std::collections::BTreeMap;

use fc_issuer::issue;
use fc_manifest::{
    Manifest, Principal, MANIFEST_VERSION,
};
use fc_principal_resolver::ResolvedPrincipal;
use fc_signer_software::Ed25519Signer;
use fc_testing::{
    fixture_chain_metadata, fixture_did_web_principal,
    fixture_ed25519_resolved_principal, MockPrincipalResolver,
    PrincipalResolverRegistryBuilder,
};
use fc_verify::Verifier;

/// Fixed Ed25519 seed. Deterministic bytes so tests do not depend on
/// rng behaviour and two runs produce byte-identical envelopes. The
/// specific value is arbitrary — every 32-byte input is a valid
/// Ed25519 seed (RFC 8032 §5.1.5).
const RETROFIT_SIGNER_SEED: [u8; 32] = [0x2C; 32];

/// Wall-clock `now` used for every timing check. Same value as the
/// wave-24 originals so the manifest's `issued` / `expires` bounds
/// stay identical.
const NOW: i64 = 1_800_000_000;

/// Build a minimal manifest whose signer / issuer surface matches the
/// fc-testing `fixture_did_web_principal` (`did:web:auth.example.com`).
/// The fixture principal is the one the shared
/// [`fixture_ed25519_resolved_principal`] binds the resolver response
/// to, so signing under the same principal is what lets the resolver
/// fallback path admit the signature.
fn manifest_with_fixture_signer() -> Manifest {
    Manifest {
        version: MANIFEST_VERSION,
        issuer: fixture_did_web_principal(),
        issued: NOW - 100,
        not_before: None,
        expires: Some(NOW + 3600),
        nonce: None,
        components: Vec::new(),
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
    }
}

/// Build a signer / resolver pair whose keys agree.
///
/// The signer's principal is `fixture_did_web_principal()` so the
/// resolver's per-value entry (also keyed by that principal's `value`)
/// matches the signature's `fc.signer`. The resolver's response is a
/// [`fixture_ed25519_resolved_principal`] clone whose `key` field is
/// swapped for the signer's real Ed25519 public key — the fixture's
/// visibly-fake `[0xE1; 32]` key would not verify a real signature.
/// The metadata (including [`fixture_chain_metadata`] under
/// `metadata.chain`) is otherwise passed through verbatim.
fn signer_and_resolved() -> (Ed25519Signer, ResolvedPrincipal) {
    let principal = fixture_did_web_principal();
    let signer = Ed25519Signer::from_seed(RETROFIT_SIGNER_SEED, principal);
    let mut resolved = fixture_ed25519_resolved_principal();
    resolved.key = signer.public_key();
    (signer, resolved)
}

#[test]
fn resolver_chain_metadata_lands_on_verification() {
    // Sign with a real Ed25519 key whose `did:web` principal triggers
    // the shared fixture resolver. The resolver returns the matching
    // public key + `fixture_chain_metadata()`. Assert:
    //   * verification succeeds via the resolver fallback path,
    //   * `chain_metadata[0]` carries the exact fixture shape, byte
    //     for byte.
    let manifest = manifest_with_fixture_signer();
    let (signer, resolved) = signer_and_resolved();
    let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

    // `fixture_did_web_principal().value == "auth.example.com"`; the
    // mock is keyed on that value so the resolver matches the
    // signature entry's principal.
    let signer_value = fixture_did_web_principal().value;
    let registry = PrincipalResolverRegistryBuilder::new()
        .mock(
            MockPrincipalResolver::new("did:web")
                .respond_ok(signer_value.clone(), resolved),
        )
        .build();

    let verifier = Verifier::builder()
        .with_principal_resolver_registry(registry)
        .now(NOW)
        .build()
        .expect("builder");
    let out = verifier
        .verify(&bytes)
        .expect("resolver fallback must admit the signature");

    let expected_chain = fixture_chain_metadata();
    assert_eq!(out.verified_signatures, vec![0]);
    assert_eq!(
        out.chain_metadata.len(),
        out.signatures.entries.len(),
        "chain_metadata must be parallel with signatures.entries",
    );
    let chain = out.chain_metadata[0]
        .as_ref()
        .expect("resolver populated the chain shape");
    assert!(chain.verified);
    assert_eq!(chain.leaf_subject, expected_chain.leaf_subject);
    assert_eq!(chain.leaf_issuer, expected_chain.leaf_issuer);
    assert_eq!(chain.root_fingerprint, expected_chain.root_fingerprint);
    assert_eq!(chain.chain_length, expected_chain.chain_length);
}

#[test]
fn pinned_key_path_leaves_chain_metadata_none() {
    // The pinned-key path is authoritative and MUST NOT populate
    // `chain_metadata` even when a resolver is also configured — the
    // resolver's ChainMetadata is only meaningful for entries the
    // resolver itself admitted. Guards against a future refactor that
    // accidentally hoists the shape onto every admitted entry.
    let manifest = manifest_with_fixture_signer();
    let (signer, resolved) = signer_and_resolved();
    let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

    // Register the fixture resolver too — but pin the SAME key on the
    // primary path. The pinned path wins, so no ChainMetadata should
    // reach the verification.
    let signer_principal: Principal = fixture_did_web_principal();
    let pinned_key = signer.public_key();
    let registry = PrincipalResolverRegistryBuilder::new()
        .mock(
            MockPrincipalResolver::new("did:web")
                .respond_ok(signer_principal.value.clone(), resolved),
        )
        .build();

    let verifier = Verifier::builder()
        .trusted_signer_key(signer_principal, pinned_key)
        .with_principal_resolver_registry(registry)
        .now(NOW)
        .build()
        .expect("builder");
    let out = verifier
        .verify(&bytes)
        .expect("pinned-key path must admit the signature");

    assert_eq!(out.verified_signatures, vec![0]);
    assert!(
        out.chain_metadata[0].is_none(),
        "pinned-key admissions must leave chain_metadata[i] = None",
    );
}
