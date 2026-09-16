//! End-to-end: append N audit events through the sink, verify the
//! hash chain via the underlying SecureLog, then decode one payload
//! back to an AuditEvent and assert equality.

use fc_audit::{
    decode_event, AuditEvent, AuditSink, EffectiveGrantSummary, EventKind, InterfaceId, SinkFormat,
};
use fc_audit_secure_log::{event_kind_wire, severity_for_kind, SecureLogSink};
use secure_log::{CborEncoder, NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;
use std::sync::Arc;
use std::sync::Mutex;

const STREAM_ID: &str = "fortunecookie/test-audience";
const PRODUCER: &str = "fc-runtime@test-integration";

fn sample_event(kind: EventKind, seq: u32) -> AuditEvent {
    let mut cookie_id = [0u8; 32];
    cookie_id[0..4].copy_from_slice(&seq.to_be_bytes());
    let interface = InterfaceId {
        namespace: "wasi".into(),
        package: "filesystem".into(),
        interface: "types".into(),
        version: "0.2.6".into(),
    };
    AuditEvent {
        kind,
        at: 1_700_000_000 + i64::from(seq),
        cookie_id,
        instance: format!("component-{seq}"),
        interface: interface.clone(),
        grant: Some(EffectiveGrantSummary {
            interface,
            resource: Some("descriptor".into()),
            operations: vec!["read".into(), "stat".into()],
            constraint_keys: vec!["root".into()],
            provenance_cookie_id: cookie_id,
            delegation_chain: None,
            issued_at: 1_699_000_000,
            expires_at: Some(1_800_000_000),
        }),
        details: format!("seq={seq}"),
    }
}

fn build_sink() -> (SecureLogSink, Arc<Mutex<Box<dyn SecureLog>>>) {
    let store = Box::new(SqliteSecureLogStore::open_in_memory().expect("open in-memory sqlite"));
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(store, Box::new(CborEncoder)));
    let sink = SecureLogSink::new(log, STREAM_ID, PRODUCER).expect("build sink");
    let handle = sink.log();
    (sink, handle)
}

#[test]
fn empty_stream_id_is_rejected_at_construction() {
    let store = Box::new(SqliteSecureLogStore::open_in_memory().unwrap());
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(store, Box::new(CborEncoder)));
    let err = SecureLogSink::new(log, "", PRODUCER).unwrap_err();
    assert!(matches!(
        err,
        fc_audit_secure_log::SecureLogSinkError::EmptyStreamId
    ));
}

#[test]
fn empty_producer_is_rejected_at_construction() {
    let store = Box::new(SqliteSecureLogStore::open_in_memory().unwrap());
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(store, Box::new(CborEncoder)));
    let err = SecureLogSink::new(log, STREAM_ID, "").unwrap_err();
    assert!(matches!(
        err,
        fc_audit_secure_log::SecureLogSinkError::EmptyProducer
    ));
}

#[test]
fn emit_appends_an_entry_and_it_round_trips() {
    let (sink, log) = build_sink();
    let ev = sample_event(EventKind::Materialised, 0);
    sink.emit(&ev);

    // Read it back through the log.
    let guard = log.lock().unwrap();
    let head = guard
        .head(STREAM_ID)
        .expect("head")
        .expect("stream non-empty");
    let entry = guard.read(head).expect("read");
    assert_eq!(entry.stream_id, STREAM_ID);
    assert_eq!(entry.producer, PRODUCER);
    assert_eq!(entry.event_type, event_kind_wire(&EventKind::Materialised));
    assert_eq!(entry.severity, severity_for_kind(&EventKind::Materialised));

    // Payload roundtrips through fc-audit's CBOR codec.
    let decoded = decode_event(&entry.payload, SinkFormat::Cbor).expect("decode");
    assert_eq!(decoded, ev);
}

#[test]
fn hundred_events_form_a_valid_hash_chain() {
    let (sink, log) = build_sink();
    let kinds = [
        EventKind::Materialised,
        EventKind::Denied,
        EventKind::Rejected,
        EventKind::Revoked,
        EventKind::Expired,
        EventKind::AuthorizerConflict,
        EventKind::RevocationStale,
    ];
    for i in 0..100u32 {
        sink.emit(&sample_event(kinds[(i as usize) % kinds.len()], i));
    }

    let guard = log.lock().unwrap();
    let head = guard.head(STREAM_ID).unwrap().unwrap();
    assert_eq!(head, 100, "each emit produced one entry (1-indexed)");
    guard
        .verify_chain(STREAM_ID, 1, head)
        .expect("full chain verifies");
}

#[test]
fn dropped_and_last_error_start_clean() {
    let (sink, _log) = build_sink();
    assert_eq!(sink.dropped(), 0);
    assert!(sink.last_error().is_none());

    sink.emit(&sample_event(EventKind::Denied, 0));
    assert_eq!(sink.dropped(), 0);
    assert!(sink.last_error().is_none());
}

#[test]
fn segment_and_inclusion_proof_after_a_batch() {
    let (sink, log) = build_sink();
    for i in 0..12u32 {
        sink.emit(&sample_event(EventKind::Materialised, i));
    }
    let guard = log.lock().unwrap();
    let segment = guard.close_segment(STREAM_ID).expect("close");
    assert_eq!(segment.seq_start, 1);
    assert_eq!(segment.seq_end, 12);

    let proof = guard
        .inclusion_proof(6)
        .expect("inclusion proof for seqno 6");
    secure_log::verify_inclusion_proof(&proof, &segment.merkle_root)
        .expect("proof verifies against the closed segment's root");
}

#[test]
fn two_sinks_on_one_log_write_to_separate_streams() {
    let (sink_a, log) = build_sink();
    let stream_b_id = "fortunecookie/other-audience";
    let sink_b =
        SecureLogSink::from_shared(Arc::clone(&log), stream_b_id, "fc-runtime@test-integration")
            .expect("build second sink");

    // Interleaved appends across two streams. Sequence numbers are
    // global (one counter per log), so head(stream) returns the
    // *global* seqno of that stream's last entry.
    sink_a.emit(&sample_event(EventKind::Materialised, 0)); // global seq 1, stream A
    sink_b.emit(&sample_event(EventKind::Denied, 0)); // global seq 2, stream B
    sink_a.emit(&sample_event(EventKind::Expired, 1)); // global seq 3, stream A

    let guard = log.lock().unwrap();
    let a_head = guard.head(STREAM_ID).unwrap().unwrap();
    let b_head = guard.head(stream_b_id).unwrap().unwrap();
    assert_eq!(a_head, 3, "stream A's last entry has global seqno 3");
    assert_eq!(b_head, 2, "stream B's last entry has global seqno 2");

    // Confirm entries are attributed to the right stream on read.
    assert_eq!(guard.read(1).unwrap().stream_id, STREAM_ID);
    assert_eq!(guard.read(2).unwrap().stream_id, stream_b_id);
    assert_eq!(guard.read(3).unwrap().stream_id, STREAM_ID);
}

#[test]
fn reset_diagnostics_is_defined_on_a_healthy_sink() {
    let (sink, _log) = build_sink();
    sink.reset_diagnostics();
    assert_eq!(sink.dropped(), 0);
    assert!(sink.last_error().is_none());
}
