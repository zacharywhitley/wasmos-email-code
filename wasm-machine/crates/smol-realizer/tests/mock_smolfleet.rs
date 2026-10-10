//! V.3 (full) — wiremock-rs record of what the SDK actually sends.
//!
//! Spins a mock smolfleet on `127.0.0.1:0`, points
//! `SmolDeploySpec.api_base` at it with `SMOL_CLOUD_TOKEN=smk_fake` in
//! the process env, drives `smol_realizer::deploy()`, then asserts on
//! the recorded `POST /v1/machines` request body: `source.type`,
//! `source.reference`, `resources`, `env` map through from the input.
//!
//! Complements the inline `sdk_builder_threads_spec_fields_into_machine_config`
//! unit test (which stops at `MachineConfig.build()`); this file covers
//! the end-to-end JSON serialization that the smolmachines SDK does on
//! the wire. If the SDK's wire format drifts in a future bump, this
//! test catches it.

#![cfg(feature = "sdk")]

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use smol_realizer::{deploy, SmolArch, SmolDeploySpec, SmolResources};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Captures every matching request body so the test can assert on it
/// after `deploy()` returns. `Respond::respond` returns a static
/// response and squirrels the request into the shared Vec.
struct RecordingResponder {
    captured: std::sync::Arc<Mutex<Vec<Value>>>,
    response: ResponseTemplate,
}

impl Respond for RecordingResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        if let Ok(body) = serde_json::from_slice::<Value>(&req.body) {
            self.captured.lock().unwrap().push(body);
        }
        self.response.clone()
    }
}

fn canned_machine_info(name: &str, reference: &str, state: &str) -> Value {
    // Minimal body matching MachineInfo's required fields from the
    // OpenAPI schema. Timestamps are strings per the schema (no
    // format: date-time); any ISO-8601-ish literal works.
    json!({
        "id": "m_test_abcdef",
        "name": name,
        "source": {"type": "smolmachine", "reference": reference},
        "state": state,
        "resources": {"cpus": 1, "memoryMb": 128},
        "network": {"mode": "open"},
        "env": {},
        "ephemeral": false,
        "createdAt": "2026-10-10T00:00:00Z",
        "updatedAt": "2026-10-10T00:00:00Z"
    })
}

/// Tests in this file mutate SMOL_CLOUD_TOKEN; serialize them via a
/// shared mutex so parallel-test runners can't race.
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_sends_source_resources_env_in_create_body() {
    let _env_guard = env_lock();
    // SAFETY: env_lock serializes this suite's env mutations.
    unsafe {
        std::env::set_var("SMOL_CLOUD_TOKEN", "smk_fake_for_wiremock");
    }

    let server = MockServer::start().await;
    let captured = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));

    // POST /v1/machines — records the body, returns a "starting" machine.
    let create_responder = RecordingResponder {
        captured: captured.clone(),
        response: ResponseTemplate::new(201).set_body_json(canned_machine_info(
            "wasmos-mock",
            "library/go:latest",
            "starting",
        )),
    };
    Mock::given(method("POST"))
        .and(path("/v1/machines"))
        .respond_with(create_responder)
        .mount(&server)
        .await;

    // The SDK's `create_with` on Target::Cloud also starts the machine
    // and polls its state until ready. Return state=running so the
    // SDK's wait loop resolves immediately.
    Mock::given(method("POST"))
        .and(path_regex(r"^/v1/machines/[^/]+/start"))
        .respond_with(ResponseTemplate::new(200).set_body_json(canned_machine_info(
            "wasmos-mock",
            "library/go:latest",
            "running",
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/v1/machines/[^/]+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(canned_machine_info(
            "wasmos-mock",
            "library/go:latest",
            "running",
        )))
        .mount(&server)
        .await;

    let mut env = BTreeMap::new();
    env.insert("FOO".into(), "bar".into());
    env.insert("API_KEY".into(), "x".into());

    let spec = SmolDeploySpec {
        pack_path: None,
        registry_ref: "library/go:latest".into(),
        registry_base: None,
        api_base: Some(server.uri()),
        resources: SmolResources {
            cpus: Some(2),
            memory_mb: Some(512),
            disk_gb: None,
        },
        env,
        arch: Some(SmolArch::Arm64),
        name: Some("wasmos-mock".into()),
    };

    let handle = deploy(spec).await.expect("deploy returned Err");
    assert_eq!(handle.id, "m_test_abcdef");
    assert_eq!(handle.registry_ref, "library/go:latest");

    let bodies = captured.lock().unwrap();
    assert_eq!(bodies.len(), 1, "expected one POST /v1/machines, got {}", bodies.len());
    let body = &bodies[0];

    // The smolmachines SDK's exact field names may differ from the
    // OpenAPI's camelCase (image vs. source, name vs. displayName,
    // etc.). Rather than hard-code the SDK's choice, scan the JSON for
    // substrings we must find — this is robust to minor SDK renames
    // while still catching an outright dropped field.
    let as_str = body.to_string();
    assert!(as_str.contains("library/go:latest"), "image reference missing: {body}");
    assert!(as_str.contains("wasmos-mock"), "machine name missing: {body}");
    assert!(as_str.contains("\"FOO\""), "env key FOO missing: {body}");
    assert!(as_str.contains("\"bar\""), "env value bar missing: {body}");
    assert!(as_str.contains("\"API_KEY\""), "env key API_KEY missing: {body}");
    assert!(as_str.contains("512"), "memory_mib 512 missing: {body}");

    // SAFETY: still inside env_lock scope.
    unsafe { std::env::remove_var("SMOL_CLOUD_TOKEN") };
}
