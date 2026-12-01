//! Integration tests for the live `Store` — schema runner, blob
//! store with staged-finalize, GC sweep, tenant isolation, and the
//! FTS5 search path.

use std::io::Read;

use tempfile::TempDir;
use wasmos_email_store::{BlobStore, FsBlobStore, SchemaRunner, Store, SCHEMA_V1};
use wasmos_email_types::{AccountId, ContentDigest};

fn tmp_store() -> (TempDir, Store) {
    let td = TempDir::new().unwrap();
    let db = td.path().join("email.db");
    let blobs = td.path().join("blobs");
    let s = Store::open(&db, &blobs).expect("open");
    (td, s)
}

fn aid(n: u64) -> AccountId {
    AccountId::from(format!("acc-{}", n))
}

#[test]
fn schema_v1_fresh_create_and_idempotent_rerun() {
    let (_td, s) = tmp_store();
    // Re-open same path → idempotent.
    drop(s);
    let td2 = TempDir::new().unwrap();
    let db = td2.path().join("email.db");
    let blobs = td2.path().join("blobs");
    let s = Store::open(&db, &blobs).unwrap();
    let count = s.message_count().unwrap();
    assert_eq!(count, 0);
    // Opening again applies no changes.
    drop(s);
    let _s2 = Store::open(&db, &blobs).unwrap();
}

#[test]
fn staged_blob_write_finalize_and_read_round_trip() {
    let (_td, s) = tmp_store();
    let a = aid(1);
    s.register_account(&a, "Alice", "local", 1).unwrap();

    let mut staged = s.stage_blob(&a).unwrap();
    let payload = b"the payload bytes";
    staged.write_all(payload).unwrap();
    let digest = s.finalize_blob(&a, staged, 2).unwrap();
    assert_eq!(digest, ContentDigest::of(payload));

    let mut reader = s.open_blob(&a, &digest).unwrap();
    let mut got = Vec::new();
    reader.read_to_end(&mut got).unwrap();
    assert_eq!(got.as_slice(), payload);
}

#[test]
fn large_streaming_write_matches_direct_digest() {
    let (_td, s) = tmp_store();
    let a = aid(2);
    s.register_account(&a, "Big", "local", 1).unwrap();
    let payload: Vec<u8> = (0..(5 * 1024 * 1024))
        .map(|i| (i % 251) as u8)
        .collect();
    let mut staged = s.stage_blob(&a).unwrap();
    for chunk in payload.chunks(64 * 1024) {
        staged.write_all(chunk).unwrap();
    }
    let digest = s.finalize_blob(&a, staged, 1).unwrap();
    assert_eq!(digest, ContentDigest::of(&payload));
}

#[test]
fn cross_account_blob_access_is_denied() {
    let (_td, s) = tmp_store();
    let a = aid(10);
    let b = aid(11);
    s.register_account(&a, "A", "local", 1).unwrap();
    s.register_account(&b, "B", "local", 1).unwrap();

    let mut staged = s.stage_blob(&a).unwrap();
    staged.write_all(b"A-only").unwrap();
    let digest = s.finalize_blob(&a, staged, 1).unwrap();

    // Owner can read.
    s.open_blob(&a, &digest).map(|_| ()).unwrap();
    // Non-owner cannot — the metadata row's account is a, not b.
    let err = match s.open_blob(&b, &digest) {
        Err(e) => e,
        Ok(_) => panic!("cross-account read should fail"),
    };
    match err {
        wasmos_email_store::StoreError::Blob(wasmos_email_store::BlobError::AccountMismatch) => {}
        other => panic!("expected AccountMismatch, got {:?}", other),
    }
}

#[test]
fn gc_sweep_reclaims_unreferenced_blobs() {
    let (_td, s) = tmp_store();
    let a = aid(20);
    s.register_account(&a, "A", "local", 1).unwrap();
    // Three blobs, only one referenced by an attachment.
    let digests: Vec<ContentDigest> = (0..3)
        .map(|i| {
            let mut st = s.stage_blob(&a).unwrap();
            st.write_all(&[i as u8; 8]).unwrap();
            s.finalize_blob(&a, st, 1).unwrap()
        })
        .collect();

    // Insert a dummy message so the attachment FK resolves.
    s.insert_message(
        "m0",
        &a,
        Some("subj"),
        None,
        1,
        0,
        &[],
    )
    .unwrap();
    s.insert_attachment(
        "att-0",
        "m0",
        Some("x.bin"),
        "application/octet-stream",
        None,
        "attachment",
        &digests[1],
        8,
    )
    .unwrap();

    assert_eq!(s.blob_refcount(&digests[0]).unwrap(), 0);
    assert_eq!(s.blob_refcount(&digests[1]).unwrap(), 1);
    assert_eq!(s.blob_refcount(&digests[2]).unwrap(), 0);

    let reclaimed = s.sweep_unreferenced().unwrap();
    assert_eq!(reclaimed, 2, "two unreferenced digests should be swept");
    // The referenced blob survives.
    assert!(s.open_blob(&a, &digests[1]).is_ok());
    // The swept blobs are gone.
    assert!(s.open_blob(&a, &digests[0]).is_err());
}

