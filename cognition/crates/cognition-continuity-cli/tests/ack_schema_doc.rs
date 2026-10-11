//! Drift guard between the ack JSON schema doc and the real
//! CLI output.
//!
//! Parses docs/ack-json-schema.md, extracts every field name
//! listed in the Field reference table, then spawns
//! `cognition-continuity serve --accept-with-generation N`
//! + `cognition-continuity handoff` to produce a real
//! Activated ack and a real Rejected ack. Asserts every
//! emitted key appears in the documented set + every
//! discriminant-mandatory key appears in the emitted output.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn cli_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cognition-continuity"))
}

fn schema_doc() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("ack-json-schema.md");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

fn documented_fields() -> std::collections::BTreeSet<String> {
    let doc = schema_doc();
    let mut out = std::collections::BTreeSet::new();
    let mut in_table = false;
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("| Field") {
            in_table = true;
            continue;
        }
        if in_table && trimmed.starts_with("| `") {
            let after_bar = &trimmed[1..];
            if let Some(start) = after_bar.find('`') {
                let rest = &after_bar[start + 1..];
                if let Some(end) = rest.find('`') {
                    out.insert(rest[..end].to_string());
                }
            }
        } else if in_table && !trimmed.starts_with('|') {
            in_table = false;
        }
    }
    assert!(
        !out.is_empty(),
        "no fields parsed out of schema doc — table format changed?"
    );
    out
}

fn build_test_envelope_json() -> Vec<u8> {
    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, EnvelopeBody, Generation, LogicalEncoding,
        LogicalState, WorkloadId,
    };
    let body = EnvelopeBody::new(
        WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "ack-schema-doc".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"ack-schema-doc"),
        },
        LogicalState::new(LogicalEncoding::Opaque, b"payload".to_vec()),
    );
    let envelope = body.seal().unwrap();
    serde_json::to_vec(&envelope).unwrap()
}

fn spawn_serve(activated_gen: Option<u64>) -> (std::process::Child, String) {
    let mut args = vec!["serve".to_string(), "127.0.0.1:0".to_string()];
    if let Some(n) = activated_gen {
        args.push("--accept-with-generation".to_string());
        args.push(n.to_string());
    }
    let mut child = Command::new(cli_binary())
        .args(&args)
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
            panic!("serve did not print bind URL within 5s");
        }
    };
    child.stdout = Some(reader.into_inner());
    (child, url)
}

fn ack_json_from(activated_gen: Option<u64>) -> Value {
    let (mut server, url) = spawn_serve(activated_gen);
    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join("envelope.json");
    std::fs::write(&env_path, build_test_envelope_json()).unwrap();
    let out = Command::new(cli_binary())
        .arg("handoff")
        .arg(&url)
        .arg("--envelope")
        .arg(&env_path)
        .output()
        .expect("run handoff");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let _ = server.wait();
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "handoff stdout is not JSON: {stdout:?}, stderr={:?}, err={e}",
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

#[test]
fn documented_field_names_are_stable_set() {
    let documented = documented_fields();
    for anchor in ["ack", "activated_generation", "reason"] {
        assert!(
            documented.contains(anchor),
            "schema doc parser lost anchor key {anchor:?}: parsed = {documented:?}"
        );
    }
}

#[test]
fn activated_ack_shape_matches_doc() {
    let ack = ack_json_from(Some(42));
    let obj = ack.as_object().expect("ack is an object");
    let documented = documented_fields();
    for key in obj.keys() {
        assert!(
            documented.contains(key),
            "activated ack key {key:?} not in documented set {documented:?}"
        );
    }
    assert_eq!(obj.get("ack").and_then(Value::as_str), Some("activated"));
    assert_eq!(
        obj.get("activated_generation").and_then(Value::as_u64),
        Some(42)
    );
    assert!(!obj.contains_key("reason"));
}

#[test]
fn rejected_ack_shape_matches_doc() {
    let ack = ack_json_from(None);
    let obj = ack.as_object().expect("ack is an object");
    let documented = documented_fields();
    for key in obj.keys() {
        assert!(
            documented.contains(key),
            "rejected ack key {key:?} not in documented set {documented:?}"
        );
    }
    assert_eq!(obj.get("ack").and_then(Value::as_str), Some("rejected"));
    assert!(obj.get("reason").and_then(Value::as_str).is_some());
    assert!(!obj.contains_key("activated_generation"));
}
