//! Trust-store snapshot the runner hands to each fixture run.
//!
//! Every fixture asserts an ambient trust-anchor set. Two shapes are
//! supported:
//!
//! * A sibling `<name>.trust-store.toml` pins one or more
//!   `(principal, public-key)` pairs verbatim. This is the shape
//!   `fc-trust-store` accepts, minus the RSA-PSS knobs (conformance
//!   fixtures stay on the Ed25519 / ES256 / ES384 subset for
//!   determinism).
//! * When no side-car is present, the loader builds a default
//!   snapshot pinned to the deterministic-seed signer for the fixture
//!   category (see the shared conventions in FC-0023). The seed rule
//!   is `[0xFC, <category-byte>, 0x00, 0x00, …]` padded to 32 bytes.
//!
//! The runner never uses the snapshot itself — it is opaque data that
//! flows through the [`crate::ConformanceRuntime::verify`] call so the
//! runtime under test can wire it into `fc_verify::VerifierBuilder`.

use std::path::{Path, PathBuf};

use fc_manifest::Principal;
use fc_signature::PublicKey;
use serde::Deserialize;

use crate::error::ConformanceError;

/// Snapshot of `(principal, key)` pairs the fixture asserts are
/// trusted.
///
/// The snapshot is a plain container — the runtime under test walks
/// [`entries`](Self::entries) and hands each pair to
/// `fc_verify::VerifierBuilder::trusted_signer_key`.
///
/// `PartialEq`/`Eq` are intentionally *not* implemented: the
/// underlying [`fc_signature::PublicKey`] enum is derive-`Clone`-only,
/// so equality on a snapshot would either be misleading (structural
/// comparison of asymmetric-key material rarely matches what tests
/// mean) or need bespoke plumbing. Callers that need to compare
/// snapshots should compare `(scheme, value)` pairs on `Principal`
/// plus their preferred key-material representation.
#[derive(Debug, Clone, Default)]
pub struct TrustStoreSnapshot {
    /// Ordered `(principal, key)` pairs. Order matches the on-disk
    /// order of the side-car TOML, or the fixture-generation order for
    /// category defaults.
    entries: Vec<TrustStoreEntry>,
}

/// One `(principal, key)` row inside a [`TrustStoreSnapshot`].
#[derive(Debug, Clone)]
pub struct TrustStoreEntry {
    /// The principal identity FC-0006 stamps into `fc.signer`.
    pub principal: Principal,
    /// The public key that verifies signatures for `principal`.
    pub public_key: PublicKey,
}

impl TrustStoreSnapshot {
    /// Empty snapshot — no trust anchors.
    ///
    /// A runtime handed an empty snapshot MUST refuse every envelope
    /// (there is no path to
    /// [`fc_verify::VerifierBuilder::trusted_signer_key`] succeeding).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build a snapshot from an explicit list of entries.
    pub fn from_entries(entries: Vec<TrustStoreEntry>) -> Self {
        Self { entries }
    }

    /// Read-only view of the entries the fixture asserts are trusted.
    pub fn entries(&self) -> &[TrustStoreEntry] {
        &self.entries
    }

    /// Append one entry to the snapshot. Returns `self` for
    /// fluent-builder chaining.
    pub fn push(mut self, entry: TrustStoreEntry) -> Self {
        self.entries.push(entry);
        self
    }

    /// Default snapshot for `category`: an Ed25519 signer whose seed
    /// is `[0xFC, seed_byte, 0x00, 0x00, …]` padded to 32 bytes and
    /// whose principal is `did:web:<category>.example.com` — the
    /// convention every fixture generator across FC-0023 shares.
    pub fn for_category(category: &str, seed_byte: u8) -> Self {
        let seed = category_seed(seed_byte);
        // Derive the matching Ed25519 public key from the seed.
        // `ed25519-dalek` is not on this crate's dependency list; the
        // seed → public-key mapping is done by hand using a signer
        // stub in the reference-impl crate. For the default snapshot
        // we carry the seed *as* the public-key placeholder — runtimes
        // that need real bytes MUST use [`Self::for_category_with_key`]
        // and pass a public key derived from the same seed with their
        // preferred RustCrypto backend.
        //
        // In practice every FC agent that generates a fixture also
        // owns the seed → key derivation and side-cars the fixture
        // with a `.trust-store.toml` carrying the derived public key,
        // so this path is only exercised by test scaffolds that mock
        // out cryptography.
        let key = PublicKey::Ed25519(seed);
        Self::from_entries(vec![TrustStoreEntry {
            principal: Principal::did_web(format!("{category}.example.com")),
            public_key: key,
        }])
    }

    /// Default snapshot for `category` with an explicit public-key
    /// override — the common path when a fixture generator has
    /// computed the real Ed25519 verifying-key bytes from the seed
    /// scalar and needs the snapshot to carry those instead of the
    /// raw seed.
    pub fn for_category_with_key(category: &str, public_key: [u8; 32]) -> Self {
        Self::from_entries(vec![TrustStoreEntry {
            principal: Principal::did_web(format!("{category}.example.com")),
            public_key: PublicKey::Ed25519(public_key),
        }])
    }
}

