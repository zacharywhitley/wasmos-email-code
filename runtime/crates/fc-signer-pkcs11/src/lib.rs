//! FortuneCookie [`fc_issuer::Signer`] over a PKCS#11 URI (RFC 7512).
//!
//! Design authority: **FC-0022 § Signing contract**. That section pins
//! the `SignFetcher` injection pattern, the `SignRequest` payload
//! shape, the four-variant error taxonomy, and the
//! forward-verbatim invariant this crate implements. This crate is
//! the reference implementation of that contract.
//!
//! Also normative:
//!
//! * FC-0006 § Signature and Evidence Model — the `fc_issuer::Signer`
//!   contract this crate satisfies (`alg`, `kid`, `fc.signer`, the
//!   RFC 9052 §4.4 `Sig_structure` handed to
//!   [`fc_issuer::Signer::sign`]).
//! * FC-0022 § pkcs11: URI syntax — the URI shape both this crate and
//!   the verifier counterpart ([`fc_principal_resolver_pkcs11`])
//!   accept.
//!
//! # Injection pattern
//!
//! The tegmentum pkcs11-* stack pins a different wasmtime line from
//! FortuneCookie's, so we cannot depend on `pkcs11-bridge` or
//! `pkcs11-wasm-host` directly without dragging every downstream into a
//! wasmtime version fight. The verifier side solved this by taking a
//! `CertFetcher` closure at construction time and staying a pure-Rust
//! chain validator; this crate mirrors the pattern:
//!
//! 1. The embedder builds a [`SignFetcher`] closure that drives the
//!    actual PKCS#11 `C_SignInit` / `C_Sign` primitive against a
//!    hardware token (via `pkcs11-bridge`, `pkcs11-wasm-host`, native
//!    `cryptoki`, or a KMS-shaped RPC — this crate stays agnostic).
//! 2. The embedder loads the signing key's public parameters
//!    ([`Algorithm`], [`PublicKey`], [`Principal`]) out-of-band —
//!    typically from the same trust configuration that seeded
//!    [`fc_principal_resolver_pkcs11`]'s trust anchors.
//! 3. The embedder constructs a [`Pkcs11Signer`] with the URI, the key
//!    parameters, and the fetcher, then hands it to [`fc_issuer::issue`]
//!    like any other `dyn Signer`.
//!
//! [`fc_issuer`]'s [`fc_issuer::Signer::sign`] is invoked with the
//! canonical CBOR encoding of the RFC 9052 §4.4 `Sig_structure` as
//! `message`. The COSE algorithm registration (RFC 9053) already
//! specifies which hash the underlying algorithm uses internally, so
//! this crate MUST NOT re-hash or re-frame the message before forwarding
//! it to the [`SignFetcher`]. The fetcher's return bytes are written
//! verbatim into the `COSE_Signature.signature` field. Both invariants
//! are pinned normatively in FC-0022 § Signing contract §
//! SignRequest payload.
//!
//! # Non-goals
//!
//! * This crate does NOT depend on `pkcs11-bridge` or `pkcs11-wasm-host`.
//!   Version isolation is the entire point of the fetcher pattern.
//! * This crate does NOT ship a process-backed [`SignFetcher`].
//!   Concrete backends are embedder-supplied.
//! * This crate does NOT parse the RFC 7512 URI. Path-attribute parsing
//!   lives on the embedder side — the fetcher receives the exact URI
//!   string configured on the signer, so an embedder that already parses
//!   URIs for the verifier side reuses that parser here.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;

use fc_issuer::{Signer, SignerError};
use fc_manifest::Principal;
use fc_signature::{Algorithm, PublicKey};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// The URI scheme this signer owns — the literal `"pkcs11"` slug per
/// RFC 7512. Exposed as a constant so callers who need to build the URI
/// or compare a URI prefix get a symbolic reference.
pub const SCHEME: &str = "pkcs11";

// ---------------------------------------------------------------------------
// SignFetcher — the injection point
// ---------------------------------------------------------------------------