#[test]
fn concurrent_writes_same_digest_are_idempotent() {
    let (td, s) = tmp_store();
    let a = aid(30);
    s.register_account(&a, "A", "local", 1).unwrap();

    let payload = b"same bytes";
    let mut st1 = s.stage_blob(&a).unwrap();
    st1.write_all(payload).unwrap();
    let d1 = s.finalize_blob(&a, st1, 1).unwrap();

    let mut st2 = s.stage_blob(&a).unwrap();
    st2.write_all(payload).unwrap();
    let d2 = s.finalize_blob(&a, st2, 2).unwrap();
    assert_eq!(d1, d2);
    // Exactly one file on disk for this digest.
    let hex: String = d1
        .0
        .iter()
        .flat_map(|b| format!("{:02x}", b).chars().collect::<Vec<_>>())
        .collect();
    let path = td.path()
        .join("blobs")
        .join(a.as_str())
        .join("blobs")
        .join(&hex[..2])
        .join(&hex);
    assert!(path.exists(), "finalized blob missing at {:?}", path);
}

#[test]
fn fts5_search_matches_indexed_content() {
    let (_td, s) = tmp_store();
    let a = aid(40);
    s.register_account(&a, "A", "local", 1).unwrap();
    s.insert_message("m-a", &a, Some("Invoice for March"), None, 1, 100, &[])
        .unwrap();
    s.insert_message("m-b", &a, Some("Vacation photos"), None, 2, 200, &[])
        .unwrap();
    s.index_fts(1, "Invoice for March", "Please find attached the invoice.")
        .unwrap();
    s.index_fts(2, "Vacation photos", "Beach, sunset, cocktails.")
        .unwrap();

    let hits = s.fts_search("invoice", 10).unwrap();
    assert_eq!(hits, vec![1]);

    let hits_sunset = s.fts_search("sunset", 10).unwrap();
    assert_eq!(hits_sunset, vec![2]);

    let hits_none = s.fts_search("mountain", 10).unwrap();
    assert!(hits_none.is_empty());
}

#[test]
fn staged_blob_dropped_without_finalize_leaves_no_file() {
    let td = TempDir::new().unwrap();
    let blobs_dir = td.path().join("blobs");
    let store = FsBlobStore::new(&blobs_dir).unwrap();
    let a = aid(50);
    {
        let mut staged = store.open_write(&a).unwrap();
        staged.write_all(b"aborted bytes").unwrap();
        // Drop without finalize — StagedBlob::drop removes the file.
    }
    let staging = blobs_dir.join(a.as_str()).join("_staging");
    let entries: Vec<_> = std::fs::read_dir(&staging)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .collect();
    assert!(entries.is_empty(), "staging dir still contains: {:?}", entries);
}

#[test]
fn schema_runner_detects_newer_version_db() {
    use sqlite_component_core::{Connection, OpenFlags, Value as SqValue};
    let td = TempDir::new().unwrap();
    let db_path = td.path().join("future.db");
    let conn = Connection::open(
        db_path.to_string_lossy().as_ref(),
        OpenFlags::READ_WRITE | OpenFlags::CREATE,
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .unwrap();
    let mut stmt = conn
        .prepare("INSERT INTO schema_meta (key, value) VALUES ('version', ?1)")
        .unwrap();
    stmt.bind(1, &SqValue::Text(format!("{}", SCHEMA_V1 + 1))).unwrap();
    while let sqlite_component_core::StepResult::Row = stmt.step().unwrap() {}
    drop(stmt);
    let err = SchemaRunner::ensure(&conn).unwrap_err();
    match err {
        wasmos_email_store::SchemaError::NewerThanBinary { found, expected } => {
            assert_eq!(found, SCHEMA_V1 + 1);
            assert_eq!(expected, SCHEMA_V1);
        }
        other => panic!("expected NewerThanBinary, got {:?}", other),
    }
}
