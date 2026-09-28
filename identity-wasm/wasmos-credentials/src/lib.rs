//! WasmOS credentials substrate.
//!
//! Concrete Rust surface for the design's §11–§13 credential-handle
//! abstraction. The `wasmos:identity/credentials` WIT contract at
//! `../wit/credentials.wit` remains metadata-only; sign / public-key /
//! attest operations live host-side in this crate because their
//! natural home is the runtime, not the guest — a component receives
//! signed material through capability-mediated calls, not by reaching
//! into the keystore itself (design §26 "capability-mediated secret
//! access").
//!
//! ## The abstraction (design §11)
//!
//! Callers name credentials with a [`CredentialReference`] — an opaque
//! scheme + id, e.g. `memory:cobalt-service` or `file:./ks/svc.key`.
//! A [`CredentialProvider`] resolves references of one scheme, and
//! [`CredentialRegistry`] fans out across many providers. Every
//! resolution yields a [`CredentialHandle`], never raw key material,
//! matching the design's rule that "credentials should be handles
//! whenever possible rather than raw secret material".
//!
//! ## Provider layering (design §13)
//!
//! ```text
//!   identity
//!      │
//!   credentials  ← this crate
//!      │
//!   ┌──┴─────────────────┐
//!   │                    │
//!   SoftwareProvider     FileProvider     (Slice C ships these)
//!   │                    │
//!   Pkcs11Provider       TpmProvider      (Slice C.a, C.b — see below)
//! ```
//!
//! Providers slot in behind the same trait. Callers pick the reference
//! scheme; the trait dispatches. New providers do not require changes
//! at consumer sites — the acceptance criterion for the abstraction
//! shape (design §32 Slice C).
//!
//! ## Errors (design §27)
//!
//! [`CredentialError`] distinguishes the six failure modes the design
//! calls out, plus `Internal` for provider-side surprises. Do not
//! collapse to a generic `Unauthorized`; those distinctions matter
//! for the caller's UX and for auditing.
//!
//! ## Follow-on adapters
//!
//! Slice C ships software-tier providers to prove the shape. Two
//! hardware-backed adapters remain as their own slices because each
//! has non-trivial adapter-side work:
//!
//! - **`wasmos-credentials-pkcs11` (Slice C.a)** — wraps the
//!   `signer` resource in
//!   `wasmos/pkcs11-wasm/pkcs11-wit/pkcs11-crypto/crypto.wit`.
//!   Delegates `sign()` to the streaming signer via a PKCS#11 session.
//!   Blocked today by pkcs11-wasm's host-adapter running on
//!   wasm32-wasip2 only — needs a native host bridge to be callable
//!   from this crate.
//!
//! - **`wasmos-credentials-tpm` (Slice C.b)** — wraps
//!   `wasmos/tpm-wasm/vtpm-wasm`'s `VtpmEngine`. TPM 2.0 signing needs
//!   create-primary + load + start-auth-session + sign; each is a
//!   distinct TPM command. The adapter owns that ceremony so callers
//!   see the same simple `handle.sign(msg)` shape.
//!
//! Both follow-ons implement [`CredentialProvider`] verbatim; the
//! trait shape here is deliberately conservative so no consumer
//! changes when they land.

#![deny(missing_docs)]

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use thiserror::Error;
use tokio::sync::RwLock;

mod file;
mod software;

pub use file::FileProvider;
pub use software::SoftwareProvider;

/// Opaque identifier for a credential inside a provider's namespace.
///
/// Providers assign these however they like. Callers MUST NOT parse
/// the string — the design's §7.1 rule for principal IDs applies
/// equally here.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialId(pub String);

impl CredentialId {
    /// Return the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<S: Into<String>> From<S> for CredentialId {
    fn from(s: S) -> Self {
        Self(s.into())
    }
}

/// How a caller names a credential — a `scheme:id` pair.
///
/// The `scheme` picks the [`CredentialProvider`]; the `id` names the
/// specific credential inside that provider (design §12 example
/// schemes: `memory:`, `file:`, `keystore:`, `pkcs11:`, `tpm:`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialReference {
    scheme: String,
    id: String,
}

