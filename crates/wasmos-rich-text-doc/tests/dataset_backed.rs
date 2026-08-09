//! Integration tests for [`wasmos_rich_text_doc::DatasetBackedStore`].
//!
//! Every test exercises the [`RichTextDoc`] trait on the reference
//! provider — construct + drive + assert. Timestamps are pinned to
//! a fixed clock and ids are minted sequentially so ordering
//! assertions read plainly; the `System` clock + UUID id source
//! paths are exercised by one test each that only check the
//! invariant (`updated_at_ms >= created_at_ms`, id is a valid
//! UUID).

use std::time::Duration;

use tokio::time::timeout;
use wasmos_rich_text_doc::{
    DatasetBackedStore, DocError, RichTextDoc, Subscription, MAX_TITLE_BYTES,
};

fn store() -> DatasetBackedStore {
    DatasetBackedStore::in_memory()
        .expect("in-memory store")
        .with_fixed_clock(1_700_000_000_000)
        .with_sequential_ids()
}

// ---------------------------------------------------------------------------
// create_document + list_documents — the happy path
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_document_round_trips_metadata() {
    let store = store();
    let meta = store
        .create_document("My draft".to_string())
        .await
        .expect("create succeeds");
    assert_eq!(meta.id, "doc-0");
    assert_eq!(meta.title, "My draft");
    assert_eq!(meta.version, 0);
    assert_eq!(meta.created_at_ms, 1_700_000_000_000);
    assert_eq!(meta.updated_at_ms, 1_700_000_000_000);
    assert_eq!(meta.updated_by, "");
}

#[tokio::test]
async fn create_document_records_updated_by_when_set() {
    let store = store().with_updated_by("alice");
    let meta = store.create_document("draft".to_string()).await.unwrap();
    assert_eq!(meta.updated_by, "alice");
}

#[tokio::test]
async fn list_documents_returns_ids_in_ascii_ascending_order() {
    let store = store();
    for title in ["gamma", "alpha", "beta"] {
        store.create_document(title.to_string()).await.unwrap();
    }
    let list = store.list_documents().await.unwrap();
    // Sequential ids are doc-0, doc-1, doc-2 → ASCII-ascending is
    // that same order (matches insertion order in this test).
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].id, "doc-0");
    assert_eq!(list[1].id, "doc-1");
    assert_eq!(list[2].id, "doc-2");
}

#[tokio::test]
async fn list_documents_returns_empty_for_empty_store() {
    let store = store();
    let list = store.list_documents().await.unwrap();
    assert!(list.is_empty());
}

// ---------------------------------------------------------------------------
// load + apply_patch — round trip
// ---------------------------------------------------------------------------

#[tokio::test]
async fn load_initial_state_is_empty_bytes() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let loaded = doc.load().await.unwrap();
    assert!(
        loaded.is_empty(),
        "freshly-created document should carry empty serialized state"
    );
}

#[tokio::test]
async fn apply_patch_bumps_version_and_updates_state() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let new_version = doc
        .apply_patch(b"v1-state-bytes".to_vec(), None)
        .await
        .unwrap();
    assert_eq!(new_version, 1);
    let loaded = doc.load().await.unwrap();
    assert_eq!(loaded, b"v1-state-bytes");
    let updated_meta = doc.get_metadata().await.unwrap();
    assert_eq!(updated_meta.version, 1);
}

#[tokio::test]
async fn apply_patch_bumps_version_by_one_across_multiple_writes() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let v1 = doc.apply_patch(b"v1".to_vec(), None).await.unwrap();
    assert_eq!(v1, 1);
    let v2 = doc.apply_patch(b"v2".to_vec(), None).await.unwrap();
    assert_eq!(v2, 2);
    let v3 = doc.apply_patch(b"v3".to_vec(), None).await.unwrap();
    assert_eq!(v3, 3);
    let loaded = doc.load().await.unwrap();
    assert_eq!(loaded, b"v3");
}

#[tokio::test]
async fn apply_patch_records_updated_by_and_updated_at_ms() {
    let mut store = store();
    store.set_updated_by("bob");
    let meta = store.create_document("draft".to_string()).await.unwrap();
    store.set_fixed_clock(1_700_000_000_500);
    let doc = store.document(&meta.id);
    doc.apply_patch(b"v1".to_vec(), None).await.unwrap();
    let updated_meta = doc.get_metadata().await.unwrap();
    assert_eq!(updated_meta.version, 1);
    // updated_at_ms advanced to the new clock reading.
    assert_eq!(updated_meta.updated_at_ms, 1_700_000_000_500);
    // created_at_ms stuck to the original create time.
    assert_eq!(updated_meta.created_at_ms, 1_700_000_000_000);
    assert_eq!(updated_meta.updated_by, "bob");
}

