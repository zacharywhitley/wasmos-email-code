//! Expanded-C.3 verification — spin up a mock controld on
//! `127.0.0.1:0`, invoke `webmachine-smol-deploy` as a subprocess
//! pointing at the mock, and assert the recorded `POST
//! /v1/machines/smol` body carries the SmolDeploySpec fields we
//! supplied on the command line.
//!
//! Builds the binary via `env!("CARGO_BIN_EXE_webmachine-smol-deploy")`
//! so the test consumes the same compiled artifact `cargo install`
//! would ship.

use std::process::Command;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

struct Recording {
    captured: Arc<Mutex<Vec<Value>>>,
    response: ResponseTemplate,
}

impl Respond for Recording {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        if let Ok(body) = serde_json::from_slice::<Value>(&req.body) {
            self.captured.lock().unwrap().push(body);
        }
        self.response.clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_posts_smoldeployspec_to_controld_smol_endpoint() {
    let server = MockServer::start().await;
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    Mock::given(method("POST"))
        .and(path("/v1/machines/smol"))
        .respond_with(Recording {
            captured: captured.clone(),
            response: ResponseTemplate::new(200).set_body_json(json!({
                "id": "m_cli_test_abc",
                "state": "Starting",
                "registry_ref": "library/alpine:latest"
            })),
        })
        .mount(&server)
        .await;

    let bin = env!("CARGO_BIN_EXE_webmachine-smol-deploy");
    let output = tokio::task::spawn_blocking({
        let url = server.uri();
        move || {
            Command::new(bin)
                .args([
                    "--controld-url",
                    &url,
                    "--reference",
                    "library/alpine:latest",
                    "--cpus",
                    "2",
                    "--memory-mb",
                    "512",
                    "--arch",
                    "arm64",
                    "--name",
                    "cli-sanity",
                    "--env",
                    "FOO=bar",
                    "--env",
                    "API_KEY=x",
                ])
                .output()
        }
    })
    .await
    .expect("join")
    .expect("spawn CLI");

    assert!(
        output.status.success(),
        "CLI exited {:?}: stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    // Stdout should be the SmolMachineHandle we canned.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("m_cli_test_abc"), "stdout: {stdout}");
    assert!(stdout.contains("library/alpine:latest"), "stdout: {stdout}");

    let bodies = captured.lock().unwrap();
    assert_eq!(bodies.len(), 1, "expected 1 POST, got {}", bodies.len());
    let body = &bodies[0];
    let s = body.to_string();
    assert!(s.contains("library/alpine:latest"), "ref missing: {body}");
    assert!(s.contains("\"cpus\":2"), "cpus missing: {body}");
    assert!(s.contains("\"memory_mb\":512"), "memory_mb missing: {body}");
    assert!(s.contains("\"arch\":\"arm64\""), "arch missing: {body}");
    assert!(s.contains("cli-sanity"), "name missing: {body}");
    assert!(s.contains("\"FOO\""), "env FOO missing: {body}");
    assert!(s.contains("\"bar\""), "env value bar missing: {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_dry_run_prints_spec_without_posting() {
    let bin = env!("CARGO_BIN_EXE_webmachine-smol-deploy");
    let output = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .args([
                "--dry-run",
                "--reference",
                "library/alpine:latest",
                "--cpus",
                "1",
            ])
            .output()
    })
    .await
    .expect("join")
    .expect("spawn CLI");

    assert!(output.status.success(), "exit {:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("library/alpine:latest"), "dry-run: {stdout}");
    assert!(stdout.contains("\"cpus\": 1"), "dry-run: {stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_surfaces_controld_error_body_on_non_2xx() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/machines/smol"))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(json!({"error": "bad reference"})),
        )
        .mount(&server)
        .await;

    let bin = env!("CARGO_BIN_EXE_webmachine-smol-deploy");
    let output = tokio::task::spawn_blocking({
        let url = server.uri();
        move || {
            Command::new(bin)
                .args([
                    "--controld-url",
                    &url,
                    "--reference",
                    "library/alpine:latest",
                ])
                .output()
        }
    })
    .await
    .expect("join")
    .expect("spawn CLI");

    assert!(!output.status.success(), "expected failure");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("controld returned 400"), "stderr: {stderr}");
    assert!(stderr.contains("bad reference"), "stderr: {stderr}");
}
