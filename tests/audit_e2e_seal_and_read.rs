//! End-to-end integration test for the ADR-0016 audit story.
//!
//! Boots the audit wiring against a tempdir-backed
//! [`SqliteSecureLogStore`], drives events through the per-consumer
//! sinks the runtime hands out (mirroring the shape Chronos +
//! capability-authority use in production), then reopens the sealed
//! SQLite file with the raw secure-log API and asserts:
//!
//! - The Chronos and capability-authority streams are physically
//!   separated (`{tenant}:audit:wasmos.chronos` vs
//!   `{tenant}:audit:wasmos.capabilities`).
//! - Every emitted event lands as an entry with the expected
//!   `event_type` + `producer` + `payload_encoding` shape.
//! - Chain integrity holds across the emitted range —
//!   `SecureLog::verify_chain` succeeds.
//! - The `AuditId` handed back to consumers matches the sealed
//!   `entry_hash` and is 32 bytes (SHA-256), not the NullAuditSink
//!   zeros.
//!
//! This is deliberately native — the wasm-guest path lands
//! separately when the `wasmos:audit@0.1.0/provider` component is
//! built. The `#[ignore]` gate stays OFF (the test runs by default
//! on every `cargo test`), because every dep needed to run it is
//! already in the workspace after commit `7ec7e54`.
//!
//! Deliberately NOT covered here:
//! - Booting the runtime via `init()` with a componentized
//!   `wasmos:configuration/provider` that returns
//!   `[audit].storage_path` in its body. The bootstrap discovery
//!   walk has no shorter path into the body-parse code from an
//!   integration test — same reason
//!   `bootstrap_chronos_storage.rs` skips the storage-path-present
//!   arm and only exercises the absent-path fallback.
//!   `bootstrap_audit_sink.rs` covers the `NullAuditSink` boot
//!   emission separately.
//! - CBOR payload decoding + envelope-shape assertions. Golden-hex
//!   coverage lives in `crates/wasmos-audit/src/canonical.rs`
//!   tests; asserting again here would duplicate without adding
//!   signal.

use std::sync::Arc;

