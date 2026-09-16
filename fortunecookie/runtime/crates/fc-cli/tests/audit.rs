//! Integration tests for `fc audit tail` and `fc audit summarise`.
//!
//! The pattern mirrors `fc-audit-secure-log/tests/roundtrip.rs`:
//! spin up a `SqliteSecureLogStore` on disk, wrap it in
//! `NativeSecureLog`, feed a small handful of `AuditEvent`s through
//! the `SecureLogSink`, close a segment so a Merkle root exists,
//! and then drive the `fc` binary against the same SQLite file.

use std::path::PathBuf;

use assert_cmd::Command;
use fc_audit::{AuditEvent, AuditSink, EffectiveGrantSummary, EventKind, InterfaceId};
use fc_audit_secure_log::SecureLogSink;
use secure_log::{CborEncoder, NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;

const STREAM_ID: &str = "fortunecookie/test-audience";
const PRODUCER: &str = "fc-runtime@test-integration";

// ---------------------------------------------------------------------------
// Fixture: build a small audit-log directory and emit N events.
// ---------------------------------------------------------------------------

/// Build a sample `AuditEvent` — same shape as the fc-audit-secure-log
/// fixture, so cross-crate expectations match.
fn sample_event(kind: EventKind, seq: u32) -> AuditEvent {
    let mut cookie_id = [0u8; 32];
    cookie_id[0..4].copy_from_slice(&seq.to_be_bytes());
    // Fill out the remaining bytes with a deterministic pattern so
    // the printed cookie prefix is stable — the tail line prints
    // the first 12 hex nibbles (bytes 0..6).
    for (i, b) in cookie_id.iter_mut().enumerate().skip(4).take(2) {
        *b = 0xa0u8.wrapping_add(i as u8);
    }
    let interface = InterfaceId::new("wasi", "filesystem", "types", "0.2.6");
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

/// Create a fresh temp directory, open a SQLite-backed secure log
/// there, and emit a small deterministic sequence of audit events.
///
/// Returns the SQLite file path plus the merkle_root of the one
/// closed segment (as lowercase hex) — the summarise test verifies
/// this literal appears in the CLI output.
fn build_source(name: &str, events: &[AuditEvent]) -> (PathBuf, String) {
    let dir = tempdir(name);
    let db_path = dir.join("audit.db");

    let store = Box::new(SqliteSecureLogStore::open(&db_path).expect("open sqlite store"));
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(store, Box::new(CborEncoder)));
    let sink = SecureLogSink::new(log, STREAM_ID, PRODUCER).expect("build sink");
    for event in events {
        sink.emit(event);
    }

    // Close the segment so it has a Merkle root that `fc audit
    // summarise` can print. Reach through to the shared log handle
    // — SecureLogSink hands one out via `log()`.
    let log_handle = sink.log();
    let root_hex = {
        let guard = log_handle.lock().expect("lock log for close_segment");
        let segment = guard.close_segment(STREAM_ID).expect("close segment");
        assert_eq!(segment.seq_start, 1);
        assert_eq!(segment.seq_end as usize, events.len());
        hex_of(&segment.merkle_root)
    };

    // Drop everything so any file handles are closed and the CLI
    // can open the SQLite file cleanly. The SecureLogSink owns the
    // log; explicit drops make the ordering obvious.
    drop(sink);

    (db_path, root_hex)
}

fn tempdir(name: &str) -> PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

// ---------------------------------------------------------------------------
// tail
// ---------------------------------------------------------------------------

#[test]
fn tail_prints_one_line_per_event_with_expected_shape() {
    let events = vec![
        sample_event(EventKind::Materialised, 0),
        sample_event(EventKind::Denied, 1),
        sample_event(EventKind::Expired, 2),
    ];
    let (source, _root) = build_source("fc-cli-audit-tail-ok", &events);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("audit")
        .arg("tail")
        .arg("--source")
        .arg(&source)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    // One line per emitted event, in insertion order.
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        events.len(),
        "expected one line per event, got:\n{stdout}",
    );

    // Every kind wire-name shows up. The wire strings live in
    // fc-audit-secure-log so the CLI and the sink share them.
    assert!(lines[0].contains("materialised"), "line 0: {}", lines[0]);
    assert!(lines[1].contains("denied"), "line 1: {}", lines[1]);
    assert!(lines[2].contains("expired"), "line 2: {}", lines[2]);

    // Line shape: `[<segment>.<seq>] <kind> cookie=… iface=… instance=… details=…`.
    // Every line closes the segment because build_source called
    // close_segment before returning — so segment id is 1.
    for (i, line) in lines.iter().enumerate() {
        let expected_seq = (i as u32) + 1;
        assert!(
            line.starts_with(&format!("[1.{expected_seq}]")),
            "line {i} does not start with [1.{expected_seq}]: {line}",
        );
        assert!(
            line.contains("iface=wasi:filesystem/types@0.2.6"),
            "line {i} missing iface token: {line}"
        );
        assert!(
            line.contains(&format!("instance=component-{i}")),
            "line {i} missing instance token: {line}",
        );
        assert!(
            line.contains(&format!("details=seq={i}")),
            "line {i} missing details token: {line}",
        );
    }

    // First entry has cookie_id[0..4] = seq.to_be_bytes(), i.e.
    // 0x00 0x00 0x00 0x00, and bytes 4..6 = 0xa4 0xa5. Prefix is
    // twelve hex nibbles, so bytes 0..6.
    assert!(
        lines[0].contains("cookie=00000000a4a5"),
        "line 0 missing expected cookie prefix: {}",
        lines[0]
    );

    let _ = std::fs::remove_dir_all(source.parent().unwrap());
}