/// Embedder-supplied callback that produces a raw signature for a
/// [`SignRequest`].
///
/// Real deployments inject a closure that drives an actual PKCS#11
/// token — typically via `pkcs11-bridge`, `pkcs11-wasm-host`, or a
/// native `cryptoki` binding — to execute `C_SignInit(mechanism) +
/// C_Sign(message)` against the object named by
/// [`SignRequest::pkcs11_uri`]. Tests inject a canned closure returning
/// a fixed byte string, or one backed by an in-memory
/// [`fc_signer_software::Ed25519Signer`] for the round-trip verification
/// path.
///
/// The closure receives the full RFC 7512 URI (e.g.
/// `"pkcs11:token=Prod%20HSM;object=signer;type=private"`) so path-
/// attribute parsing lives on the embedder side; this crate never grows
/// a URI parser of its own.
///
/// # Signature encoding
///
/// The returned bytes are written verbatim into the
/// `COSE_Signature.signature` field. FC-0006 relies on `coset`'s wire
/// format:
///
/// | Algorithm | Bytes  | Layout                                             |
/// |-----------|-------:|----------------------------------------------------|
/// | EdDSA     |     64 | `R \|\| s` per RFC 8032 §5.1                       |
/// | ES256     |     64 | `r \|\| s` fixed-width, big-endian (RFC 9053)      |
/// | ES384     |     96 | `r \|\| s` fixed-width, big-endian (RFC 9053)      |
/// | PS256     | 256/384/512 | modulus-width `EM` per RFC 8017 §8.1          |
///
/// A DER-wrapped ECDSA signature — the default many PKCS#11 modules
/// return — MUST be unwrapped by the fetcher before returning; a raw
/// DER SEQUENCE is silently rejected downstream by
/// [`fc_signature::SignatureTable::verify`] via `Signature::from_slice`.
///
/// # Threading
///
/// The [`Arc<dyn Fn ...>`] shape lets a [`Pkcs11Signer`] be cloned into
/// long-running Sign RPCs and multi-issuer pipelines without forcing
/// every embedder to also `Clone` their PKCS#11 session. The closure is
/// invoked exactly once per [`fc_issuer::Signer::sign`] call.
pub type SignFetcher =
    Arc<dyn Fn(&SignRequest) -> Result<Vec<u8>, SignFetchError> + Send + Sync>;

/// The payload the embedder's [`SignFetcher`] closure sees on every
/// [`fc_issuer::Signer::sign`] call.
///
/// The `message` is the canonical CBOR encoding of the RFC 9052 §4.4
/// `Sig_structure` that `fc-issuer` built. Implementations MUST NOT
/// re-hash or re-frame `message` before invoking the token — the COSE
/// algorithm registration already specifies which digest the signature
/// uses internally.
#[derive(Debug, Clone)]
pub struct SignRequest {
    /// The RFC 7512 URI naming the signing object on the token, verbatim
    /// from [`Pkcs11Signer::pkcs11_uri`].
    pub pkcs11_uri: String,
    /// The COSE algorithm the signer is configured for. The fetcher
    /// uses this to pick the corresponding PKCS#11 mechanism
    /// (`CKM_EDDSA`, `CKM_ECDSA`, `CKM_RSA_PKCS_PSS`, …).
    pub algorithm: Algorithm,
    /// The raw bytes to be signed — already hashed if the algorithm
    /// expects a pre-hashed input on the token side (PS256 in
    /// particular). This is the *`Sig_structure`* itself, not a digest
    /// of it, so the fetcher must feed it through the mechanism the
    /// algorithm demands.
    pub message: Vec<u8>,
}

impl SignRequest {
    /// SHA-256 over [`Self::message`] — a stable, log-safe identifier
    /// for the exact `Sig_structure` this sign request covers.
    ///
    /// Real HSM deployments log per-signing-operation events; using the
    /// digest as a correlation id lets operators cross-reference an
    /// HSM audit-log entry with the eventual FortuneCookie envelope
    /// without echoing raw message bytes into either log.
    pub fn message_digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(&self.message);
        h.finalize().into()
    }
}

