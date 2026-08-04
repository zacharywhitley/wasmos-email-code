//! End-to-end: SigstoreSigner → fc-issuer → fc-verify.
//!
//! Proves that a Fulcio-attested, Rekor-anchored envelope produced
//! by `SigstoreSigner` admits under a Shape-1 trust list (verifier
//! trusts `did:key:<ephemeral pubkey>`) and that both evidence
//! entries survive the round trip.
//!
//! Uses `mockito` for Fulcio + Rekor — no real network. The library
//! is exercised through its public surface (`SigstoreSigner::new`,
//! then `fc_issuer::issue`, then `fc_verify::Verifier::verify`) so
//! the test is a genuine integration smoke test rather than a
//! whitebox on the crate internals.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_sign_sigstore::{FulcioClient, RekorClient, SigstoreSigner};
use fc_signature::{SignatureTable, EVIDENCE_KIND_REKOR, EVIDENCE_KIND_X5CHAIN};
use fc_verify::Verifier;

fn minimal_manifest(now: i64) -> Manifest {
    Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("issuer.example.com"),
        issued: now - 60,
        not_before: None,
        expires: Some(now + 3600),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
    }
}

fn pem_cert(seed: u8) -> String {
    let body = STANDARD.encode([seed; 40]);
    format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
}

#[test]
fn sigstore_signed_envelope_verifies_under_did_key_trust_list_with_full_evidence() {
    let now = 1_800_000_000i64;

    // --- Mock Fulcio ------------------------------------------------
    let mut fulcio_server = mockito::Server::new();
    let fulcio_body = serde_json::json!({
        "signedCertificateEmbeddedSct": {
            "chain": {
                "certificates": [pem_cert(0xEE), pem_cert(0x11)]
            }
        }
    });
    let _fulcio_mock = fulcio_server
        .mock("POST", "/api/v2/signingCert")
        .with_status(201)
        .with_header("content-type", "application/json")
        .with_body(fulcio_body.to_string())
        .create();

    // --- Mock Rekor -------------------------------------------------
    let mut rekor_server = mockito::Server::new();
    let rekor_uuid = "24296fb24b8ad77aabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdef";
    let rekor_body = serde_json::json!({
        rekor_uuid: {
            "logIndex": 9_999,
            "integratedTime": 1_700_000_000,
            "body": "eyJmYWtlIjoiZW50cnkifQ==",
            "verification": {
                "inclusionProof": {
                    "logIndex": 9_999,
                    "treeSize": 12_345,
                    "rootHash": "deadbeef",
                    "hashes": ["hh1", "hh2"]
                }
            }
        }
    });
    let _rekor_mock = rekor_server
        .mock("POST", "/api/v1/log/entries")
        .with_status(201)
        .with_header("content-type", "application/json")
        .with_body(rekor_body.to_string())
        .create();

    // --- Build the signer ------------------------------------------
    let manifest = minimal_manifest(now);
    let manifest_bytes = manifest.write().expect("canonical manifest");
    let signer = SigstoreSigner::new(
        FulcioClient::new(fulcio_server.url()),
        Some(RekorClient::new(rekor_server.url())),
        "fake-oidc-jwt",
        "user@example.com",
        &manifest_bytes,
    )
    .expect("bootstrap sigstore signer");

    // Sanity: the signer knows its ephemeral pubkey and cert chain.
    assert_eq!(signer.cert_chain().len(), 2);
    assert!(signer.rekor_proof().is_some());
    let ephemeral_pubkey = signer.verifying_key().to_bytes();
    let signer_principal =
        <SigstoreSigner as fc_issuer::Signer>::signer_principal(&signer);
    assert!(
        signer_principal.is_did_key(),
        "default principal should be did:key, got {signer_principal:?}"
    );

    // --- Issue the envelope ----------------------------------------
    let envelope = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)
        .expect("issue");

    // --- Verify under a Shape-1 trust list -------------------------
    let verifier = Verifier::builder()
        .trusted_signer_key(
            signer_principal.clone(),
            fc_signature::PublicKey::Ed25519(ephemeral_pubkey),
        )
        .now(now)
        .build()
        .expect("verifier builds");

    let out = verifier.verify(&envelope).expect("verify");
    assert_eq!(out.trusted_signers, vec![0], "signer principal is trusted");
    assert_eq!(
        out.verified_signatures,
        vec![0],
        "signature cryptographically verifies under the ephemeral pubkey"
    );

    // --- Confirm evidence survived the round trip ------------------
    let table = SignatureTable::parse(
        &fc_artifact::Envelope::parse(&envelope)
            .expect("parse envelope")
            .cose_sign_bytes,
    )
    .expect("parse signature table");

    let entry = &table.entries[0];
    let kinds: Vec<&str> = entry.evidence.iter().map(|e| e.kind.as_str()).collect();
    assert!(
        kinds.contains(&EVIDENCE_KIND_X5CHAIN),
        "expected x5chain in evidence, got {kinds:?}"
    );
    assert!(
        kinds.contains(&EVIDENCE_KIND_REKOR),
        "expected rekor-inclusion in evidence, got {kinds:?}"
    );

    // The x5chain evidence must decode to a CBOR array of the exact
    // two DER certs Fulcio returned — the round trip is byte-exact.
    let x5 = entry
        .evidence
        .iter()
        .find(|e| e.kind == EVIDENCE_KIND_X5CHAIN)
        .expect("x5chain present");
    let x5_val: ciborium::value::Value = ciborium::de::from_reader(x5.data.as_slice())
        .expect("decode x5chain");
    let arr = match x5_val {
        ciborium::value::Value::Array(a) => a,
        other => panic!("expected array, got {other:?}"),
    };
    assert_eq!(arr.len(), 2, "cert chain length preserved");
    // Confirm the first cert's DER matches what pem::parse would
    // have extracted from pem_cert(0xEE).
    let expected_der = pem::parse(pem_cert(0xEE).as_bytes())
        .expect("parse expected pem")
        .contents()
        .to_vec();
    match &arr[0] {
        ciborium::value::Value::Bytes(b) => assert_eq!(b, &expected_der),
        other => panic!("expected bstr, got {other:?}"),
    }

    // Rekor evidence: decode and check the log ID.
    let rekor = entry
        .evidence
        .iter()
        .find(|e| e.kind == EVIDENCE_KIND_REKOR)
        .expect("rekor-inclusion present");
    let rekor_val: ciborium::value::Value =
        ciborium::de::from_reader(rekor.data.as_slice()).expect("decode rekor");
    let map = match rekor_val {
        ciborium::value::Value::Map(m) => m,
        other => panic!("expected map, got {other:?}"),
    };
    let log_id = map
        .iter()
        .find(
            |(k, _)| matches!(k, ciborium::value::Value::Text(t) if t == "logID"),
        )
        .map(|(_, v)| v);
    assert_eq!(
        log_id,
        Some(&ciborium::value::Value::Text(rekor_uuid.to_string()))
    );
}

