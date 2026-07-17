//! FortuneCookie trust store — load `(Principal, PublicKey)` pairs from
//! a TOML file so callers can wire real cryptographic verification into
//! [`fc_verify::VerifierBuilder::trusted_signer_key`] without hard-coding
//! keys.
//!
//! ## What this crate is (and is not)
//!
//! `fc-verify` accepts trust entries programmatically. In practice
//! operators want to keep those entries in a config file next to the
//! service's other policy knobs. This crate is the bridge: it parses a
//! well-defined TOML shape into an in-memory [`TrustStore`] whose
//! [`TrustEntry`] rows the caller can hand straight to
//! [`fc_verify::VerifierBuilder::trusted_signer_key`].
//!
//! No cryptographic verification happens here; the crate is a config
//! loader. PEM/DER/JWK parsing is also out of scope — `fc-signature`
//! only accepts the raw-bytes forms
//! ([`fc_signature::PublicKey::Ed25519`],
//! [`fc_signature::PublicKey::P256`],
//! [`fc_signature::PublicKey::P384`]), so the TOML schema mirrors that:
//! hex-encoded raw public-key bytes plus an explicit algorithm
//! discriminator.
//!
//! ## TOML shape
//!
//! ```toml
//! # trust-store.toml
//! [[signer]]
//! label     = "auth.example.com"
//! principal = { type = "did-web", value = "auth.example.com" }
//! algorithm = "EdDSA"                # EdDSA | ES256 | ES384
//! key       = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
//!
//! [[signer]]
//! label     = "sre.example.com"
//! principal = { type = "spiffe", value = "spiffe://example.com/sre" }
//! algorithm = "ES256"
//! key       = "04.."               # SEC1 uncompressed (65 bytes = 130 hex chars)
//! ```
//!
//! Fields:
//!
//! * `label` (optional) — human-readable name; carried through to
//!   [`TrustEntry::label`] for logging.
//! * `principal.type` — one of `did-web`, `did-key`, `spiffe`, `opaque`.
//! * `principal.value` — the string body of the principal.
//! * `algorithm` — one of `EdDSA`, `ES256`, `ES384`. Chooses which
//!   [`fc_signature::PublicKey`] variant to build.
//! * `key` — hex-encoded raw public-key bytes. Lengths are enforced:
//!   32 bytes (64 hex chars) for `EdDSA`, 65 bytes (130 hex chars) for
//!   `ES256`, 97 bytes (194 hex chars) for `ES384`.
//!
//! ## Round-trip contract
//!
//! A [`TrustStore`] built in-memory via [`TrustStore::push`] and one
//! loaded from a TOML file are indistinguishable in behaviour: both
//! expose the same [`TrustEntry`] rows through [`TrustStore::entries`].
//! Callers that unit-test their wiring should exercise both paths.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

use fc_manifest::Principal;
use fc_signature::PublicKey;

/// Ed25519 raw public key length in bytes (32).
pub const ED25519_KEY_LEN: usize = 32;
/// P-256 SEC1 uncompressed point length in bytes (`0x04 || X || Y`, 65).
pub const P256_KEY_LEN: usize = 65;
/// P-384 SEC1 uncompressed point length in bytes (`0x04 || X || Y`, 97).
pub const P384_KEY_LEN: usize = 97;

/// A single entry in the trust store.
///
/// Each entry pairs a [`Principal`] with the [`PublicKey`] material that
/// verifies signatures on its behalf. The optional [`label`](Self::label)
/// is carried verbatim from the TOML `label` field for log-message use;
/// it has no effect on trust decisions.
#[derive(Debug, Clone)]
pub struct TrustEntry {
    /// The principal this key belongs to. Matched against a signature
    /// entry's `fc.signer` via structural equality inside `fc-verify`.
    pub principal: Principal,
    /// The public key. Hand this straight to
    /// [`fc_signature::SignatureTable::verify`] (or, via `fc-verify`,
    /// to [`fc_verify::VerifierBuilder::trusted_signer_key`]).
    pub key: PublicKey,
    /// Human-readable name for logs. Not consulted by any policy check.
    pub label: Option<String>,
}

