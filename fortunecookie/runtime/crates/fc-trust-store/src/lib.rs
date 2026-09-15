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
//! algorithm = "EdDSA"                # EdDSA | ES256 | ES384 | PS256
//! key       = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
//!
//! [[signer]]
//! label     = "sre.example.com"
//! principal = { type = "spiffe", value = "spiffe://example.com/sre" }
//! algorithm = "ES256"
//! key       = "04.."               # SEC1 uncompressed (65 bytes = 130 hex chars)
//!
//! [[signer]]
//! label     = "rsa.example.com"
//! principal = { type = "did-web", value = "rsa.example.com" }
//! algorithm = "PS256"              # RSASSA-PSS with SHA-256
//! modulus   = "c1a0..."            # big-endian modulus, hex (>= 384 bytes)
//! exponent  = "010001"             # big-endian public exponent, hex
//!
//! # Wave-23 canonical shape: a resolver-backed reference. The `key`
//! # field is absent; `key_ref` names a scheme (`pkcs11`) plus an
//! # opaque value the scheme's resolver (e.g. `Pkcs11Resolver`) uses to
//! # look up the real public-key bytes at verify time. See FC-0022.
//! [[signer]]
//! label     = "hsm.example.com"
//! principal = { type = "did-web", value = "hsm.example.com" }
//! algorithm = "ES256"
//! key_ref   = { type = "pkcs11", value = "pkcs11:object=hsm-signer-1;type=public" }
//! ```
//!
//! ## Deprecation: inline `key = "<hex>"`
//!
//! The inline `key = "<hex>"` (and RSA `modulus`/`exponent`) shapes are
//! being superseded by resolver-backed lookup via [`KeyRef`]. Existing
//! configs continue to parse and verify unchanged; loading a store that
//! contains any inline-key entry emits a single-line deprecation
//! diagnostic to stderr and flips [`has_deprecated_entries`] to `true`.
//! See FC-0022 for the pkcs11-backed replacement.
//!
//! Fields:
//!
//! * `label` (optional) — human-readable name; carried through to
//!   [`TrustEntry::label`] for logging.
//! * `principal.type` — any scheme string. The four legacy tokens
//!   `did-web`, `did-key`, `spiffe`, and `opaque` are accepted as
//!   aliases for their canonical FC-0021 colon spellings: `did-web`
//!   loads as [`Principal::scheme`] `"did:web"`, `did-key` as
//!   `"did:key"`, and `spiffe`/`opaque` as themselves. The colon form
//!   (`did:web`, `did:key`) is accepted verbatim. Any other string
//!   (e.g. `"url"`, `"corp:employee-id"`) is stored verbatim in
//!   [`Principal::scheme`] for forward-compat with FC-0021's open
//!   principal model — the trust store no longer rejects unknown
//!   discriminators.
//! * `principal.value` — the string body of the principal.
//! * `algorithm` — one of `EdDSA`, `ES256`, `ES384`, `PS256`. Chooses
//!   which [`fc_signature::PublicKey`] variant to build.
//! * `key` — hex-encoded raw public-key bytes. Lengths are enforced:
//!   32 bytes (64 hex chars) for `EdDSA`, 65 bytes (130 hex chars) for
//!   `ES256`, 97 bytes (194 hex chars) for `ES384`. Ignored (and
//!   forbidden) for `PS256`.
//! * `modulus`, `exponent` — required for `PS256`, forbidden for the
//!   other algorithms. Both are hex-encoded big-endian byte strings.
//!   The modulus is passed through the `rsa` crate to determine its
//!   bit-width; modulus widths of 2048 bits or narrower are rejected
//!   as [`TrustStoreError::ModulusTooShort`] (see
//!   [`MIN_RSA_MODULUS_BITS`]), and widths outside {3072, 4096} are
//!   rejected as [`TrustStoreError::UnsupportedRsaWidth`] because
//!   [`fc_signature::PublicKey`] has no variant for them.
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

/// Minimum RSA modulus width (bits) accepted for PS256 trust entries.
///
/// The 3072-bit floor matches the shape [`fc_signature::PublicKey`]
/// exposes: it carries `Rsa3072Pss` and `Rsa4096Pss` variants but no
/// 2048-bit variant on the trust-store admission path. Operators who
/// need to load a 2048-bit key are steered to the fc-signature layer
/// directly; the trust store refuses to admit one.
pub const MIN_RSA_MODULUS_BITS: usize = 3072;