/// Deterministic 32-byte Ed25519 seed for the fixture `category`
/// keyed on `seed_byte`. Matches the shared FC-0023 convention:
/// `[0xFC, seed_byte, 0x00, 0x00, …]` padded to 32 bytes.
pub fn category_seed(seed_byte: u8) -> [u8; 32] {
    let mut seed = [0u8; 32];
    seed[0] = 0xFC;
    seed[1] = seed_byte;
    seed
}

// ---------------------------------------------------------------------------
// TOML deserialisation
// ---------------------------------------------------------------------------

/// TOML shape of `<name>.trust-store.toml`. Mirrors the shape
/// `fc-trust-store` accepts, minus the RSA-PSS and `key_ref` knobs —
/// conformance fixtures stay on Ed25519 / ES256 / ES384 with inline
/// hex keys for byte-for-byte reproducibility.
#[derive(Debug, Deserialize)]
struct TrustStoreFile {
    #[serde(default)]
    signer: Vec<TrustStoreSignerRow>,
}

#[derive(Debug, Deserialize)]
struct TrustStoreSignerRow {
    principal: PrincipalRow,
    algorithm: String,
    key: String,
}

#[derive(Debug, Deserialize)]
struct PrincipalRow {
    #[serde(rename = "type")]
    scheme: String,
    value: String,
}

/// Parse a `<name>.trust-store.toml` side-car at `path`.
pub(crate) fn load_side_car(path: &Path) -> Result<TrustStoreSnapshot, ConformanceError> {
    let text = std::fs::read_to_string(path).map_err(|e| ConformanceError::Io {
        path: PathBuf::from(path),
        source: e,
    })?;
    let parsed: TrustStoreFile =
        toml::from_str(&text).map_err(|e| ConformanceError::TrustStoreParse {
            path: PathBuf::from(path),
            source: e,
        })?;
    let mut entries = Vec::with_capacity(parsed.signer.len());
    for row in parsed.signer {
        entries.push(row_to_entry(&row, path)?);
    }
    Ok(TrustStoreSnapshot::from_entries(entries))
}

fn row_to_entry(
    row: &TrustStoreSignerRow,
    path: &Path,
) -> Result<TrustStoreEntry, ConformanceError> {
    let principal = principal_from_row(&row.principal);
    let bytes = hex::decode(&row.key).map_err(|e| ConformanceError::TrustStoreHex {
        path: PathBuf::from(path),
        source: e,
    })?;
    let public_key = match row.algorithm.as_str() {
        "EdDSA" => {
            if bytes.len() != 32 {
                return Err(ConformanceError::TrustStoreKeyLen {
                    path: PathBuf::from(path),
                    algorithm: row.algorithm.clone(),
                    actual: bytes.len(),
                    expected: 32,
                });
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            PublicKey::Ed25519(key)
        }
        "ES256" => {
            if bytes.len() != 65 {
                return Err(ConformanceError::TrustStoreKeyLen {
                    path: PathBuf::from(path),
                    algorithm: row.algorithm.clone(),
                    actual: bytes.len(),
                    expected: 65,
                });
            }
            PublicKey::P256(bytes)
        }
        "ES384" => {
            if bytes.len() != 97 {
                return Err(ConformanceError::TrustStoreKeyLen {
                    path: PathBuf::from(path),
                    algorithm: row.algorithm.clone(),
                    actual: bytes.len(),
                    expected: 97,
                });
            }
            PublicKey::P384(bytes)
        }
        other => {
            return Err(ConformanceError::TrustStoreUnsupportedAlgorithm {
                path: PathBuf::from(path),
                algorithm: other.to_string(),
            })
        }
    };
    Ok(TrustStoreEntry {
        principal,
        public_key,
    })
}

/// Map the aliases the side-car TOML accepts (`did-web`, `did-key`)
/// onto FC-0021's canonical colon form.
fn principal_from_row(row: &PrincipalRow) -> Principal {
    let scheme = match row.scheme.as_str() {
        "did-web" => "did:web".to_string(),
        "did-key" => "did:key".to_string(),
        other => other.to_string(),
    };
    Principal {
        scheme,
        value: row.value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_seed_prefixes_with_0xfc_and_category_byte() {
        let seed = category_seed(0x01);
        assert_eq!(seed[0], 0xFC);
        assert_eq!(seed[1], 0x01);
        assert!(seed[2..].iter().all(|b| *b == 0));
    }

    #[test]
    fn for_category_uses_category_did_web() {
        let snap = TrustStoreSnapshot::for_category("verify", 0x01);
        assert_eq!(snap.entries().len(), 1);
        assert!(snap.entries()[0].principal.is_did_web());
        assert_eq!(
            snap.entries()[0].principal.as_did_web(),
            Some("verify.example.com")
        );
    }
}
