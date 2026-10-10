//! Shared scaffolding for controld integration tests.
//!
//! Every integration test file declares `mod common;` and pulls fixtures from
//! here. Cargo compiles this file *once per test binary* (not as its own
//! crate); `#[allow(dead_code)]` is applied because different test files use
//! different subsets and unused helpers would otherwise warn.

#![allow(dead_code)]

use std::sync::Arc;
use tokio::sync::Mutex;

use axum::Router;
use passkey_server::{now_ms, InMemorySessionBackend, PasskeyConfig, PasskeyState};
use webmachine_controld::{
    admission::AdmissionController,
    api,
    config::ControlConfig,
    placement::PlacementController,
    ControlState,
};
use webmachine_types::admission::StartRequest;
use webmachine_types::artifact::ArtifactRef;
use webmachine_types::machine::{CapabilityProfile, MachineSpec};

/// Build a `ControlState` with passkey auth enabled, plus the underlying
/// `PasskeyState` so tests can mint sessions directly.
pub fn build_control_state_with_auth(
    rp_id: &str,
    rp_origin: &str,
    session_ttl_secs: u64,
) -> (ControlState, PasskeyState) {
    let passkey_cfg =
        PasskeyConfig::new(rp_id, rp_origin, "WebMachine test", session_ttl_secs);
    let backend = Arc::new(InMemorySessionBackend::new());
    let auth = PasskeyState::build(&passkey_cfg, backend).expect("PasskeyState::build");
    let cfg = ControlConfig {
        id: "ctrl-test".into(),
        listen: "127.0.0.1:0".into(),
        data_dir: String::new(),
        exec_hosts: Vec::new(),
        passkey: Some(passkey_cfg),
    };
    let signing_key = ed25519_dalek::SigningKey::generate(&mut rand_core::OsRng);
    let state = ControlState {
        config: cfg,
        admission: Arc::new(Mutex::new(AdmissionController::new())),
        placement: Arc::new(Mutex::new(PlacementController::new())),
        signing_key: Arc::new(signing_key),
        auth: Some(auth.clone()),
    };
    (state, auth)
}

/// Build a `ControlState` in dev mode (no `PasskeyConfig`).
pub fn build_control_state_no_auth() -> ControlState {
    let cfg = ControlConfig {
        id: "ctrl-test-dev".into(),
        listen: "127.0.0.1:0".into(),
        data_dir: String::new(),
        exec_hosts: Vec::new(),
        passkey: None,
    };
    let signing_key = ed25519_dalek::SigningKey::generate(&mut rand_core::OsRng);
    ControlState {
        config: cfg,
        admission: Arc::new(Mutex::new(AdmissionController::new())),
        placement: Arc::new(Mutex::new(PlacementController::new())),
        signing_key: Arc::new(signing_key),
        auth: None,
    }
}

/// Wrap the axum router constructor so test files don't have to import
/// `api::router` directly.
pub fn mk_router(state: ControlState) -> Router {
    api::router(state)
}

/// A minimal admissible `StartRequest`. Duplicated from
/// `admission::tests::dev_spec` (see design open-questions — the unit-test
/// helper is `#[cfg(test)]`-private, and the design recommends duplication
/// over source-visibility changes).
pub fn mk_start_request() -> StartRequest {
    StartRequest {
        spec: mk_machine_spec(),
        restore_from: None,
        target: None,
    }
}

pub fn mk_machine_spec() -> MachineSpec {
    MachineSpec {
        schema_version: "1".into(),
        name: "integration-test".into(),
        machine_id: String::new(),
        capability_profile: CapabilityProfile {
            trust_mode: "strict".into(),
            filesystem: true,
            network: false,
            compute: false,
            repository: false,
            memory_bytes: 128 * 1024 * 1024,
            cpus: 1,
        },
        kernel_ref: ArtifactRef {
            digest: "blake3:kernel".into(),
            size: 4096,
            media_type: "application/x-bzimage".into(),
            sources: Vec::new(),
        },
        rootfs_ref: None,
        disk_refs: Vec::new(),
        snapshot_refs: Vec::new(),
        tool_refs: Vec::new(),
        restore_policy: None,
        vtpm_binding: None,
        network_attachments: Vec::new(),
        network_policy: None,
        policy_ref: None,
        deployment_hints: Vec::new(),
    }
}

/// Mint a session for `username` directly via `PasskeyState::mint_session`,
/// bypassing the full passkey ceremony. Returns the raw bearer token.
pub async fn mint_session_directly(auth: &PasskeyState, username: &str) -> String {
    let (sid, _p) = auth
        .mint_session(username, None, now_ms())
        .await
        .expect("mint_session");
    sid.as_str().to_string()
}

/// Mint a session whose expiry is already in the past — used to exercise
/// the `is_expired` branch in `PasskeyState::lookup_session` without sleeping.
///
/// The trick: pass `now_ms = 0` to `mint_session`. The resulting token has
/// `expires_at_ms = session_ttl_secs * 1000`, which the extractor evaluates
/// against real `now_ms()` — always vastly larger — so lookup returns None.
pub async fn mint_expired_session(auth: &PasskeyState, username: &str) -> String {
    let (sid, _p) = auth
        .mint_session(username, None, 0)
        .await
        .expect("mint_session");
    sid.as_str().to_string()
}