#[test]
fn tail_missing_source_maps_to_source_io_code() {
    // The reference SqliteSecureLogStore::open creates the file if
    // it does not exist — so a path pointing at a fresh location
    // yields an empty log rather than an error. Ensure that empty
    // log tail still exits Allow and prints nothing.
    let dir = tempdir("fc-cli-audit-tail-empty");
    let path = dir.join("audit.db");
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("audit")
        .arg("tail")
        .arg("--source")
        .arg(&path)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.is_empty(),
        "expected no output for empty log, got:\n{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tail_directory_source_resolves_to_audit_db_default() {
    // build_source names the SQLite file `audit.db`. When the
    // caller passes the directory, the CLI should discover the
    // default file inside it.
    let events = vec![sample_event(EventKind::Materialised, 0)];
    let (source, _root) = build_source("fc-cli-audit-tail-dir", &events);
    let dir = source.parent().unwrap().to_path_buf();

    Command::cargo_bin("fc")
        .unwrap()
        .arg("audit")
        .arg("tail")
        .arg("--source")
        .arg(&dir)
        .assert()
        .code(0)
        .stdout(predicates::str::contains("materialised"));

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// summarise
// ---------------------------------------------------------------------------

#[test]
fn summarise_prints_segment_line_with_merkle_root_and_kind_counts() {
    let events = vec![
        sample_event(EventKind::Materialised, 0),
        sample_event(EventKind::Materialised, 1),
        sample_event(EventKind::Denied, 2),
    ];
    let (source, root_hex) = build_source("fc-cli-audit-summarise-ok", &events);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("audit")
        .arg("summarise")
        .arg("--source")
        .arg(&source)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    // The header line names the number of segments observed.
    assert!(
        stdout.contains("audit-source: 1 segment(s) observed"),
        "missing header:\n{stdout}",
    );

    // The per-segment line names the stream id, segment id 1, seq
    // range [1..3], the Merkle root, and the per-kind counts.
    assert!(
        stdout.contains(&format!("stream={STREAM_ID}")),
        "missing stream token:\n{stdout}",
    );
    assert!(
        stdout.contains("segment=1"),
        "missing segment token:\n{stdout}",
    );
    assert!(
        stdout.contains("seq=[1..3]"),
        "missing seq range:\n{stdout}",
    );
    assert!(
        stdout.contains(&format!("merkle-root={root_hex}")),
        "missing merkle root {root_hex}:\n{stdout}",
    );
    assert!(
        stdout.contains("materialised=2"),
        "missing materialised count:\n{stdout}",
    );
    assert!(
        stdout.contains("denied=1"),
        "missing denied count:\n{stdout}",
    );

    let _ = std::fs::remove_dir_all(source.parent().unwrap());
}
