//! E2-S3 money test — bounded corpus import.
//!
//! Full 10 000-message run is gated behind `--features corpus`;
//! unfeatured, this test imports 500 synthetic messages to prove
//! the schema + blob + FTS5 wiring survive bulk inserts. Set
//! `EMAIL_STORE_CORPUS_SIZE` to override the count.

use tempfile::TempDir;
use wasmos_email_store::Store;
use wasmos_email_types::AccountId;

fn target_count() -> usize {
    std::env::var("EMAIL_STORE_CORPUS_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000)
}

#[test]
fn imports_corpus_and_search_hits() {
    let td = TempDir::new().unwrap();
    let s = Store::open(td.path().join("c.db"), td.path().join("blobs")).unwrap();
    let account = AccountId::from("corpus");
    s.register_account(&account, "Corpus", "local", 0).unwrap();

    let n = target_count();
    let words = ["invoice", "photos", "report", "vacation", "meeting"];
    for i in 0..n {
        let id = format!("m-{:06}", i);
        let subject = format!("{} #{}", words[i % words.len()], i);
        let body = format!("body of message {} — includes keyword {}", i, words[i % words.len()]);
        s.insert_message(&id, &account, Some(&subject), None, i as i64, body.len() as u64, &[])
            .unwrap();
        s.index_fts((i as i64) + 1, &subject, &body).unwrap();

        // Every 10th message attaches a small blob.
        if i % 10 == 0 {
            let mut st = s.stage_blob(&account).unwrap();
            let payload = format!("attachment payload for {}", i);
            st.write_all(payload.as_bytes()).unwrap();
            let digest = s.finalize_blob(&account, st, 1).unwrap();
            s.insert_attachment(
                &format!("att-{:06}", i),
                &id,
                Some(&format!("f-{}.txt", i)),
                "text/plain",
                None,
                "attachment",
                &digest,
                payload.len() as u64,
            )
            .unwrap();
        }
    }

    assert_eq!(s.message_count().unwrap() as usize, n);

    // FTS5: "invoice" should match roughly n/words.len() messages.
    let hits = s.fts_search("invoice", (n as usize) + 1).unwrap();
    let expected = (n + words.len() - 1) / words.len();
    assert_eq!(hits.len(), expected, "fts count mismatch");
}
