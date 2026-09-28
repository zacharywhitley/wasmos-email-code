//! WasmOS workload identity (design §24, §32 Slice F).
//!
//! Give a component a cryptographically-useful identity **without
//! embedding secrets**. The identity is a structured URL naming the
//! component (`wasmos://component/<tenant>/<name>`) bound to a
//! `wasmos-credentials` [`CredentialHandle`]. Signing produces a
//! JWT-bearer assertion per RFC 7521 / RFC 7523; trading that
//! assertion at a token endpoint returns a Slice D [`AccessToken`].
//!
//! The design intent (§24):
//!
//! ```text
//!   let identity = wasmos::workload_identity();
//!   let token    = identity.token("terminology-service").await?;
//! ```
//!
//! Slice F ships the *shape* underneath that accessor. The
//! ambient [`workload_identity`] accessor is wired via
//! `tokio::task_local` — callers scope a workload into a future via
//! [`with_workload_identity`] and downstream code reads it via
//! [`workload_identity`]. Same discipline as
//! `wasmos-identity::identity()`.
//!
//! ## Zero-secret guarantee
//!
//! [`WorkloadIdentity`] holds an `Arc<CredentialHandle>` — never the
//! raw private key. The credential provider owns key custody
//! (software, PKCS#11, TPM in follow-on slices); `WorkloadIdentity`
//! only ever calls `handle.sign(msg)` / `handle.public_key()`. The
//! `Debug` impl inherits the [`CredentialHandle`] redaction — no
//! secret material ever surfaces through formatting.
//!
//! ## What Slice F does NOT ship
//!
//! - No `wasmos::workload_identity()` ambient accessor (needs
//!   HostCallContext).
//! - No component-loader integration (a future slice threads
//!   credential references through the loader; Slice F is
//!   consumer-facing surface only).
//! - No TPM-backed attestation (Slice F ships software Ed25519;
//!   [`AssertionClaims`] carries an `extra` map so attestation
//!   claims can extend the JWT without shape churn).
//! - No workload-identity *issuer* — Slice F builds the client
//!   side. An issuer service lives in tegmentum-iam or a wasmos-node
//!   service.
//! - No refresh — the JWT-bearer flow trades a fresh assertion for
//!   a short-lived access token. Workloads re-assert rather than
//!   refresh.

#![deny(missing_docs)]

#[cfg(feature = "reqwest")]
pub mod reqwest_endpoint;
#[cfg(feature = "reqwest")]
pub use reqwest_endpoint::ReqwestJwtBearerEndpoint;

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use serde::Serialize;
use thiserror::Error;

use wasmos_credentials::{CredentialError, CredentialHandle, SignatureAlgorithm};
use wasmos_tokens::{AccessToken, TokenError};

tokio::task_local! {
    static CURRENT_WORKLOAD: Option<Arc<WorkloadIdentity>>;
}

/// Return the workload identity attached to the current execution
/// context, if any.
///
/// Returns `None` outside any [`with_workload_identity`] scope, or
/// when the scope was entered with `None`. Symmetric with
/// `wasmos_identity::identity()`: the caller receives an
/// `Arc<WorkloadIdentity>` for zero-secret sharing.
pub fn workload_identity() -> Option<Arc<WorkloadIdentity>> {
    CURRENT_WORKLOAD
        .try_with(|slot| slot.clone())
        .ok()
        .flatten()
}

/// Run `future` with `workload` set as the current execution's
/// workload identity. Nested calls shadow the outer scope for the
/// duration of the inner future.
///
/// Stored in a tokio `task_local`, so propagation into spawned tasks
/// works but the scope does not escape back to callers.
pub async fn with_workload_identity<F, T>(
    workload: Option<Arc<WorkloadIdentity>>,
    future: F,
) -> T
where
    F: Future<Output = T>,
{
    CURRENT_WORKLOAD.scope(workload, future).await
}

// -------------------------------------------------------------------------
// WorkloadSubject
// -------------------------------------------------------------------------

/// A workload identity's structured name (design §24).
///
/// Canonical URL form: `wasmos://component/<tenant>/<name>` with an
/// optional `?version=<v>` query parameter. Tenant + name are
/// ASCII kebab-case, non-empty. The URL is deliberately opaque to
/// callers — treat it as a stable identifier, not a route.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkloadSubject {
    /// Tenant slot the workload belongs to (deployment / team /
    /// namespace).
    pub tenant: String,
    /// Component name within the tenant.
    pub name: String,
    /// Optional version discriminator — used when multiple
    /// versions of a workload need distinct identities.
    pub version: Option<String>,
}

