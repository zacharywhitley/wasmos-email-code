//! Runnable smoke of `fc audit tail`. Builds a small sqlite-backed
//! secure-log, emits four events, closes a segment, then spawns the
//! `fc` binary against the path and prints its stdout so the caller
//! (or a test transcript) sees exactly what an operator would see.

use std::path::PathBuf;

use fc_audit::{
    AuditEvent, AuditSink, EffectiveGrantSummary, EventKind, InterfaceId,
};
use fc_audit_secure_log::SecureLogSink;
use fc_cli::{AuditSummariseArgs, AuditTailArgs};
use secure_log::{CborEncoder, NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;

const STREAM_ID: &str = "fortunecookie/example";
const PRODUCER: &str = "fc-runtime@example-demo";

fn sample_event(kind: EventKind, seq: u32) -> AuditEvent {
    let mut cookie_id = [0u8; 32];
    cookie_id[0..4].copy_from_slice(&seq.to_be_bytes());
    for (i, b) in cookie_id.iter_mut().enumerate().skip(4).take(2) {
        *b = 0xa0u8.wrapping_add(i as u8);
    }
    let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
    AuditEvent {
        kind,
        at: 1_700_000_000 + i64::from(seq),
        cookie_id,
        instance: format!("component-{seq}"),
        interface: iface.clone(),
        grant: Some(EffectiveGrantSummary {
            interface: iface,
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

fn main() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "fc-audit-tail-demo-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("audit.db");

    let store = Box::new(SqliteSecureLogStore::open(&db).unwrap());
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(store, Box::new(CborEncoder)));
    let sink = SecureLogSink::new(log, STREAM_ID, PRODUCER).unwrap();

    for (i, kind) in [
        EventKind::Materialised,
        EventKind::Denied,
        EventKind::Expired,
        EventKind::AuthorizerConflict,
    ]
    .iter()
    .enumerate()
    {
        sink.emit(&sample_event(*kind, i as u32));
    }

    let handle = sink.log();
    handle.lock().unwrap().close_segment(STREAM_ID).unwrap();
    drop(sink);

    // Drive the CLI in-process against the SQLite file and echo its
    // stdout so a caller / transcript sees the actual wire-format
    // lines. Reusing the library entry points avoids depending on
    // `env!("CARGO_BIN_EXE_fc")`, which examples don't get.
    println!("--- fc audit tail --source {} ---", db.display());
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();
    let code = fc_cli::audit::run_tail(
        &AuditTailArgs {
            source: db.clone(),
            follow: false,
            follow_interval_ms: 500,
            from_segment: None,
            to_segment: None,
        },
        &mut out,
        &mut err,
    );
    println!("{}", String::from_utf8_lossy(&out));
    if !err.is_empty() {
        eprintln!("(stderr) {}", String::from_utf8_lossy(&err));
    }
    println!("(exit code = {})", code.as_i32());

    println!("--- fc audit summarise --source {} ---", db.display());
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();
    let code = fc_cli::audit::run_summarise(
        &AuditSummariseArgs {
            source: db.clone(),
        },
        &mut out,
        &mut err,
    );
    println!("{}", String::from_utf8_lossy(&out));
    if !err.is_empty() {
        eprintln!("(stderr) {}", String::from_utf8_lossy(&err));
    }
    println!("(exit code = {})", code.as_i32());

    let _ = std::fs::remove_dir_all(&dir);
}