impl CredentialReference {
    /// Construct a reference from explicit `scheme` and `id`.
    pub fn new(scheme: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            scheme: scheme.into(),
            id: id.into(),
        }
    }

    /// Parse `scheme:id` form. Returns `None` if no `:` is present or
    /// if either side is empty.
    pub fn parse(s: &str) -> Option<Self> {
        let (scheme, id) = s.split_once(':')?;
        if scheme.is_empty() || id.is_empty() {
            return None;
        }
        Some(Self::new(scheme, id))
    }

    /// The scheme portion — picks the provider.
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The id portion — names the credential inside the provider.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// Signature algorithm tag.
///
/// Mirrors `wasmos:identity/keys.wit`'s `key-alg` enum so a Rust
/// signature and its WIT-side JWKS metadata round-trip. Slice C
/// implements [`Ed25519`](Self::Ed25519) only; the other variants
/// exist so the trait shape does not have to change when Slice D
/// adds RS256 / ES256 signing paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignatureAlgorithm {
    /// Ed25519 (EdDSA over Curve25519). RFC 8032.
    Ed25519,
    /// ECDSA over P-256 with SHA-256. RFC 7518 §3.4.
    Es256,
    /// RSASSA-PKCS1-v1_5 with SHA-256. RFC 7518 §3.3.
    Rs256,
}

/// A produced signature.
///
/// `raw` is the wire-format signature bytes (64 for Ed25519, 64 for
/// ES256 as `r || s`, key-size for RSA). `algorithm` names the shape
/// so consumers pick the right verifier.
#[derive(Debug, Clone)]
pub struct Signature {
    /// Wire-format signature bytes.
    pub raw: Bytes,
    /// Which algorithm produced these bytes.
    pub algorithm: SignatureAlgorithm,
}

/// A public verifying key.
///
/// `raw` is the algorithm-specific public-key encoding: 32 bytes for
/// Ed25519 (compressed edwards y + sign), 33 bytes for compressed
/// P-256, DER SubjectPublicKeyInfo for RSA. Consumers pair with
/// `algorithm` to pick a verifier.
#[derive(Debug, Clone)]
pub struct PublicKey {
    /// Algorithm-specific public-key encoding.
    pub raw: Bytes,
    /// Which algorithm this key belongs to.
    pub algorithm: SignatureAlgorithm,
}

/// Attestation output from providers that can attest their credential
/// binding (TPM quote, PKCS#11 vendor attestation, remote-attestation
/// evidence). `raw` is provider-specific; consumers verify per that
/// provider's spec.
#[derive(Debug, Clone)]
pub struct Attestation {
    /// Provider-specific attestation blob.
    pub raw: Bytes,
}

/// Failure modes from provider operations (design §27 error taxonomy).
///
/// A `deny` decision from higher layers is not modelled here — this
/// enum is strictly about credential-provider mechanics. Callers
/// distinguish these so they can render appropriate UX and audit
/// without parsing error strings.
#[derive(Debug, Error)]
pub enum CredentialError {
    /// No credential of that reference exists in the provider.
    #[error("credential not found")]
    NotFound,

    /// The provider does not implement this operation (e.g. software
    /// providers do not attest).
    #[error("operation not supported by this provider")]
    Unsupported,

    /// The caller asked for an algorithm the credential does not
    /// speak (e.g. RS256 signature from an Ed25519 credential).
    #[error("credential's algorithm does not match the requested operation")]
    WrongAlgorithm,

    /// A signing operation failed at the primitive level.
    #[error("signing failed: {0}")]
    SigningFailed(String),

    /// The provider itself could not be reached (HSM offline, KMS
    /// timeout, disk missing).
    #[error("provider unavailable: {0}")]
    ProviderUnavailable(String),

    /// Unexpected provider-side surprise. Log with detail; do not
    /// expose to end users.
    #[error("internal error: {0}")]
    Internal(String),
}

/// Object-safe backing for a [`CredentialHandle`].
///
/// Providers implement this on their per-credential representation;
/// [`CredentialHandle`] wraps a boxed instance so callers see a
/// concrete type regardless of which provider handed it out.
#[async_trait]
pub trait CredentialHandleInner: Send + Sync {
    /// Sign `message` and return the resulting signature.
    async fn sign(&self, message: &[u8]) -> Result<Signature, CredentialError>;

    /// Return the public key that verifies signatures produced by
    /// [`sign`](Self::sign).
    async fn public_key(&self) -> Result<PublicKey, CredentialError>;

    /// Produce a provider-specific attestation binding this credential
    /// to `nonce`. Providers that cannot attest return
    /// [`CredentialError::Unsupported`].
    async fn attest(&self, nonce: &[u8]) -> Result<Attestation, CredentialError>;

