//! File-backed credential provider.
//!
//! Answers references with scheme `file:`. Each credential lives in a
//! `<root>/<id>.wcred` file with a tiny header + private key material.
//!
//! Slice C shipped plaintext Ed25519 storage; Slice D.b extends the
//! wire format to cover ES256 (32-byte seed) and RS256 (variable-length
//! PKCS#8 DER blob), matching `SoftwareProvider`'s algorithm reach so
//! `FileProvider` can back real JWKS signatures against real-world
//! OIDC providers.
//!
//! A Slice C.a follow-on will KEK-wrap the private material (envelope
//! encryption against a boot-time master key). TODO markers in this
//! file flag where that wrapping hooks in.
//!
//! Wire layout for a `.wcred` file:
//!
//! ```text
//!   offset  size  meaning
//!        0     4  magic bytes b"wcrd"
//!        4     1  algorithm tag
//!                   0x01 = Ed25519 (private = 32-byte seed)
//!                   0x02 = ES256   (private = 32-byte P-256 secret scalar)
//!                   0x03 = RS256   (private = PKCS#8 DER RSA private key)
//!        5     4  private-material length (big-endian u32)
//!        9     N  private material
//! ```
//!
//! Anything after the trailing material is ignored — future variants
//! append fields without breaking older readers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use rsa::pkcs8::DecodePrivateKey;
use rsa::RsaPrivateKey;
use tokio::fs;
use zeroize::Zeroizing;

use crate::software::SoftwareHandle;
use crate::{
    CredentialError, CredentialHandle, CredentialHandleInner, CredentialId, CredentialProvider,
    CredentialReference,
};

const MAGIC: &[u8; 4] = b"wcrd";
const ALG_ED25519: u8 = 0x01;
const ALG_ES256: u8 = 0x02;
const ALG_RS256: u8 = 0x03;

/// File-backed provider rooted at `<root>/`.
///
/// Reads credentials on demand; no in-memory cache. If a Slice C.a
/// KEK-wrapping variant needs caching, it lands here — the trait
/// shape does not change either way.
pub struct FileProvider {
    root: PathBuf,
}

impl FileProvider {
    /// Construct a provider rooted at `root`. The directory must
    /// exist; callers create it if needed.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Path a given credential id lives at.
    fn credential_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.wcred"))
    }

    /// Write an Ed25519 credential in the wire format described in the
    /// module comment.
    pub async fn write_ed25519(&self, id: &str, seed: &[u8; 32]) -> Result<(), CredentialError> {
        // TODO(Slice C.a) — replace this plaintext write with envelope
        // encryption of `seed` against a boot-time KEK.
        write_blob(&self.credential_path(id), ALG_ED25519, seed).await
    }

    /// Write an ES256 credential (32-byte P-256 secret scalar).
    pub async fn write_es256(&self, id: &str, seed: &[u8; 32]) -> Result<(), CredentialError> {
        // TODO(Slice C.a) — envelope-encrypt like write_ed25519.
        write_blob(&self.credential_path(id), ALG_ES256, seed).await
    }

    /// Write an RS256 credential — `der` is the PKCS#8-encoded
    /// `RsaPrivateKey`. Callers holding an `rsa::RsaPrivateKey`
    /// produce this via `key.to_pkcs8_der()?.as_bytes()`.
    pub async fn write_rs256(&self, id: &str, der: &[u8]) -> Result<(), CredentialError> {
        // TODO(Slice C.a) — envelope-encrypt like write_ed25519.
        write_blob(&self.credential_path(id), ALG_RS256, der).await
    }
}

async fn write_blob(path: &Path, alg: u8, private: &[u8]) -> Result<(), CredentialError> {
    let mut buf = Vec::with_capacity(9 + private.len());
    buf.extend_from_slice(MAGIC);
    buf.push(alg);
    buf.extend_from_slice(&(private.len() as u32).to_be_bytes());
    buf.extend_from_slice(private);
    fs::write(path, &buf)
        .await
        .map_err(|e| CredentialError::ProviderUnavailable(format!("write {path:?}: {e}")))?;
    Ok(())
}

/// Post-read view of the private material. Ed25519/ES256 carry the
/// zeroizing seed; RS256 carries a fully-parsed `RsaPrivateKey`.
enum WcredBody {
    Ed25519(Zeroizing<[u8; 32]>),
    Es256(Zeroizing<[u8; 32]>),
    Rs256(Arc<RsaPrivateKey>),
}

async fn read_wcred(path: &Path) -> Result<WcredBody, CredentialError> {
    let bytes = match fs::read(path).await {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(CredentialError::NotFound);
        }
        Err(e) => {
            return Err(CredentialError::ProviderUnavailable(format!(
                "read {path:?}: {e}"
            )));
        }
    };
    if bytes.len() < 9 {
        return Err(CredentialError::Internal(format!(
            "{path:?}: file too short ({} bytes)",
            bytes.len()
        )));
    }
    if &bytes[0..4] != MAGIC {
        return Err(CredentialError::Internal(format!(
            "{path:?}: bad magic {:02x?}",
            &bytes[0..4]
        )));
    }
    let alg = bytes[4];
    let len = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]) as usize;
    if bytes.len() < 9 + len {
        return Err(CredentialError::Internal(format!(
            "{path:?}: truncated private material"
        )));
    }
    let material = &bytes[9..9 + len];

    match alg {
        ALG_ED25519 => {
            if len != 32 {
                return Err(CredentialError::Internal(format!(
                    "{path:?}: expected 32-byte Ed25519 seed, got {len}"
                )));
            }
            let mut seed = [0u8; 32];
            seed.copy_from_slice(material);
            Ok(WcredBody::Ed25519(Zeroizing::new(seed)))
        }
        ALG_ES256 => {
            if len != 32 {
                return Err(CredentialError::Internal(format!(
                    "{path:?}: expected 32-byte P-256 scalar, got {len}"
                )));
            }
            let mut seed = [0u8; 32];
            seed.copy_from_slice(material);
            Ok(WcredBody::Es256(Zeroizing::new(seed)))
        }
        ALG_RS256 => {
            let key = RsaPrivateKey::from_pkcs8_der(material).map_err(|e| {
                CredentialError::Internal(format!("{path:?}: PKCS#8 parse: {e}"))
            })?;
            Ok(WcredBody::Rs256(Arc::new(key)))
        }
        _ => Err(CredentialError::WrongAlgorithm),
    }
}

#[async_trait]
impl CredentialProvider for FileProvider {
    fn scheme(&self) -> &'static str {
        "file"
    }

    async fn open(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialHandle, CredentialError> {
        if reference.scheme() != self.scheme() {
            return Err(CredentialError::NotFound);
        }
        let path = self.credential_path(reference.id());
        let body = read_wcred(&path).await?;
        let id = CredentialId::from(reference.id());
        let handle: Box<dyn CredentialHandleInner> = match body {
            WcredBody::Ed25519(seed) => Box::new(SoftwareHandle::from_ed25519_seed(id, seed)),
            WcredBody::Es256(seed) => Box::new(SoftwareHandle::from_es256_seed(id, seed)),
            WcredBody::Rs256(key) => Box::new(SoftwareHandle::from_rs256_key(id, key)),
        };
        Ok(CredentialHandle::new(handle))
    }
}