/// A resolver-backed reference to public-key material.
///
/// Wave-23 introduces `key_ref = { type = "<scheme>", value = "<uri>" }`
/// as the canonical replacement for the inline `key = "<hex>"` shape.
/// When an entry carries a `KeyRef`, the [`TrustEntry::key`] slot holds a
/// placeholder — the real key bytes are looked up at verify time by a
/// resolver keyed on [`scheme`](Self::scheme) (e.g. a `Pkcs11Resolver`
/// registered with the `Verifier`). See FC-0022.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRef {
    /// Resolver scheme discriminator (e.g. `"pkcs11"`).
    pub scheme: String,
    /// Opaque scheme-specific value (e.g. a `pkcs11:` URI).
    pub value: String,
}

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
    ///
    /// When [`key_ref`](Self::key_ref) is `Some`, the value stored here
    /// is a byte-shape placeholder ([`PublicKey::Ed25519`] of zeros) —
    /// a resolver replaces it with the real key at verify time.
    pub key: PublicKey,
    /// Human-readable name for logs. Not consulted by any policy check.
    pub label: Option<String>,
    /// If `Some`, the entry uses the wave-23 resolver-backed shape and
    /// [`key`](Self::key) is a placeholder. If `None`, the entry uses
    /// the (deprecated) inline `key = "<hex>"` or `modulus`/`exponent`
    /// shape and [`key`](Self::key) holds the actual public key.
    pub key_ref: Option<KeyRef>,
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
    ///
    /// If one or more entries use the deprecated inline
    /// `key = "<hex>"` (or RSA `modulus`/`exponent`) shape, a single
    /// diagnostic line is written to stderr — once per load, not per
    /// entry. Callers can also detect the shape programmatically via
    /// [`has_deprecated_entries`].
    pub fn from_toml_str(text: &str) -> Result<Self, TrustStoreError> {
        let (store, diagnostic) = Self::parse_collecting_diagnostic(text)?;
        if let Some(msg) = diagnostic {
            eprintln!("{msg}");
        }
        Ok(store)
    }

    /// Internal variant of [`Self::from_toml_str`] that returns the
    /// deprecation diagnostic string alongside the parsed store rather
    /// than emitting it to stderr.
    ///
    /// Public API surface is unchanged; this exists so tests can assert
    /// the "exactly-once, present iff any inline-key entry" contract
    /// without stderr capture (which needs `unsafe` fd manipulation or
    /// a subprocess in `#![forbid(unsafe_code)]` crates like this one).
    pub(crate) fn parse_collecting_diagnostic(
        text: &str,
    ) -> Result<(Self, Option<String>), TrustStoreError> {
        let raw: RawFile =
            toml::from_str(text).map_err(|e| TrustStoreError::Toml(e.to_string()))?;
        let mut entries = Vec::with_capacity(raw.signer.len());
        let mut deprecated_count = 0usize;
        for (index, signer) in raw.signer.into_iter().enumerate() {
            let entry = build_entry(index, signer)?;
            if entry.key_ref.is_none() {
                deprecated_count += 1;
            }
            entries.push(entry);
        }
        let diagnostic = (deprecated_count > 0).then(|| deprecation_diagnostic(deprecated_count));
        Ok((Self { entries }, diagnostic))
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

/// Format the once-per-load deprecation message for `count` inline-key
/// entries. Kept as a plain function so both the public
/// [`TrustStore::from_toml_str`] path and the tests reach the same
/// wording.
fn deprecation_diagnostic(count: usize) -> String {
    let plural = if count == 1 { "y" } else { "ies" };
    format!(
        "fc-trust-store: {count} entr{plural} use the deprecated \
         inline `key = \"<hex>\"` (or RSA `modulus`/`exponent`) shape; \
         replace them with `key_ref = {{ type = \"pkcs11\", value = \
         \"pkcs11:object=...\" }}` and register a Pkcs11Resolver with the \
         Verifier. See FC-0022 for the pkcs11-backed replacement."
    )
}

/// `true` iff any [`TrustEntry`] in the store uses the deprecated
/// inline `key = "<hex>"` (or RSA `modulus`/`exponent`) shape — i.e.
/// [`TrustEntry::key_ref`] is `None`.
///
/// Loading a store via [`TrustStore::from_toml_str`] already emits a
/// stderr diagnostic when this holds; use this helper if you also want
/// to gate a health-check or CI signal on the deprecation.
///
/// Returns `false` for an empty store.
pub fn has_deprecated_entries(store: &TrustStore) -> bool {
    store.entries().iter().any(|e| e.key_ref.is_none())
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

    /// The `algorithm` field at the given 0-based index named a value
    /// this crate does not recognise. The permitted values are `EdDSA`,
    /// `ES256`, `ES384`, and `PS256`.
    #[error("invalid algorithm at index {0}: {1}")]
    UnknownAlgorithm(usize, String),

    /// The decoded public-key byte length did not match the length
    /// required for the declared algorithm.
    #[error("public key at index {index} has wrong length: expected {expected}, got {actual}")]
    WrongKeyLength {
        /// 0-based signer index in the TOML file.
        index: usize,
        /// Bytes expected for the declared algorithm.
        expected: usize,
        /// Bytes actually decoded.
        actual: usize,
    },

    /// The declared algorithm required an RSA-PSS shape
    /// (`modulus` + `exponent`) but one of those fields was missing at
    /// the given 0-based index, or an EdDSA/ES256/ES384 row provided
    /// them alongside `key`. Every algorithm has exactly one accepted
    /// shape; mixing is rejected up-front so operators cannot ship a
    /// row whose `key` silently wins over their `modulus`.
    #[error("invalid RSA-PSS shape at index {0}: {1}")]
    InvalidRsaShape(usize, String),

    /// The RSA modulus at the given 0-based index is shorter than
    /// [`MIN_RSA_MODULUS_BITS`] bits. The trust store refuses to admit
    /// keys narrower than the 3072-bit floor
    /// [`fc_signature::PublicKey`] exposes on its RSA variants.
    #[error("RSA modulus at index {index} is too narrow: {actual_bits} bits < {minimum_bits}")]
    ModulusTooShort {
        /// 0-based signer index in the TOML file.
        index: usize,
        /// Bit-width of the modulus the operator supplied.
        actual_bits: usize,
        /// Minimum bit-width the trust store admits.
        minimum_bits: usize,
    },

    /// The RSA modulus at the given 0-based index has a bit-width the
    /// [`fc_signature::PublicKey`] enum has no variant for. Widths
    /// exactly equal to 3072 or 4096 bits are the only supported
    /// choices — anything else (e.g. an unusual 3584-bit key) is
    /// rejected up-front.
    #[error(
        "RSA modulus at index {index} has unsupported width {actual_bits}; supported widths are 3072 and 4096"
    )]
    UnsupportedRsaWidth {
        /// 0-based signer index in the TOML file.
        index: usize,
        /// Bit-width of the modulus the operator supplied.
        actual_bits: usize,
    },

    /// The RSA modulus / exponent pair at the given 0-based index was
    /// rejected by the `rsa` crate (e.g. an even modulus, or an
    /// exponent that could not be validated against the modulus).
    #[error("RSA key rejected at index {0}: {1}")]
    InvalidRsaKey(usize, String),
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
    // `key` is optional at the serde layer because the PS256 shape
    // splits the key into `modulus` + `exponent` and the wave-23
    // `key_ref` shape omits key material entirely. `build_entry`
    // enforces the per-algorithm shape invariant — an EdDSA row
    // without `key`/`key_ref` is rejected, and a PS256 row with `key`
    // is rejected.
    #[deprecated(
        since = "0.1.0",
        note = "inline key = <hex> is superseded by resolver-backed lookup; use { type = \"pkcs11\", value = \"pkcs11:object=...\" } and register a Pkcs11Resolver with the Verifier"
    )]
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    modulus: Option<String>,
    #[serde(default)]
    exponent: Option<String>,
    // Wave-23 canonical shape: a resolver-backed reference. When
    // present, `key`/`modulus`/`exponent` MUST all be absent — the
    // resolver named by `key_ref.type` provides the key bytes at
    // verify time.
    #[serde(default)]
    key_ref: Option<RawKeyRef>,
}

#[derive(Debug, Deserialize)]
struct RawPrincipal {
    #[serde(rename = "type")]
    ty: String,
    value: String,
}

#[derive(Debug, Deserialize)]
struct RawKeyRef {
    #[serde(rename = "type")]
    ty: String,
    value: String,
}