#[test]
fn no_rekor_client_still_produces_verifiable_envelope_with_only_x5chain() {
    // The Rekor step is optional. Without it, the signer stamps
    // only x5chain evidence and the envelope still verifies under a
    // did:key trust list.
    let now = 1_800_000_000i64;

    let mut fulcio_server = mockito::Server::new();
    let _fulcio_mock = fulcio_server
        .mock("POST", "/api/v2/signingCert")
        .with_status(201)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "signedCertificateEmbeddedSct": {
                    "chain": { "certificates": [pem_cert(0x77)] }
                }
            })
            .to_string(),
        )
        .create();

    let manifest = minimal_manifest(now);
    let manifest_bytes = manifest.write().expect("canonical manifest");
    let signer = SigstoreSigner::new(
        FulcioClient::new(fulcio_server.url()),
        None,
        "jwt",
        "user@example.com",
        &manifest_bytes,
    )
    .expect("bootstrap without rekor");

    assert!(signer.rekor_proof().is_none());

    let envelope = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)
        .expect("issue");
    let verifier = Verifier::builder()
        .trusted_signer_key(
            <SigstoreSigner as fc_issuer::Signer>::signer_principal(&signer),
            fc_signature::PublicKey::Ed25519(signer.verifying_key().to_bytes()),
        )
        .now(now)
        .build()
        .expect("verifier builds");
    let out = verifier.verify(&envelope).expect("verify");
    assert_eq!(out.verified_signatures, vec![0]);

    let table = SignatureTable::parse(
        &fc_artifact::Envelope::parse(&envelope)
            .expect("parse")
            .cose_sign_bytes,
    )
    .expect("parse table");
    let kinds: Vec<&str> = table.entries[0]
        .evidence
        .iter()
        .map(|e| e.kind.as_str())
        .collect();
    assert!(kinds.contains(&EVIDENCE_KIND_X5CHAIN));
    assert!(!kinds.contains(&EVIDENCE_KIND_REKOR));
}