    /// Which algorithm this credential signs with.
    fn algorithm(&self) -> SignatureAlgorithm;

    /// Provider-scoped identifier for this credential.
    fn credential_id(&self) -> &CredentialId;
}

/// A capability handle over a credential (design §11).
///
/// Handed out by [`CredentialProvider::open`]. Owning a handle lets
/// the holder sign / attest with the underlying credential, but never
/// exposes the raw private material. Consumers hand these across
/// layers by move or by `Arc<CredentialHandle>` — clone semantics are
/// deliberately absent so the compiler catches accidental extraction.
pub struct CredentialHandle {
    inner: Box<dyn CredentialHandleInner>,
}

impl std::fmt::Debug for CredentialHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialHandle")
            .field("credential_id", self.inner.credential_id())
            .field("algorithm", &self.inner.algorithm())
            .finish()
    }
}

impl CredentialHandle {
    /// Construct a handle from a boxed inner. Providers use this in
    /// their `open()` implementations.
    pub fn new(inner: Box<dyn CredentialHandleInner>) -> Self {
        Self { inner }
    }

    /// Sign `message` with this credential.
    pub async fn sign(&self, message: &[u8]) -> Result<Signature, CredentialError> {
        self.inner.sign(message).await
    }

    /// Return the public verifying key.
    pub async fn public_key(&self) -> Result<PublicKey, CredentialError> {
        self.inner.public_key().await
    }

    /// Attest that this credential exists and is bound to `nonce`.
    /// Software providers return [`CredentialError::Unsupported`].
    pub async fn attest(&self, nonce: &[u8]) -> Result<Attestation, CredentialError> {
        self.inner.attest(nonce).await
    }

    /// Which algorithm this credential signs with.
    pub fn algorithm(&self) -> SignatureAlgorithm {
        self.inner.algorithm()
    }

    /// Provider-scoped credential identifier.
    pub fn credential_id(&self) -> &CredentialId {
        self.inner.credential_id()
    }
}

/// Provider abstraction (design §12).
///
/// Each provider owns credentials of one scheme. The registry picks
/// which provider to dispatch to based on
/// [`CredentialReference::scheme`].
#[async_trait]
pub trait CredentialProvider: Send + Sync {
    /// The scheme this provider answers for (e.g. `"memory"`).
    fn scheme(&self) -> &'static str;

    /// Resolve `reference` to a handle. Providers MAY consult a
    /// cache; consumers MUST NOT assume repeated calls return the
    /// same handle instance (equality is by [`CredentialId`]).
    async fn open(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialHandle, CredentialError>;
}

/// Fan-out registry across many providers.
///
/// Constructed with a list of provider implementations; `open()`
/// picks the first provider whose scheme matches the reference. No
/// second-chance failover: if the first-matching provider says
/// [`CredentialError::NotFound`], the registry surfaces that as-is
/// (design §29 S4 — failure closed).
pub struct CredentialRegistry {
    providers: Vec<Arc<dyn CredentialProvider>>,
}

impl CredentialRegistry {
    /// Construct a registry from a preordered provider list.
    pub fn new(providers: Vec<Arc<dyn CredentialProvider>>) -> Self {
        Self { providers }
    }

    /// Resolve `reference` through the first provider whose scheme
    /// matches. Returns [`CredentialError::NotFound`] if no provider
    /// speaks the reference's scheme.
    pub async fn open(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialHandle, CredentialError> {
        for provider in &self.providers {
            if provider.scheme() == reference.scheme() {
                return provider.open(reference).await;
            }
        }
        Err(CredentialError::NotFound)
    }

    /// Number of registered providers (introspection helper).
    pub fn provider_count(&self) -> usize {
        self.providers.len()
    }
}

/// Convenience type alias so downstream code does not have to spell
/// `HashMap<CredentialId, T>` for provider caches.
///
/// Kept `pub(crate)` for now — exposed if a provider outside this
/// crate wants the same shape.
#[allow(dead_code)]
pub(crate) type CredentialMap<T> = HashMap<CredentialId, T>;

/// Alias for the lock shape provider caches use. Not intended for
/// external consumers — providers own their own locking discipline.
#[allow(dead_code)]
pub(crate) type CredentialCache<T> = RwLock<CredentialMap<T>>;
