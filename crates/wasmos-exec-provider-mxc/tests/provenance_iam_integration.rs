//! I-integration — real-key BuildProvenance round-trip through a
//! mock TegmentumIAM key-publish endpoint.
//!
//! Simulates the production flow:
//!
//! 1. Worker holds an ed25519 signing key (would come from
//!    identity-wasm's attestation-time key provisioning).
//! 2. Worker signs a `BuildProvenance` record at build completion.
//! 3. Consumer fetches the worker's public key from a TegmentumIAM
//!    endpoint (`GET /iam/v1/keys/<worker-id>`) — mocked via
//!    wiremock here.
//! 4. Consumer verifies the signature against the fetched key.
//!
//! Fully offline — reqwest talks to the wiremock localhost endpoint,
//! no real IAM required.

use std::sync::Arc;

use base64::Engine;
use ed25519_dalek::SigningKey;
use serde_json::json;
use wasmos_exec_provider_mxc::provenance::{BuildProvenance, SignedProvenance};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn mk_key() -> SigningKey {
    use rand_core::OsRng;
    SigningKey::generate(&mut OsRng)
}

fn mk_provenance(worker_id: &str) -> BuildProvenance {
    BuildProvenance {
        job_id: "job-xyz".into(),
        source_digest: "sha256:1111".into(),
        dependency_digest: "sha256:2222".into(),
        toolchain_digest: "sha256:3333".into(),
        policy_digest: "sha256:4444".into(),
        worker_id: worker_id.into(),
        provider_id: "mxc-bubblewrap".into(),
        output_digests: vec![("release/myapp".into(), "sha256:5555".into())],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_provenance_verifies_against_iam_published_key() {
    let server = MockServer::start().await;
    let worker_id = "worker-cafe";
    let signing_key = Arc::new(mk_key());
    let public_b64 = B64.encode(signing_key.verifying_key().as_bytes());

    // Mock the TegmentumIAM key-publish endpoint. Returns the
    // worker's base64 public key — same shape SignedProvenance uses.
    Mock::given(method("GET"))
        .and(path(format!("/iam/v1/keys/{worker_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "worker_id": worker_id,
            "algorithm": "ed25519",
            "public_key": public_b64.clone(),
        })))
        .mount(&server)
        .await;

    // Worker-side: sign the provenance.
    let provenance = mk_provenance(worker_id);
    let signed = provenance.sign(&signing_key);
    assert!(signed.verify().is_ok(), "self-contained verify");

    // Consumer-side: fetch the public key over HTTP, verify.
    let url = format!("{}/iam/v1/keys/{}", server.uri(), worker_id);
    let fetched: serde_json::Value = reqwest::get(&url)
        .await
        .expect("fetch key")
        .json()
        .await
        .expect("parse key json");
    let fetched_pub_b64 = fetched["public_key"].as_str().unwrap();
    let fetched_pub_bytes = B64.decode(fetched_pub_b64).unwrap();
    assert_eq!(fetched_pub_bytes.len(), 32);
    let arr: [u8; 32] = fetched_pub_bytes.try_into().unwrap();
    let fetched_pk = ed25519_dalek::VerifyingKey::from_bytes(&arr).unwrap();

    signed
        .verify_with_key(&fetched_pk)
        .expect("verify against IAM-published key");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_provenance_with_wrong_iam_key_fails_verify() {
    let server = MockServer::start().await;
    let worker_id = "worker-dead";
    let real_key = mk_key();
    let impostor_key = mk_key();

    // IAM accidentally returns the IMPOSTOR's public key, not the
    // real worker's.
    Mock::given(method("GET"))
        .and(path(format!("/iam/v1/keys/{worker_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "worker_id": worker_id,
            "algorithm": "ed25519",
            "public_key": B64.encode(impostor_key.verifying_key().as_bytes()),
        })))
        .mount(&server)
        .await;

    let signed = mk_provenance(worker_id).sign(&real_key);
    let fetched_pub = reqwest::get(format!("{}/iam/v1/keys/{}", server.uri(), worker_id))
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let bytes = B64
        .decode(fetched_pub["public_key"].as_str().unwrap())
        .unwrap();
    let arr: [u8; 32] = bytes.try_into().unwrap();
    let wrong_pk = ed25519_dalek::VerifyingKey::from_bytes(&arr).unwrap();

    let err = signed.verify_with_key(&wrong_pk).unwrap_err();
    assert!(format!("{err}").contains("verification failed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_provenance_survives_json_transport() {
    let signing_key = mk_key();
    let signed = mk_provenance("worker-json").sign(&signing_key);
    let wire = serde_json::to_string(&signed).unwrap();
    let back: SignedProvenance = serde_json::from_str(&wire).unwrap();
    back.verify().expect("verify after JSON round-trip");
}
