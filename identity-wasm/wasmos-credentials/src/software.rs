//! Software (in-memory) credential provider.
//!
//! Answers references with scheme `memory:`. Holds signing keys per
//! credential-id inside a [`RwLock`]-protected map. Slice C shipped
//! Ed25519 only; Slice D.b adds ES256 (P-256 ECDSA + SHA-256) and
//! RS256 (RSA-PKCS#1-v1.5 + SHA-256) alongside so `wasmos-oidc` can
//! verify JWTs from real-world providers (Auth0, Google, Microsoft,
//! Okta — all RS256 by default).
//!
//! ## Public-key encoding on the returned [`PublicKey::raw`]
//!
//! - **Ed25519** — 32 bytes, the compressed Edwards y-coordinate + sign
//!   bit per RFC 8032.
//! - **ES256** — 65 bytes, SEC1 uncompressed point (`0x04 || X || Y`,
//!   32-byte X + 32-byte Y). JWK conversion splits the tail into
//!   `x` / `y` base64url fields.
//! - **RS256** — length-prefixed `n || e` pair:
//!   `| n_len:u32 BE | n_bytes | e_len:u32 BE | e_bytes |`. Verifiers
//!   reconstruct `RsaPublicKey::new(n, e)` from the same layout.
//!
//! ## Signature encoding on the returned [`Signature::raw`]
//!
//! - **Ed25519** — 64 bytes (R || S per RFC 8032).
//! - **ES256** — 64 bytes IEEE P1363 (`r || s`, not DER). This is the
//!   JWS format used on the wire for `alg: "ES256"` JWTs.
//! - **RS256** — key-size bytes (256 for a 2048-bit key), raw RSA
//!   signature (no OID envelope). This is the JWS format for
//!   `alg: "RS256"`.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use ed25519_dalek::{Signature as EdSignature, Signer, SigningKey as EdSigningKey};
use p256::ecdsa::{
    signature::Signer as _, Signature as P256Signature, SigningKey as P256SigningKey,
};
use rsa::pkcs1v15::SigningKey as RsaSigningKey;
use rsa::sha2::Sha256;
use rsa::signature::SignatureEncoding;
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use tokio::sync::RwLock;
use zeroize::Zeroizing;

use crate::{
    Attestation, CredentialCache, CredentialError, CredentialHandle, CredentialHandleInner,
    CredentialId, CredentialProvider, CredentialReference, PublicKey, Signature,
    SignatureAlgorithm,
};

/// Encode an RSA public key as `| n_len:u32 BE | n | e_len:u32 BE | e |`.
///
/// Used by both `SoftwareHandle::public_key` and `FileProvider`'s wire
/// format so a single decode helper reconstructs `RsaPublicKey`.
pub(crate) fn encode_rsa_public(key: &RsaPrivateKey) -> Bytes {
    let n = key.n().to_bytes_be();
    let e = key.e().to_bytes_be();
    let mut out = Vec::with_capacity(8 + n.len() + e.len());
    out.extend_from_slice(&(n.len() as u32).to_be_bytes());
    out.extend_from_slice(&n);
    out.extend_from_slice(&(e.len() as u32).to_be_bytes());
    out.extend_from_slice(&e);
    Bytes::from(out)
}

/// Backing key material for a single credential entry.
///
/// `SoftwareProvider` maps `CredentialId → HandleKey`; the handle
/// dispatches sign/public-key by matching on this enum. Crate-private
/// because a public shape would leak the private-key layout.
pub(crate) enum HandleKey {
    Ed25519(Zeroizing<[u8; 32]>),
    Es256(Zeroizing<[u8; 32]>),
    Rs256(Arc<RsaPrivateKey>),
}

impl HandleKey {
    fn algorithm(&self) -> SignatureAlgorithm {
        match self {
            HandleKey::Ed25519(_) => SignatureAlgorithm::Ed25519,
            HandleKey::Es256(_) => SignatureAlgorithm::Es256,
            HandleKey::Rs256(_) => SignatureAlgorithm::Rs256,
        }
    }

    fn clone_share(&self) -> HandleKey {
        match self {
            HandleKey::Ed25519(seed) => HandleKey::Ed25519(seed.clone()),
            HandleKey::Es256(seed) => HandleKey::Es256(seed.clone()),
            HandleKey::Rs256(key) => HandleKey::Rs256(Arc::clone(key)),
        }
    }
}

/// Software provider — in-memory Ed25519 / ES256 / RS256 keys.
///
/// Tests plant known material via `insert_test_key*` helpers;
/// production callers hand keys through the same map. All secret
/// state is [`Zeroizing`]-wrapped where the crate exposes the primitive
/// (Ed25519 and P-256 seeds); RSA relies on the `rsa` crate's own
/// zeroize discipline.
pub struct SoftwareProvider {
    keys: Arc<CredentialCache<HandleKey>>,
}

impl SoftwareProvider {
    /// Empty provider. Add keys with an `insert_test_key*` helper.
    pub fn new() -> Self {
        Self {
            keys: Arc::new(RwLock::new(Default::default())),
        }
    }

    /// Install a deterministic Ed25519 key from a 32-byte seed under
    /// `id`. Called `insert_test_key` because production callers
    /// should route keys through a wrapping abstraction — this shape
    /// is deliberately dev/test-friendly.
    pub async fn insert_test_key(&self, id: impl Into<String>, seed: [u8; 32]) {
        let id = CredentialId::from(id);
        let mut guard = self.keys.write().await;
        guard.insert(id, HandleKey::Ed25519(Zeroizing::new(seed)));
    }