impl WorkloadSubject {
    /// Parse the canonical URL form.
    ///
    /// Accepts `wasmos://component/<tenant>/<name>` and
    /// `wasmos://component/<tenant>/<name>?version=<v>`. Returns
    /// [`WorkloadIdentityError::InvalidSubject`] for any other shape,
    /// including uppercase, empty segments, trailing slashes, and
    /// unexpected query parameters.
    pub fn parse(s: &str) -> Result<Self, WorkloadIdentityError> {
        const PREFIX: &str = "wasmos://component/";
        let rest = s
            .strip_prefix(PREFIX)
            .ok_or_else(|| WorkloadIdentityError::InvalidSubject(format!(
                "subject must start with `{PREFIX}` (got `{s}`)"
            )))?;

        let (path, query) = match rest.find('?') {
            Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
            None => (rest, None),
        };

        let mut parts = path.split('/');
        let tenant = parts
            .next()
            .ok_or_else(|| WorkloadIdentityError::InvalidSubject("missing tenant".into()))?;
        let name = parts
            .next()
            .ok_or_else(|| WorkloadIdentityError::InvalidSubject("missing name".into()))?;
        if parts.next().is_some() {
            return Err(WorkloadIdentityError::InvalidSubject(format!(
                "subject path has too many segments (`{path}`)"
            )));
        }

        validate_kebab(tenant, "tenant")?;
        validate_kebab(name, "name")?;

        let version = match query {
            None => None,
            Some(q) => {
                let (k, v) = q.split_once('=').ok_or_else(|| {
                    WorkloadIdentityError::InvalidSubject(format!(
                        "malformed query string (`{q}`)"
                    ))
                })?;
                if k != "version" {
                    return Err(WorkloadIdentityError::InvalidSubject(format!(
                        "unexpected query key `{k}` (only `version` allowed)"
                    )));
                }
                if v.is_empty() {
                    return Err(WorkloadIdentityError::InvalidSubject(
                        "empty version value".into(),
                    ));
                }
                Some(v.to_owned())
            }
        };

        Ok(Self {
            tenant: tenant.to_owned(),
            name: name.to_owned(),
            version,
        })
    }

    /// Render the canonical URL form (same as [`Display`]).
    pub fn as_uri(&self) -> String {
        self.to_string()
    }
}

fn validate_kebab(segment: &str, field: &str) -> Result<(), WorkloadIdentityError> {
    if segment.is_empty() {
        return Err(WorkloadIdentityError::InvalidSubject(format!(
            "{field} must not be empty"
        )));
    }
    // First char must be lowercase ASCII letter or digit.
    let first = segment.chars().next().unwrap();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(WorkloadIdentityError::InvalidSubject(format!(
            "{field} must start with a lowercase ASCII letter or digit (got `{segment}`)"
        )));
    }
    // Remaining chars: lowercase letter, digit, or `-`. No trailing `-`.
    for c in segment.chars() {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            return Err(WorkloadIdentityError::InvalidSubject(format!(
                "{field} contains invalid character `{c}` (kebab-case: [a-z0-9-] only): `{segment}`"
            )));
        }
    }
    if segment.ends_with('-') {
        return Err(WorkloadIdentityError::InvalidSubject(format!(
            "{field} must not end with `-`: `{segment}`"
        )));
    }
    Ok(())
}

impl fmt::Display for WorkloadSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wasmos://component/{}/{}", self.tenant, self.name)?;
        if let Some(v) = &self.version {
            write!(f, "?version={v}")?;
        }
        Ok(())
    }
}

// -------------------------------------------------------------------------
// WorkloadIdentity
// -------------------------------------------------------------------------

/// A workload's structured identity bound to a signing credential.
///
/// The credential is held behind `Arc<CredentialHandle>` — never the
/// raw private material. See the crate docs for the zero-secret
/// invariant.
pub struct WorkloadIdentity {
    subject: WorkloadSubject,
    credential: Arc<CredentialHandle>,
}

impl fmt::Debug for WorkloadIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `CredentialHandle`'s Debug impl already redacts (only
        // credential_id + algorithm surface); WorkloadIdentity inherits
        // that safety by delegating.
        f.debug_struct("WorkloadIdentity")
            .field("subject", &self.subject)
            .field("credential", &*self.credential)
            .finish()
    }
}

impl WorkloadIdentity {
    /// Construct a workload identity from a subject and a credential.
    pub fn new(subject: WorkloadSubject, credential: Arc<CredentialHandle>) -> Self {
        Self {
            subject,
            credential,
        }
    }