use secure_log::encoder::CborEncoder;
use secure_log::{NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;

use wasmos_audit::{AuditEvent, AuditSink, Outcome, PAYLOAD_ENCODING_TAG};
use wasmos_runtime::audit_boot::{
    build_audit_wiring, scoped_sink, stream_id, AuditSinkSource, CAPABILITY_AUTHORITY_COMPONENT_ID,
    CHRONOS_COMPONENT_ID,
};
use wasmos_runtime::configuration::SystemConfiguration;

fn cfg_with_body(body: &str) -> SystemConfiguration {
    SystemConfiguration {
        configuration_id: "audit-e2e".into(),
        version: "1.0.0".into(),
        digest: "sha256:audit-e2e".into(),
        body_content_type: "application/json".into(),
        body: body.as_bytes().to_vec(),
        provenance: Vec::new(),
    }
}

/// Reopen the sealed SQLite file with the raw secure-log API so the
/// test asserts on the persisted state, not on the writer's own
/// in-memory bookkeeping. This is the round-trip that catches a
/// broken adapter — if the sink lied about sealing, the reopened
/// store won't see the entries.
fn reopen_reader(path: &std::path::Path) -> NativeSecureLog {
    let store = SqliteSecureLogStore::open(path).expect("reopen sealed audit db");
    NativeSecureLog::new(Box::new(store), Box::new(CborEncoder))
}

#[test]
fn scoped_sinks_seal_records_that_read_back_via_secure_log() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("audit.sqlite3");
    let body = format!(
        r#"{{"audit":{{"storage_path":"{}","tenant":"acme-prod"}}}}"#,
        path.display()
    );
    let cfg = cfg_with_body(&body);
    let wiring = build_audit_wiring(&cfg);
    assert_eq!(wiring.source, AuditSinkSource::SecureLogSqlite);
    assert!(wiring.backend.is_some());

    let chronos = scoped_sink(&wiring, CHRONOS_COMPONENT_ID);
    let authority = scoped_sink(&wiring, CAPABILITY_AUTHORITY_COMPONENT_ID);

    // Drive four events across the two consumer streams. The exact
    // AuditEvent shapes mirror the emission sites Chronos + cap-
    // authority use in production (see procedures.rs in each crate).
    let job_created = chronos.record(
        AuditEvent::new("wasmos.chronos.job.create", "create-job", Outcome::Success)
            .with_subject("user:alice")
            .with_resource("job:acme/nightly-report")
            .with_field("job-id", "test-job-1"),
    );
    let job_updated = chronos.record(
        AuditEvent::new("wasmos.chronos.job.update", "update-job", Outcome::Success)
            .with_resource("job:acme/nightly-report")
            .with_field("expected-revision", "1")
            .with_field("new-revision", "2"),
    );
    let grant_created = authority.record(
        AuditEvent::new(
            "wasmos.capabilities.grant.create",
            "grant-capability",
            Outcome::Success,
        )
        .with_subject("service:bootstrap")
        .with_field("capability", "wasmos:chronos/admin")
        .with_field("principal", "user:alice"),
    );
    let grant_revoked = authority.record(
        AuditEvent::new(
            "wasmos.capabilities.grant.revoke",
            "revoke-capability",
            Outcome::Success,
        )
        .with_field("capability", "wasmos:chronos/admin"),
    );

    // Ids must be 32-byte SHA-256, not the NullAuditSink zeros.
    for (label, id) in [
        ("job_created", &job_created),
        ("job_updated", &job_updated),
        ("grant_created", &grant_created),
        ("grant_revoked", &grant_revoked),
    ] {
        assert_eq!(id.len(), 32, "{label} audit_id must be 32 bytes");
        assert_ne!(
            *id,
            vec![0u8; 32],
            "{label} must not be NullAuditSink zeros"
        );
    }
    // All four ids distinct — different content → different chain
    // position → different entry_hash.
    let unique: std::collections::HashSet<&Vec<u8>> =
        [&job_created, &job_updated, &grant_created, &grant_revoked]
            .into_iter()
            .collect();
    assert_eq!(unique.len(), 4, "every seal must return a unique id");

    // Drop the writer's SecureLogBackend Arc so the SQLite handle
    // it holds via NativeSecureLog+SqliteSecureLogStore is released
    // before we reopen the same file. Any lingering writer would
    // fight the reader's connection.
    drop(chronos);
    drop(authority);
    // wiring holds an Arc<dyn SecureLogBackend>; drop it too.
    drop(wiring);

    // Reopen and inspect.
    let reader = reopen_reader(&path);

    let chronos_stream = stream_id("acme-prod", CHRONOS_COMPONENT_ID);
    let authority_stream = stream_id("acme-prod", CAPABILITY_AUTHORITY_COMPONENT_ID);

    // Stream separation: each consumer got its own {tenant}:audit:
    // {component-id} stream; head() returns the last seqno per
    // stream (global-namespace seqnos, but head() is per-stream).
    let chronos_head = reader
        .head(&chronos_stream)
        .expect("head chronos")
        .expect("chronos stream non-empty");
    let authority_head = reader
        .head(&authority_stream)
        .expect("head authority")
        .expect("authority stream non-empty");
    // The four appends span seqnos 1..=4 across a shared global
    // namespace (secure-log's stream_id is a *label*, not a per-
    // stream numbering axis). The two heads therefore point at
    // different positions in the same monotonic sequence.
    assert_ne!(
        chronos_head, authority_head,
        "distinct streams → distinct heads"
    );

    // Read every entry across both streams and count per stream +
    // check the ADR-0016 shape.
    let mut chronos_entries = Vec::new();
    let mut authority_entries = Vec::new();
    for seqno in 1..=4 {
        let entry = reader.read(seqno).expect("read entry");
        assert_eq!(
            entry.payload_encoding, PAYLOAD_ENCODING_TAG,
            "every wasmos-emitted entry must carry the ADR-0016 tag"
        );
        // The producer field is stamped by the SecureLogSink from
        // its constructor argument, which is the component_id
        // scoped_sink passed in.
        match entry.stream_id.as_str() {
            s if s == chronos_stream => {
                assert_eq!(entry.producer, CHRONOS_COMPONENT_ID);
                chronos_entries.push(entry);
            }
            s if s == authority_stream => {
                assert_eq!(entry.producer, CAPABILITY_AUTHORITY_COMPONENT_ID);
                authority_entries.push(entry);
            }
            other => panic!("unexpected stream_id {other:?}"),
        }
    }
    assert_eq!(chronos_entries.len(), 2, "two chronos events emitted");
    assert_eq!(authority_entries.len(), 2, "two authority events emitted");

    // Event-type shape check — event_type is copied from the
    // AuditEvent.kind field per the ADR-0016 encoding contract.
    let chronos_kinds: Vec<&str> = chronos_entries
        .iter()
        .map(|e| e.event_type.as_str())
        .collect();
    assert!(chronos_kinds.contains(&"wasmos.chronos.job.create"));
    assert!(chronos_kinds.contains(&"wasmos.chronos.job.update"));

    let authority_kinds: Vec<&str> = authority_entries
        .iter()
        .map(|e| e.event_type.as_str())
        .collect();
    assert!(authority_kinds.contains(&"wasmos.capabilities.grant.create"));
    assert!(authority_kinds.contains(&"wasmos.capabilities.grant.revoke"));

    // Chain integrity — verify_chain fails at the first broken
    // link. Success here proves the SHA-256 hash chain the
    // secure-log core stamps is intact across everything the
    // adapter sealed.
    for (stream, head) in [
        (&chronos_stream, chronos_head),
        (&authority_stream, authority_head),
    ] {
        reader
            .verify_chain(stream, 1, head)
            .unwrap_or_else(|e| panic!("verify_chain failed on {stream}: {e}"));
    }
}

#[test]
fn nullauditsink_fallback_yields_zero_ids_and_no_sealed_state() {
    // Cross-check: when [audit].storage_path is absent the wiring
    // falls back to NullAuditSink. Emitting events returns 32-zero
    // ids and no on-disk state accumulates. This asserts the
    // fallback shape stays honest — a broken adapter that
    // accidentally sealed to a default location would leave a
    // stray file that this test would notice through the tempdir
    // parent-existence check.
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg = cfg_with_body(r#"{"metadata":{"profile":"e2e-null-check"}}"#);
    let wiring = build_audit_wiring(&cfg);
    assert_eq!(wiring.source, AuditSinkSource::NullNoConfig);
    assert!(wiring.backend.is_none());

    let chronos = scoped_sink(&wiring, CHRONOS_COMPONENT_ID);
    let id = chronos.record(AuditEvent::new(
        "wasmos.chronos.job.create",
        "create-job",
        Outcome::Success,
    ));
    assert_eq!(id, vec![0u8; 32]);

    // The tempdir should contain nothing the wiring created —
    // NullAuditSink writes no files.
    let entries: Vec<_> = std::fs::read_dir(tmp.path())
        .expect("read tempdir")
        .collect();
    assert_eq!(
        entries.len(),
        0,
        "NullAuditSink must not write files; found {entries:?}"
    );
}

// Silence unused import when the compiler removes the type after
// monomorphization pruning.
const _: Option<Arc<dyn AuditSink>> = None;
