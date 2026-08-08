//! Integration tests for [`wasmos_blob_store::InMemoryBlobStore`].
//!
//! Every test exercises the [`BlobStore`] trait on the reference
//! provider — construct + drive + assert. Timestamps are pinned to a
//! fixed clock so ordering assertions read plainly; the `System`
//! clock path is exercised by one test that only checks the
//! wall-time invariant (`updated_at_ms >= created_at_ms`).

use wasmos_blob_store::{BlobStore, BlobStoreError, InMemoryBlobStore, PutRequest, MAX_KEY_BYTES};

fn req(key: &str, bytes: &[u8]) -> PutRequest {
    PutRequest {
        key: key.to_string(),
        bytes: bytes.to_vec(),
        content_type: None,
    }
}

fn req_with_type(key: &str, bytes: &[u8], content_type: &str) -> PutRequest {
    PutRequest {
        key: key.to_string(),
        bytes: bytes.to_vec(),
        content_type: Some(content_type.to_string()),
    }
}

// ---------------------------------------------------------------------------
// put + get — the happy path
// ---------------------------------------------------------------------------

#[test]
fn put_then_get_round_trips_bytes_and_metadata() {
    let store = InMemoryBlobStore::new().with_fixed_clock(1_700_000_000_000);
    let meta = store
        .put(req_with_type("hello", b"world", "text/plain"))
        .expect("put succeeds");

    assert_eq!(meta.key, "hello");
    assert_eq!(meta.content_type.as_deref(), Some("text/plain"));
    assert_eq!(meta.byte_length, 5);
    assert_eq!(meta.created_at_ms, 1_700_000_000_000);
    assert_eq!(meta.updated_at_ms, 1_700_000_000_000);

    let (got_meta, got_bytes) = store.get("hello").expect("get succeeds");
    assert_eq!(got_meta, meta);
    assert_eq!(got_bytes, b"world");
}

#[test]
fn put_with_no_content_type_echoes_none() {
    let store = InMemoryBlobStore::new().with_fixed_clock(42);
    let meta = store.put(req("k", b"v")).unwrap();
    assert_eq!(meta.content_type, None);
    let (got_meta, _) = store.get("k").unwrap();
    assert_eq!(got_meta.content_type, None);
}

#[test]
fn put_of_empty_bytes_is_legal() {
    // A zero-byte blob is a valid entity — some upload flows create
    // a placeholder key first, then a subsequent put fills it.
    let store = InMemoryBlobStore::new();
    let meta = store.put(req("placeholder", b"")).unwrap();
    assert_eq!(meta.byte_length, 0);
    let (_, got) = store.get("placeholder").unwrap();
    assert!(got.is_empty());
}

// ---------------------------------------------------------------------------
// put semantics on overwrite: created_at sticks, updated_at bumps
// ---------------------------------------------------------------------------

#[test]
fn put_overwrite_preserves_created_at_and_bumps_updated_at() {
    let mut store = InMemoryBlobStore::new().with_fixed_clock(1_000);
    let first = store.put(req("k", b"v1")).unwrap();
    assert_eq!(first.created_at_ms, 1_000);
    assert_eq!(first.updated_at_ms, 1_000);

    // Advance the fixed clock so the overwrite lands at a later
    // reading — proves updated_at_ms tracks the write time while
    // created_at_ms sticks to the original create time.
    store.set_fixed_clock(2_500);

    let second = store.put(req("k", b"v2-updated-payload")).unwrap();
    assert_eq!(second.key, "k");
    assert_eq!(second.byte_length, "v2-updated-payload".len() as u64);
    // Overwrite path preserved the original created_at_ms.
    assert_eq!(second.created_at_ms, 1_000);
    // updated_at_ms advanced to the new clock reading.
    assert_eq!(second.updated_at_ms, 2_500);

    let (got_meta, got_bytes) = store.get("k").unwrap();
    assert_eq!(got_meta, second);
    assert_eq!(got_bytes, b"v2-updated-payload");
}

#[test]
fn put_overwrite_refreshes_content_type() {
    let store = InMemoryBlobStore::new().with_fixed_clock(1);
    let first = store.put(req_with_type("k", b"v", "text/plain")).unwrap();
    assert_eq!(first.content_type.as_deref(), Some("text/plain"));
    let second = store
        .put(req_with_type("k", b"vv", "application/json"))
        .unwrap();
    assert_eq!(second.content_type.as_deref(), Some("application/json"));
    // An overwrite that drops the content-type reflects that.
    let third = store.put(req("k", b"vvv")).unwrap();
    assert_eq!(third.content_type, None);
}

// ---------------------------------------------------------------------------
// put-strict — conflict semantics
// ---------------------------------------------------------------------------

#[test]
fn put_strict_succeeds_when_key_absent() {
    let store = InMemoryBlobStore::new();
    let meta = store.put_strict(req("new-key", b"payload")).unwrap();
    assert_eq!(meta.key, "new-key");
    assert_eq!(meta.byte_length, 7);
}