/// Failures a [`SignFetcher`] can surface. Each variant maps into a
/// distinct diagnostic prefix in the eventual
/// [`fc_issuer::SignerError::Backend`] so operators can grep by class.
#[derive(Debug, Error)]
pub enum SignFetchError {
    /// The token has no object matching the URI's find-attributes, or
    /// the object is not usable as a signing key (wrong class, wrong
    /// mechanism support). This is a *permanent* "no such key" —
    /// callers should not retry.
    #[error("pkcs11 signing key not found: {0}")]
    NotFound(String),
    /// The token itself failed — session error, wrong PIN, hardware
    /// fault, `CKR_DEVICE_ERROR`, and so on. This is a retryable
    /// transport-class failure from the caller's point of view.
    #[error("pkcs11 token error: {0}")]
    TokenError(String),
    /// The token did not respond within the fetcher's deadline. Also
    /// retryable.
    #[error("pkcs11 sign timeout: {0}")]
    Timeout(String),
    /// The token returned bytes the fetcher could not interpret as a
    /// raw signature of the configured algorithm — for example a DER
    /// wrapper the fetcher failed to strip, or a signature length that
    /// does not match the algorithm's fixed-width encoding.
    #[error("pkcs11 sign response malformed: {0}")]
    MalformedResponse(String),
}

/// Errors surfaced by the [`Pkcs11Signer`] constructors.
///
/// [`fc_issuer::Signer::sign`] surfaces backend failures through
/// [`fc_issuer::SignerError`] directly; this type only appears on the
/// constructor path so callers can distinguish a bad-configuration
/// mistake from a legitimate signing failure at runtime.
#[derive(Debug, Error)]
pub enum Pkcs11SignerError {
    /// The fetcher was invoked at construction time (e.g. to sanity
    /// check the URI) and returned a [`SignFetchError`]. Currently
    /// unused by the constructors — [`Pkcs11Signer::new`] does not
    /// probe the fetcher — but kept for API stability so a follow-on
    /// eager-probe constructor can share this error surface.
    #[error("sign fetcher: {0}")]
    Fetch(#[from] SignFetchError),
    /// The URI or key parameters did not match the expected shape (e.g.
    /// the URI did not start with the `pkcs11:` scheme, or the public
    /// key does not match the declared algorithm).
    #[error("encoding: {0}")]
    Encoding(String),
}

// ---------------------------------------------------------------------------
// Pkcs11SignerConfig — bundled configuration builder
// ---------------------------------------------------------------------------

/// Bundled configuration for a [`Pkcs11Signer`].
///
/// Separated from the signer so an embedder can load the signing-key
/// principal, algorithm, and public key out-of-band (typically from the
/// same trust store that seeded the verifier-side
/// [`fc_principal_resolver_pkcs11::Pkcs11Config::trust_anchors`]) and
/// hand the whole blob to
/// [`Pkcs11Signer::from_pkcs11_uri_and_config`].
pub struct Pkcs11SignerConfig {
    /// Signer principal written to the `fc.signer` protected header —
    /// typically a `pkcs11:` [`Principal`] naming the signing key, or a
    /// `did:web` / `spiffe` principal that already resolves to the
    /// key's [`PublicKey`] via the wave-21 principal resolver stack.
    pub principal: Principal,
    /// The COSE algorithm the signing key implements.
    pub algorithm: Algorithm,
    /// The public key that verifies signatures produced by this signer.
    /// Must be compatible with [`Self::algorithm`] per
    /// [`PublicKey::matches_algorithm`].
    pub public_key: PublicKey,
    /// The `kid` protected-header value. Empty means "omit `kid`" per
    /// FC-0006 (kid is optional at the protocol level).
    pub kid: Vec<u8>,
    /// The fetcher closure that drives the actual token.
    pub sign_fetcher: SignFetcher,
}

// ---------------------------------------------------------------------------
// Pkcs11Signer
// ---------------------------------------------------------------------------

/// [`fc_issuer::Signer`] implementation that delegates the actual
/// signing operation to a token-resident key named by a PKCS#11 URI
/// (RFC 7512).
///
/// See the crate-level documentation for the injection pattern and the
/// contract the [`SignFetcher`] closure must honour.
pub struct Pkcs11Signer {
    principal: Principal,
    algorithm: Algorithm,
    public_key: PublicKey,
    kid: Vec<u8>,
    pkcs11_uri: String,
    sign_fetcher: SignFetcher,
}

impl std::fmt::Debug for Pkcs11Signer {
    /// Renders the signer's public identifiers (principal, algorithm,
    /// `kid`, `pkcs11_uri`) while eliding the fetcher closure — the
    /// closure typically captures live session handles or credentials
    /// whose `Debug` render would be misleading in an audit log. The
    /// `PublicKey` is shown symbolically (algorithm name only) rather
    /// than by-bytes, following the fc-signer-software pattern of not
    /// leaking key material through `Debug`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pkcs11Signer")
            .field("principal", &self.principal)
            .field("algorithm", &self.algorithm)
            .field("public_key", &"<redacted>")
            .field("kid", &self.kid)
            .field("pkcs11_uri", &self.pkcs11_uri)
            .field("sign_fetcher", &"<injected>")
            .finish()
    }
}