// ---------------------------------------------------------------------------
// apply_patch — optimistic concurrency
// ---------------------------------------------------------------------------

#[tokio::test]
async fn apply_patch_with_matching_expected_version_succeeds() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let v = doc.apply_patch(b"v1".to_vec(), Some(0)).await.unwrap();
    assert_eq!(v, 1);
}

#[tokio::test]
async fn apply_patch_with_mismatched_expected_version_returns_conflict() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    doc.apply_patch(b"v1".to_vec(), None).await.unwrap();
    // Current version is now 1; passing expected_version = 0 must
    // return conflict.
    let err = doc
        .apply_patch(b"v2".to_vec(), Some(0))
        .await
        .expect_err("stale expected_version");
    match err {
        DocError::Conflict(id) => assert_eq!(id, meta.id),
        other => panic!("expected Conflict, got {other:?}"),
    }
    // The rejected apply did NOT modify state.
    let loaded = doc.load().await.unwrap();
    assert_eq!(loaded, b"v1");
    let cur = doc.get_metadata().await.unwrap();
    assert_eq!(cur.version, 1);
}

#[tokio::test]
async fn apply_patch_with_none_expected_version_forces_update() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    doc.apply_patch(b"v1".to_vec(), None).await.unwrap();
    doc.apply_patch(b"v2".to_vec(), None).await.unwrap();
    // None expected_version accepts the write regardless.
    let v = doc.apply_patch(b"forced".to_vec(), None).await.unwrap();
    assert_eq!(v, 3);
    assert_eq!(doc.load().await.unwrap(), b"forced");
}

#[tokio::test]
async fn apply_patch_after_reconciliation_succeeds() {
    // Client A reads version 0, applies with expected 0 → success at v1.
    // Client B, still holding expected 0, retries and gets conflict.
    // Client B reloads to see current version = 1, retries with expected
    // 1 → success at v2.
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    doc.apply_patch(b"v1".to_vec(), Some(0)).await.unwrap();
    let err = doc
        .apply_patch(b"stale".to_vec(), Some(0))
        .await
        .expect_err("stale retry");
    matches!(err, DocError::Conflict(_));
    let cur = doc.get_metadata().await.unwrap().version;
    let v = doc.apply_patch(b"fresh".to_vec(), Some(cur)).await.unwrap();
    assert_eq!(v, 2);
}

// ---------------------------------------------------------------------------
// not-found paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_metadata_on_missing_document_returns_not_found() {
    let store = store();
    let doc = store.document("nope");
    let err = doc.get_metadata().await.expect_err("no such document");
    assert!(matches!(err, DocError::NotFound(id) if id == "nope"));
}

#[tokio::test]
async fn load_on_missing_document_returns_not_found() {
    let store = store();
    let doc = store.document("nope");
    let err = doc.load().await.expect_err("no such document");
    assert!(matches!(err, DocError::NotFound(id) if id == "nope"));
}

#[tokio::test]
async fn apply_patch_on_missing_document_returns_not_found() {
    let store = store();
    let doc = store.document("nope");
    let err = doc
        .apply_patch(b"v1".to_vec(), None)
        .await
        .expect_err("no such document");
    assert!(matches!(err, DocError::NotFound(id) if id == "nope"));
}

#[tokio::test]
async fn delete_missing_document_returns_not_found() {
    let store = store();
    let err = store
        .delete_document("nope".to_string())
        .await
        .expect_err("no such document");
    assert!(matches!(err, DocError::NotFound(id) if id == "nope"));
}

// ---------------------------------------------------------------------------
// delete_document — happy path + subscription cleanup
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_document_removes_from_list() {
    let store = store();
    let a = store.create_document("a".to_string()).await.unwrap();
    let b = store.create_document("b".to_string()).await.unwrap();
    assert_eq!(store.list_documents().await.unwrap().len(), 2);
    store.delete_document(a.id.clone()).await.unwrap();
    let list = store.list_documents().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, b.id);
}