#[test]
fn put_strict_rejects_existing_key_with_conflict() {
    let store = InMemoryBlobStore::new();
    store.put(req("k", b"v")).unwrap();
    let err = store.put_strict(req("k", b"v-new")).unwrap_err();
    assert_eq!(err, BlobStoreError::KeyConflict("k".to_string()));
    // The original bytes are untouched — put-strict rejected the
    // conflict before writing.
    let (_, got) = store.get("k").unwrap();
    assert_eq!(got, b"v");
}

#[test]
fn put_strict_after_delete_of_same_key_succeeds() {
    let store = InMemoryBlobStore::new();
    store.put(req("k", b"v1")).unwrap();
    store.delete("k").unwrap();
    let meta = store.put_strict(req("k", b"v2")).unwrap();
    assert_eq!(meta.byte_length, 2);
    let (_, got) = store.get("k").unwrap();
    assert_eq!(got, b"v2");
}

// ---------------------------------------------------------------------------
// get — not-found path
// ---------------------------------------------------------------------------

#[test]
fn get_missing_key_returns_not_found() {
    let store = InMemoryBlobStore::new();
    let err = store.get("nope").unwrap_err();
    assert_eq!(err, BlobStoreError::NotFound("nope".to_string()));
}

// ---------------------------------------------------------------------------
// head — metadata only
// ---------------------------------------------------------------------------

#[test]
fn head_returns_metadata_without_bytes() {
    let store = InMemoryBlobStore::new().with_fixed_clock(9_000);
    store
        .put(req_with_type("k", b"payload-bytes", "image/png"))
        .unwrap();
    let meta = store.head("k").unwrap();
    assert_eq!(meta.key, "k");
    assert_eq!(meta.content_type.as_deref(), Some("image/png"));
    assert_eq!(meta.byte_length, "payload-bytes".len() as u64);
    assert_eq!(meta.created_at_ms, 9_000);
    assert_eq!(meta.updated_at_ms, 9_000);
}

#[test]
fn head_missing_key_returns_not_found() {
    let store = InMemoryBlobStore::new();
    let err = store.head("absent").unwrap_err();
    assert_eq!(err, BlobStoreError::NotFound("absent".to_string()));
}

// ---------------------------------------------------------------------------
// delete — round trip + not-found + double-delete
// ---------------------------------------------------------------------------

#[test]
fn delete_then_get_returns_not_found() {
    let store = InMemoryBlobStore::new();
    store.put(req("k", b"v")).unwrap();
    store.delete("k").unwrap();
    let err = store.get("k").unwrap_err();
    assert_eq!(err, BlobStoreError::NotFound("k".to_string()));
    assert!(store.is_empty());
}

#[test]
fn delete_missing_key_returns_not_found() {
    let store = InMemoryBlobStore::new();
    let err = store.delete("gone").unwrap_err();
    assert_eq!(err, BlobStoreError::NotFound("gone".to_string()));
}

#[test]
fn double_delete_second_call_returns_not_found() {
    let store = InMemoryBlobStore::new();
    store.put(req("k", b"v")).unwrap();
    store.delete("k").unwrap();
    let err = store.delete("k").unwrap_err();
    assert_eq!(err, BlobStoreError::NotFound("k".to_string()));
}

// ---------------------------------------------------------------------------
// list — no prefix, with prefix, sorted
// ---------------------------------------------------------------------------

#[test]
fn list_empty_store_returns_empty_vec() {
    let store = InMemoryBlobStore::new();
    let out = store.list(None).unwrap();
    assert!(out.is_empty());
}

#[test]
fn list_without_prefix_returns_all_sorted_by_key() {
    let store = InMemoryBlobStore::new();
    store.put(req("zebra", b"z")).unwrap();
    store.put(req("apple", b"a")).unwrap();
    store.put(req("mango", b"m")).unwrap();
    let out = store.list(None).unwrap();
    assert_eq!(
        out.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
        vec!["apple", "mango", "zebra"]
    );
}

#[test]
fn list_with_prefix_filters_to_matching_keys() {
    let store = InMemoryBlobStore::new();
    store.put(req("user/1/avatar", b"1")).unwrap();
    store.put(req("user/2/avatar", b"2")).unwrap();
    store.put(req("post/1/hero", b"h")).unwrap();
    store.put(req("user/1/settings", b"s")).unwrap();
    let out = store.list(Some("user/1/")).unwrap();
    assert_eq!(
        out.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
        vec!["user/1/avatar", "user/1/settings"]
    );
}

#[test]
fn list_with_prefix_no_matches_returns_empty_vec() {
    let store = InMemoryBlobStore::new();
    store.put(req("apple", b"a")).unwrap();
    store.put(req("banana", b"b")).unwrap();
    let out = store.list(Some("cherry")).unwrap();
    assert!(out.is_empty());
}