impl Pkcs11Signer {
    /// Construct a signer.
    ///
    /// `principal` / `algorithm` / `public_key` describe the signing key
    /// as it will appear on the wire (`fc.signer`, `alg`, and the
    /// verifier's `PublicKey` respectively). `pkcs11_uri` is the RFC
    /// 7512 URI naming the private-key object on the token. `sign_fetcher`
    /// is the embedder-supplied closure that drives the token.
    ///
    /// The returned signer starts with an empty `kid`; chain
    /// [`with_kid`](Self::with_kid) to set one.
    ///
    /// # Injection pattern
    ///
    /// This constructor mirrors the wave-22
    /// [`fc_principal_resolver_pkcs11::Pkcs11Resolver::new`] shape — see
    /// FC-0022 § pkcs11: scheme conventions for the verifier
    /// counterpart. The signer stays independent of the tegmentum
    /// pkcs11-* stack's wasmtime pin because the fetcher is the only
    /// integration point with the token.
    pub fn new(
        principal: Principal,
        algorithm: Algorithm,
        public_key: PublicKey,
        pkcs11_uri: String,
        sign_fetcher: SignFetcher,
    ) -> Self {
        Self {
            principal,
            algorithm,
            public_key,
            kid: Vec::new(),
            pkcs11_uri,
            sign_fetcher,
        }
    }

    /// Configure the `kid` protected-header value written into the COSE
    /// signature entry. Pass an empty vector (or skip this call) to
    /// omit the `kid` header — FC-0006 leaves it optional.
    pub fn with_kid(mut self, kid: Vec<u8>) -> Self {
        self.kid = kid;
        self
    }

    /// Bundled-configuration constructor for the common case where the
    /// caller has already loaded principal / algorithm / public_key from
    /// a trust store or configuration file.
    ///
    /// Validates that:
    ///
    /// * `uri` is a non-empty `pkcs11:` URI (per RFC 7512 § 2.3);
    /// * the supplied [`Pkcs11SignerConfig::public_key`] matches the
    ///   supplied [`Pkcs11SignerConfig::algorithm`] per
    ///   [`PublicKey::matches_algorithm`].
    ///
    /// Structural URI validation stops at the scheme prefix — full RFC
    /// 7512 parsing lives on the embedder side, so an operator's
    /// path-attribute typo surfaces at `C_SignInit` rather than here.
    pub fn from_pkcs11_uri_and_config(
        uri: String,
        config: Pkcs11SignerConfig,
    ) -> Result<Self, Pkcs11SignerError> {
        if uri.is_empty() {
            return Err(Pkcs11SignerError::Encoding(
                "pkcs11 URI must not be empty".to_string(),
            ));
        }
        let prefix = format!("{SCHEME}:");
        if !uri.starts_with(&prefix) {
            return Err(Pkcs11SignerError::Encoding(format!(
                "pkcs11 URI must start with `{prefix}` (RFC 7512); got `{uri}`"
            )));
        }
        if !config.public_key.matches_algorithm(config.algorithm) {
            return Err(Pkcs11SignerError::Encoding(format!(
                "public key does not match declared algorithm {:?}",
                config.algorithm
            )));
        }
        Ok(Self {
            principal: config.principal,
            algorithm: config.algorithm,
            public_key: config.public_key,
            kid: config.kid,
            pkcs11_uri: uri,
            sign_fetcher: config.sign_fetcher,
        })
    }

    /// The public key that verifies signatures produced by this signer.
    ///
    /// Exposed as an inherent method so a caller who already holds the
    /// [`Pkcs11Signer`] can hand the verifier-side key material to a
    /// trust store without re-parsing it — the same shape
    /// [`fc_signer_software::Ed25519Signer::public_key`] and friends
    /// expose.
    pub fn public_key(&self) -> PublicKey {
        self.public_key.clone()
    }

    /// The PKCS#11 URI (RFC 7512) this signer is configured against.
    pub fn pkcs11_uri(&self) -> &str {
        &self.pkcs11_uri
    }
}

