//! End-to-end integration tests for the CLI verbs.
//!
//! Spawn `cognition-continuity serve` on a random port, capture
//! its bound URL from stdout, ship a canned envelope through
//! `cognition-continuity handoff`, and assert the ack round-trips.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn cli_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cognition-continuity"))
}

/// Build a sealed envelope as JSON bytes — bypasses the source
/// bridge (which would require a live session) by hand-rolling
/// the shape wasm-continuity accepts.
fn build_test_envelope_json() -> Vec<u8> {
    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, EnvelopeBody, Generation, LogicalEncoding,
        LogicalState, WorkloadId,
    };
    let body = EnvelopeBody::new(
        WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "test-component".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"test-component"),
        },
        LogicalState::new(LogicalEncoding::Opaque, b"payload".to_vec()),
    );
    let envelope = body.seal().unwrap();
    serde_json::to_vec(&envelope).unwrap()
}

/// Spawn `serve --accept-with-generation N`, block until the
/// process prints its bound URL, then return `(child, url)`.
fn spawn_serve(port_arg: &str, activated_gen: u64) -> (std::process::Child, String) {
    let mut child = Command::new(cli_binary())
        .args([
            "serve",
            port_arg,
            "--accept-with-generation",
            &activated_gen.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");
    let stdout = child.stdout.take().expect("stdout piped");
    let mut reader = BufReader::new(stdout);
    let mut buf = String::new();
    let start = Instant::now();
    let url = loop {
        buf.clear();
        let n = reader.read_line(&mut buf).expect("serve stdout");
        if n > 0 {
            if let Some(idx) = buf.find("http://") {
                let rest = &buf[idx..];
                let end = rest.find(' ').unwrap_or(rest.len());
                break rest[..end].trim().to_string();
            }
        }
        if start.elapsed() > Duration::from_secs(5) {
            panic!("serve did not print bind URL within 5s; buf so far: {buf:?}");
        }
    };
    // Stdout stays owned by the caller-side reader; the
    // child handle just needs to be joinable. Rebind stdout on
    // the child so `Child::wait` drains it eventually.
    child.stdout = Some(reader.into_inner());
    (child, url)
}

#[test]
fn handoff_verb_ships_envelope_to_serve_verb() {
    let (mut server, url) = spawn_serve("127.0.0.1:0", 42);

    // Stage the envelope on disk.
    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join("envelope.json");
    std::fs::write(&env_path, build_test_envelope_json()).unwrap();

    // Ship it.
    let out = Command::new(cli_binary())
        .arg("handoff")
        .arg(&url)
        .arg("--envelope")
        .arg(&env_path)
        .output()
        .expect("run handoff");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "handoff failed: stdout={stdout} stderr={stderr}"
    );
    let ack: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(ack["ack"], "activated");
    assert_eq!(ack["activated_generation"], 42);

    // Server exits after one handoff.
    let _ = server.wait().unwrap();
}

#[test]
fn handoff_verb_reports_rejection_from_smoke_default() {
    // Default serve (no --accept-with-generation) — the smoke
    // destination rejects. Handoff verb should propagate the
    // rejection as a nonzero exit and print the ack shape.
    let (mut server, url) = spawn_serve("127.0.0.1:0", 0); // 0 unused (Rejected path)
    // Force the reject path — override the accept marker by
    // passing serve `--accept-with-generation` with an unusable
    // value would still accept; skip that. Instead, restart
    // without the flag.
    let _ = server.kill();
    let _ = server.wait();

    let mut child = Command::new(cli_binary())
        .args(["serve", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut buf = String::new();
    let start = Instant::now();
    let url = loop {
        buf.clear();
        let n = reader.read_line(&mut buf).unwrap();
        if n > 0 {
            if let Some(idx) = buf.find("http://") {
                let rest = &buf[idx..];
                let end = rest.find(' ').unwrap_or(rest.len());
                break rest[..end].trim().to_string();
            }
        }
        if start.elapsed() > Duration::from_secs(5) {
            panic!("serve default did not print bind URL");
        }
    };

    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join("envelope.json");
    std::fs::write(&env_path, build_test_envelope_json()).unwrap();
    let out = Command::new(cli_binary())
        .arg("handoff")
        .arg(&url)
        .arg("--envelope")
        .arg(&env_path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "handoff should exit non-zero on rejection");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let ack: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(ack["ack"], "rejected");

    child.stdout = Some(reader.into_inner());
    let _ = child.wait().unwrap();
}

#[test]
fn help_lists_verbs() {
    let out = Command::new(cli_binary()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("cognition-continuity handoff"), "{stdout}");
    assert!(stdout.contains("cognition-continuity serve"), "{stdout}");
}
