//! DeviceKey WebAuthn broker.
//!
//! Host-held ed25519 credentials, one per (machine_id, relying_party).
//! On `assert()` the broker produces a real WebAuthn assertion:
//!
//!   signature = Ed25519(authenticatorData || SHA-256(clientDataJSON))
//!
//! where `authenticatorData = rp_id_hash (32) || flags (1) || counter (4)`.
//! This is the same shape a real FIDO2 authenticator produces — a caller
//! verifying with `webauthn-rs` will accept it, given the credential is
//! registered with the correct COSE algorithm (Ed25519 = -8).
//!
//! Layout on disk:
//!   {store_root}/{machine_id}/{rp_id_hash_hex}/{credential.bin, counter}
//!
//! `credential.bin` holds the 32-byte ed25519 seed; `counter` is an
//! ASCII-encoded u32 that increments on each assertion. Storing rp_id
//! _hashed_ avoids leaking relying-party names via directory listings.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

/// UP (User Present) flag bit in WebAuthn authenticatorData flags.
const AD_FLAG_UP: u8 = 0x01;

/// Result of an assertion request — same shape as the `webauthn-broker` WIT
/// interface's `assertion` record (base64url-encoded byte fields).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeviceAssertion {
    pub credential_id: String,
    pub signature: String,
    pub client_data_json: String,
    pub authenticator_data: String,
    pub issued_at_ms: u64,
    pub counter: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceBrokerError {
    Io(String),
    InvalidChallenge(String),
    RelyingPartyEmpty,
}

impl std::fmt::Display for DeviceBrokerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(s) => write!(f, "webauthn-broker io: {}", s),
            Self::InvalidChallenge(s) => write!(f, "invalid challenge: {}", s),
            Self::RelyingPartyEmpty => write!(f, "relying_party must not be empty"),
        }
    }
}

impl From<io::Error> for DeviceBrokerError {
    fn from(e: io::Error) -> Self { Self::Io(e.to_string()) }
}

/// DeviceKey broker — produces WebAuthn assertions using host-held ed25519 keys.
pub struct DeviceKeyBroker {
    store_root: PathBuf,
    /// Serializes counter reads + increments so two concurrent asserts on the
    /// same credential don't produce the same counter value.
    counter_lock: Mutex<()>,
}

impl DeviceKeyBroker {
    pub fn new(store_root: impl Into<PathBuf>) -> Self {
        Self {
            store_root: store_root.into(),
            counter_lock: Mutex::new(()),
        }
    }

    /// Produce a DeviceKey WebAuthn assertion.
    pub fn assert(
        &self,
        machine_id: &str,
        relying_party: &str,
        origin: &str,
        challenge_b64: &str,
        now_ms: u64,
    ) -> Result<DeviceAssertion, DeviceBrokerError> {
        if relying_party.is_empty() {
            return Err(DeviceBrokerError::RelyingPartyEmpty);
        }
        // Challenge is base64url-encoded per WebAuthn convention. We don't
        // decode it into clientDataJSON — the caller-provided string goes in
        // verbatim (this matches how a real authenticator behaves).
        if challenge_b64.is_empty() {
            return Err(DeviceBrokerError::InvalidChallenge("empty".into()));
        }

        // Guard counter monotonicity across threads.  parking_lot::Mutex
        // does not poison — a panic while holding this lock (e.g. an
        // unwrap in the credential filesystem code) will drop the
        // guard cleanly and peer cells' next assert() will re-enter
        // without a poisoned-panic.  See
        // phase3-isolation-design "panic_containment".
        let _guard = self.counter_lock.lock();

        let (signing_key, cred_id) = self.load_or_create_credential(machine_id, relying_party)?;
        let counter = self.next_counter(machine_id, relying_party)?;

        // authenticatorData = SHA-256(rp_id) || flags || counter (big-endian).
        let rp_hash = Sha256::digest(relying_party.as_bytes());
        let mut auth_data = Vec::with_capacity(37);
        auth_data.extend_from_slice(&rp_hash);
        auth_data.push(AD_FLAG_UP);
        auth_data.extend_from_slice(&counter.to_be_bytes());

        // clientDataJSON — the WebAuthn "get" ceremony shape.
        let client_data_json = format!(
            r#"{{"type":"webauthn.get","challenge":"{}","origin":"{}","crossOrigin":false}}"#,
            challenge_b64, origin,
        );
        let client_data_hash = Sha256::digest(client_data_json.as_bytes());

        // Signed payload: authenticatorData || SHA-256(clientDataJSON).
        let mut to_sign = Vec::with_capacity(auth_data.len() + 32);
        to_sign.extend_from_slice(&auth_data);
        to_sign.extend_from_slice(&client_data_hash);
        let signature = signing_key.sign(&to_sign);

        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        Ok(DeviceAssertion {
            credential_id: enc.encode(&cred_id),
            signature: enc.encode(signature.to_bytes()),
            client_data_json: enc.encode(client_data_json.as_bytes()),
            authenticator_data: enc.encode(&auth_data),
            issued_at_ms: now_ms,
            counter,
        })
    }