    /// The workload's subject.
    pub fn subject(&self) -> &WorkloadSubject {
        &self.subject
    }

    /// The bound credential handle.
    pub fn credential(&self) -> &CredentialHandle {
        &self.credential
    }

    /// Publish the workload's public verifying key as a JWK (design
    /// §24 "cryptographic proof").
    ///
    /// The encoding matches wasmos-oidc's [`wasmos_oidc::Jwk`] so
    /// `sign_assertion` → publish JWK → `wasmos_oidc::verify_jwt`
    /// round-trips.
    pub async fn public_jwk(&self, kid: String) -> Result<PublicJwk, WorkloadIdentityError> {
        let pk = self
            .credential
            .public_key()
            .await
            .map_err(WorkloadIdentityError::from)?;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        match pk.algorithm {
            SignatureAlgorithm::Ed25519 => Ok(PublicJwk {
                kid,
                kty: "OKP".to_owned(),
                alg: "EdDSA".to_owned(),
                crv: Some("Ed25519".to_owned()),
                x: Some(engine.encode(pk.raw.as_ref())),
                y: None,
                n: None,
                e: None,
            }),
            SignatureAlgorithm::Es256 => {
                // SEC1 uncompressed: 0x04 || X (32) || Y (32) = 65
                // bytes total. wasmos-credentials guarantees this
                // encoding in its module docs.
                let raw = pk.raw.as_ref();
                if raw.len() != 65 || raw[0] != 0x04 {
                    return Err(WorkloadIdentityError::Internal(format!(
                        "ES256 public key has unexpected shape (len={}, prefix={:#x})",
                        raw.len(),
                        raw.first().copied().unwrap_or(0)
                    )));
                }
                let x = engine.encode(&raw[1..33]);
                let y = engine.encode(&raw[33..65]);
                Ok(PublicJwk {
                    kid,
                    kty: "EC".to_owned(),
                    alg: "ES256".to_owned(),
                    crv: Some("P-256".to_owned()),
                    x: Some(x),
                    y: Some(y),
                    n: None,
                    e: None,
                })
            }
            SignatureAlgorithm::Rs256 => {
                // wasmos-credentials packs RS256 public keys as
                // `|n_len:u32 BE|n|e_len:u32 BE|e|`.
                let raw = pk.raw.as_ref();
                let (n, e) = split_rsa_public(raw)?;
                Ok(PublicJwk {
                    kid,
                    kty: "RSA".to_owned(),
                    alg: "RS256".to_owned(),
                    crv: None,
                    x: None,
                    y: None,
                    n: Some(engine.encode(n)),
                    e: Some(engine.encode(e)),
                })
            }
        }
    }