#[test]
fn list_with_empty_prefix_matches_every_key() {
    // Empty-string prefix `Some("")` matches every key (every string
    // starts_with the empty string). Distinct from `None`, which
    // means "no filter applied" — semantically equivalent here but a
    // caller may distinguish them at a higher layer.
    let store = InMemoryBlobStore::new();
    store.put(req("a", b"1")).unwrap();
    store.put(req("b", b"2")).unwrap();
    let out = store.list(Some("")).unwrap();
    assert_eq!(out.len(), 2);
}

// ---------------------------------------------------------------------------
// key validation — empty, too long, NUL byte
// ---------------------------------------------------------------------------

#[test]
fn put_empty_key_rejected_with_invalid_key() {
    let store = InMemoryBlobStore::new();
    let err = store.put(req("", b"v")).unwrap_err();
    assert!(matches!(err, BlobStoreError::InvalidKey(_)));
    if let BlobStoreError::InvalidKey(msg) = err {
        assert!(msg.contains("empty"));
    }
}

#[test]
fn put_key_exceeding_max_bytes_rejected_with_invalid_key() {
    let store = InMemoryBlobStore::new();
    let too_long = "x".repeat(MAX_KEY_BYTES + 1);
    let err = store.put(req(&too_long, b"v")).unwrap_err();
    assert!(matches!(err, BlobStoreError::InvalidKey(_)));
}

#[test]
fn put_key_at_max_bytes_accepted() {
    let store = InMemoryBlobStore::new();
    let at_limit = "y".repeat(MAX_KEY_BYTES);
    store.put(req(&at_limit, b"v")).expect("at-limit accepted");
    assert_eq!(store.head(&at_limit).unwrap().byte_length, 1);
}

#[test]
fn put_key_containing_nul_rejected_with_invalid_key() {
    let store = InMemoryBlobStore::new();
    let err = store.put(req("bad\0key", b"v")).unwrap_err();
    assert!(matches!(err, BlobStoreError::InvalidKey(_)));
}

#[test]
fn get_head_delete_of_empty_key_reject_with_invalid_key() {
    let store = InMemoryBlobStore::new();
    for r in [
        store.get("").err(),
        store.head("").err(),
        store.delete("").err(),
    ] {
        assert!(matches!(r, Some(BlobStoreError::InvalidKey(_))));
    }
}

// ---------------------------------------------------------------------------
// size cap — StorageFull surfaces on oversize put
// ---------------------------------------------------------------------------

#[test]
fn put_exceeding_configured_max_returns_storage_full() {
    let store = InMemoryBlobStore::new().with_max_blob_size(4);
    let err = store.put(req("k", b"12345")).unwrap_err();
    assert!(matches!(err, BlobStoreError::StorageFull(_)));
    if let BlobStoreError::StorageFull(msg) = err {
        assert!(msg.contains("exceeds"));
    }
    // The rejected write did not create a blob.
    assert!(store.is_empty());
}

#[test]
fn put_strict_exceeding_configured_max_returns_storage_full() {
    let store = InMemoryBlobStore::new().with_max_blob_size(4);
    let err = store.put_strict(req("k", b"12345")).unwrap_err();
    assert!(matches!(err, BlobStoreError::StorageFull(_)));
}

#[test]
fn put_at_configured_max_size_accepted() {
    let store = InMemoryBlobStore::new().with_max_blob_size(5);
    let meta = store.put(req("k", b"12345")).expect("at-limit accepted");
    assert_eq!(meta.byte_length, 5);
}

// ---------------------------------------------------------------------------
// concurrency + shared handle behaviour
// ---------------------------------------------------------------------------

#[test]
fn clone_shares_underlying_storage() {
    // The two handles point at the same Arc<Mutex<HashMap>> — a put
    // through one is visible through the other. Downstream callers
    // that want independent stores construct via new(); a shared
    // handle is the intended shape when a store is passed to a
    // worker.
    let a = InMemoryBlobStore::new();
    let b = a.clone();
    a.put(req("k", b"v")).unwrap();
    let (_, got) = b.get("k").unwrap();
    assert_eq!(got, b"v");
}

// ---------------------------------------------------------------------------
// system-clock invariant (one test — the rest use the fixed clock)
// ---------------------------------------------------------------------------

#[test]
fn system_clock_created_at_less_than_or_equal_to_updated_at() {
    let store = InMemoryBlobStore::new();
    let first = store.put(req("k", b"v")).unwrap();
    let second = store.put(req("k", b"v2")).unwrap();
    // On the system clock, second put may land at the same
    // millisecond as the first if the machine is fast; the
    // invariant is only "updated_at bumps monotonically".
    assert_eq!(second.created_at_ms, first.created_at_ms);
    assert!(second.updated_at_ms >= first.updated_at_ms);
}