/// An in-memory trust store — an ordered list of [`TrustEntry`] rows.
///
/// The list preserves insertion / file order so audit logs and error
/// messages that reference "entry index N" stay stable.
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    entries: Vec<TrustEntry>,
}

impl TrustStore {
    /// Construct an empty store.
    ///
    /// Prefer [`TrustStore::from_toml_str`] or [`TrustStore::from_path`]
    /// for production wiring; the empty constructor is mainly useful
    /// when building a store programmatically in tests.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse a trust store from a TOML string.
    ///
    /// The empty string parses to an empty store — a useful sentinel
    /// for callers that treat an omitted file the same as an empty one.
    ///
    /// Errors are surfaced with the offending 0-based signer index so
    /// operators can find the row that misbehaved.
    pub fn from_toml_str(text: &str) -> Result<Self, TrustStoreError> {
        let raw: RawFile = toml::from_str(text).map_err(|e| TrustStoreError::Toml(e.to_string()))?;
        let mut entries = Vec::with_capacity(raw.signer.len());
        for (index, signer) in raw.signer.into_iter().enumerate() {
            entries.push(build_entry(index, signer)?);
        }
        Ok(Self { entries })
    }

    /// Load a trust store from a file on disk.
    ///
    /// I/O errors and TOML-parse errors are both surfaced through
    /// [`TrustStoreError`]; the caller can distinguish them by variant.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, TrustStoreError> {
        let text = std::fs::read_to_string(path)?;
        Self::from_toml_str(&text)
    }

    /// Append an entry to the store, returning the extended store.
    ///
    /// Consumes and returns `self` so callers can chain calls in the
    /// same builder-idiom used elsewhere in the runtime crates.
    pub fn push(mut self, entry: TrustEntry) -> Self {
        self.entries.push(entry);
        self
    }

    /// Borrow the entries in insertion order.
    pub fn entries(&self) -> &[TrustEntry] {
        &self.entries
    }

    /// `true` iff the store contains zero entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of entries in the store.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Errors surfaced while loading a [`TrustStore`].
///
/// Every "bad row" variant carries the offending 0-based signer index so
/// operators can jump to the exact row in the config file.
#[derive(Debug, Error)]
pub enum TrustStoreError {
    /// Underlying file-I/O failure while reading the TOML file. Emitted
    /// only by [`TrustStore::from_path`].
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),

    /// The input was not valid TOML (unclosed table, missing field, …).
    ///
    /// The wrapped string is `toml::de::Error`'s `Display` rendering;
    /// the `toml` error type is not re-exported to keep the surface
    /// stable across `toml` minor bumps.
    #[error("TOML parse: {0}")]
    Toml(String),

    /// The `key` field for the entry at the given 0-based index was
    /// not valid hex.
    #[error("hex decode of key at index {1}: {0}")]
    HexDecode(hex::FromHexError, usize),

    /// The `principal.type` field at the given 0-based index named a
    /// type this crate does not recognise. The permitted values are
    /// `did-web`, `did-key`, `spiffe`, and `opaque`.
    #[error("invalid principal at index {0}: unknown type `{1}`")]
    UnknownPrincipalType(usize, String),

    /// The `algorithm` field at the given 0-based index named a value
    /// this crate does not recognise. The permitted values are `EdDSA`,
    /// `ES256`, and `ES384`.
    #[error("invalid algorithm at index {0}: {1}")]
    UnknownAlgorithm(usize, String),

    /// The decoded public-key byte length did not match the length
    /// required for the declared algorithm.
    #[error(
        "public key at index {index} has wrong length: expected {expected}, got {actual}"
    )]
    WrongKeyLength {
        /// 0-based signer index in the TOML file.
        index: usize,
        /// Bytes expected for the declared algorithm.
        expected: usize,
        /// Bytes actually decoded.
        actual: usize,
    },
}