    /// Sign a JWT-bearer assertion (RFC 7523).
    ///
    /// Produces the compact `<b64_header>.<b64_claims>.<b64_signature>`
    /// serialization. Callers typically hand the result to a
    /// [`JwtBearerEndpoint`], but may also publish the value out-of-band
    /// (e.g. attached to an mTLS handshake).
    pub async fn sign_assertion(
        &self,
        claims: &AssertionClaims,
        kid: &str,
    ) -> Result<String, WorkloadIdentityError> {
        let alg = match self.credential.algorithm() {
            SignatureAlgorithm::Ed25519 => "EdDSA",
            SignatureAlgorithm::Es256 => "ES256",
            SignatureAlgorithm::Rs256 => "RS256",
        };
        let header = JoseHeader {
            alg,
            typ: "JWT",
            kid,
        };
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let header_bytes = serde_json::to_vec(&header)
            .map_err(|e| WorkloadIdentityError::Serialization(e.to_string()))?;
        let claims_bytes = serde_json::to_vec(claims)
            .map_err(|e| WorkloadIdentityError::Serialization(e.to_string()))?;
        let header_b64 = engine.encode(&header_bytes);
        let claims_b64 = engine.encode(&claims_bytes);
        let signing_input = format!("{header_b64}.{claims_b64}");

        let sig = self
            .credential
            .sign(signing_input.as_bytes())
            .await
            .map_err(WorkloadIdentityError::from)?;
        let sig_b64 = engine.encode(sig.raw.as_ref());
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    /// Trade a JWT-bearer assertion for an access token (RFC 7523
    /// §4).
    ///
    /// Builds an [`AssertionClaims`] with `iss` = `sub` = the
    /// workload's subject URI, `aud` = `request.token_endpoint`, and
    /// `exp = now + 300`. `now` and the JWT ID come from
    /// [`AssertionEnvelope`] — the endpoint injects them so tests can
    /// pin them deterministically.
    ///
    /// The returned [`AccessToken`] is what a Slice D consumer would
    /// hand to a resource server. Callers cache it via [`TokenCache`]
    /// in the usual way.
    ///
    /// [`TokenCache`]: wasmos_tokens::TokenCache
    pub async fn token(
        &self,
        request: &JwtBearerRequest,
        endpoint: &dyn JwtBearerEndpoint,
        envelope: &AssertionEnvelope,
    ) -> Result<Arc<AccessToken>, WorkloadIdentityError> {
        let uri = self.subject.as_uri();
        let claims = AssertionClaims {
            iss: uri.clone(),
            sub: uri,
            aud: request.token_endpoint.clone(),
            iat: envelope.now,
            exp: envelope.now.saturating_add(envelope.lifetime_seconds),
            jti: envelope.jti.clone(),
            extra: BTreeMap::new(),
        };
        let assertion = self.sign_assertion(&claims, &envelope.kid).await?;
        let token = endpoint
            .exchange(&assertion, request.audience.as_deref(), &request.scopes)
            .await
            .map_err(WorkloadIdentityError::from)?;
        Ok(Arc::new(token))
    }
}

/// Deterministic side-inputs the caller (or its environment) supplies
/// to [`WorkloadIdentity::token`].
///
/// Split out from [`JwtBearerRequest`] because `now` / `jti` / `kid`
/// come from ambient state (a clock, a randomness source, a key
/// registry) rather than from the caller's semantic intent — keeping
/// them here lets the request itself stay a plain value.
#[derive(Debug, Clone)]
pub struct AssertionEnvelope {
    /// The `kid` used in the JOSE header. Must match the workload's
    /// published JWK.
    pub kid: String,
    /// Unix seconds — the assertion's `iat`.
    pub now: u64,
    /// Seconds until the assertion expires; RFC 7523 §3 recommends
    /// short lifetimes (300 s is a common default).
    pub lifetime_seconds: u64,
    /// JWT ID (`jti`). RFC 7523 §3 requires uniqueness; callers
    /// generate a random or monotonically-increasing value.
    pub jti: String,
}

// -------------------------------------------------------------------------
// AssertionClaims
// -------------------------------------------------------------------------

/// A JWT-bearer assertion's claim set (RFC 7523 §3).
///
/// The `extra` map is `#[serde(flatten)]`ed so extensions (attestation
/// evidence, DPoP thumbprints, custom actor claims) appear as
/// top-level JWT payload claims — matching how real IdPs consume
/// JWT-bearer assertions.
#[derive(Debug, Clone, Serialize)]
pub struct AssertionClaims {
    /// Issuer — the workload's subject URI.
    pub iss: String,
    /// Subject — the workload's subject URI (typically equal to
    /// `iss` for workload identities).
    pub sub: String,
    /// Audience — the token endpoint's URL.
    pub aud: String,
    /// Expiry (unix seconds).
    pub exp: u64,
    /// Issued-at (unix seconds).
    pub iat: u64,
    /// JWT ID.
    pub jti: String,
    /// Extension claims. Serialised inline at the payload's top
    /// level via `#[serde(flatten)]`.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize)]
struct JoseHeader<'a> {
    alg: &'a str,
    typ: &'a str,
    kid: &'a str,
}

// -------------------------------------------------------------------------
// JwtBearerRequest / JwtBearerEndpoint
// -------------------------------------------------------------------------

/// A JWT-bearer token-exchange request.
///
/// The `token_endpoint` is where the assertion will be redeemed;
/// it doubles as the assertion's `aud`. `audience` is the resource
/// the caller intends to hit — passed to the endpoint so it can
/// scope the returned access token.
#[derive(Debug, Clone)]
pub struct JwtBearerRequest {
    /// The OAuth token endpoint URL (used as both `aud` on the
    /// assertion and as the concrete POST target for a real
    /// [`JwtBearerEndpoint`] impl).
    pub token_endpoint: String,
    /// Resource / audience the returned access token is for.
    pub audience: Option<String>,
    /// Scopes to request.
    pub scopes: Vec<String>,
}

/// An OAuth token endpoint that accepts RFC 7523 JWT-bearer
/// assertions.
///
/// `grant_type` is fixed as
/// `urn:ietf:params:oauth:grant-type:jwt-bearer`; the
/// implementation is responsible for setting it on the wire.
/// Concrete impls today:
///
/// - The Slice F test's mock.
/// - A future reqwest-backed impl (Slice F.a) POSTing to a real
///   `.../oauth/token`.
///
/// Returning [`TokenError`] preserves the design §14 invariant:
/// endpoint failure MUST NOT collapse to `AccessToken`.
#[async_trait]
pub trait JwtBearerEndpoint: Send + Sync {
    /// Exchange a signed assertion for an access token.
    async fn exchange(
        &self,
        assertion_jwt: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError>;
}

// -------------------------------------------------------------------------
// PublicJwk
// -------------------------------------------------------------------------

/// The workload's public verifying key expressed as a JWK.
///
/// Fields align 1:1 with wasmos-oidc's [`wasmos_oidc::Jwk`] so a
/// verifier can consume this via `serde_json::from_value` after
/// wrapping in a `{"keys": [...]}` envelope. Empty optional fields
/// are omitted on serialisation so the JWK matches wire expectations
/// for each `kty`.
#[derive(Debug, Clone, Serialize)]
pub struct PublicJwk {
    /// Key ID.
    pub kid: String,
    /// Key type — `OKP` for Ed25519, `EC` for P-256, `RSA` for RSA.
    pub kty: String,
    /// Algorithm — `EdDSA`, `ES256`, `RS256`.
    pub alg: String,
    /// Curve name — `Ed25519` for OKP, `P-256` for EC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crv: Option<String>,
    /// Public-key `x` coordinate / OKP point (base64url).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    /// EC `y` coordinate (base64url).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<String>,
    /// RSA modulus (base64url).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<String>,
    /// RSA public exponent (base64url).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e: Option<String>,
}

// -------------------------------------------------------------------------
// Errors
// -------------------------------------------------------------------------

/// Failure modes for workload-identity operations.
#[derive(Debug, Error)]
pub enum WorkloadIdentityError {
    /// The subject URL did not parse — bad scheme, missing tenant /
    /// name, invalid characters.
    #[error("invalid workload subject: {0}")]
    InvalidSubject(String),