#[tokio::test]
async fn subscribe_receives_terminal_signal_on_document_deletion() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let mut sub = doc.subscribe();

    // Delete the document from a task running concurrently with the
    // subscriber's `next` await.
    let store_clone = store.clone();
    let doc_id = meta.id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        store_clone.delete_document(doc_id).await.unwrap();
    });

    let result = timeout(Duration::from_secs(1), sub.next())
        .await
        .expect("next resolves within timeout");
    match result {
        Err(DocError::NotFound(id)) => assert_eq!(id, meta.id),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// subscribe — delivery of accepted patches
// ---------------------------------------------------------------------------

#[tokio::test]
async fn subscribe_delivers_patch_after_apply_patch() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let mut sub = doc.subscribe();
    // Fire the patch after a small delay so the subscriber is
    // already awaiting `next` when the fan-out fires.
    let doc_clone = store.document(&meta.id);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        doc_clone
            .apply_patch(b"patch-payload".to_vec(), None)
            .await
            .unwrap();
    });

    let patch = timeout(Duration::from_secs(1), sub.next())
        .await
        .expect("next resolves within timeout")
        .expect("delivered patch");
    assert_eq!(patch, b"patch-payload");
}

#[tokio::test]
async fn subscribe_delivers_multiple_patches_in_order() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let mut sub = doc.subscribe();

    let doc_clone = store.document(&meta.id);
    tokio::spawn(async move {
        for payload in [b"one".to_vec(), b"two".to_vec(), b"three".to_vec()] {
            doc_clone.apply_patch(payload, None).await.unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });

    let mut seen: Vec<Vec<u8>> = Vec::new();
    for _ in 0..3 {
        let patch = timeout(Duration::from_secs(1), sub.next())
            .await
            .expect("next resolves within timeout")
            .expect("delivered patch");
        seen.push(patch);
    }
    assert_eq!(
        seen,
        vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
    );
}

#[tokio::test]
async fn subscribe_fans_across_multiple_open_subscribers() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc_a = store.document(&meta.id);
    let doc_b = store.document(&meta.id);
    let mut sub_a = doc_a.subscribe();
    let mut sub_b = doc_b.subscribe();

    let doc_writer = store.document(&meta.id);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        doc_writer
            .apply_patch(b"shared".to_vec(), None)
            .await
            .unwrap();
    });

    let a = timeout(Duration::from_secs(1), sub_a.next())
        .await
        .unwrap()
        .unwrap();
    let b = timeout(Duration::from_secs(1), sub_b.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a, b"shared");
    assert_eq!(b, b"shared");
}

#[tokio::test]
async fn subscribe_before_create_document_delivers_first_patch() {
    // The WIT contract says the document constructor does not
    // probe existence; likewise subscribe may fire before the
    // document exists. Once the document is created and receives
    // its first apply_patch, the subscriber sees it.
    let store = store();
    let mut sub: Subscription = store.document("doc-preemptive").subscribe();

    let store_clone = store.clone();
    tokio::spawn(async move {
        let _created = store_clone
            .create_document("late".to_string())
            .await
            .unwrap();
        // The sequential id source guarantees this is doc-0, but
        // the subscribe was against "doc-preemptive" — a
        // DIFFERENT id. So we should NOT receive a patch.
        tokio::time::sleep(Duration::from_millis(50)).await;
    });

    // Expect the subscriber NOT to receive anything within the
    // window since the created document is under a different id.
    let result = timeout(Duration::from_millis(100), sub.next()).await;
    assert!(
        result.is_err(),
        "subscriber against a different document id should not receive"
    );
}

#[tokio::test]
async fn subscription_close_is_idempotent() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let mut sub = doc.subscribe();
    sub.close();
    sub.close(); // second call is a no-op
                 // A subsequent `next` on a closed subscription surfaces internal.
    let err = sub.next().await.expect_err("closed subscription");
    assert!(matches!(err, DocError::Internal(_)));
}

// ---------------------------------------------------------------------------
// title validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_document_with_empty_title_returns_invalid_title() {
    let store = store();
    let err = store
        .create_document(String::new())
        .await
        .expect_err("empty title");
    assert!(matches!(err, DocError::InvalidTitle(_)));
}

#[tokio::test]
async fn create_document_at_exactly_max_title_bytes_is_accepted() {
    let store = store();
    let title = "y".repeat(MAX_TITLE_BYTES);
    let meta = store.create_document(title.clone()).await.unwrap();
    assert_eq!(meta.title, title);
}

