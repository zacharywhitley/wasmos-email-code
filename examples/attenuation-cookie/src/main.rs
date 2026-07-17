//! End-to-end demo: mint a parent cookie granting
//! `wasi:filesystem/types@0.2.3` over `/allowed` with ops
//! `[read, stat, list]`, then use [`fc_broker_attenuation::AttenuationBroker`]
//! to produce an attenuated child cookie limited to `/allowed/subdir`
//! and ops `[read]`. Verify the child end-to-end, then show that the
//! broker rejects two flavours of widening:
//!
//! * an ops widening (`[read, write]`) — surfaced as
//!   [`AttenuationError::NonMonotone`] (assembled by the broker itself
//!   because operations are not a `Constraint`);
//! * a root-escape (`/other`) — surfaced as
//!   [`AttenuationError::NonMonotoneConstraint`] wrapping the typed
//!   [`fc_constraints::NarrowingError`].
//!
//! ```text
//! parent  ──► fc_issuer::issue ──► parent .fc bytes
//!                                       │
//!                                       ▼
//!             AttenuationBroker::attenuate(additional_constraints)
//!                                       │
//!                                       ▼
//!             child .fc bytes ──► fc_verify::Verifier ──► ok
//!                                       │
//!                                       ▼
//!             widening ops   ──► AttenuationError::NonMonotone
//!             widening root  ──► AttenuationError::NonMonotoneConstraint
//! ```
//!
//! Fixed Ed25519 seeds mean every byte is deterministic across runs.
//! See `README.md` in this crate for the expected transcript.

use std::collections::BTreeMap;
use std::sync::Arc;

use fc_artifact::component_id;
use fc_broker::{Constraint, InterfaceId};
use fc_broker_attenuation::{
    AttenuationBroker, AttenuationError, GrantSpec, ScopeHint, GRANT_METADATA_KEY,
    OPERATIONS_KEY, ROOT_KEY, SCOPE_HINT_METADATA_KEY,
};
use fc_manifest::{ComponentRole, Manifest, MetadataValue, Principal};
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::{MemoryParentSource, Verifier};

/// Placeholder bytes for the parent's scope marker component. In a real
/// deployment this would be a WebAssembly Component; here we only need
/// bytes stable enough to hash into a component id.
const PARENT_SCOPE_BYTES: &[u8] = b"parent-scope-marker-component";

/// Fixed Ed25519 seeds — deterministic transcript.
const PARENT_SIGNER_SEED: [u8; 32] = [0xAA; 32];
const CHILD_SIGNER_SEED: [u8; 32] = [0xBB; 32];

/// Fixed wall-clock (a value strictly between `issued = 0` and
/// `expires = YEAR_2100`).
const NOW: i64 = 1_800_000_000;

/// Far-future expiry so the transcript stays valid indefinitely.
const YEAR_2100: i64 = 4_102_444_800;