    /// Install a deterministic P-256 (ES256) key from a 32-byte seed
    /// treated as the raw secret scalar. Seeds that fall outside the
    /// valid scalar range (astronomically rare) return an error.
    pub async fn insert_test_key_es256(
        &self,
        id: impl Into<String>,
        seed: [u8; 32],
    ) -> Result<(), CredentialError> {
        // Validate the seed produces a real signing key before storing.
        let _ = P256SigningKey::from_slice(&seed)
            .map_err(|e| CredentialError::Internal(format!("bad P-256 seed: {e}")))?;
        let id = CredentialId::from(id);
        let mut guard = self.keys.write().await;
        guard.insert(id, HandleKey::Es256(Zeroizing::new(seed)));
        Ok(())
    }

    /// Install a pre-built RSA private key under `id`. Prefer parking
    /// a saved PKCS#8 DER blob in tests over regenerating (2048-bit
    /// generation costs 100–500ms).
    pub async fn insert_test_key_rs256(&self, id: impl Into<String>, key: RsaPrivateKey) {
        let id = CredentialId::from(id);
        let mut guard = self.keys.write().await;
        guard.insert(id, HandleKey::Rs256(Arc::new(key)));
    }
}

impl Default for SoftwareProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl CredentialProvider for SoftwareProvider {
    fn scheme(&self) -> &'static str {
        "memory"
    }

    async fn open(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialHandle, CredentialError> {
        if reference.scheme() != self.scheme() {
            return Err(CredentialError::NotFound);
        }
        let id = CredentialId::from(reference.id());
        let guard = self.keys.read().await;
        let key = guard
            .get(&id)
            .map(HandleKey::clone_share)
            .ok_or(CredentialError::NotFound)?;
        Ok(CredentialHandle::new(Box::new(SoftwareHandle { id, key })))
    }
}

pub(crate) struct SoftwareHandle {
    pub(crate) id: CredentialId,
    pub(crate) key: HandleKey,
}

impl SoftwareHandle {
    pub(crate) fn from_ed25519_seed(id: CredentialId, seed: Zeroizing<[u8; 32]>) -> Self {
        Self {
            id,
            key: HandleKey::Ed25519(seed),
        }
    }

    pub(crate) fn from_es256_seed(id: CredentialId, seed: Zeroizing<[u8; 32]>) -> Self {
        Self {
            id,
            key: HandleKey::Es256(seed),
        }
    }

    pub(crate) fn from_rs256_key(id: CredentialId, key: Arc<RsaPrivateKey>) -> Self {
        Self {
            id,
            key: HandleKey::Rs256(key),
        }
    }
}

#[async_trait]
impl CredentialHandleInner for SoftwareHandle {
    async fn sign(&self, message: &[u8]) -> Result<Signature, CredentialError> {
        match &self.key {
            HandleKey::Ed25519(seed) => {
                let key = EdSigningKey::from_bytes(seed);
                let sig: EdSignature = key.sign(message);
                Ok(Signature {
                    raw: Bytes::copy_from_slice(&sig.to_bytes()),
                    algorithm: SignatureAlgorithm::Ed25519,
                })
            }
            HandleKey::Es256(seed) => {
                let key = P256SigningKey::from_slice(seed.as_ref())
                    .map_err(|e| CredentialError::SigningFailed(format!("P-256 key load: {e}")))?;
                let sig: P256Signature = key.sign(message);
                // `to_bytes()` on p256's Signature returns IEEE P1363 raw
                // 64-byte (r || s). This is the JWS ES256 format.
                let sig_bytes = sig.to_bytes();
                Ok(Signature {
                    raw: Bytes::copy_from_slice(sig_bytes.as_ref()),
                    algorithm: SignatureAlgorithm::Es256,
                })
            }
            HandleKey::Rs256(rsa_key) => {
                let signing = RsaSigningKey::<Sha256>::new((**rsa_key).clone());
                // PKCS#1 v1.5 padding is fully deterministic, so the
                // `Signer::sign` path (no RNG) yields the same bytes
                // as `sign_with_rng` and avoids pulling `rand` into
                // this crate's runtime deps.
                let sig = signing.sign(message);
                Ok(Signature {
                    raw: Bytes::copy_from_slice(sig.to_bytes().as_ref()),
                    algorithm: SignatureAlgorithm::Rs256,
                })
            }
        }
    }

    async fn public_key(&self) -> Result<PublicKey, CredentialError> {
        match &self.key {
            HandleKey::Ed25519(seed) => {
                let key = EdSigningKey::from_bytes(seed);
                Ok(PublicKey {
                    raw: Bytes::copy_from_slice(key.verifying_key().as_bytes()),
                    algorithm: SignatureAlgorithm::Ed25519,
                })
            }
            HandleKey::Es256(seed) => {
                let key = P256SigningKey::from_slice(seed.as_ref()).map_err(|e| {
                    CredentialError::Internal(format!("P-256 key load: {e}"))
                })?;
                let vk = key.verifying_key();
                // Encode as SEC1 uncompressed (0x04 || X || Y, 65 bytes).
                let encoded = vk.to_encoded_point(false);
                Ok(PublicKey {
                    raw: Bytes::copy_from_slice(encoded.as_bytes()),
                    algorithm: SignatureAlgorithm::Es256,
                })
            }
            HandleKey::Rs256(rsa_key) => Ok(PublicKey {
                raw: encode_rsa_public(rsa_key),
                algorithm: SignatureAlgorithm::Rs256,
            }),
        }
    }

    async fn attest(&self, _nonce: &[u8]) -> Result<Attestation, CredentialError> {
        Err(CredentialError::Unsupported)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        self.key.algorithm()
    }

    fn credential_id(&self) -> &CredentialId {
        &self.id
    }
}
