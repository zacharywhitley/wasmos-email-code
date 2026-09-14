//! End-to-end demo: build a *parent* cookie and an *attenuated child*
//! (delegate) cookie whose manifest references the parent by cookie id
//! per FC-0007 §Delegation encoding.
//!
//! This binary is a companion to `examples/hello-cookie`. Where
//! `hello-cookie` walks a single root cookie through issue → parse →
//! verify, this one demonstrates the delegation half of the pipeline:
//!
//!   parent  ─┐            ┌─►  child.manifest.delegation.parent =
//!            │            │        SHA-256(parent.manifest)
//!   parent  ─┘            │
//!   signed ───► parse ────┴───► issue_delegate ───► child .fc bytes
//!
//! Both signers use fixed Ed25519 seeds, so every byte printed by this
//! program is deterministic across runs. See `README.md` in this crate
//! for the expected transcript.
//!
//! The example now also drives `fc-verify`'s delegation-chain
//! pipeline end-to-end: after issuing parent + delegate, it configures
//! a [`fc_verify::Verifier`] with real cryptographic trust for both
//! signers and a [`fc_verify::MemoryParentSource`] carrying the parent
//! envelope, then verifies the delegate. The final steps exercise the
//! three rejection paths the chain code adds — missing parent,
//! untrusted parent signer, and exceeded depth budget.

use std::collections::BTreeMap;
use std::sync::Arc;

use fc_artifact::{component_id, Envelope};
use fc_manifest::{ComponentRole, DelegationRecord, Manifest, Principal};
use fc_signature::{PublicKey, SignatureTable};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::{MemoryParentSource, ParentSourceError, Verifier, VerifierError};

/// Placeholder bytes for the parent's `verify` component. In a real
/// deployment this would be a compiled WebAssembly Component; here we
/// only need bytes stable enough to hash into a component id.
const WIDE_VERIFY_BYTES: &[u8] = b"parent-wide-verify-component";

/// Placeholder bytes for the delegate's *attenuating* `verify`
/// component. In a real deployment this would express a strict subset
/// of the parent's grants; here we just need bytes distinct from the
/// parent so the delegate's cookie id is unambiguously different.
const NARROW_VERIFY_BYTES: &[u8] = b"delegate-narrow-verify-component";

/// Jan 1 2100 UTC — the far-future expiry used throughout the demo so
/// the transcript stays valid indefinitely.
const YEAR_2100: i64 = 4_102_444_800;

/// Fixed wall-clock for the verifier. Chosen so the transcript is
/// deterministic across runs — `fc_verify::VerifierBuilder::now` is
/// mandatory and defaulting to `SystemTime::now()` would make the
/// output vary. Any value strictly between the manifest's `issued`
/// (0) and its `expires` (`YEAR_2100`) works.
const VERIFIER_NOW: i64 = 1_800_000_000;