fn main() {
    println!("attenuation-cookie — an FC-0007 broker-mediated attenuation demo");
    println!("=================================================================");
    println!();

    // ── 1. Build the PARENT grant surface ───────────────────────────
    println!("## 1. Build parent grant surface");
    let parent_grant = GrantSpec {
        interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into(), "list".into()],
        constraints: vec![
            Constraint::StringValue(ROOT_KEY.into(), "/allowed".into()),
            Constraint::BooleanValue("follow-symlinks".into(), false),
        ],
        expires_at: Some(YEAR_2100),
    };
    println!("  interface      = {}", parent_grant.interface.canonical());
    println!("  resource       = {:?}", parent_grant.resource);
    println!("  operations     = {:?}", parent_grant.operations);
    println!("  root           = /allowed");
    println!("  expires_at     = {}", parent_grant.expires_at.unwrap());
    println!();

    // ── 2. Issue and sign the PARENT cookie ─────────────────────────
    println!("## 2. Issue and sign parent cookie");
    let parent_issuer = Principal::DidWeb("parent.example.com".to_string());
    let parent_signer_principal =
        Principal::DidWeb("signer.parent.example.com".to_string());
    let parent_signer =
        Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());

    let parent_manifest = ManifestBuilder::new(parent_issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed("scope", ComponentRole::Verify, PARENT_SCOPE_BYTES.to_vec())
        .verify_order(vec!["scope".to_string()])
        .metadata(GRANT_METADATA_KEY, parent_grant.to_metadata())
        .build();
    let parent_cookie_id = parent_manifest.cookie_id();

    let mut parent_bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    parent_bag.insert(
        component_id(PARENT_SCOPE_BYTES),
        PARENT_SCOPE_BYTES.to_vec(),
    );
    let parent_envelope = fc_issuer::issue(&parent_manifest, &parent_bag, &parent_signer)
        .expect("issuer accepts well-formed parent manifest");
    println!("  issuer         = {:?}", parent_issuer);
    println!("  signer         = {:?}", parent_signer_principal);
    println!("  cookie_id      = {}", hex::encode(parent_cookie_id));
    println!("  envelope bytes = {}", parent_envelope.len());
    println!();

    // ── 3. Construct the AttenuationBroker ──────────────────────────
    //
    // The broker wraps:
    //
    //   * a `Verifier` configured with the parent signer's trust root
    //     and a `MemoryParentSource` — even though the broker only
    //     needs to verify the parent (not a chain), the FC-0007
    //     pipeline still requires a source hook for consistency;
    //   * a `Signer` for the child cookie — a fresh Ed25519 key with a
    //     dedicated principal;
    //   * a `Principal` written to the child manifest's `issuer` field.
    println!("## 3. Construct AttenuationBroker");
    let mut parent_source = MemoryParentSource::new();
    let inserted_id = parent_source.insert(parent_envelope.clone());
    assert_eq!(
        inserted_id, parent_cookie_id,
        "MemoryParentSource must key by parent's own cookie id"
    );

    let child_signer_principal =
        Principal::DidWeb("signer.child.example.com".to_string());
    let child_signer =
        Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());

    let verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal.clone(), parent_signer.public_key())
        .parent_source(Arc::new(parent_source))
        .now(NOW)
        .build()
        .expect("verifier builder inputs are complete");

    let child_issuer = Principal::DidWeb("child.example.com".to_string());
    let broker = AttenuationBroker::new(
        verifier,
        Box::new(child_signer),
        child_issuer.clone(),
        NOW,
    );
    println!("  child issuer   = {:?}", child_issuer);
    println!("  child signer   = {:?}", child_signer_principal);
    println!();

    // ── 4. Attenuate — narrow root + operations ─────────────────────
    println!("## 4. Attenuate — narrow root to /allowed/subdir + ops = [read]");
    let narrow_request = vec![
        Constraint::StringValue(ROOT_KEY.into(), "/allowed/subdir".into()),
        Constraint::ListStringValue(OPERATIONS_KEY.into(), vec!["read".into()]),
    ];
    let child_envelope = broker
        .attenuate(&parent_envelope, &narrow_request, ScopeHint::SameHost)
        .expect("narrowing attenuation must succeed");
    println!("  child bytes    = {}", child_envelope.len());
    println!();

    // ── 5. Verify the child cookie end-to-end ───────────────────────
    println!("## 5. Verify the child cookie against real trust for both signers");
    let mut source2 = MemoryParentSource::new();
    source2.insert(parent_envelope.clone());
    let verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal.clone(), parent_signer.public_key())
        .trusted_signer_key(
            child_signer_principal.clone(),
            Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone()).public_key(),
        )
        .parent_source(Arc::new(source2))
        .now(NOW)
        .build()
        .expect("verifier builder inputs are complete");
    let verification = verifier
        .verify(&child_envelope)
        .expect("child must verify end-to-end");
    assert_eq!(verification.delegation_depth, 1);
    assert_eq!(verification.delegation_chain, vec![parent_cookie_id]);
    println!(
        "  verified signatures = {}",
        verification.verified_signatures.len()
    );
    println!(
        "  delegation_depth    = {}",
        verification.delegation_depth
    );
    println!(
        "  delegation_chain[0] = {}",
        hex::encode(verification.delegation_chain[0])
    );

    // ── 6. Recover the narrowed grant from the child's metadata ─────
    println!();
    println!("## 6. Recover narrowed grant surface from child metadata");
    let child_env = fc_artifact::Envelope::parse(&child_envelope)
        .expect("child envelope round-trips");
    let child_table = SignatureTable::parse(&child_env.cose_sign_bytes)
        .expect("child COSE round-trips");
    let child_manifest = Manifest::parse_canonical(&child_table.payload)
        .expect("child manifest is canonical");
    let child_grant =
        GrantSpec::from_manifest(&child_manifest).expect("child carries a grant spec");
    assert_eq!(child_grant.interface, parent_grant.interface);
    assert_eq!(child_grant.operations, vec!["read".to_string()]);
    let child_root = child_grant
        .constraints
        .iter()
        .find(|c| c.key() == ROOT_KEY)
        .expect("child has root constraint");
    match child_root {
        Constraint::StringValue(_, v) => assert_eq!(v, "/allowed/subdir"),
        other => panic!("expected string root, got {other:?}"),
    }
    // Scope hint is recorded on the child.
    let scope = child_manifest
        .metadata
        .get(SCOPE_HINT_METADATA_KEY)
        .expect("scope hint recorded");
    match scope {
        MetadataValue::Text(s) => assert_eq!(s, "same-host"),
        other => panic!("expected text, got {other:?}"),
    }
    println!("  interface   = {}", child_grant.interface.canonical());
    println!("  operations  = {:?}", child_grant.operations);
    println!("  root        = /allowed/subdir");
    println!("  scope-hint  = same-host");
    println!();

    // ── 7. Reject widening — add `write` ────────────────────────────
    println!("## 7. Reject widening — guest requests ops = [read, write] (must fail)");
    let widen_request = vec![Constraint::ListStringValue(
        OPERATIONS_KEY.into(),
        vec!["read".into(), "write".into()],
    )];
    match broker.attenuate(&parent_envelope, &widen_request, ScopeHint::SameHost) {
        Err(AttenuationError::NonMonotone(reason)) => {
            println!("  rejected as expected: NonMonotone");
            println!("  reason              = {}", reason);
        }
        Err(other) => panic!("expected NonMonotone, got {other:?}"),
        Ok(_) => panic!("broker must reject a widening attenuation"),
    }
    println!();

    // ── 8. Reject widening — non-subpath root ───────────────────────
    println!("## 8. Reject widening — guest requests root = /other (must fail)");
    let widen_root = vec![Constraint::StringValue(
        ROOT_KEY.into(),
        "/other".into(),
    )];
    match broker.attenuate(&parent_envelope, &widen_root, ScopeHint::SameHost) {
        // Root-escape is caught by the shared FC-0011 `constraint_narrows`
        // predicate, so it now surfaces as the structured
        // `NonMonotoneConstraint(NarrowingError::RootEscape { .. })`
        // variant. The wrapped error's `Display` still renders the same
        // human-readable message previous drafts printed via the string
        // `NonMonotone` variant.
        Err(AttenuationError::NonMonotoneConstraint(e)) => {
            println!("  rejected as expected: NonMonotoneConstraint");
            println!("  reason              = {}", e);
        }
        Err(other) => panic!("expected NonMonotoneConstraint, got {other:?}"),
        Ok(_) => panic!("broker must reject a non-subpath root"),
    }
    println!();

    println!("All steps completed — attenuation-cookie demo done.");
}