fn build_entry(index: usize, raw: RawSigner) -> Result<TrustEntry, TrustStoreError> {
    let principal = decode_principal(&raw.principal);
    // Reading the deprecated `key` field from an internal type only
    // signals to operators editing the TOML, not to us; suppress the
    // in-crate warning so a clean `cargo build --workspace` stays
    // clean while the attribute still fires on external readers.
    #[allow(deprecated)]
    let inline_key_hex = raw.key.as_deref();
    if let Some(raw_ref) = raw.key_ref {
        // Wave-23 canonical shape. Any of the inline-key fields is a
        // shape conflict — the resolver would silently win over the
        // inline bytes, which is exactly the footgun the shape split
        // exists to prevent.
        if inline_key_hex.is_some() || raw.modulus.is_some() || raw.exponent.is_some() {
            return Err(TrustStoreError::InvalidRsaShape(
                index,
                "`key_ref` is exclusive with `key`/`modulus`/`exponent`".to_string(),
            ));
        }
        let key = placeholder_key(index, &raw.algorithm)?;
        return Ok(TrustEntry {
            principal,
            key,
            label: raw.label,
            key_ref: Some(KeyRef {
                scheme: raw_ref.ty,
                value: raw_ref.value,
            }),
        });
    }
    let key = decode_key(
        index,
        &raw.algorithm,
        inline_key_hex,
        raw.modulus.as_deref(),
        raw.exponent.as_deref(),
    )?;
    Ok(TrustEntry {
        principal,
        key,
        label: raw.label,
        key_ref: None,
    })
}

/// Placeholder public-key bytes for a resolver-backed entry.
///
/// The wave-23 shape (`key_ref = { type = "pkcs11", value = "..." }`)
/// declares no inline key material — the resolver hands the verifier
/// the real bytes at verify time. But [`TrustEntry::key`] is a
/// non-optional [`PublicKey`], so we stuff an obviously-invalid
/// zero-filled placeholder into the slot. The `key_ref` field is the
/// authoritative signal to callers that the placeholder is not a real
/// public key; anything that reaches signature verification with the
/// placeholder unreplaced fails a downstream signature check.
///
/// The placeholder still respects the declared algorithm's byte-shape
/// so a downstream `matches_algorithm` check does not spuriously fail
/// before the resolver runs.
fn placeholder_key(index: usize, algorithm: &str) -> Result<PublicKey, TrustStoreError> {
    match algorithm {
        "EdDSA" => Ok(PublicKey::Ed25519([0u8; ED25519_KEY_LEN])),
        "ES256" => Ok(PublicKey::P256(vec![0x04; P256_KEY_LEN])),
        "ES384" => Ok(PublicKey::P384(vec![0x04; P384_KEY_LEN])),
        "PS256" => Ok(PublicKey::Rsa3072Pss {
            n_be: vec![0u8; 384],
            e: vec![0x01, 0x00, 0x01],
        }),
        other => Err(TrustStoreError::UnknownAlgorithm(index, other.to_string())),
    }
}

/// Translate a raw TOML `principal` table into an FC-0021
/// [`Principal`].
///
/// The wave-1 (FC-0006) TOML shape spelled the four canonical
/// discriminators as hyphenated tokens (`did-web`, `did-key`, `spiffe`,
/// `opaque`) because colons are awkward inside some editors' inline
/// tables. FC-0021 opens the [`Principal::scheme`] field to arbitrary
/// scheme strings, and the manifest / signature layer canonicalises
/// `did-web` back to `did:web` on the wire.
///
/// To keep existing operator TOML files working unchanged while the
/// wire form and the resolver key both use the colon spelling, this
/// function applies a small alias table:
///
/// * `did-web` → `did:web`
/// * `did-key` → `did:key`
/// * `spiffe`  → `spiffe`
/// * `opaque`  → `opaque`
///
/// The colon form (`did:web`, `did:key`) is accepted verbatim, as is
/// any other scheme string an operator writes (`url`,
/// `corp:employee-id`, …). Nothing in this layer rejects an
/// unrecognised discriminator — that's the resolver's job on the
/// verify path.
fn decode_principal(raw: &RawPrincipal) -> Principal {
    let scheme = match raw.ty.as_str() {
        "did-web" => "did:web".to_string(),
        "did-key" => "did:key".to_string(),
        other => other.to_string(),
    };
    Principal {
        scheme,
        value: raw.value.clone(),
    }
}

fn decode_key(
    index: usize,
    algorithm: &str,
    key_hex: Option<&str>,
    modulus_hex: Option<&str>,
    exponent_hex: Option<&str>,
) -> Result<PublicKey, TrustStoreError> {
    // Enforce per-algorithm shape invariants up-front: EdDSA/ES256/
    // ES384 require exactly `key`, PS256 requires exactly `modulus`
    // + `exponent`. Mixing shapes at the same row is rejected so an
    // operator cannot ship a config where `key` silently wins over
    // `modulus` (or vice versa) after a copy-paste edit.
    match algorithm {
        "EdDSA" | "ES256" | "ES384" => {
            if modulus_hex.is_some() || exponent_hex.is_some() {
                return Err(TrustStoreError::InvalidRsaShape(
                    index,
                    format!(
                        "algorithm `{algorithm}` does not accept `modulus`/`exponent`; use `key`",
                    ),
                ));
            }
            let hex_body = key_hex.ok_or_else(|| {
                TrustStoreError::InvalidRsaShape(
                    index,
                    format!("algorithm `{algorithm}` requires `key`"),
                )
            })?;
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
                _ => unreachable!("matched the outer arm"),
            }
        }
        "PS256" => decode_ps256_key(index, key_hex, modulus_hex, exponent_hex),
        other => Err(TrustStoreError::UnknownAlgorithm(index, other.to_string())),
    }
}