// ─── Raw TOML shape ──────────────────────────────────────────────────

/// Top-level TOML shape: a single `signer` array of tables.
///
/// `#[serde(default)]` on `signer` is what lets an empty file (or a
/// file with no `[[signer]]` blocks) load as an empty store.
#[derive(Debug, Deserialize)]
struct RawFile {
    #[serde(default)]
    signer: Vec<RawSigner>,
}

#[derive(Debug, Deserialize)]
struct RawSigner {
    label: Option<String>,
    principal: RawPrincipal,
    algorithm: String,
    key: String,
}

#[derive(Debug, Deserialize)]
struct RawPrincipal {
    #[serde(rename = "type")]
    ty: String,
    value: String,
}

fn build_entry(index: usize, raw: RawSigner) -> Result<TrustEntry, TrustStoreError> {
    let principal = decode_principal(index, &raw.principal)?;
    let key = decode_key(index, &raw.algorithm, &raw.key)?;
    Ok(TrustEntry {
        principal,
        key,
        label: raw.label,
    })
}

fn decode_principal(index: usize, raw: &RawPrincipal) -> Result<Principal, TrustStoreError> {
    // The TOML uses hyphenated tokens (`did-web`, `did-key`) because
    // colons are awkward inside inline-table keys some operators prefer
    // for readability. The manifest / signature layer canonicalises
    // back to the colon form on the wire; we do that mapping here.
    match raw.ty.as_str() {
        "did-web" => Ok(Principal::DidWeb(raw.value.clone())),
        "did-key" => Ok(Principal::DidKey(raw.value.clone())),
        "spiffe" => Ok(Principal::Spiffe(raw.value.clone())),
        "opaque" => Ok(Principal::Opaque(raw.value.clone())),
        other => Err(TrustStoreError::UnknownPrincipalType(
            index,
            other.to_string(),
        )),
    }
}

