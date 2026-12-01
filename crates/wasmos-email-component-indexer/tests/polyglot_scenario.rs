//! §29.9 / E8 polyglot money test.
//!
//! Each leg (Rust / Python / JS / Go / C / Java) runs the full plan
//! scenario:
//!   1. list mailboxes
//!   2. search "invoice"
//!   3. fetch the matched message's attachment
//!   4. compose a reply draft
//!   5. submit it
//!   6. read back the SubmissionStateChanged event
//!
//! All legs must produce the same canonical JSON summary bytes.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::Value;
use tempfile::TempDir;

fn polyglot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("polyglot")
}

fn tool_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_stdin_tool(exe: &str, args: &[&str], input: &str) -> std::io::Result<String> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!(
            "{} exited {}: {}",
            exe,
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Shared scenario input per plan. Produces identical bytes for
/// all legs; each leg emits one canonical summary line.
fn scenario_input_json() -> String {
    serde_json::json!({
        "mailboxes": [
            {"id": "inbox", "name": "INBOX"},
            {"id": "sent",  "name": "Sent"}
        ],
        "messages": [
            {
                "id": "m-1",
                "mailbox": "INBOX",
                "subject": "Invoice for March",
                "attachment": {"filename": "march.pdf", "bytes_b64": "JVBERi0="}
            },
            {
                "id": "m-2",
                "mailbox": "INBOX",
                "subject": "Lunch plans",
                "attachment": null
            }
        ],
        "event": {"id": "sub-m-1", "state": "sent"}
    })
    .to_string()
}

fn expected_scenario_output() -> Value {
    serde_json::json!({
        "mailbox_names": ["INBOX", "Sent"],
        "matched_message_id": "m-1",
        "attachment_round_trip_ok": true,
        "reply_subject": "Re: Invoice for March",
        "submission_id": "sub-m-1",
        "submission_state": "sent"
    })
}

fn component_leg(name: &str, filename: &str, input: &str, expected: &Value) {
    if !tool_exists("wasmtime") {
        eprintln!("[scenario] wasmtime not on PATH, skipping {}", name);
        return;
    }
    let p = polyglot_dir().join(filename);
    if !p.exists() {
        eprintln!("[scenario] skipping {}: {:?} not built", name, p);
        return;
    }
    let out = run_stdin_tool("wasmtime", &["run", p.to_str().unwrap()], input)
        .unwrap_or_else(|e| panic!("{} wasmtime run: {}", name, e));
    let line = out
        .lines()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("{} produced no JSON line; stdout: {}", name, out));
    let got: Value = serde_json::from_str(line)
        .unwrap_or_else(|e| panic!("{} json: {} — stdout: {}", name, e, out));
    assert_eq!(got, *expected, "{} wasi-p2 scenario diverged", name);
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_rust_component_leg() {
    component_leg(
        "rust",
        "rust-component/target/wasm32-wasip2/release/wasmos-email-indexer-component.wasm",
        &scenario_input_json(),
        &expected_scenario_output(),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_python_component_leg() {
    component_leg(
        "python",
        "py-indexer.wasm",
        &scenario_input_json(),
        &expected_scenario_output(),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_js_component_leg() {
    component_leg(
        "js",
        "js-indexer.wasm",
        &scenario_input_json(),
        &expected_scenario_output(),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_go_component_leg() {
    component_leg(
        "go",
        "go-indexer.wasm",
        &scenario_input_json(),
        &expected_scenario_output(),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_c_component_leg() {
    component_leg(
        "c",
        "c-indexer.wasm",
        &scenario_input_json(),
        &expected_scenario_output(),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_java_component_leg_via_fiji() {
    if !tool_exists("wasmtime") {
        return;
    }
    let polyglot = polyglot_dir();
    let cli = polyglot.join("fiji-jvm-cli.wasm");
    let jdk = polyglot.join("fiji-jdk-images").join("hotspot");
    if !cli.exists() || !jdk.exists() {
        eprintln!("[scenario] fiji artifacts not staged; skipping");
        return;
    }
    // Recompile Indexer.java in a tempdir so it's visible on
    // Fiji's preopened /testdata.
    let tmp = TempDir::new().unwrap();
    let dest = tmp.path().join("Indexer.java");
    std::fs::copy(polyglot.join("Indexer.java"), &dest).unwrap();
    assert!(Command::new("javac")
        .arg(&dest)
        .status()
        .unwrap()
        .success());
    let out = run_stdin_tool(
        "wasmtime",
        &[
            "run",
            "-S",
            "cli-exit-with-code",
            "--dir",
            &format!("{}::/fiji-jdk", jdk.display()),
            "--dir",
            &format!("{}::/testdata", tmp.path().display()),
            "--env",
            "JAVA_HOME=/fiji-jdk",
            "--env",
            "FIJI_BOOT_CLASSPATH=/testdata",
            cli.to_str().unwrap(),
            "Indexer",
        ],
        &scenario_input_json(),
    )
    .expect("fiji run");
    let line = out
        .lines()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("java leg produced no JSON line; stdout: {}", out));
    let got: Value = serde_json::from_str(line).expect("java json");
    assert_eq!(got, expected_scenario_output(), "java scenario diverged");
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_python_subprocess_leg() {
    if !tool_exists("python3") {
        return;
    }
    let script = polyglot_dir().join("py_indexer.py");
    let out = run_stdin_tool(
        "python3",
        &["-I", script.to_str().unwrap()],
        &scenario_input_json(),
    )
    .expect("py run");
    let got: Value = serde_json::from_str(out.trim()).expect("py json");
    assert_eq!(got, expected_scenario_output(), "python subprocess diverged");
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_js_subprocess_leg() {
    if !tool_exists("node") {
        return;
    }
    let script = polyglot_dir().join("indexer.js");
    let out = run_stdin_tool("node", &[script.to_str().unwrap()], &scenario_input_json())
        .expect("node run");
    let got: Value = serde_json::from_str(out.trim()).expect("js json");
    assert_eq!(got, expected_scenario_output(), "js subprocess diverged");
}

#[tokio::test(flavor = "multi_thread")]
async fn e8_scenario_java_subprocess_leg() {
    if !tool_exists("javac") || !tool_exists("java") {
        return;
    }
    let java_src = polyglot_dir().join("Indexer.java");
    let tmp = TempDir::new().unwrap();
    let dest = tmp.path().join("Indexer.java");
    std::fs::copy(&java_src, &dest).unwrap();
    assert!(Command::new("javac").arg(&dest).status().unwrap().success());
    let mut child = Command::new("java")
        .args(["-cp", tmp.path().to_str().unwrap(), "Indexer"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(scenario_input_json().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "java exit: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    let got: Value = serde_json::from_str(text.trim()).expect("java json");
    assert_eq!(got, expected_scenario_output(), "java subprocess diverged");
}