/// Parse a PS256 (RSASSA-PSS with SHA-256) trust entry into
/// [`PublicKey::Rsa3072Pss`] or [`PublicKey::Rsa4096Pss`]. Enforces:
///
/// * `key` is not set (PS256 uses `modulus` + `exponent`).
/// * `modulus` and `exponent` are both present and valid hex.
/// * The modulus decodes to at least [`MIN_RSA_MODULUS_BITS`] bits (via
///   the `rsa` crate's `BigUint::bits`, which trims leading zero bytes
///   before counting).
/// * The modulus width matches one of the supported
///   [`fc_signature::PublicKey`] RSA variants (3072 or 4096 bits).
/// * The `rsa` crate accepts the `(n, e)` pair (rejects even moduli,
///   invalid exponents, etc.).
fn decode_ps256_key(
    index: usize,
    key_hex: Option<&str>,
    modulus_hex: Option<&str>,
    exponent_hex: Option<&str>,
) -> Result<PublicKey, TrustStoreError> {
    if key_hex.is_some() {
        return Err(TrustStoreError::InvalidRsaShape(
            index,
            "algorithm `PS256` uses `modulus`/`exponent`; `key` must not be set".to_string(),
        ));
    }
    let modulus_hex = modulus_hex.ok_or_else(|| {
        TrustStoreError::InvalidRsaShape(index, "algorithm `PS256` requires `modulus`".to_string())
    })?;
    let exponent_hex = exponent_hex.ok_or_else(|| {
        TrustStoreError::InvalidRsaShape(index, "algorithm `PS256` requires `exponent`".to_string())
    })?;

    let n_be = hex::decode(modulus_hex).map_err(|e| TrustStoreError::HexDecode(e, index))?;
    let e_be = hex::decode(exponent_hex).map_err(|e| TrustStoreError::HexDecode(e, index))?;

    // Route the modulus through the `rsa` crate. This validates the
    // `(n, e)` pair (rejects even moduli, e < 2, etc.) and gives us
    // the authoritative bit-width via `BigUint::bits()` — which trims
    // leading zero bytes before counting, so a caller that hex-encoded
    // with an extra 0x00 pad still lands on the correct width.
    let n = rsa::BigUint::from_bytes_be(&n_be);
    let e = rsa::BigUint::from_bytes_be(&e_be);
    let bits: usize = n.bits();
    if bits < MIN_RSA_MODULUS_BITS {
        return Err(TrustStoreError::ModulusTooShort {
            index,
            actual_bits: bits,
            minimum_bits: MIN_RSA_MODULUS_BITS,
        });
    }
    // `fc_signature::PublicKey` only carries Rsa3072Pss and
    // Rsa4096Pss on the trust-store path; anything else is rejected
    // now rather than at verify time so operators get the diagnostic
    // right at config load.
    let (rsa_variant, expected_bytes) = match bits {
        3072 => (RsaWidth::W3072, 384usize),
        4096 => (RsaWidth::W4096, 512usize),
        other => {
            return Err(TrustStoreError::UnsupportedRsaWidth {
                index,
                actual_bits: other,
            });
        }
    };
    // Validate the `(n, e)` pair with the `rsa` crate. This catches
    // even moduli and out-of-range exponents that would otherwise
    // surface only at verify time.
    rsa::RsaPublicKey::new(n, e)
        .map_err(|err| TrustStoreError::InvalidRsaKey(index, err.to_string()))?;

    // Normalise the modulus to exactly `expected_bytes` before
    // handing it to fc-signature. The `rsa` crate accepts leading
    // zero padding on the wire but fc-signature's `verify_ps256`
    // enforces an exact byte length matching the declared width, so
    // we strip any leading zero pad (or zero-extend if the caller
    // wrote a shorter buffer whose leading byte happens to have the
    // top bit clear).
    let n_normalised = normalise_modulus_to_width(&n_be, expected_bytes);

    Ok(match rsa_variant {
        RsaWidth::W3072 => PublicKey::Rsa3072Pss {
            n_be: n_normalised,
            e: e_be,
        },
        RsaWidth::W4096 => PublicKey::Rsa4096Pss {
            n_be: n_normalised,
            e: e_be,
        },
    })
}

/// Which of the supported [`fc_signature::PublicKey`] RSA variants a
/// modulus falls into.
#[derive(Debug, Clone, Copy)]
enum RsaWidth {
    W3072,
    W4096,
}