impl Signer for Pkcs11Signer {
    fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        let req = SignRequest {
            pkcs11_uri: self.pkcs11_uri.clone(),
            algorithm: self.algorithm,
            message: message.to_vec(),
        };
        (self.sign_fetcher)(&req).map_err(sign_fetch_error_to_signer_error)
    }
}

/// Translate a [`SignFetchError`] into the
/// [`fc_issuer::SignerError::Backend`] surface `fc-issuer` exposes.
///
/// The variant is folded into the diagnostic string prefix — the
/// upstream `SignerError` enum is a single `Backend(String)` case per
/// FC-0006's "opaque backend" contract, so no new variant is added on
/// the `fc-issuer` side. Grep by class works off the prefix:
///
/// * `"pkcs11 key not found: ..."` — NotFound
/// * `"pkcs11 token error: ..."` — TokenError
/// * `"pkcs11 sign timeout: ..."` — Timeout
/// * `"pkcs11 sign response malformed: ..."` — MalformedResponse
fn sign_fetch_error_to_signer_error(err: SignFetchError) -> SignerError {
    let msg = match err {
        SignFetchError::NotFound(m) => format!("pkcs11 key not found: {m}"),
        SignFetchError::TokenError(m) => format!("pkcs11 token error: {m}"),
        SignFetchError::Timeout(m) => format!("pkcs11 sign timeout: {m}"),
        SignFetchError::MalformedResponse(m) => {
            format!("pkcs11 sign response malformed: {m}")
        }
    };
    SignerError::Backend(msg)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use fc_artifact::{external_aad, Envelope, ENVELOPE_VERSION_1};
    use fc_issuer::issue;
    use fc_manifest::{Manifest, MANIFEST_VERSION};
    use fc_signature::SignatureTable;
    use fc_signer_software::Ed25519Signer;

    // ── Fixture helpers ─────────────────────────────────────────────────

    const TEST_URI: &str = "pkcs11:token=Test%20HSM;object=signer;type=private";

    fn ed25519_signer() -> Ed25519Signer {
        // A dedicated Ed25519 keypair — the round-trip test needs a
        // matching verify key on the `PublicKey` side, so we spin one
        // up in-memory and keep it alive for the whole test.
        Ed25519Signer::generate(Principal::did_web("signer.example.com"))
    }

    /// A stub [`SignFetcher`] that returns a caller-supplied canned
    /// result and captures every [`SignRequest`] it was invoked with,
    /// so tests can assert on the exact URI + algorithm + message the
    /// signer forwarded.
    fn canned_fetcher(
        canned: Result<Vec<u8>, SignFetchError>,
    ) -> (SignFetcher, Arc<Mutex<Vec<SignRequest>>>) {
        let seen: Arc<Mutex<Vec<SignRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_for_closure = Arc::clone(&seen);
        let fetcher: SignFetcher = Arc::new(move |req: &SignRequest| {
            seen_for_closure.lock().unwrap().push(req.clone());
            match &canned {
                Ok(bytes) => Ok(bytes.clone()),
                Err(SignFetchError::NotFound(m)) => {
                    Err(SignFetchError::NotFound(m.clone()))
                }
                Err(SignFetchError::TokenError(m)) => {
                    Err(SignFetchError::TokenError(m.clone()))
                }
                Err(SignFetchError::Timeout(m)) => {
                    Err(SignFetchError::Timeout(m.clone()))
                }
                Err(SignFetchError::MalformedResponse(m)) => {
                    Err(SignFetchError::MalformedResponse(m.clone()))
                }
            }
        });
        (fetcher, seen)
    }

    /// A [`SignFetcher`] backed by an in-memory Ed25519 signer — the
    /// verifiable-round-trip stub. Every `SignRequest.message` is
    /// forwarded to `Ed25519Signer::sign`, whose 64-byte `R || s` output
    /// is returned verbatim.
    fn ed25519_fetcher(signer: Ed25519Signer) -> SignFetcher {
        Arc::new(move |req: &SignRequest| {
            // `Signer::sign` on an `Ed25519Signer` is infallible for any
            // input, so we do not need to translate an error here. If a
            // future backend does surface a failure, map through
            // `SignFetchError::TokenError` — that is the retryable class
            // an in-process crypto backend most closely resembles.
            signer.sign(&req.message).map_err(|e| match e {
                SignerError::Backend(m) => SignFetchError::TokenError(m),
            })
        })
    }

    fn empty_manifest() -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("signer.example.com"),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
        }
    }

    // ── 1. Delegation to the fetcher ────────────────────────────────────

    #[test]
    fn sign_delegates_to_fetcher_and_returns_bytes_verbatim() {
        // The Pkcs11Signer must call the injected closure with the exact
        // URI + algorithm the caller configured, and return the closure's
        // bytes with no re-hashing or re-framing.
        let canned = vec![0xAB, 0xCD, 0xEF, 0x01, 0x02, 0x03];
        let (fetcher, seen) = canned_fetcher(Ok(canned.clone()));

        let signer = Pkcs11Signer::new(
            Principal::did_web("signer.example.com"),
            Algorithm::EdDSA,
            PublicKey::Ed25519([7u8; 32]),
            TEST_URI.to_string(),
            fetcher,
        );

        let message = b"hello world";
        let out = signer.sign(message).expect("sign");
        assert_eq!(out, canned, "signer must return fetcher bytes verbatim");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "fetcher invoked exactly once");
        let req = &seen[0];
        assert_eq!(req.pkcs11_uri, TEST_URI);
        assert_eq!(req.algorithm, Algorithm::EdDSA);
        assert_eq!(req.message, message);
    }

    // ── 2. Constructor round-trip ───────────────────────────────────────

    #[test]
    fn constructor_inputs_round_trip_through_signer_trait() {
        // `principal` / `algorithm` / `public_key` must survive the
        // construction and be reachable through the trait + inherent
        // accessors.
        let principal = Principal::did_key("z6MkExamplePkcs11");
        let algorithm = Algorithm::ES256;
        let public_key = PublicKey::P256(vec![0x04; 65]);
        let (fetcher, _seen) = canned_fetcher(Ok(vec![]));

        let signer = Pkcs11Signer::new(
            principal.clone(),
            algorithm,
            public_key.clone(),
            TEST_URI.to_string(),
            fetcher,
        )
        .with_kid(b"test-kid".to_vec());

        // Signer trait accessors.
        assert_eq!(signer.algorithm(), algorithm);
        assert_eq!(signer.signer_principal(), principal);
        assert_eq!(signer.kid(), b"test-kid".to_vec());

        // Inherent accessors.
        assert_eq!(signer.pkcs11_uri(), TEST_URI);
        // `PublicKey` doesn't impl `PartialEq`, so we compare via the
        // `matches_algorithm` predicate + the raw SEC1 bytes we handed
        // in.
        match signer.public_key() {
            PublicKey::P256(bytes) => {
                assert_eq!(bytes, vec![0x04; 65]);
            }
            other => panic!("expected P256 public key, got {other:?}"),
        }
    }

    #[test]
    fn from_pkcs11_uri_and_config_accepts_a_valid_uri() {
        let (fetcher, _seen) = canned_fetcher(Ok(vec![]));
        let config = Pkcs11SignerConfig {
            principal: Principal::did_web("signer.example.com"),
            algorithm: Algorithm::EdDSA,
            public_key: PublicKey::Ed25519([1u8; 32]),
            kid: b"kid-1".to_vec(),
            sign_fetcher: fetcher,
        };
        let signer = Pkcs11Signer::from_pkcs11_uri_and_config(
            "pkcs11:object=signer".to_string(),
            config,
        )
        .expect("valid pkcs11 URI + matching algorithm");
        assert_eq!(signer.algorithm(), Algorithm::EdDSA);
        assert_eq!(signer.pkcs11_uri(), "pkcs11:object=signer");
        assert_eq!(signer.kid(), b"kid-1".to_vec());
    }

    #[test]
    fn from_pkcs11_uri_and_config_rejects_empty_uri() {
        let (fetcher, _seen) = canned_fetcher(Ok(vec![]));
        let config = Pkcs11SignerConfig {
            principal: Principal::did_web("signer.example.com"),
            algorithm: Algorithm::EdDSA,
            public_key: PublicKey::Ed25519([0u8; 32]),
            kid: Vec::new(),
            sign_fetcher: fetcher,
        };
        let err = Pkcs11Signer::from_pkcs11_uri_and_config(String::new(), config)
            .expect_err("empty URI must be rejected");
        match err {
            Pkcs11SignerError::Encoding(msg) => {
                assert!(
                    msg.contains("empty"),
                    "diagnostic must name the failure; got {msg:?}"
                );
            }
            other => panic!("expected Encoding, got {other:?}"),
        }
    }

    #[test]
    fn from_pkcs11_uri_and_config_rejects_wrong_scheme() {
        let (fetcher, _seen) = canned_fetcher(Ok(vec![]));
        let config = Pkcs11SignerConfig {
            principal: Principal::did_web("signer.example.com"),
            algorithm: Algorithm::EdDSA,
            public_key: PublicKey::Ed25519([0u8; 32]),
            kid: Vec::new(),
            sign_fetcher: fetcher,
        };
        let err = Pkcs11Signer::from_pkcs11_uri_and_config(
            "https://example.com/key".to_string(),
            config,
        )
        .expect_err("non-pkcs11 URI must be rejected");
        assert!(
            matches!(err, Pkcs11SignerError::Encoding(_)),
            "expected Encoding, got {err:?}"
        );
    }

    #[test]
    fn from_pkcs11_uri_and_config_rejects_algorithm_key_mismatch() {
        let (fetcher, _seen) = canned_fetcher(Ok(vec![]));
        // Algorithm claims ES256 but the key is an Ed25519 — reject at
        // construction time so a downstream verify error is impossible.
        let config = Pkcs11SignerConfig {
            principal: Principal::did_web("signer.example.com"),
            algorithm: Algorithm::ES256,
            public_key: PublicKey::Ed25519([0u8; 32]),
            kid: Vec::new(),
            sign_fetcher: fetcher,
        };
        let err = Pkcs11Signer::from_pkcs11_uri_and_config(
            "pkcs11:object=signer".to_string(),
            config,
        )
        .expect_err("algorithm/key mismatch must be rejected");
        match err {
            Pkcs11SignerError::Encoding(msg) => {
                assert!(
                    msg.contains("algorithm"),
                    "diagnostic must name the mismatch; got {msg:?}"
                );
            }
            other => panic!("expected Encoding, got {other:?}"),
        }
    }

    // ── 3. Error mapping ───────────────────────────────────────────────

    #[test]
    fn not_found_maps_to_signer_backend_with_prefix() {
        let (fetcher, _seen) = canned_fetcher(Err(SignFetchError::NotFound(
            "no such object".to_string(),
        )));
        let signer = Pkcs11Signer::new(
            Principal::did_web("signer.example.com"),
            Algorithm::EdDSA,
            PublicKey::Ed25519([0u8; 32]),
            TEST_URI.to_string(),
            fetcher,
        );
        let err = signer.sign(b"anything").expect_err("fetcher signalled NotFound");
        match err {
            SignerError::Backend(msg) => {
                assert!(
                    msg.starts_with("pkcs11 key not found:"),
                    "diagnostic should name the fetcher class; got {msg:?}"
                );
                assert!(
                    msg.contains("no such object"),
                    "diagnostic should carry the fetcher's message; got {msg:?}"
                );
            }
        }
    }

    #[test]
    fn token_error_maps_to_signer_backend_with_prefix() {
        let (fetcher, _seen) = canned_fetcher(Err(SignFetchError::TokenError(
            "CKR_DEVICE_ERROR".to_string(),
        )));
        let signer = Pkcs11Signer::new(
            Principal::did_web("signer.example.com"),
            Algorithm::EdDSA,
            PublicKey::Ed25519([0u8; 32]),
            TEST_URI.to_string(),
            fetcher,
        );
        let err = signer.sign(b"anything").expect_err("fetcher signalled TokenError");
        match err {
            SignerError::Backend(msg) => {
                assert!(
                    msg.starts_with("pkcs11 token error:"),
                    "diagnostic should name the fetcher class; got {msg:?}"
                );
                assert!(
                    msg.contains("CKR_DEVICE_ERROR"),
                    "diagnostic should carry the fetcher's message; got {msg:?}"
                );
            }
        }
    }

    #[test]
    fn timeout_maps_to_signer_backend_with_prefix() {
        let (fetcher, _seen) = canned_fetcher(Err(SignFetchError::Timeout(
            "token did not respond in 5s".to_string(),
        )));
        let signer = Pkcs11Signer::new(
            Principal::did_web("signer.example.com"),
            Algorithm::EdDSA,
            PublicKey::Ed25519([0u8; 32]),
            TEST_URI.to_string(),
            fetcher,
        );
        let err = signer.sign(b"anything").expect_err("fetcher signalled Timeout");
        match err {
            SignerError::Backend(msg) => {
                assert!(
                    msg.starts_with("pkcs11 sign timeout:"),
                    "diagnostic should name the fetcher class; got {msg:?}"
                );
                assert!(
                    msg.contains("did not respond"),
                    "diagnostic should carry the fetcher's message; got {msg:?}"
                );
            }
        }
    }

    #[test]
    fn malformed_response_maps_to_signer_backend_with_prefix() {
        let (fetcher, _seen) =
            canned_fetcher(Err(SignFetchError::MalformedResponse(
                "signature had DER wrapper, expected raw r||s".to_string(),
            )));
        let signer = Pkcs11Signer::new(
            Principal::did_web("signer.example.com"),
            Algorithm::EdDSA,
            PublicKey::Ed25519([0u8; 32]),
            TEST_URI.to_string(),
            fetcher,
        );
        let err = signer
            .sign(b"anything")
            .expect_err("fetcher signalled MalformedResponse");
        match err {
            SignerError::Backend(msg) => {
                assert!(
                    msg.starts_with("pkcs11 sign response malformed:"),
                    "diagnostic should name the fetcher class; got {msg:?}"
                );
                assert!(
                    msg.contains("DER wrapper"),
                    "diagnostic should carry the fetcher's message; got {msg:?}"
                );
            }
        }
    }

    // ── 4. Round-trip verification via Ed25519 stub ────────────────────

    #[test]
    fn ed25519_stub_fetcher_produces_bytes_that_verify() {
        // The canonical injection-pattern test: build a Pkcs11Signer
        // whose fetcher is backed by an in-memory Ed25519 key, issue a
        // full envelope through `fc_issuer::issue`, then verify every
        // signature via `SignatureTable::verify`. The whole point of
        // the wave is that this path works without touching a real HSM.
        let ed = ed25519_signer();
        let public_key = ed.public_key();
        let fetcher = ed25519_fetcher(ed.clone());

        let signer = Pkcs11Signer::new(
            Principal::did_web("signer.example.com"),
            Algorithm::EdDSA,
            public_key.clone(),
            TEST_URI.to_string(),
            fetcher,
        )
        .with_kid(b"pkcs11-kid".to_vec());

        let manifest = empty_manifest();
        let envelope_bytes =
            issue(&manifest, &BTreeMap::new(), &signer).expect("issue via pkcs11 signer");

        // Parse the envelope + signature table.
        let env = Envelope::parse(&envelope_bytes).expect("envelope parses");
        let table =
            SignatureTable::parse(&env.cose_sign_bytes).expect("signature table parses");
        assert_eq!(table.entries.len(), 1, "single signer");
        let entry = &table.entries[0];
        assert_eq!(entry.algorithm, Algorithm::EdDSA);
        assert_eq!(entry.kid.as_deref(), Some(b"pkcs11-kid".as_slice()));

        // Verify against the public key the fetcher's Ed25519Signer
        // exposes. If the Pkcs11Signer re-framed or re-hashed the
        // message, this would fail — the round-trip is the guarantee
        // the injection contract preserves.
        let aad = external_aad(ENVELOPE_VERSION_1);
        table
            .verify(entry, &aad, &public_key)
            .expect("Ed25519 signature must verify against public key");
    }

    // ── 5. Send + Sync so signers can move across threads / into Arc ───

    #[test]
    fn signer_and_fetcher_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Pkcs11Signer>();
        assert_send_sync::<SignFetcher>();
        assert_send_sync::<SignRequest>();
    }

    // ── 6. SignRequest::message_digest is stable ───────────────────────

    #[test]
    fn sign_request_message_digest_is_sha256() {
        let req = SignRequest {
            pkcs11_uri: TEST_URI.to_string(),
            algorithm: Algorithm::EdDSA,
            message: b"canonical Sig_structure bytes".to_vec(),
        };
        let expected: [u8; 32] = {
            let mut h = Sha256::new();
            h.update(b"canonical Sig_structure bytes");
            h.finalize().into()
        };
        assert_eq!(req.message_digest(), expected);
    }
}