fn main() {
    println!("delegated-cookie — an FC-0007 parent + delegate demo");
    println!("=====================================================");
    println!();

    // ── 1. Build the PARENT manifest ─────────────────────────────────
    println!("## 1. Build parent manifest");
    let parent_issuer = Principal::did_web("parent.example.com");
    let parent_manifest = ManifestBuilder::new(parent_issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "wide-verify",
            ComponentRole::Verify,
            WIDE_VERIFY_BYTES.to_vec(),
        )
        .verify_order(vec!["wide-verify".to_string()])
        .build();
    let parent_cookie_id = parent_manifest.cookie_id();
    println!("  issuer         = {:?}", parent_manifest.issuer);
    println!("  components     = {}", parent_manifest.components.len());
    println!("  cookie_id      = {}", hex::encode(parent_cookie_id));
    println!();

    // ── 2. Sign the PARENT envelope ──────────────────────────────────
    println!("## 2. Sign parent envelope");
    let parent_signer_principal =
        Principal::did_web("signer.parent.example.com");
    let parent_signer =
        Ed25519Signer::from_seed([0xAA; 32], parent_signer_principal.clone());

    let mut parent_bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    parent_bag.insert(component_id(WIDE_VERIFY_BYTES), WIDE_VERIFY_BYTES.to_vec());

    let parent_envelope = fc_issuer::issue(&parent_manifest, &parent_bag, &parent_signer)
        .expect("issuer must accept a well-formed parent manifest");
    println!(
        "  parent signer  = {:?}",
        parent_signer_principal
    );
    println!("  envelope bytes = {}", parent_envelope.len());
    println!();

    // ── 3. Build the DELEGATE manifest ───────────────────────────────
    println!("## 3. Build delegate manifest");
    let delegate_issuer = Principal::did_web("delegate.example.com");
    // `delegation_record_from_parent` parses the parent envelope, hashes
    // its embedded manifest, and returns a DelegationRecord naming the
    // parent by cookie id with depth = 1 (parent is not itself a
    // delegate).
    let delegation_record =
        fc_issuer::delegation_record_from_parent(&parent_envelope)
            .expect("parent envelope is well-formed");

    // ManifestBuilder does not (yet) expose a delegation setter, so we
    // build the base manifest and then pin the delegation record post
    // hoc. This is safe: the `delegation` field is part of the public
    // Manifest schema and does not affect any other builder invariants.
    let mut delegate_manifest: Manifest =
        ManifestBuilder::new(delegate_issuer.clone())
            .issued(0)
            .expires(YEAR_2100)
            .embed(
                "narrow-verify",
                ComponentRole::Verify,
                NARROW_VERIFY_BYTES.to_vec(),
            )
            .verify_order(vec!["narrow-verify".to_string()])
            .build();
    delegate_manifest.delegation = Some(delegation_record.clone());

    let delegate_cookie_id = delegate_manifest.cookie_id();
    println!("  issuer                = {:?}", delegate_manifest.issuer);
    println!("  cookie_id             = {}", hex::encode(delegate_cookie_id));
    println!(
        "  delegation.parent     = {}",
        hex::encode(delegation_record.parent)
    );
    println!(
        "  delegation.depth      = {:?}",
        delegation_record.depth
    );
    println!();

    // ── 4. Sign the DELEGATE envelope ────────────────────────────────
    println!("## 4. Sign delegate envelope with issue_delegate");
    let delegate_signer_principal =
        Principal::did_web("signer.delegate.example.com");
    let delegate_signer =
        Ed25519Signer::from_seed([0xBB; 32], delegate_signer_principal.clone());

    let mut delegate_bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    delegate_bag.insert(
        component_id(NARROW_VERIFY_BYTES),
        NARROW_VERIFY_BYTES.to_vec(),
    );

    let delegate_envelope = fc_issuer::issue_delegate(
        &parent_envelope,
        &delegate_manifest,
        &delegate_bag,
        &delegate_signer,
    )
    .expect("issue_delegate must accept a well-formed delegate manifest");
    println!(
        "  delegate signer = {:?}",
        delegate_signer_principal
    );
    println!("  envelope bytes  = {}", delegate_envelope.len());
    println!();

    // ── 5. Round-trip parse the delegate envelope ────────────────────
    println!("## 5. Parse delegate envelope round-trip");
    let env = Envelope::parse(&delegate_envelope)
        .expect("fc-artifact must round-trip the delegate envelope");
    let table = SignatureTable::parse(&env.cose_sign_bytes)
        .expect("fc-signature must parse the delegate COSE structure");
    let round = Manifest::parse_canonical(&table.payload)
        .expect("delegate manifest must be canonical CBOR");
    let round_delegation = round
        .delegation
        .as_ref()
        .expect("delegate manifest carries a delegation record");
    // The delegate signer's principal appears in the first (only)
    // fc.signer header.
    let observed_signer = &table.entries[0].signer;
    println!("  fc.signer               = {:?}", observed_signer);
    println!(
        "  delegation.parent (hex) = {}",
        hex::encode(round_delegation.parent)
    );
    println!(
        "  delegation.depth        = {:?}",
        round_delegation.depth
    );
    // These are the two assertions the demo makes on the delegate
    // envelope: the signer principal survived the COSE round-trip, and
    // the parent id survived the manifest round-trip.
    assert_eq!(
        round_delegation.parent, parent_cookie_id,
        "delegate's delegation.parent must match the parent's cookie id"
    );
    // FC-0021: `fc_manifest::Principal` is an open (scheme, value)
    // tuple with a colon-form Debug, while `fc_signature::Principal`
    // remains a closed enum whose derived Debug prints
    // `DidWeb("…")`. Compare via the (scheme, value) fields instead of
    // Debug strings so the two representations don't drift.
    let (obs_scheme, obs_value) = match observed_signer {
        fc_signature::Principal::DidWeb(v) => ("did:web", v.as_str()),
        fc_signature::Principal::DidKey(v) => ("did:key", v.as_str()),
        fc_signature::Principal::Spiffe(v) => ("spiffe", v.as_str()),
        fc_signature::Principal::Opaque(v) => ("opaque", v.as_str()),
    };
    assert_eq!(
        (obs_scheme, obs_value),
        (
            delegate_signer_principal.scheme.as_str(),
            delegate_signer_principal.value.as_str(),
        ),
        "delegate envelope must carry the delegate signer's principal"
    );
    println!();

    // ── 6. Rejected path: wrong parent id ────────────────────────────
    println!("## 6. issue_delegate with wrong parent id (must fail)");
    let mut bad_delegate_manifest = delegate_manifest.clone();
    // Deliberately mis-name the parent: an all-zeros cookie id can
    // never match a real manifest's SHA-256.
    bad_delegate_manifest.delegation = Some(DelegationRecord {
        parent: [0u8; 32],
        via: vec![],
        depth: Some(1),
    });
    match fc_issuer::issue_delegate(
        &parent_envelope,
        &bad_delegate_manifest,
        &delegate_bag,
        &delegate_signer,
    ) {
        Err(fc_issuer::IssuerError::DelegationParentMismatch) => {
            println!("  rejected as expected: DelegationParentMismatch");
        }
        Err(other) => panic!("expected DelegationParentMismatch, got {other:?}"),
        Ok(_) => panic!("issue_delegate must reject a wrong parent id"),
    }
    println!();

    // ── 7. Verify the delegate chain end-to-end ──────────────────────
    //
    // Now that we have a well-formed delegate envelope, drive
    // fc_verify's Phase 1..5 pipeline plus the FC-0007 delegation
    // walk against it. The parent envelope is content-addressed in a
    // MemoryParentSource; the verifier will fetch it by cookie id,
    // re-verify its signature against the parent signer's public key,
    // and populate `delegation_chain` / `delegation_depth` on the
    // returned Verification.
    println!("## 7. Verify the delegate chain end-to-end");
    let mut parent_source = MemoryParentSource::new();
    let inserted_parent_id = parent_source.insert(parent_envelope.clone());
    assert_eq!(
        inserted_parent_id, parent_cookie_id,
        "MemoryParentSource must key the parent envelope by its own cookie id"
    );

    let parent_public_key = PublicKey::Ed25519(parent_signer.public_key_bytes());
    let delegate_public_key = PublicKey::Ed25519(delegate_signer.public_key_bytes());

    let verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal.clone(), parent_public_key.clone())
        .trusted_signer_key(
            delegate_signer_principal.clone(),
            delegate_public_key.clone(),
        )
        .parent_source(Arc::new(parent_source))
        .now(VERIFIER_NOW)
        .build()
        .expect("verifier builder must accept a fully-specified policy");

    let verification = verifier
        .verify(&delegate_envelope)
        .expect("delegate envelope must verify against real trust for both signers");

    assert_eq!(
        verification.delegation_depth, 1,
        "a single-hop delegate must have delegation_depth == 1"
    );
    assert_eq!(
        verification.delegation_chain.len(),
        1,
        "root-first chain (excluding self) must have exactly one entry"
    );
    assert_eq!(
        verification.delegation_chain[0], parent_cookie_id,
        "chain[0] must be the parent's cookie id"
    );

    println!("  parent_source           = MemoryParentSource (1 envelope)");
    println!(
        "  verified signatures     = {} (delegate signer, cryptographic)",
        verification.verified_signatures.len()
    );
    println!(
        "  delegation_depth        = {}",
        verification.delegation_depth
    );
    println!(
        "  delegation_chain[0]     = {}",
        hex::encode(verification.delegation_chain[0])
    );
    println!();

    // ── 8. Chain verification rejects known bad paths ────────────────
    //
    // Three negative fixtures, each reusing the same delegate envelope
    // and same clock as step 7 — only the verifier policy or parent
    // source changes.
    println!("## 8. Chain verification rejects known bad paths");

    // (a) Missing parent: an empty MemoryParentSource forces
    //     ParentSource::fetch to return NotFound. fc_verify surfaces
    //     that as VerifierError::ParentResolve(NotFound(id_hex)).
    let empty_source = MemoryParentSource::new();
    let missing_parent_verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal.clone(), parent_public_key.clone())
        .trusted_signer_key(
            delegate_signer_principal.clone(),
            delegate_public_key.clone(),
        )
        .parent_source(Arc::new(empty_source))
        .now(VERIFIER_NOW)
        .build()
        .expect("verifier builder must accept a fully-specified policy");
    match missing_parent_verifier.verify(&delegate_envelope) {
        Err(VerifierError::ParentResolve(ParentSourceError::NotFound(id_hex))) => {
            assert_eq!(
                id_hex,
                hex::encode(parent_cookie_id),
                "reported id must be the parent the delegate declared",
            );
            println!("  (a) missing parent  -> ParentResolve(NotFound)");
        }
        other => panic!(
            "expected ParentResolve(NotFound), got {other:?}"
        ),
    }

    // (b) Untrusted parent signer: only trust the delegate signer's
    //     key. The delegate itself admits fine, but recursion into
    //     the parent envelope trips NoTrustedSignature at the root —
    //     the fc-verify tests pin this exact "ancestor failure
    //     bubbles up unchanged" behaviour (see
    //     ancestor_signature_failure_surfaces_from_recursion).
    let mut only_delegate_source = MemoryParentSource::new();
    only_delegate_source.insert(parent_envelope.clone());
    let untrusted_parent_verifier = Verifier::builder()
        .trusted_signer_key(
            delegate_signer_principal.clone(),
            delegate_public_key.clone(),
        )
        .parent_source(Arc::new(only_delegate_source))
        .now(VERIFIER_NOW)
        .build()
        .expect("verifier builder must accept a fully-specified policy");
    match untrusted_parent_verifier.verify(&delegate_envelope) {
        Err(VerifierError::NoTrustedSignature { total }) => {
            assert_eq!(total, 1, "parent envelope has exactly one signature");
            println!("  (b) untrusted parent signer -> NoTrustedSignature at root");
        }
        other => panic!(
            "expected NoTrustedSignature from parent recursion, got {other:?}"
        ),
    }

    // (c) Depth budget exceeded: max_delegation_depth(0) refuses to
    //     walk any ancestor. The projected chain length would be 1
    //     (root only), which exceeds 0, so verification aborts before
    //     the parent is even fetched.
    let mut depth_source = MemoryParentSource::new();
    depth_source.insert(parent_envelope.clone());
    let shallow_verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal.clone(), parent_public_key.clone())
        .trusted_signer_key(
            delegate_signer_principal.clone(),
            delegate_public_key.clone(),
        )
        .parent_source(Arc::new(depth_source))
        .max_delegation_depth(0)
        .now(VERIFIER_NOW)
        .build()
        .expect("verifier builder must accept a fully-specified policy");
    match shallow_verifier.verify(&delegate_envelope) {
        Err(VerifierError::ChainTooDeep { depth, max }) => {
            assert_eq!(depth, 1, "projected depth for a 1-level chain is 1");
            assert_eq!(max, 0, "configured max_delegation_depth was 0");
            println!("  (c) max_depth=0     -> ChainTooDeep {{ depth: 1, max: 0 }}");
        }
        other => panic!("expected ChainTooDeep, got {other:?}"),
    }
    println!();

    println!("All steps completed — delegated-cookie demo done.");
}
