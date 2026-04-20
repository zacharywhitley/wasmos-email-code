//! R6.1 — Ed25519 signing and verification for snapshot aliases.
//!
//! Provides:
//! - Key generation and local keyring storage
//! - Signing of publish bindings (name + identity_digest + source)
//! - Verification of alias signatures
//!
//! Key format on disk:
//!   ~/.wasmmachine/keys/<signer-id>/
//!     secret.key   — 64-byte Ed25519 expanded secret key (hex)
//!     public.key   — 32-byte Ed25519 public key (hex)

use ed25519_dalek::{SigningKey, VerifyingKey, Signer, Verifier, Signature};

/// Local keyring — stores Ed25519 keypairs on disk.
pub struct Keyring {
    root: std::path::PathBuf,
}

impl Keyring {
    /// Open or create the keyring directory.
    pub fn open() -> Self {
        let root = keyring_root();
        let _ = std::fs::create_dir_all(&root);
        Self { root }
    }

    /// Generate a new keypair for the given signer ID.
    /// Returns the hex-encoded public key.
    pub fn generate(&self, signer_id: &str) -> Result<String, String> {
        let dir = self.root.join(signer_id);
        if dir.exists() {
            return Err(format!("key already exists for '{}'", signer_id));
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("create key dir: {}", e))?;

        let mut csprng = rand_core::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        // Write secret key (signing key bytes).
        let secret_hex = hex::encode(signing_key.to_bytes());
        std::fs::write(dir.join("secret.key"), &secret_hex)
            .map_err(|e| format!("write secret key: {}", e))?;

        // Write public key.
        let public_hex = hex::encode(verifying_key.to_bytes());
        std::fs::write(dir.join("public.key"), &public_hex)
            .map_err(|e| format!("write public key: {}", e))?;

        Ok(public_hex)
    }

    /// Load the signing key for a signer ID.
    pub fn load_signing_key(&self, signer_id: &str) -> Result<SigningKey, String> {
        let dir = self.root.join(signer_id);
        let secret_hex = std::fs::read_to_string(dir.join("secret.key"))
            .map_err(|e| format!("read secret key for '{}': {}", signer_id, e))?;
        let secret_bytes = hex::decode(secret_hex.trim())
            .map_err(|e| format!("decode secret key: {}", e))?;
        let bytes: [u8; 32] = secret_bytes.try_into()
            .map_err(|_| "secret key must be 32 bytes".to_string())?;
        Ok(SigningKey::from_bytes(&bytes))
    }

    /// Load a public verifying key for a signer ID.
    pub fn load_verifying_key(&self, signer_id: &str) -> Result<VerifyingKey, String> {
        let dir = self.root.join(signer_id);
        let public_hex = std::fs::read_to_string(dir.join("public.key"))
            .map_err(|e| format!("read public key for '{}': {}", signer_id, e))?;
        let public_bytes = hex::decode(public_hex.trim())
            .map_err(|e| format!("decode public key: {}", e))?;
        let bytes: [u8; 32] = public_bytes.try_into()
            .map_err(|_| "public key must be 32 bytes".to_string())?;
        VerifyingKey::from_bytes(&bytes)
            .map_err(|e| format!("invalid public key: {}", e))
    }

    /// List all signer IDs in the keyring.
    pub fn list(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                if entry.path().join("public.key").exists() {
                    if let Some(name) = entry.file_name().to_str() {
                        ids.push(name.to_string());
                    }
                }
            }
        }
        ids.sort();
        ids
    }
}

/// Default keyring location.
fn keyring_root() -> std::path::PathBuf {
    std::env::var("V86_KEYRING_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            // Use WASI-friendly path
            std::path::PathBuf::from("/tmp/.wasmmachine/keys")
        })
}

