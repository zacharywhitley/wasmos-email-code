//! Deterministic integration test for `fc audit tail --follow`.
//!
//! The base `audit.rs` suite covers the pre-follow catch-up drain by
//! driving `fc audit tail` against a pre-populated SQLite store and
//! asserting on the exit code and printed lines. That path is
//! straightforward because the CLI exits on its own — the test never
//! needs to observe streaming stdout.
//!
//! `--follow` is different: the CLI enters an infinite poll loop and
//! only returns via signal. The follow-mode test needs to
//!
//!   * seed a store with `N` events,
//!   * spawn the CLI as a child process against the same SQLite file,
//!   * observe the initial `N` lines drain on the child's piped stdout,
//!   * write `M` more events from the test thread,
//!   * observe the next `M` lines stream out, and
//!   * kill the child cleanly.
//!
//! Concurrent read/write on the SQLite file works because
//! `SqliteSecureLogStore::open` enables WAL journal mode — the test's
//! writer connection and the CLI's reader connection coexist without
//! blocking each other.
//!
//! To keep CI honest against a stuck child, every line read from the
//! subprocess goes through a background reader thread that forwards
//! lines over a `std::sync::mpsc::channel`. The test thread pulls with
//! `recv_timeout(5s)` — if the child stops emitting for more than the
//! per-line timeout, the test fails fast rather than hanging.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use fc_audit::{
    AuditEvent, AuditSink, EffectiveGrantSummary, EventKind, InterfaceId,
};
use fc_audit_secure_log::SecureLogSink;
use secure_log::{CborEncoder, NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;

const STREAM_ID: &str = "fortunecookie/test-audience";
const PRODUCER: &str = "fc-runtime@test-integration";

/// How long to wait for any single line from the child's piped
/// stdout. 5s is generous enough for a cold-start binary on a slow CI
/// worker; a stuck child fails within one interval instead of hanging
/// the whole suite.
const PER_LINE_TIMEOUT: Duration = Duration::from_secs(5);

/// Poll interval passed to `fc audit tail --follow`. Milliseconds.
const FOLLOW_POLL_MS: u64 = 50;

/// Number of events written before the child is spawned. The child
/// must drain these on its pre-follow catch-up.
const N_INITIAL: u32 = 3;

/// Number of events written while the child is in its follow loop.
/// The child must pick these up on its next poll cycle.
const M_FOLLOW: u32 = 4;

// ---------------------------------------------------------------------------
// Test
// ---------------------------------------------------------------------------

#[test]
fn tail_follow_streams_new_events_written_after_spawn() {
    let dir = tempdir("fc-cli-audit-tail-follow");
    let db_path = dir.join("audit.db");

    // Open the store on the test thread and keep the writer sink alive
    // for the whole test. WAL mode lets the CLI's reader connection
    // observe every committed append.
    let store = Box::new(SqliteSecureLogStore::open(&db_path).expect("open sqlite store"));
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(store, Box::new(CborEncoder)));
    let sink = SecureLogSink::new(log, STREAM_ID, PRODUCER).expect("build sink");

    // Seed the store with N events before spawning the child so we can
    // observe the pre-follow catch-up drain, then immediately verify
    // the tail line for each.
    for i in 0..N_INITIAL {
        sink.emit(&sample_event(EventKind::Materialised, i));
    }

    let start = Instant::now();
    let mut child = spawn_follow_child(&db_path);
    let stdout = child.stdout.take().expect("child stdout piped");
    let rx = spawn_line_reader(stdout);

    // Phase 1: catch-up drain. The child prints one line per seeded
    // event; we assert on order + instance token so we know we saw
    // exactly the initial N (and not, say, a partial run).
    let initial_lines = recv_n_lines(&rx, N_INITIAL as usize, PER_LINE_TIMEOUT);
    for (i, line) in initial_lines.iter().enumerate() {
        assert!(
            line.contains("materialised"),
            "initial line {i} missing kind: {line}"
        );
        let expected_instance = format!("instance=component-{i}");
        assert!(
            line.contains(&expected_instance),
            "initial line {i} missing {expected_instance}: {line}"
        );
    }
    let after_initial = Instant::now();

    // Phase 2: follow. Write M more events from the test thread; the
    // child's poll loop must observe them on its next cycle.
    for i in 0..M_FOLLOW {
        sink.emit(&sample_event(EventKind::Denied, N_INITIAL + i));
    }

    let follow_lines = recv_n_lines(&rx, M_FOLLOW as usize, PER_LINE_TIMEOUT);
    for (i, line) in follow_lines.iter().enumerate() {
        assert!(
            line.contains("denied"),
            "follow line {i} missing kind: {line}"
        );
        let expected_instance = format!("instance=component-{}", N_INITIAL as usize + i);
        assert!(
            line.contains(&expected_instance),
            "follow line {i} missing {expected_instance}: {line}"
        );
    }
    let after_follow = Instant::now();

    // Phase 3: shut the child down. `Child::kill` is portable — no
    // signal-crate dep needed. Follow-mode never exits with a success
    // status on its own; the test only cares that the process is gone
    // and the reader thread has observed EOF.
    child.kill().expect("kill follow child");
    let _status = child.wait().expect("wait on follow child");
    // Drain any trailing bookkeeping the reader thread might have
    // queued after the last event, up to a short deadline. Nothing
    // structural — we just want the channel closed.
    let close_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < close_deadline {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    // Brittleness guard: at a 50ms poll interval, the follow phase
    // should complete in roughly `poll * lines + slack`. Cap the
    // full observation window at
    //
    //   backlog_drain_slack (5s) + poll_ms * (N + M + 2)
    //
    // — 5s is a generous cold-start budget for the cargo-built binary
    // on the slowest CI worker; the linear term catches a regression
    // where the follow loop sleeps too long between polls.
    let elapsed = after_follow.duration_since(start);
    let follow_elapsed = after_follow.duration_since(after_initial);
    let poll = Duration::from_millis(FOLLOW_POLL_MS);
    let cold_start_slack = Duration::from_secs(5);
    let bound =
        cold_start_slack + poll * (N_INITIAL + M_FOLLOW + 2);
    assert!(
        elapsed < bound,
        "follow observation took {elapsed:?} (follow phase {follow_elapsed:?}), \
         expected < {bound:?} — poll interval may be regressing",
    );

    drop(sink);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Child-process plumbing
// ---------------------------------------------------------------------------

/// Spawn `fc audit tail --follow` with piped stdout so a background
/// reader thread can pull lines. Stderr is inherited so any diagnostic
/// the CLI prints surfaces in `cargo test` output.
fn spawn_follow_child(source: &std::path::Path) -> Child {
    let bin = assert_cmd::cargo::cargo_bin("fc");
    Command::new(bin)
        .arg("audit")
        .arg("tail")
        .arg("--source")
        .arg(source)
        .arg("--follow")
        .arg("--follow-interval-ms")
        .arg(FOLLOW_POLL_MS.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn fc audit tail --follow")
}

/// Move the child's stdout onto a background thread that reads line
/// by line and forwards each stripped line over a channel. Returning
/// the receiver lets the test thread use `recv_timeout` to bound how
/// long it will wait between lines.
///
/// The thread exits when the pipe closes (child exits or is killed)
/// or when the receiver is dropped and `send` fails.
fn spawn_line_reader(stdout: ChildStdout) -> Receiver<String> {
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = String::new();
        loop {
            buf.clear();
            match reader.read_line(&mut buf) {
                Ok(0) => break, // EOF — child closed stdout
                Ok(_) => {
                    let trimmed = buf.trim_end_matches(&['\r', '\n'][..]).to_string();
                    if tx.send(trimmed).is_err() {
                        break; // receiver dropped — test finished
                    }
                }
                Err(_) => break,
            }
        }
    });
    rx
}

/// Pull `n` lines off the channel, panicking with a clear message if
/// any single line takes longer than `per_line_timeout` to arrive.
fn recv_n_lines(
    rx: &Receiver<String>,
    n: usize,
    per_line_timeout: Duration,
) -> Vec<String> {
    let mut lines = Vec::with_capacity(n);
    for i in 0..n {
        match rx.recv_timeout(per_line_timeout) {
            Ok(line) => lines.push(line),
            Err(RecvTimeoutError::Timeout) => panic!(
                "timed out after {per_line_timeout:?} waiting for line {}/{n}; got so far: {lines:#?}",
                i + 1,
            ),
            Err(RecvTimeoutError::Disconnected) => panic!(
                "child stdout closed after {}/{n} lines; got: {lines:#?}",
                i,
            ),
        }
    }
    lines
}

// ---------------------------------------------------------------------------
// Fixture: deterministic AuditEvent shape shared with audit.rs.
// ---------------------------------------------------------------------------

fn sample_event(kind: EventKind, seq: u32) -> AuditEvent {
    let mut cookie_id = [0u8; 32];
    cookie_id[0..4].copy_from_slice(&seq.to_be_bytes());
    for (i, b) in cookie_id.iter_mut().enumerate().skip(4).take(2) {
        *b = 0xa0u8.wrapping_add(i as u8);
    }
    let interface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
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