/// Normalise a big-endian modulus buffer to exactly `width` bytes.
///
/// Strips leading zero bytes if the buffer is longer than `width`, or
/// zero-extends on the left if it is shorter. The caller has already
/// validated the modulus's bit-width via [`rsa::BigUint::bits`], so
/// this function only performs the pad / trim needed to match
/// fc-signature's exact-width contract on
/// [`fc_signature::PublicKey::Rsa3072Pss`] and
/// [`fc_signature::PublicKey::Rsa4096Pss`].
fn normalise_modulus_to_width(n_be: &[u8], width: usize) -> Vec<u8> {
    if n_be.len() == width {
        return n_be.to_vec();
    }
    if n_be.len() > width {
        // Trim the leading zero padding operators sometimes add for
        // symmetry with fixed-width DER encodings.
        let extra = n_be.len() - width;
        return n_be[extra..].to_vec();
    }
    // Shorter buffer — zero-extend on the left. The rsa crate's
    // `bits()` call already confirmed the modulus fits in `width * 8`
    // bits, so the missing bytes are all zeros.
    let mut out = vec![0u8; width];
    out[width - n_be.len()..].copy_from_slice(n_be);
    out
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::*;

    // A 32-byte hex-encoded Ed25519 key (64 hex chars). Content is
    // arbitrary — nothing in this crate checks that the bytes actually
    // encode a valid curve point.
    const ED25519_HEX: &str = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c";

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
        assert_eq!(entry.principal.as_did_web(), Some("auth.example.com"));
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
        assert_eq!(
            entry.principal.as_spiffe(),
            Some("spiffe://example.com/sre")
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
        assert_eq!(entry.principal.as_did_key(), Some("z6MkExample"));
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
        assert_eq!(
            store.entries()[0].principal.as_opaque(),
            Some("legacy-principal")
        );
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
        assert_eq!(
            store.entries()[0].principal.as_did_web(),
            Some("a.example.com")
        );
        assert_eq!(
            store.entries()[1].principal.as_did_web(),
            Some("b.example.com")
        );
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
    fn did_web_alias_maps_to_colon_form_scheme() {
        // The wave-1 hyphen form `did-web` is preserved for backward
        // compat but the resulting Principal carries the FC-0021 colon
        // spelling in `scheme` so it matches the manifest and resolver
        // key.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "auth.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        let entry = &store.entries()[0];
        assert_eq!(entry.principal.scheme, "did:web");
        assert_eq!(entry.principal.value, "auth.example.com");
        // The wave-1 helper still recognises the alias-loaded row.
        assert_eq!(entry.principal.as_did_web(), Some("auth.example.com"));
    }

    #[test]
    fn did_key_alias_maps_to_colon_form_scheme() {
        // Same alias behaviour for `did-key`.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-key", value = "z6MkExample" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        let entry = &store.entries()[0];
        assert_eq!(entry.principal.scheme, "did:key");
        assert_eq!(entry.principal.value, "z6MkExample");
        assert_eq!(entry.principal.as_did_key(), Some("z6MkExample"));
    }

    #[test]
    fn colon_form_did_web_is_accepted_verbatim() {
        // Operators who write the canonical colon spelling directly
        // land on the same Principal as the alias path.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did:web", value = "auth.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        let entry = &store.entries()[0];
        assert_eq!(entry.principal.scheme, "did:web");
        assert_eq!(entry.principal.value, "auth.example.com");
        assert_eq!(entry.principal.as_did_web(), Some("auth.example.com"));
    }

    #[test]
    fn colon_form_did_key_is_accepted_verbatim() {
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did:key", value = "z6MkExample" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        let entry = &store.entries()[0];
        assert_eq!(entry.principal.scheme, "did:key");
        assert_eq!(entry.principal.value, "z6MkExample");
        assert_eq!(entry.principal.as_did_key(), Some("z6MkExample"));
    }

    #[test]
    fn url_scheme_is_accepted_verbatim() {
        // FC-0021 forward-compat: an unrecognised discriminator such
        // as `url` no longer trips a load-time rejection.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "url", value = "https://issuer.example.com/keys/1" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        let entry = &store.entries()[0];
        assert_eq!(entry.principal.scheme, "url");
        assert_eq!(entry.principal.value, "https://issuer.example.com/keys/1");
        // Not one of the four wave-1 schemes.
        assert!(entry.principal.as_did_web().is_none());
        assert!(entry.principal.as_did_key().is_none());
        assert!(entry.principal.as_spiffe().is_none());
        assert!(entry.principal.as_opaque().is_none());
    }

    #[test]
    fn arbitrary_colon_scheme_is_accepted_verbatim() {
        // An operator-defined discriminator with a colon (e.g. an
        // internal `corp:employee-id` scheme) round-trips unchanged.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "corp:employee-id", value = "1234" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        let entry = &store.entries()[0];
        assert_eq!(entry.principal.scheme, "corp:employee-id");
        assert_eq!(entry.principal.value, "1234");
    }

    #[test]
    fn spiffe_and_opaque_schemes_pass_through_unchanged() {
        // The `spiffe` and `opaque` tokens stay as-is under the alias
        // rule — the manifest layer already uses those spellings on
        // the wire.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "spiffe", value = "spiffe://example.com/svc" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"

            [[signer]]
            principal = {{ type = "opaque", value = "legacy" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.entries()[0].principal.scheme, "spiffe");
        assert_eq!(store.entries()[1].principal.scheme, "opaque");
        assert_eq!(
            store.entries()[0].principal.as_spiffe(),
            Some("spiffe://example.com/svc"),
        );
        assert_eq!(store.entries()[1].principal.as_opaque(), Some("legacy"));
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
            principal: Principal::did_web("a.example.com"),
            key: PublicKey::Ed25519([0u8; 32]),
            label: Some("a".into()),
            key_ref: None,
        };
        let b = TrustEntry {
            principal: Principal::spiffe("spiffe://example.com/b"),
            key: PublicKey::P256(vec![0x04; P256_KEY_LEN]),
            label: None,
            key_ref: None,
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

    // ---------------------------------------------------------------
    // PS256 (RSA-PSS) trust-entry tests.
    //
    // RSA-3072 key generation costs ~1-2 s per key on x86_64, so we
    // embed a deterministic PKCS#1 DER hex fixture rather than
    // regenerating a keypair at test time. The seed `[0xC3u8; 32]`
    // matches the seed fc-cli's PS256 fixture uses, so anyone
    // cross-referencing test cases sees identical key material.
    // Hex-decode of ~3.4 kB is milliseconds even in debug mode.
    // ---------------------------------------------------------------

    const TEST_PS256_PKCS1_DER_HEX: &str = concat!(
        "308206e30201000282018100deb432249e80ca9dd61eefcfd43f79c7842227f13cf6f7d",
        "5c4e4d1cc58e8a4fcb958a975f20ae377ec32caac2b1d4454f5b9bc13f48bc0b0e5f651",
        "0957ebe6500c7064225826f30129afb241dee089ca51ed61e4a54b5c85d3021cc12080",
        "73098f9f79acbcb521f695ff4c230ec8c0b9b3f9a20554c8cae7c4709304405f47a9d9",
        "4391784ce3a4f3f27397bf4468be360a7cec456d893367ba0424e02ba246695dc5d443",
        "896dc5abdb0eee6045897697933faf4857bac05371c14dfca0b2d69e8e30729fff2398",
        "80f4f7c3b99878fa5b8c960dedc3fcc1c6fc5592d87e8e264ff3ac2d7f3a4646dac865",
        "c08420aa07085b19af79d5e1fec9075d2f63ba45303d28959b1aea7c9382e05763227f",
        "b26ccaca4ee83974aee62eb8834a1a993527e8545320260e1ca4a0b56521f7027d1c59",
        "3a7ad5731920a04b470086ee91da0019b922a19ab2930a17b0d48c9316487a6cf5ed73",
        "98eae56dd4f24816bdc64f5aac0a778b8bf5e47c94bc77f7c32567247e39a18221dee8",
        "06cd849f430a654ecc7302030100010282018017d14bbf90d8135358100cf3bc2e61b6",
        "cdd1dd55b6806f37048cb8475386e60645484f2f570885155144895a6a6e01ddd83dd9",
        "f88461e1e4c963537d5d52d459e14aafdae074a1ee90e7c277baff669d25afee95467c",
        "4dd3de224eb2f4e7e7e5b0df8c62c5f7d53f0b01b7c1d415f24eaa09dba3185335281e",
        "612fc7f79e790a983adab6f3fa30ad0a540479a7365089750bb13527a6d1c1992a524b",
        "4b3f5aaa7025f53297e30e8df7aa9c21ddadfae9f10c91917a1875f336aa46cdeaddd5",
        "8802646a03c25ae3c7b733bd0cc79b01d0c498dd17a666377b7868fd889150bd7fb28f",
        "fc665533803e5a0396466bf2398ea68e3e33578b16019fc07fa1a3b37ada80559b431c",
        "c927a514ad015afab61f7c4758ecca22c936132669c5cb28c3b81d6ec0ff38c750f76d",
        "a14df5252605237a9f114dbdb89f78313532c75b44c30336d7494dde1b564ab3bf47d1",
        "e8477d87f26337ce866d4f7e2c70fc96360568975da7aad129b3cf863af37f64a22416",
        "840f65ec1dd185bbbad6fa3eacc3ade5e7f90281c100e1f3b74294394fb139a1b4cf1d",
        "e240813b85dfdc43a3878b462a06d96e7ad9532be589046b2840994f13b037a4a175dd",
        "52e585737a1c451298e5e5a4e02395f96790c443d3c82d02c1543d1bdc38d354d8c1e9",
        "18f3d30b8ab7c7d6e51e2ce8961d7e25c4c1479b456f56241ee2ef908d2a5324bd4cca",
        "530cb19368bd2af58f68f40c9a5d7520b7e0d4fef7007e62ef5b950836728a83e222a3",
        "0853392831d956492417547d8bae7df6ebb2a244e1173a8909d23021c6ac96e16ea075",
        "9b1f67950281c100fc51e6b68f73d4a43b567cc33a46e796f3517f3e55e01ddd7b7eb7",
        "1328223efb894b4cfdf24be20763fe1556bd637e9e433b2f8e21193346d251c370a41b",
        "723c0a5b2949432e85c1be703ef90333af36f1e8984ef10344e08ae838b2feabbc3ab2",
        "7cf478a7f85419af7bb5603517846d8de959992fad3c99e16f249e9b1356a766bcf081",
        "8886bca529cb184a42a7cd08b7577f2d77de83c5ead7a0112d7cea557636e5e5fc27c9",
        "a6f195782b8d680f501bd899c981549ca0274fca45371dc1e70281c011d0743f648e4c",
        "312dd908f75764d22f1e3144e009d927c39c498df6b09630f234c0c917b7171a58bbfa",
        "526760ac762d77eeaea1d71bc97a58e1af445b8392bc7224e0c4743b11096992a9aabb",
        "a7234a4a38a797170a299bcb378f42cb2941412c9c188035b8de8e0fe41bbeefa7719f",
        "1f9a248864388369b9ca64749da174a812adb7b1ec9d22c23028d5f28d0461d8b79c49",
        "26a8b3132e25ea6f1d4f84f69cadf1918150d0a5763af48445f4e6463d90365d02fc76",
        "bc7ebcd14b075aae942d0281c100b310b4b92ec937496e4b0cb3c831f5bd2ce4d376bb",
        "9f17d2cd07ba893fdc3df269172586bb639aff3fb95c0f78cc99595bc12f18a0e8af79",
        "3d5d8563f532fd391ae8633e790d1523d030fc9fdfe3d81f1842c7848e8a9161017398",
        "797f3f05906a873f40398484bacdccef855d6859351e97525ce2770120fbd9d29534dc",
        "de8c62df079805fa08faf5d40a62f936f8cd8cbfeda3a90423645c2bb68f3a47024eb0",
        "5c797f641a2083f7c2e9cb8ec920c4eb5e2695d8d0e16ecf37530717fc68550281c072",
        "bce850e304a1e96e1a3fb34c6b6effa701119a2bf7fc192b88a7819b742629fca8a926",
        "f5cbbdc4c1df6db5b1bb4548e3718ec258ac1e599005531473f980b2183fe82083b822",
        "58c335c71b7af316bbe8b349e8fd8db41fcab6263674f6acd94a8befcb694aa545c518",
        "90dafb9d4bb3a2c6da28ffae2bbb2cd7d27aef165a7f2e063860beaba9529b70a5a645",
        "a6533ad5d2fd08dcfce7b148238e34920f3fdcc1223b85fe19ff4db9a47cb87e4208c5",
        "92affca172011b6deb308fdc3ddfe162",
    );

    fn rsa_3072_test_key() -> &'static rsa::RsaPrivateKey {
        static KEY: std::sync::OnceLock<rsa::RsaPrivateKey> = std::sync::OnceLock::new();
        KEY.get_or_init(|| {
            use rsa::pkcs1::DecodeRsaPrivateKey;
            let der = hex::decode(TEST_PS256_PKCS1_DER_HEX).expect("hex fixture");
            rsa::RsaPrivateKey::from_pkcs1_der(&der).expect("PKCS#1 fixture parses")
        })
    }

    /// Modulus + exponent hex for the cached RSA-3072 test key, padded
    /// to exactly 384 bytes for the modulus so the fixture matches the
    /// wire shape fc-signature enforces on `PublicKey::Rsa3072Pss`.
    fn rsa_3072_public_hex() -> (String, String) {
        use rsa::traits::PublicKeyParts;
        let key = rsa_3072_test_key();
        let mut n_be = key.n().to_bytes_be();
        while n_be.len() < 384 {
            n_be.insert(0, 0);
        }
        let e_be = key.e().to_bytes_be();
        (hex::encode(&n_be), hex::encode(&e_be))
    }

    #[test]
    fn ps256_rsa3072_signer_parses_into_rsa3072pss_public_key() {
        // Golden path — a well-formed PS256 entry with a 3072-bit
        // modulus lands as PublicKey::Rsa3072Pss with the exact
        // 384-byte modulus fc-signature expects on the wire.
        let (n_hex, e_hex) = rsa_3072_public_hex();
        let toml = format!(
            r#"
            [[signer]]
            label     = "rsa.example.com"
            principal = {{ type = "did-web", value = "rsa.example.com" }}
            algorithm = "PS256"
            modulus   = "{n_hex}"
            exponent  = "{e_hex}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.len(), 1);
        let entry = &store.entries()[0];
        assert_eq!(entry.label.as_deref(), Some("rsa.example.com"));
        match &entry.key {
            PublicKey::Rsa3072Pss { n_be, e } => {
                assert_eq!(n_be.len(), 384, "3072-bit modulus is exactly 384 bytes");
                assert_eq!(hex::encode(e), e_hex);
            }
            other => panic!("expected Rsa3072Pss, got {other:?}"),
        }
    }

    #[test]
    fn ps256_leading_zero_padded_modulus_normalises_to_exact_width() {
        // Some operators zero-pad their modulus for symmetry with
        // fixed-width DER. The trust store trims the leading pad so
        // the resulting `PublicKey::Rsa3072Pss` still carries exactly
        // 384 bytes.
        let (n_hex, e_hex) = rsa_3072_public_hex();
        let padded_hex = format!("00{n_hex}");
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "rsa.example.com" }}
            algorithm = "PS256"
            modulus   = "{padded_hex}"
            exponent  = "{e_hex}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        match &store.entries()[0].key {
            PublicKey::Rsa3072Pss { n_be, .. } => assert_eq!(n_be.len(), 384),
            other => panic!("expected Rsa3072Pss, got {other:?}"),
        }
    }

    #[test]
    fn ps256_missing_modulus_is_invalid_rsa_shape() {
        let toml = r#"
            [[signer]]
            principal = { type = "did-web", value = "rsa.example.com" }
            algorithm = "PS256"
            exponent  = "010001"
        "#;
        match TrustStore::from_toml_str(toml).unwrap_err() {
            TrustStoreError::InvalidRsaShape(0, msg) => {
                assert!(msg.contains("modulus"), "message names modulus: {msg}");
            }
            other => panic!("expected InvalidRsaShape, got {other:?}"),
        }
    }

    #[test]
    fn ps256_missing_exponent_is_invalid_rsa_shape() {
        let (n_hex, _) = rsa_3072_public_hex();
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "rsa.example.com" }}
            algorithm = "PS256"
            modulus   = "{n_hex}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::InvalidRsaShape(0, msg) => {
                assert!(msg.contains("exponent"), "message names exponent: {msg}");
            }
            other => panic!("expected InvalidRsaShape, got {other:?}"),
        }
    }

    #[test]
    fn ps256_with_key_field_is_invalid_rsa_shape() {
        // Mixing shapes — `key` alongside `modulus`/`exponent` is
        // rejected up-front so operators never ship a config where
        // one silently wins.
        let (n_hex, e_hex) = rsa_3072_public_hex();
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "rsa.example.com" }}
            algorithm = "PS256"
            key       = "{ED25519_HEX}"
            modulus   = "{n_hex}"
            exponent  = "{e_hex}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::InvalidRsaShape(0, msg) => {
                assert!(msg.contains("key"), "message names key: {msg}");
            }
            other => panic!("expected InvalidRsaShape, got {other:?}"),
        }
    }

    #[test]
    fn eddsa_with_modulus_field_is_invalid_rsa_shape() {
        // The reverse mixing check — an EdDSA row that also carries
        // `modulus`/`exponent` is rejected so a copy-paste that leaves
        // stale PS256 fields on an Ed25519 row surfaces at load, not
        // at first verify.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "a.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            modulus   = "cafebabe"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::InvalidRsaShape(0, msg) => {
                assert!(msg.contains("modulus"), "message names modulus: {msg}");
            }
            other => panic!("expected InvalidRsaShape, got {other:?}"),
        }
    }

    #[test]
    fn ps256_2048_bit_modulus_is_modulus_too_short() {
        // Deterministic RSA-2048 key so the reject path is
        // exercised. 2048-bit is exactly at the floor's boundary
        // (MIN_RSA_MODULUS_BITS = 3072), so the error must fire.
        use rand_chacha::rand_core::SeedableRng;
        use rsa::traits::PublicKeyParts;
        let mut rng = rand_chacha::ChaCha20Rng::from_seed([0x11u8; 32]);
        let key = rsa::RsaPrivateKey::new(&mut rng, 2048).expect("keygen");
        let n_hex = hex::encode(key.n().to_bytes_be());
        let e_hex = hex::encode(key.e().to_bytes_be());
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "rsa.example.com" }}
            algorithm = "PS256"
            modulus   = "{n_hex}"
            exponent  = "{e_hex}"
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::ModulusTooShort {
                index,
                actual_bits,
                minimum_bits,
            } => {
                assert_eq!(index, 0);
                assert_eq!(actual_bits, 2048);
                assert_eq!(minimum_bits, MIN_RSA_MODULUS_BITS);
            }
            other => panic!("expected ModulusTooShort, got {other:?}"),
        }
    }

    #[test]
    fn ps256_signed_envelope_verifies_via_trust_store_public_key() {
        // End-to-end round-trip: sign an envelope with an RSA-3072
        // PS256 signer, spell the same signer's public key into a
        // TOML trust store, load the store, and wire the resulting
        // PublicKey through fc-verify. The verifier must accept the
        // envelope and mark the entry as cryptographically verified.
        use fc_manifest::{Manifest, Principal as ManifestPrincipal, MANIFEST_VERSION};
        use fc_signer_software::{RsaPssSigner, RsaPssWidth};
        use rsa::pkcs1::EncodeRsaPrivateKey;
        use std::collections::BTreeMap as StdBTreeMap;

        // Build a signer from the cached RSA-3072 key. We route
        // through PKCS#1 DER so the signer helper can infer the width
        // — exactly what the fc-cli PS256 test does.
        let host = "rsa.example.com";
        let pkcs1_der = rsa_3072_test_key()
            .to_pkcs1_der()
            .expect("PKCS#1 DER encode");
        let signer = RsaPssSigner::from_pkcs1_der(
            pkcs1_der.as_bytes(),
            ManifestPrincipal::did_web(host),
            Vec::new(),
        )
        .expect("RsaPssSigner from cached key");
        assert_eq!(signer.width(), RsaPssWidth::Rsa3072);

        // Manifest — issuer and signer principal align on the same
        // did:web host, matching the fc-cli PS256 shape.
        let manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: ManifestPrincipal::did_web(host),
            issued: 0,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: StdBTreeMap::new(),
            delegation_constraints: StdBTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let envelope_bytes = fc_issuer::issue(&manifest, &StdBTreeMap::new(), &signer)
            .expect("issue signed envelope");

        // Serialise the signer's public key into TOML the trust store
        // will accept.
        let (n_be, e_be) = signer.public_key_components();
        let n_hex = hex::encode(&n_be);
        let e_hex = hex::encode(&e_be);
        let toml = format!(
            r#"
            [[signer]]
            label     = "rsa.example.com"
            principal = {{ type = "did-web", value = "rsa.example.com" }}
            algorithm = "PS256"
            modulus   = "{n_hex}"
            exponent  = "{e_hex}"
            "#,
        );

        // Round-trip through the loader — the resulting entry must
        // be a Rsa3072Pss whose bytes match the signer's public key
        // exactly. If either side padded differently we'd fail
        // fc-signature's exact-width check on verify.
        let store = TrustStore::from_toml_str(&toml).expect("trust store parses");
        let entry = &store.entries()[0];
        let PublicKey::Rsa3072Pss {
            n_be: store_n,
            e: store_e,
        } = &entry.key
        else {
            panic!("expected Rsa3072Pss, got {:?}", entry.key);
        };
        assert_eq!(store_n, &n_be, "modulus round-trips byte-identical");
        assert_eq!(store_e, &e_be, "exponent round-trips byte-identical");

        // Wire the parsed key through fc-verify. Non-crypto (structural
        // trust only) would ignore the key, so we install it via
        // `trusted_signer_key` — the path fc verify --trust-config
        // uses in fc-cli.
        let verifier = fc_verify::Verifier::builder()
            .trusted_signer(entry.principal.clone())
            .trusted_signer_key(entry.principal.clone(), entry.key.clone())
            .now(1_800_000_100)
            .build()
            .expect("verifier builds");
        let verification = verifier
            .verify(&envelope_bytes)
            .expect("PS256 envelope verifies via trust-store key");
        // Cryptographic verification took place — the entry landed on
        // `verified_signatures` (subset of `trusted_signers`).
        assert_eq!(
            verification.verified_signatures.len(),
            1,
            "the PS256 entry was cryptographically verified",
        );
        assert_eq!(verification.trusted_signers.len(), 1);
    }

    // ---------------------------------------------------------------
    // Wave-23: inline-key deprecation and pkcs11-shape parsing.
    // ---------------------------------------------------------------

    #[test]
    fn inline_key_shape_emits_deprecation_diagnostic() {
        // The public `from_toml_str` path prints the diagnostic to
        // stderr via `eprintln!`. Real stderr capture would need
        // `unsafe` fd manipulation (forbidden in this crate) or an
        // extra dev-dep, so we exercise the internal
        // `parse_collecting_diagnostic` variant that returns the same
        // string it would have printed. Three inline-key rows must
        // yield exactly one diagnostic message, not one per entry.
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
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let (store, diagnostic) = TrustStore::parse_collecting_diagnostic(&toml)
            .expect("parse succeeds — deprecation is signal-only");
        assert_eq!(store.len(), 3, "all three inline-key entries loaded");
        let msg = diagnostic.expect("diagnostic present when any inline-key entry loads");
        // The diagnostic is a single line — exactly one occurrence of
        // the crate-prefix header proves it did not fire per-entry.
        assert_eq!(
            msg.matches("fc-trust-store:").count(),
            1,
            "diagnostic fires exactly once per load, not per entry: {msg}",
        );
        assert!(msg.contains("3 entries"), "counts entries: {msg}");
        assert!(msg.contains("deprecated"), "names the deprecation: {msg}");
        assert!(msg.contains("FC-0022"), "cites the RFC pointer: {msg}",);

        // And the same load through the public API still yields a
        // working store — the diagnostic is purely a signal.
        let store_via_public = TrustStore::from_toml_str(&toml).expect("public API works too");
        assert_eq!(store_via_public.len(), 3);
    }

    #[test]
    fn has_deprecated_entries_true_when_any_inline_key() {
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "hsm.example.com" }}
            algorithm = "EdDSA"
            key_ref   = {{ type = "pkcs11", value = "pkcs11:object=hsm-1" }}

            [[signer]]
            principal = {{ type = "did-web", value = "legacy.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            "#,
        );
        let store = TrustStore::from_toml_str(&toml).expect("parse");
        assert_eq!(store.len(), 2);
        assert!(
            has_deprecated_entries(&store),
            "one inline-key entry flips the helper to true",
        );
    }

    #[test]
    fn has_deprecated_entries_false_when_no_inline_key() {
        // Empty store: no entries at all.
        let empty = TrustStore::from_toml_str("").expect("empty parses");
        assert!(!has_deprecated_entries(&empty));

        // Non-empty store where every entry uses the wave-23
        // resolver-backed shape.
        let toml = r#"
            [[signer]]
            principal = { type = "did-web", value = "hsm-a.example.com" }
            algorithm = "EdDSA"
            key_ref   = { type = "pkcs11", value = "pkcs11:object=hsm-a" }

            [[signer]]
            principal = { type = "did-web", value = "hsm-b.example.com" }
            algorithm = "ES256"
            key_ref   = { type = "pkcs11", value = "pkcs11:object=hsm-b" }
        "#;
        let (store, diagnostic) = TrustStore::parse_collecting_diagnostic(toml).expect("parse");
        assert_eq!(store.len(), 2);
        assert!(
            !has_deprecated_entries(&store),
            "no inline-key entries: helper is false",
        );
        assert!(
            diagnostic.is_none(),
            "no diagnostic emitted when every entry is resolver-backed",
        );
    }

    #[test]
    fn pkcs11_shape_parses_but_holds_no_inline_key() {
        // The wave-23 canonical shape: no `key`/`modulus`/`exponent`
        // field; a `key_ref` inline table names the pkcs11 URI the
        // resolver will look up at verify time. Only the parser
        // contract is tested here — actual pkcs11 resolver integration
        // is a separate concern.
        let toml = r#"
            [[signer]]
            label     = "hsm.example.com"
            principal = { type = "did-web", value = "hsm.example.com" }
            algorithm = "ES256"
            key_ref   = { type = "pkcs11", value = "pkcs11:object=hsm-signer-1;type=public" }
        "#;
        let (store, diagnostic) = TrustStore::parse_collecting_diagnostic(toml).expect("parse");
        assert_eq!(store.len(), 1);
        assert!(
            diagnostic.is_none(),
            "resolver-backed shape does not trigger the deprecation diagnostic",
        );
        let entry = &store.entries()[0];
        assert_eq!(entry.label.as_deref(), Some("hsm.example.com"));
        assert_eq!(entry.principal.scheme, "did:web");
        assert_eq!(entry.principal.value, "hsm.example.com");
        // The `key_ref` is populated with the scheme + value pair.
        let key_ref = entry.key_ref.as_ref().expect("key_ref present");
        assert_eq!(key_ref.scheme, "pkcs11");
        assert_eq!(key_ref.value, "pkcs11:object=hsm-signer-1;type=public");
        // The `key` slot holds an obviously-invalid, algorithm-shaped
        // placeholder — a downstream resolver replaces it at verify
        // time. Zero bytes are the placeholder sentinel; SEC1 point
        // encoding for ES256 keeps the byte count matching P256.
        match &entry.key {
            PublicKey::P256(bytes) => {
                assert_eq!(
                    bytes.len(),
                    P256_KEY_LEN,
                    "placeholder respects the algorithm's byte shape"
                );
            }
            other => panic!("expected P256 placeholder, got {other:?}"),
        }
    }

    #[test]
    fn key_ref_and_inline_key_are_mutually_exclusive() {
        // Mixing the wave-23 `key_ref` with any inline-key field is a
        // shape conflict rejected up-front so an operator's stale hex
        // pad never silently wins over the resolver lookup.
        let toml = format!(
            r#"
            [[signer]]
            principal = {{ type = "did-web", value = "a.example.com" }}
            algorithm = "EdDSA"
            key       = "{ED25519_HEX}"
            key_ref   = {{ type = "pkcs11", value = "pkcs11:object=hsm-1" }}
            "#,
        );
        match TrustStore::from_toml_str(&toml).unwrap_err() {
            TrustStoreError::InvalidRsaShape(0, msg) => {
                assert!(msg.contains("key_ref"), "message names key_ref: {msg}");
            }
            other => panic!("expected InvalidRsaShape, got {other:?}"),
        }
    }

    #[test]
    fn empty_store_emits_no_diagnostic() {
        let (store, diagnostic) =
            TrustStore::parse_collecting_diagnostic("").expect("empty parses");
        assert!(store.is_empty());
        assert!(
            diagnostic.is_none(),
            "empty store never fires the deprecation"
        );
    }
}