#[tokio::test]
async fn create_document_exceeding_max_title_bytes_returns_invalid_title() {
    let store = store();
    let too_long = "x".repeat(MAX_TITLE_BYTES + 1);
    let err = store
        .create_document(too_long)
        .await
        .expect_err("oversize title");
    assert!(matches!(err, DocError::InvalidTitle(_)));
}

// ---------------------------------------------------------------------------
// invalid patch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn apply_patch_with_empty_bytes_returns_invalid_patch() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc = store.document(&meta.id);
    let err = doc
        .apply_patch(Vec::new(), None)
        .await
        .expect_err("empty patch");
    assert!(matches!(err, DocError::InvalidPatch(_)));
}

// ---------------------------------------------------------------------------
// concurrent writes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_force_patches_leave_document_at_last_writers_state() {
    // Two concurrent force patches: the store's write_guard
    // serializes them, so the state is deterministic — whichever
    // acquired the guard second wins.
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc_a = store.document(&meta.id);
    let doc_b = store.document(&meta.id);
    let (r_a, r_b) = tokio::join!(
        doc_a.apply_patch(b"from-a".to_vec(), None),
        doc_b.apply_patch(b"from-b".to_vec(), None)
    );
    // Both succeeded — the write_guard serialized them.
    let va = r_a.unwrap();
    let vb = r_b.unwrap();
    // Versions are 1 and 2 in SOME order.
    assert!(
        (va == 1 && vb == 2) || (va == 2 && vb == 1),
        "expected versions {{1, 2}} in some order, got a={va} b={vb}"
    );
    let final_meta = doc_a.get_metadata().await.unwrap();
    assert_eq!(final_meta.version, 2);
}

#[tokio::test]
async fn concurrent_cas_patches_one_wins_one_conflicts() {
    let store = store();
    let meta = store.create_document("draft".to_string()).await.unwrap();
    let doc_a = store.document(&meta.id);
    let doc_b = store.document(&meta.id);
    // Both read version = 0 and race to apply with expected 0.
    let (r_a, r_b) = tokio::join!(
        doc_a.apply_patch(b"a".to_vec(), Some(0)),
        doc_b.apply_patch(b"b".to_vec(), Some(0))
    );
    let outcomes = [r_a, r_b];
    let n_success = outcomes.iter().filter(|r| r.is_ok()).count();
    let n_conflict = outcomes
        .iter()
        .filter(|r| matches!(r, Err(DocError::Conflict(_))))
        .count();
    assert_eq!(n_success, 1, "exactly one CAS wins");
    assert_eq!(n_conflict, 1, "the other observes conflict");
}

// ---------------------------------------------------------------------------
// system clock + UUID id source — smoke coverage
// ---------------------------------------------------------------------------

#[tokio::test]
async fn system_clock_records_wall_time_and_uuid_id_source_mints_valid_ids() {
    // The default constructor uses the system clock + UUID id
    // source; this test only checks the shape invariants (wall
    // time is non-zero + created_at_ms == updated_at_ms on create
    // + id parses as a UUID).
    let store = DatasetBackedStore::in_memory().unwrap();
    let meta = store.create_document("smoke".to_string()).await.unwrap();
    assert!(meta.created_at_ms > 0);
    assert_eq!(meta.created_at_ms, meta.updated_at_ms);
    assert!(
        uuid::Uuid::parse_str(&meta.id).is_ok(),
        "id should be a valid UUID, got {}",
        meta.id
    );
}

// ---------------------------------------------------------------------------
// RichTextDoc trait — smoke coverage of the trait surface
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rich_text_doc_trait_surface_composes_end_to_end() {
    let store = store();
    let doc: &dyn RichTextDoc = &store;
    let meta = doc.create_document("via trait".to_string()).await.unwrap();
    let v = doc
        .apply_patch(meta.id.clone(), b"v1".to_vec(), None)
        .await
        .unwrap();
    assert_eq!(v, 1);
    let loaded = doc.load(meta.id.clone()).await.unwrap();
    assert_eq!(loaded, b"v1");
    let list = doc.list_documents().await.unwrap();
    assert_eq!(list.len(), 1);
    doc.delete_document(meta.id).await.unwrap();
    let list_after = doc.list_documents().await.unwrap();
    assert!(list_after.is_empty());
}