/// Sign a publish binding: hash(name || identity_digest || source).
/// Returns hex-encoded signature.
pub fn sign_publish(
    signing_key: &SigningKey,
    name: &str,
    identity_digest: &str,
    source: &str,
) -> String {
    let message = publish_message(name, identity_digest, source);
    let signature = signing_key.sign(message.as_bytes());
    hex::encode(signature.to_bytes())
}

/// Verify a publish binding signature.
pub fn verify_publish(
    verifying_key: &VerifyingKey,
    name: &str,
    identity_digest: &str,
    source: &str,
    signature_hex: &str,
) -> Result<bool, String> {
    let message = publish_message(name, identity_digest, source);
    let sig_bytes = hex::decode(signature_hex)
        .map_err(|e| format!("decode signature: {}", e))?;
    let sig_array: [u8; 64] = sig_bytes.try_into()
        .map_err(|_| "signature must be 64 bytes".to_string())?;
    let signature = Signature::from_bytes(&sig_array);
    Ok(verifying_key.verify(message.as_bytes(), &signature).is_ok())
}

/// Canonical message for signing: deterministic JSON.
fn publish_message(name: &str, identity_digest: &str, source: &str) -> String {
    format!(
        "{{\"identity_digest\":\"{}\",\"name\":\"{}\",\"source\":\"{}\"}}",
        identity_digest, name, source,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_roundtrip() {
        let mut csprng = rand_core::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        let sig = sign_publish(&signing_key, "test-env", "blake3:abc123", "/path/to/snap");
        let valid = verify_publish(
            &verifying_key, "test-env", "blake3:abc123", "/path/to/snap", &sig,
        ).unwrap();
        assert!(valid, "signature should verify");
    }

    #[test]
    fn tampered_name_rejects() {
        let mut csprng = rand_core::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        let sig = sign_publish(&signing_key, "original", "blake3:abc", "/snap");
        let valid = verify_publish(
            &verifying_key, "tampered", "blake3:abc", "/snap", &sig,
        ).unwrap();
        assert!(!valid, "tampered name should reject");
    }

    #[test]
    fn tampered_digest_rejects() {
        let mut csprng = rand_core::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        let sig = sign_publish(&signing_key, "env", "blake3:original", "/snap");
        let valid = verify_publish(
            &verifying_key, "env", "blake3:tampered", "/snap", &sig,
        ).unwrap();
        assert!(!valid, "tampered digest should reject");
    }

    #[test]
    fn tampered_source_rejects() {
        let mut csprng = rand_core::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        let sig = sign_publish(&signing_key, "env", "blake3:abc", "/original");
        let valid = verify_publish(
            &verifying_key, "env", "blake3:abc", "/tampered", &sig,
        ).unwrap();
        assert!(!valid, "tampered source should reject");
    }

    #[test]
    fn wrong_key_rejects() {
        let mut csprng = rand_core::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let wrong_key = SigningKey::generate(&mut csprng);
        let wrong_verifying = wrong_key.verifying_key();

        let sig = sign_publish(&signing_key, "env", "blake3:abc", "/snap");
        let valid = verify_publish(
            &wrong_verifying, "env", "blake3:abc", "/snap", &sig,
        ).unwrap();
        assert!(!valid, "wrong key should reject");
    }

    #[test]
    fn keyring_generate_and_load() {
        let tmp = std::env::temp_dir().join("v86-test-keyring");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let keyring = Keyring { root: tmp.clone() };
        let pubkey = keyring.generate("test-signer").unwrap();
        assert!(!pubkey.is_empty());

        // Load and verify roundtrip.
        let sk = keyring.load_signing_key("test-signer").unwrap();
        let vk = keyring.load_verifying_key("test-signer").unwrap();
        assert_eq!(hex::encode(vk.to_bytes()), pubkey);

        let sig = sign_publish(&sk, "env", "blake3:x", "/path");
        assert!(verify_publish(&vk, "env", "blake3:x", "/path", &sig).unwrap());

        // List
        let ids = keyring.list();
        assert_eq!(ids, vec!["test-signer"]);

        // Cleanup
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
