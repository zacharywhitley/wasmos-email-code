//! FC-FV-04 — Level 3 (history) conformance.
//!
//! Drives the real `fc-authz-store` through concurrent §47 CAS
//! races and checks that each resulting history admits a legal
//! sequential ordering under the model's AtMostOneCommitPerRequest.

use std::sync::Arc;
use std::thread;

use cm_verification::subsystems::fortunecookie::{abstract_state, ModelState};
use fc_authz_request::{OperationHash, RequestId, RequestState};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
enum RaceOutcome {
    Committed,
    VersionMismatch,
}

fn classify(r: Result<(), StoreError>) -> RaceOutcome {
    match r {
        Ok(()) => RaceOutcome::Committed,
        Err(StoreError::VersionMismatch { .. }) => RaceOutcome::VersionMismatch,
        Err(other) => panic!("unexpected: {other:?}"),
    }
}

fn race(
    store: Arc<MemoryAuthorizationStore>,
    id: RequestId,
    target: RequestState,
) -> (RaceOutcome, RaceOutcome) {
    let s1 = store.clone();
    let s2 = store.clone();
    let id1 = id.clone();
    let id2 = id.clone();
    let t1 = target;
    let t2 = target;
    let h1 = thread::spawn(move || {
        s1.compare_and_set_state(&id1, 0, t1, None, 1).map(|_| ())
    });
    let h2 = thread::spawn(move || {
        s2.compare_and_set_state(&id2, 0, t2, None, 1).map(|_| ())
    });
    (
        classify(h1.join().unwrap()),
        classify(h2.join().unwrap()),
    )
}

#[test]
fn two_cancels_race_history_linearizes() {
    for _ in 0..16 {
        let store = Arc::new(MemoryAuthorizationStore::default());
        let id = store
            .create(OperationHash(vec![0; 32]), Vec::new(), 0)
            .unwrap();
        let (a, b) = race(store.clone(), id.clone(), RequestState::Cancelled);
        // Linearize: exactly one Committed, exactly one VersionMismatch.
        let committed_count = [&a, &b]
            .iter()
            .filter(|x| ***x == RaceOutcome::Committed)
            .count();
        let mismatch_count = [&a, &b]
            .iter()
            .filter(|x| ***x == RaceOutcome::VersionMismatch)
            .count();
        assert_eq!(committed_count, 1, "exactly one commit (a={a:?} b={b:?})");
        assert_eq!(mismatch_count, 1, "exactly one mismatch");
        let snap = store.get(&id).unwrap();
        assert_eq!(abstract_state(snap.state), ModelState::Cancelled);
        assert_eq!(snap.version, 1);
    }
}