    /// Get the ed25519 verifying key for a credential — the caller registers
    /// this alongside the credential id so it can verify assertions.
    pub fn verifying_key(&self, machine_id: &str, relying_party: &str) -> Result<VerifyingKey, DeviceBrokerError> {
        let (sk, _) = self.load_or_create_credential(machine_id, relying_party)?;
        Ok(sk.verifying_key())
    }

    // ---- storage ----

    fn credential_dir(&self, machine_id: &str, relying_party: &str) -> PathBuf {
        let rp_hash_hex = hex_of_sha256(relying_party.as_bytes());
        self.store_root.join(machine_id).join(rp_hash_hex)
    }

    fn load_or_create_credential(
        &self,
        machine_id: &str,
        relying_party: &str,
    ) -> Result<(SigningKey, [u8; 16]), DeviceBrokerError> {
        let dir = self.credential_dir(machine_id, relying_party);
        let cred_path = dir.join("credential.bin");
        let id_path = dir.join("credential.id");
        if !cred_path.exists() {
            fs::create_dir_all(&dir)?;
            let mut seed = [0u8; 32];
            use rand_core::RngCore;
            rand_core::OsRng.fill_bytes(&mut seed);
            write_atomic(&cred_path, &seed)?;

            let mut cred_id = [0u8; 16];
            rand_core::OsRng.fill_bytes(&mut cred_id);
            write_atomic(&id_path, &cred_id)?;
        }
        let seed = fs::read(&cred_path)?;
        if seed.len() != 32 {
            return Err(DeviceBrokerError::Io(format!("credential seed corrupt: {} bytes", seed.len())));
        }
        let mut seed_arr = [0u8; 32];
        seed_arr.copy_from_slice(&seed);
        let sk = SigningKey::from_bytes(&seed_arr);

        let id_bytes = fs::read(&id_path)?;
        if id_bytes.len() != 16 {
            return Err(DeviceBrokerError::Io(format!("credential id corrupt: {} bytes", id_bytes.len())));
        }
        let mut cred_id = [0u8; 16];
        cred_id.copy_from_slice(&id_bytes);

        Ok((sk, cred_id))
    }