    /// A wasmos-credentials operation failed (open / sign /
    /// public_key).
    #[error("credential error: {0}")]
    Credential(#[from] CredentialError),

    /// A token endpoint call failed.
    #[error("token error: {0}")]
    Token(#[from] TokenError),

    /// JSON encoding of a header / claims payload failed.
    #[error("serialization failure: {0}")]
    Serialization(String),

    /// A signing path failed at a step below the credential handle.
    #[error("signing failure: {0}")]
    Signing(String),

    /// Unexpected internal condition.
    #[error("internal error: {0}")]
    Internal(String),
}

// -------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------

fn split_rsa_public(raw: &[u8]) -> Result<(&[u8], &[u8]), WorkloadIdentityError> {
    if raw.len() < 8 {
        return Err(WorkloadIdentityError::Internal(
            "RSA public key blob shorter than length-prefix header".into(),
        ));
    }
    let n_len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let after_n_len: usize = 4;
    let end_of_n = after_n_len
        .checked_add(n_len)
        .ok_or_else(|| WorkloadIdentityError::Internal("RSA n_len overflows".into()))?;
    if raw.len() < end_of_n + 4 {
        return Err(WorkloadIdentityError::Internal(
            "RSA public key blob shorter than n + e_len header".into(),
        ));
    }
    let n = &raw[after_n_len..end_of_n];
    let e_len = u32::from_be_bytes([
        raw[end_of_n],
        raw[end_of_n + 1],
        raw[end_of_n + 2],
        raw[end_of_n + 3],
    ]) as usize;
    let start_of_e = end_of_n + 4;
    let end_of_e = start_of_e
        .checked_add(e_len)
        .ok_or_else(|| WorkloadIdentityError::Internal("RSA e_len overflows".into()))?;
    if raw.len() < end_of_e {
        return Err(WorkloadIdentityError::Internal(
            "RSA public key blob shorter than n + e".into(),
        ));
    }
    let e = &raw[start_of_e..end_of_e];
    Ok((n, e))
}

// -------------------------------------------------------------------------
// Tests (unit)
// -------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_roundtrips_without_version() {
        let s = WorkloadSubject::parse("wasmos://component/cobalt/terminology").unwrap();
        assert_eq!(s.tenant, "cobalt");
        assert_eq!(s.name, "terminology");
        assert_eq!(s.version, None);
        assert_eq!(s.as_uri(), "wasmos://component/cobalt/terminology");
    }

    #[test]
    fn subject_roundtrips_with_version() {
        let s = WorkloadSubject::parse("wasmos://component/cobalt/terminology?version=v3")
            .unwrap();
        assert_eq!(s.version.as_deref(), Some("v3"));
        assert_eq!(
            s.as_uri(),
            "wasmos://component/cobalt/terminology?version=v3"
        );
    }
}