fn decode_key(
    index: usize,
    algorithm: &str,
    hex_body: &str,
) -> Result<PublicKey, TrustStoreError> {
    let raw = hex::decode(hex_body).map_err(|e| TrustStoreError::HexDecode(e, index))?;
    match algorithm {
        "EdDSA" => {
            if raw.len() != ED25519_KEY_LEN {
                return Err(TrustStoreError::WrongKeyLength {
                    index,
                    expected: ED25519_KEY_LEN,
                    actual: raw.len(),
                });
            }
            let mut arr = [0u8; ED25519_KEY_LEN];
            arr.copy_from_slice(&raw);
            Ok(PublicKey::Ed25519(arr))
        }
        "ES256" => {
            if raw.len() != P256_KEY_LEN {
                return Err(TrustStoreError::WrongKeyLength {
                    index,
                    expected: P256_KEY_LEN,
                    actual: raw.len(),
                });
            }
            Ok(PublicKey::P256(raw))
        }
        "ES384" => {
            if raw.len() != P384_KEY_LEN {
                return Err(TrustStoreError::WrongKeyLength {
                    index,
                    expected: P384_KEY_LEN,
                    actual: raw.len(),
                });
            }
            Ok(PublicKey::P384(raw))
        }
        other => Err(TrustStoreError::UnknownAlgorithm(
            index,
            other.to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A 32-byte hex-encoded Ed25519 key (64 hex chars). Content is
    // arbitrary — nothing in this crate checks that the bytes actually
    // encode a valid curve point.
    const ED25519_HEX: &str =
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c";

    fn make_es256_hex() -> String {
        // 65 bytes = 130 hex chars: 0x04 || X (32) || Y (32).
        let mut buf = String::with_capacity(130);
        buf.push_str("04");
        for _ in 0..64 {
            buf.push_str("11");
        }
        buf
    }

    fn make_es384_hex() -> String {
        // 97 bytes = 194 hex chars: 0x04 || X (48) || Y (48).
        let mut buf = String::with_capacity(194);
        buf.push_str("04");
        for _ in 0..96 {
            buf.push_str("22");
        }
        buf
    }

    #[test]
    fn empty_toml_yields_empty_store() {
        let store = TrustStore::from_toml_str("").expect("empty parses");
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert!(store.entries().is_empty());
    }

    #[test]
    fn single_ed25519_signer_parses() {
        let toml = format!(
            r#"
            [[signer]]
            label     = "auth.example.com"
            principal = {{ type = "did-web", value = "auth.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.len(), 1);
        let entry = &store.entries()[0];
        assert_eq!(entry.label.as_deref(), Some("auth.example.com"));
        assert!(matches!(&entry.principal, Principal::DidWeb(s) if s == "auth.example.com"));
        assert!(matches!(&entry.key, PublicKey::Ed25519(_)));
    }

    #[test]
    fn single_es256_signer_parses() {
        let hex = make_es256_hex();
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "spiffe", value = "spiffe://example.com/sre" }}
            algorithm = "ES256"
            key       = "{hex}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.len(), 1);
        let entry = &store.entries()[0];
        assert!(entry.label.is_none());
        assert!(
            matches!(&entry.principal, Principal::Spiffe(s) if s == "spiffe://example.com/sre")
        );
        match &entry.key {
            PublicKey::P256(bytes) => assert_eq!(bytes.len(), P256_KEY_LEN),
            other => panic!("expected P256 variant, got {other:?}"),
        }
    }

    #[test]
    fn single_es384_signer_parses() {
        let hex = make_es384_hex();
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-key", value = "z6MkExample" }}
            algorithm = "ES384"
            key       = "{hex}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.len(), 1);
        let entry = &store.entries()[0];
        assert!(matches!(&entry.principal, Principal::DidKey(s) if s == "z6MkExample"));
        match &entry.key {
            PublicKey::P384(bytes) => assert_eq!(bytes.len(), P384_KEY_LEN),
            other => panic!("expected P384 variant, got {other:?}"),
        }
    }

    #[test]
    fn opaque_principal_parses() {
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "opaque", value = "legacy-principal" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert!(matches!(
            &store.entries()[0].principal,
            Principal::Opaque(s) if s == "legacy-principal"
        ));
    }

    #[test]
    fn two_signers_same_principal_type_both_loaded() {
        // Same discriminator (did-web) with different values must both
        // land in the store, in order.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "a.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"

            [[signer]]
            principal = {{ type = "did-web", value = "b.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.len(), 2);
        assert!(matches!(&store.entries()[0].principal, Principal::DidWeb(s) if s == "a.example.com"));
        assert!(matches!(&store.entries()[1].principal, Principal::DidWeb(s) if s == "b.example.com"));
    }

    #[test]
    fn malformed_toml_is_toml_error() {
        // Unclosed inline table.
        let toml = "[[signer]]\nprincipal = { type = \"did-web\"";
        match TrustStore::from_toml_str(toml).unwrap_err() {
            TrustStoreError::Toml(_) => {}
            other => panic!("expected Toml, got {other:?}"),
        }
    }

    #[test]
    fn missing_algorithm_field_is_toml_error() {
        // `algorithm` is required by serde's derive on RawSigner; the
        // missing-field error comes back from the toml crate.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "a.example.com" }}
            key       = "{ED25519_HEX}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::Toml(_) => {}
            other => panic!("expected Toml, got {other:?}"),
        }
    }

    #[test]
    fn unknown_algorithm_is_unknown_algorithm_error() {
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "a.example.com" }}
            algorithm = "MayflyDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::UnknownAlgorithm(0, s) => assert_eq!(s, "MayflyDSA"),
            other => panic!("expected UnknownAlgorithm, got {other:?}"),
        }
    }

    #[test]
    fn wrong_ed25519_key_length_rejected() {
        // 30 hex chars = 15 bytes, not 32.
        let toml = r#"
            [[signer]]
            principal = { type = "did-web", value = "a.example.com" }
            algorithm = "EdDSA"
            key       = "3d4017c3e843895a92b70aa74d1b7e"
        "#;
        match TrustStore::from_toml_str(toml).unwrap_err() {
            TrustStoreError::WrongKeyLength {
                index,
                expected,
                actual,
            } => {
                assert_eq!(index, 0);
                assert_eq!(expected, ED25519_KEY_LEN);
                assert_eq!(actual, 15);
            }
            other => panic!("expected WrongKeyLength, got {other:?}"),
        }
    }

    #[test]
    fn non_hex_key_is_hex_decode_error() {
        let toml = r#"
            [[signer]]
            principal = { type = "did-web", value = "a.example.com" }
            algorithm = "EdDSA"
            key       = "ZZZZ-not-hex-at-all"
        "#;
        match TrustStore::from_toml_str(toml).unwrap_err() {
            TrustStoreError::HexDecode(_, index) => assert_eq!(index, 0),
            other => panic!("expected HexDecode, got {other:?}"),
        }
    }

    #[test]
    fn unknown_principal_type_rejected() {
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-mars", value = "auth.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::UnknownPrincipalType(0, s) => assert_eq!(s, "did-mars"),
            other => panic!("expected UnknownPrincipalType, got {other:?}"),
        }
    }

    #[test]
    fn error_index_tracks_the_offending_row() {
        // Two well-formed rows followed by a bad row — the error must
        // report index 2, not 0.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "a.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"

            [[signer]]
            principal = {{ type = "did-web", value = "b.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"

            [[signer]]
            principal = {{ type = "did-web", value = "c.example.com" }}
            algorithm = "SomethingBogus"
            key       = "{ED25519_HEX}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::UnknownAlgorithm(2, _) => {}
            other => panic!("expected UnknownAlgorithm(2, _), got {other:?}"),
        }
    }

    #[test]
    fn programmatic_roundtrip_via_push() {
        // Build a store via TrustEntry + push, then confirm entries()
        // returns them in the order we inserted.
        let a = TrustEntry {
            principal: Principal::DidWeb("a.example.com".into()),
            key: PublicKey::Ed25519([0u8; 32]),
            label: Some("a".into()),
        };
        let b = TrustEntry {
            principal: Principal::Spiffe("spiffe://example.com/b".into()),
            key: PublicKey::P256(vec![0x04; P256_KEY_LEN]),
            label: None,
        };
        let store = TrustStore::new().push(a).push(b);
        assert_eq!(store.len(), 2);
        assert_eq!(store.entries()[0].label.as_deref(), Some("a"));
        assert!(store.entries()[1].label.is_none());
        assert!(matches!(&store.entries()[0].key, PublicKey::Ed25519(_)));
        assert!(matches!(&store.entries()[1].key, PublicKey::P256(_)));
    }

    #[test]
    fn from_path_reads_a_real_file() {
        // A minimal end-to-end file-load test: write the smallest useful
        // TOML to a tempfile and load it. Uses only stdlib TempDir-alike
        // machinery to avoid a tempfile dev-dep here.
        let mut path = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        path.push(format!("fc-trust-store-test-{pid}-{nanos}.toml"));

        let toml = format!(
            r#"
            [[signer]]
            label     = "auth"
            principal = {{ type = "did-web", value = "auth.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        std::fs::write(&path, toml).unwrap();

        let store = TrustStore::from_path(&path).expect("from_path");
        assert_eq!(store.len(), 1);
        assert_eq!(store.entries()[0].label.as_deref(), Some("auth"));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn from_path_missing_file_is_io_error() {
        let err = TrustStore::from_path("/definitely/not/a/real/path.toml").unwrap_err();
        assert!(matches!(err, TrustStoreError::Io(_)), "got {err:?}");
    }

    #[test]
    fn default_store_is_empty() {
        let store = TrustStore::default();
        assert!(store.is_empty());
    }
}
