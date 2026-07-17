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
//! Note: this example issues a delegate cookie but does NOT verify the
//! delegation chain — chain verification is a future `fc-verify`
//! enhancement. Today `fc-verify` treats the `delegation` record as
//! opaque metadata (see `spec/FC-0007-delegation-semantics.md` for the
//! semantics `fc-verify` will eventually enforce).

use std::collections::BTreeMap;

use fc_artifact::{component_id, Envelope};
use fc_manifest::{ComponentRole, DelegationRecord, Manifest, Principal};
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;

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

fn main() {
    println!("delegated-cookie — an FC-0007 parent + delegate demo");
    println!("=====================================================");
    println!();

    // ── 1. Build the PARENT manifest ─────────────────────────────────
    println!("## 1. Build parent manifest");
    let parent_issuer = Principal::DidWeb("parent.example.com".to_string());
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
        Principal::DidWeb("signer.parent.example.com".to_string());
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
    let delegate_issuer = Principal::DidWeb("delegate.example.com".to_string());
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
        Principal::DidWeb("signer.delegate.example.com".to_string());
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
    assert_eq!(
        format!("{observed_signer:?}"),
        format!("{:?}", delegate_signer_principal),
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

    println!("All steps completed — delegated-cookie demo done.");
}
