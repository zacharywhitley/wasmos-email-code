//! Integration-level coverage for `DeviceKeyBroker`. Sits on top of the
//! `#[cfg(test)]` unit tests inside `webauthn_broker.rs`; adds:
//!
//! * a deterministic sign/verify round trip against WebAuthn's assertion
//!   payload shape,
//! * cross-process counter durability (drop → re-open on the same tempdir),
//! * per-machine and per-RP isolation,
//! * a rp-name-leak regression: directory entries must be lowercase sha256 hex
//!   of the RP name, never the RP name itself,
//! * empty-input rejection asserts nothing is written to disk before the
//!   validation branch fires (defense against a future refactor that moves
//!   directory creation ahead of input validation).

use base64::Engine as _;
use ed25519_dalek::Verifier as _;
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use webmachine_controld::webauthn_broker::{DeviceBrokerError, DeviceKeyBroker};

/// WebAuthn `authenticatorData` layout: rp_id_hash (32) || flags (1) || counter (4).
const AD_FLAG_UP: u8 = 0x01;

#[test]
fn device_broker_assertion_verifies_end_to_end() {
    let dir = tempdir().unwrap();
    let broker = DeviceKeyBroker::new(dir.path());
    let assertion = broker
        .assert(
            "m-1",
            "example.com",
            "https://example.com",
            "Y2hhbGxlbmdlLTMy",
            42,
        )
        .unwrap();

    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let auth_data = enc.decode(&assertion.authenticator_data).unwrap();
    let client_data_json = enc.decode(&assertion.client_data_json).unwrap();
    let sig_bytes = enc.decode(&assertion.signature).unwrap();

    // Rebuild the signed payload the way a real verifier would.
    let mut to_verify = auth_data.clone();
    to_verify.extend_from_slice(&Sha256::digest(&client_data_json));
    let vk = broker.verifying_key("m-1", "example.com").unwrap();
    let sig = ed25519_dalek::Signature::from_slice(&sig_bytes).unwrap();
    vk.verify(&to_verify, &sig)
        .expect("assertion signature must verify");

    // authenticatorData shape.
    assert_eq!(auth_data.len(), 37);
    let expected_rp = Sha256::digest(b"example.com");
    assert_eq!(&auth_data[..32], expected_rp.as_slice());
    assert_eq!(auth_data[32], AD_FLAG_UP);
    let counter = u32::from_be_bytes(auth_data[33..37].try_into().unwrap());
    assert_eq!(counter, 1);
    assert_eq!(assertion.counter, 1);

    // clientDataJSON shape — the "webauthn.get" ceremony format.
    assert_eq!(
        std::str::from_utf8(&client_data_json).unwrap(),
        r#"{"type":"webauthn.get","challenge":"Y2hhbGxlbmdlLTMy","origin":"https://example.com","crossOrigin":false}"#,
    );
    assert_eq!(assertion.issued_at_ms, 42);
}

#[test]
fn device_broker_counter_monotonic_across_calls_and_process_restarts() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_path_buf();

    let credential_id_before_reopen;
    {
        let broker = DeviceKeyBroker::new(&path);
        let a = broker.assert("m-1", "rp", "https://rp", "chal-1", 100).unwrap();
        let b = broker.assert("m-1", "rp", "https://rp", "chal-2", 101).unwrap();
        let c = broker.assert("m-1", "rp", "https://rp", "chal-3", 102).unwrap();
        assert_eq!((a.counter, b.counter, c.counter), (1, 2, 3));
        credential_id_before_reopen = c.credential_id;
    } // drop broker

    // Simulate a controld restart on the same on-disk state.
    let broker = DeviceKeyBroker::new(&path);
    let d = broker.assert("m-1", "rp", "https://rp", "chal-4", 103).unwrap();
    assert_eq!(d.counter, 4, "counter must persist across broker reopens");
    // Credential id survives too (same credential.id file re-read).
    assert_eq!(d.credential_id, credential_id_before_reopen);
}

#[test]
fn device_broker_per_machine_isolation() {
    let dir = tempdir().unwrap();
    let broker = DeviceKeyBroker::new(dir.path());
    let a = broker.assert("m-1", "rp", "https://rp", "chal", 0).unwrap();
    let b = broker.assert("m-2", "rp", "https://rp", "chal", 0).unwrap();

    assert_ne!(a.credential_id, b.credential_id);
    let vk_a = broker.verifying_key("m-1", "rp").unwrap();
    let vk_b = broker.verifying_key("m-2", "rp").unwrap();
    assert_ne!(vk_a.to_bytes(), vk_b.to_bytes());

    // Counters are independent (each starts at 1).
    assert_eq!(a.counter, 1);
    assert_eq!(b.counter, 1);

    // Directories are siblings.
    let root = dir.path();
    assert!(root.join("m-1").is_dir());
    assert!(root.join("m-2").is_dir());
}

#[test]
fn device_broker_per_rp_isolation_via_hashed_dirnames() {
    let dir = tempdir().unwrap();
    let broker = DeviceKeyBroker::new(dir.path());
    let a = broker
        .assert("m-1", "secret-rp.example", "https://secret", "chal", 0)
        .unwrap();
    let b = broker
        .assert("m-1", "other.example", "https://other", "chal", 0)
        .unwrap();

    // Different RP → different key material.
    assert_ne!(a.credential_id, b.credential_id);
    let vk_a = broker.verifying_key("m-1", "secret-rp.example").unwrap();
    let vk_b = broker.verifying_key("m-1", "other.example").unwrap();
    assert_ne!(vk_a.to_bytes(), vk_b.to_bytes());

    // Directory listing must not leak the plaintext RP name — every entry is
    // a 64-char lowercase hex sha256(rp).
    let m1_dir = dir.path().join("m-1");
    let entries: Vec<String> = std::fs::read_dir(&m1_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries.len(), 2, "one dir per RP");
    for name in &entries {
        assert_eq!(name.len(), 64, "entry {} is not sha256 hex length", name);
        assert!(
            name.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "entry {} not lowercase hex",
            name,
        );
        assert!(!name.contains("secret-rp"));
        assert!(!name.contains("other.example"));
    }
}

#[test]
fn device_broker_empty_rp_and_empty_challenge_rejected_without_disk_writes() {
    let dir = tempdir().unwrap();
    let broker = DeviceKeyBroker::new(dir.path());

    let e1 = broker.assert("m", "", "o", "chal", 0).unwrap_err();
    assert_eq!(e1, DeviceBrokerError::RelyingPartyEmpty);

    let e2 = broker.assert("m", "rp", "o", "", 0).unwrap_err();
    assert!(matches!(e2, DeviceBrokerError::InvalidChallenge(_)));

    // Neither rejection should have created any per-machine directory. This
    // guards against a future regression where directory creation moves ahead
    // of input validation and leaks state for unauthenticated callers.
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        leftovers.is_empty(),
        "no disk state expected, found {:?}",
        leftovers,
    );
}
