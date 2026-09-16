//! Store-level tests. The lifecycle contract is:
//!
//! - genesis starts at id 0, verified, empty authority;
//! - `propose` returns a monotonically-increasing candidate id;
//! - `record_verification` transitions Unverified → Verified /
//!   Rejected exactly once;
//! - `commit` refuses unverified / rejected / out-of-order
//!   activations;
//! - the current-live generation is what `current()` returns
//!   until commit succeeds.

#![cfg(test)]

use security_model_authority::{
    action::ActionSet, grant::GrantBuilder, provenance::Provenance,
    resource::ResourceSelector, validity::ValidityInterval, AuthoritySet,
    DelegationPolicy, PrincipalSelector, ProvenanceOrigin,
};
use security_model_core::{CapabilityId, ENTITY_ID_LEN};

use crate::{
    AuthorityGeneration, GenerationError, GenerationId, GenerationStore,
    MemoryGenerationStore, VerificationStatus,
};

fn cap(seed: u8) -> CapabilityId {
    CapabilityId([seed; ENTITY_ID_LEN])
}

fn grant(seed: u8) -> security_model_authority::Grant {
    GrantBuilder::new()
        .subject(PrincipalSelector::Component { name: "agent".into() })
        .capability(cap(seed))
        .actions(ActionSet::from_iter_impl(["read"]))
        .resources(ResourceSelector::any())
        .delegation(DelegationPolicy::forbidden())
        .validity(ValidityInterval::open())
        .provenance(Provenance::single(
            ProvenanceOrigin::MachineRoot { machine_id: "m1".into() },
            0,
        ))
        .build()
        .unwrap()
}

fn set(seeds: &[u8]) -> AuthoritySet {
    AuthoritySet::from_iter_canonical(seeds.iter().map(|&s| grant(s)))
}

fn verified(hash: &str) -> VerificationStatus {
    VerificationStatus::Verified {
        verification_hash: hash.into(),
    }
}

#[test]
fn genesis_generation_is_verified_and_empty() {
    let s = MemoryGenerationStore::new();
    let g = s.current();
    assert_eq!(g.id, GenerationId(0));
    assert!(g.previous.is_none());
    assert!(g.authority.is_empty());
    assert!(g.is_observable());
}

#[test]
fn propose_returns_monotonic_ids() {
    let s = MemoryGenerationStore::new();
    let a = s.propose(set(&[0x11]), None, 0).unwrap();
    let b = s.propose(set(&[0x11, 0x22]), None, 0).unwrap();
    // Both proposals are children of genesis (current is still
    // gen-0 because neither committed). This documents that
    // multiple in-flight candidates all point at the same
    // predecessor — commit resolves the race.
    assert_eq!(a, GenerationId(1));
    assert_eq!(b, GenerationId(2));
    let g_a = s.get(a).unwrap();
    assert_eq!(g_a.previous, Some(GenerationId(0)));
}

#[test]
fn candidate_starts_unverified() {
    let s = MemoryGenerationStore::new();
    let id = s.propose(set(&[0x11]), None, 0).unwrap();
    let g = s.get(id).unwrap();
    assert!(!g.is_evaluated());
    assert!(!g.is_observable());
}

#[test]
fn record_verification_transitions_once() {
    let s = MemoryGenerationStore::new();
    let id = s.propose(set(&[0x11]), None, 0).unwrap();
    s.record_verification(id, verified("h1")).unwrap();
    let err = s.record_verification(id, verified("h2")).unwrap_err();
    assert_eq!(err, GenerationError::AlreadyEvaluated(id));
    // The recorded status stays verified.
    assert!(s.get(id).unwrap().is_observable());
}

#[test]
fn commit_advances_current_on_verified() {
    let s = MemoryGenerationStore::new();
    let id = s.propose(set(&[0x11]), None, 0).unwrap();
    s.record_verification(id, verified("h1")).unwrap();
    s.commit(id).unwrap();
    assert_eq!(s.current().id, id);
    assert_eq!(s.current().authority.len(), 1);
}

#[test]
fn commit_refuses_unverified() {
    let s = MemoryGenerationStore::new();
    let id = s.propose(set(&[0x11]), None, 0).unwrap();
    let err = s.commit(id).unwrap_err();
    assert_eq!(err, GenerationError::NotVerified(id));
}

#[test]
fn commit_refuses_rejected() {
    let s = MemoryGenerationStore::new();
    let id = s.propose(set(&[0x11]), None, 0).unwrap();
    s.record_verification(
        id,
        VerificationStatus::Rejected {
            reason: "counterexample".into(),
        },
    )
    .unwrap();
    let err = s.commit(id).unwrap_err();
    assert_eq!(err, GenerationError::NotVerified(id));
}

#[test]
fn commit_refuses_out_of_order() {
    // Propose two candidates both pointing at genesis. Verify +
    // commit the second. The first is now out-of-order relative
    // to the new live generation (which is 2).
    let s = MemoryGenerationStore::new();
    let a = s.propose(set(&[0x11]), None, 0).unwrap();
    let b = s.propose(set(&[0x22]), None, 0).unwrap();
    s.record_verification(b, verified("h-b")).unwrap();
    s.commit(b).unwrap();
    // Now try to commit `a`: it names genesis as predecessor,
    // but the current live generation is b.
    s.record_verification(a, verified("h-a")).unwrap();
    let err = s.commit(a).unwrap_err();
    match err {
        GenerationError::OutOfOrder { target, expected, actual } => {
            assert_eq!(target, a);
            assert_eq!(expected, GenerationId(0));
            assert_eq!(actual, b);
        }
        other => panic!("expected OutOfOrder, got {other:?}"),
    }
}

#[test]
fn all_returns_every_generation() {
    let s = MemoryGenerationStore::new();
    let _ = s.propose(set(&[0x11]), None, 0).unwrap();
    let _ = s.propose(set(&[0x22]), None, 0).unwrap();
    let entries = s.all();
    assert_eq!(entries.len(), 3); // genesis + 2 candidates
    // Ascending order.
    assert_eq!(entries[0].id, GenerationId(0));
    assert_eq!(entries[1].id, GenerationId(1));
    assert_eq!(entries[2].id, GenerationId(2));
}

#[test]
fn get_reports_not_found_for_missing_id() {
    let s = MemoryGenerationStore::new();
    assert_eq!(
        s.get(GenerationId(42)).unwrap_err(),
        GenerationError::NotFound(GenerationId(42))
    );
}

#[test]
fn generation_zero_previous_is_none() {
    assert_eq!(GenerationId(0).previous(), None);
    assert_eq!(GenerationId(1).previous(), Some(GenerationId(0)));
}

#[test]
fn generation_next_is_monotonic() {
    assert_eq!(GenerationId(5).next(), GenerationId(6));
}

#[test]
fn observable_and_evaluated_flags() {
    let g = AuthorityGeneration {
        id: GenerationId(0),
        previous: None,
        authority: AuthoritySet::new(),
        authority_hash: String::new(),
        policy_hash: None,
        verification: VerificationStatus::Unverified,
        created_at: 0,
    };
    assert!(!g.is_evaluated());
    assert!(!g.is_observable());

    let mut g = g;
    g.verification = VerificationStatus::Rejected {
        reason: "nope".into(),
    };
    assert!(g.is_evaluated());
    assert!(!g.is_observable());

    g.verification = verified("h");
    assert!(g.is_evaluated());
    assert!(g.is_observable());
}