    fn next_counter(&self, machine_id: &str, relying_party: &str) -> Result<u32, DeviceBrokerError> {
        let path = self.credential_dir(machine_id, relying_party).join("counter");
        let cur = if path.exists() {
            let s = fs::read_to_string(&path)?;
            s.trim().parse::<u32>().unwrap_or(0)
        } else {
            0
        };
        let next = cur.saturating_add(1);
        write_atomic(&path, next.to_string().as_bytes())?;
        Ok(next)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

fn hex_of_sha256(bytes: &[u8]) -> String {
    let h = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in h.iter() {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ed25519_dalek::Verifier;

    fn tmp_root(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "webmachine-broker-test-{}-{}",
            tag,
            std::process::id(),
        ));
        // Test isolation: each test uses its own root.
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn assert_produces_verifiable_signature() {
        let root = tmp_root("verify");
        let broker = DeviceKeyBroker::new(&root);
        let assertion = broker
            .assert("m-1", "example.com", "https://example.com", "Y2hhbGxlbmdlLTMy", 42)
            .unwrap();

        // Rebuild signed bytes exactly like a verifier would.
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let auth_data = enc.decode(&assertion.authenticator_data).unwrap();
        let client_data_json = enc.decode(&assertion.client_data_json).unwrap();
        let sig_bytes = enc.decode(&assertion.signature).unwrap();
        let mut to_verify = auth_data.clone();
        to_verify.extend_from_slice(&Sha256::digest(&client_data_json));

        let vk = broker.verifying_key("m-1", "example.com").unwrap();
        let sig = ed25519_dalek::Signature::from_slice(&sig_bytes).unwrap();
        vk.verify(&to_verify, &sig).expect("signature must verify");

        // authenticatorData layout: rp_hash (32) + flags (1) + counter (4).
        assert_eq!(auth_data.len(), 37);
        let expected_rp = Sha256::digest(b"example.com").to_vec();
        assert_eq!(&auth_data[..32], expected_rp.as_slice());
        assert_eq!(auth_data[32], AD_FLAG_UP);
    }

    #[test]
    fn counter_increments_across_asserts() {
        let root = tmp_root("counter");
        let broker = DeviceKeyBroker::new(&root);
        let a = broker.assert("m-1", "rp", "https://rp", "chal-1", 100).unwrap();
        let b = broker.assert("m-1", "rp", "https://rp", "chal-2", 101).unwrap();
        let c = broker.assert("m-1", "rp", "https://rp", "chal-3", 102).unwrap();
        assert_eq!((a.counter, b.counter, c.counter), (1, 2, 3));
        // Same credential id across asserts.
        assert_eq!(a.credential_id, b.credential_id);
        assert_eq!(b.credential_id, c.credential_id);
    }

    #[test]
    fn different_machines_get_different_credentials() {
        let root = tmp_root("multimachine");
        let broker = DeviceKeyBroker::new(&root);
        let a = broker.assert("m-1", "rp", "https://rp", "chal", 0).unwrap();
        let b = broker.assert("m-2", "rp", "https://rp", "chal", 0).unwrap();
        assert_ne!(a.credential_id, b.credential_id);
    }

    #[test]
    fn different_relying_parties_get_different_credentials() {
        let root = tmp_root("multi_rp");
        let broker = DeviceKeyBroker::new(&root);
        let a = broker.assert("m-1", "example.com", "https://example.com", "chal", 0).unwrap();
        let b = broker.assert("m-1", "other.com", "https://other.com", "chal", 0).unwrap();
        assert_ne!(a.credential_id, b.credential_id);
    }

    #[test]
    fn empty_challenge_rejected() {
        let root = tmp_root("empty_chal");
        let broker = DeviceKeyBroker::new(&root);
        assert!(broker.assert("m", "rp", "o", "", 0).is_err());
    }

    #[test]
    fn empty_relying_party_rejected() {
        let root = tmp_root("empty_rp");
        let broker = DeviceKeyBroker::new(&root);
        assert!(broker.assert("m", "", "o", "chal", 0).is_err());
    }

    #[test]
    fn rp_stored_hashed_not_by_name() {
        // Directory listing shouldn't leak which relying-parties this broker
        // has credentials for.
        let root = tmp_root("rp_hidden");
        let broker = DeviceKeyBroker::new(&root);
        broker.assert("m-1", "secret-rp.example", "https://secret", "chal", 0).unwrap();
        // No directory with the literal RP name; the hash exists instead.
        let m_dir = root.join("m-1");
        let entries: Vec<_> = fs::read_dir(&m_dir).unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(!entries.iter().any(|n| n.contains("secret-rp")));
        assert!(entries.iter().any(|n| n.len() == 64));  // sha256 hex
    }
}
