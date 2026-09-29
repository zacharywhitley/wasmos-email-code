//! WasmOS OIDC / OAuth 2.x client substrate (design §16).
//!
//! Task-oriented API — not an OIDC framework. Callers reach for a
//! discovery document, verify a JWT against a JWKS, or hand a
//! [`TokenEndpoint`]-shaped call to `wasmos-tokens`. This crate does
//! not embed refresh, scheduling, storage, or an authorization-code
//! flow — those live in `wasmos-tokens` (cache + refresh) and future
//! follow-on crates (browser-side PKCE, resource-server introspection,
//! DPoP).
//!
//! ## Scope in Slice D
//!
//! - [`Issuer`] — validated HTTPS URL, no path components.
//! - [`DiscoveryDocument`] — the well-known-config payload shape.
//! - [`Jwks`] / [`Jwk`] / [`KeyKind`] — post-parse view of the JWKS
//!   endpoint's payload.
//! - [`HttpClient`] — abstracted HTTP GET so tests use a mock and the
//!   real reqwest-backed impl lands in `wasmos-oidc-reqwest`
//!   (follow-on, not written here).
//! - [`discover`] and [`fetch_jwks`] — the two client-side network
//!   moves.
//! - [`verify_jwt`] — Ed25519 JWT verification with issuer + audience
//!   + expiry + not-before + clock-skew checks (design §14 token
//!   model shape; design §29 S5 "issuer/audience validation must not
//!   degrade to signature-only").
//!
//! ## Deferred to follow-on slices
//!
//! - **RS256 / ES256 verify** — the algorithm branches surface
//!   [`OidcError::Unsupported`]. Adding them means bringing in a
//!   crypto crate that speaks each JWA (currently ed25519-dalek is
//!   the only signature crate in the identity-wasm workspace).
//! - **PKCE helpers** — [design §16] lists them as client territory
//!   but they belong with the authorization-code flow, which itself
//!   is a browser-side concern.
//! - **Token exchange (RFC 8693)** — no consumer needs it today.
//! - **DPoP proof construction** — same.
//!
//! ## The verify contract
//!
//! [`verify_jwt`] is sync because Ed25519 verification is CPU-bound
//! and callers may run it on request-critical paths where an `.await`
//! is undesired. HTTP moves stay async.

#![deny(missing_docs)]

#[cfg(feature = "reqwest")]
pub mod reqwest_client;
#[cfg(feature = "reqwest")]
pub use reqwest_client::ReqwestHttpClient;

pub mod pkce;
pub use pkce::{PkceChallenge, PkceChallengeMethod, PkceVerifier};

pub mod dpop;
pub use dpop::{normalize_htu, DpopEnvelope, DpopError, DpopKey};

pub mod mtls;
pub use mtls::{compute_x5t_s256, verify_x5t_s256, MtlsBinding};

pub mod authorization_url;
pub use authorization_url::{
    parse_redirect_callback, AuthorizationRequestBuilder, RedirectCallback, RedirectError,
    RedirectResponseError,
};

use std::hash::{Hash, Hasher};

use async_trait::async_trait;
use base64::Engine;
use bytes::Bytes;
use ed25519_dalek::{Signature as EdSignature, Verifier, VerifyingKey};
use p256::ecdsa::{Signature as P256Signature, VerifyingKey as P256VerifyingKey};
use rsa::pkcs1v15::{Signature as RsaSignature, VerifyingKey as RsaVerifyingKey};
use rsa::sha2::Sha256;
use rsa::signature::Verifier as RsaVerifier;
use rsa::{BigUint, RsaPublicKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// A validated OIDC issuer.
///
/// Wraps a `url::Url` restricted to `https://` scheme with no path,
/// query, or fragment. The discovery document at
/// `{issuer}/.well-known/openid-configuration` is expected to echo
/// this same string back in its `issuer` claim — [`discover`] enforces
/// that match (design §29 S5 issuer validation invariant).
#[derive(Debug, Clone)]
pub struct Issuer(Url);

impl Issuer {
    /// Parse an issuer string.
    ///
    /// Requires: `https://` scheme, non-empty host, no path/query/fragment.
    /// Returns [`OidcError::InvalidUrl`] on anything else.
    pub fn parse(s: &str) -> Result<Self, OidcError> {
        let url = Url::parse(s).map_err(|e| OidcError::InvalidUrl(e.to_string()))?;
        if url.scheme() != "https" {
            return Err(OidcError::InvalidUrl(format!(
                "issuer must be https, got scheme {}",
                url.scheme()
            )));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(OidcError::InvalidUrl("issuer requires a host".into()));
        }
        if url.path() != "" && url.path() != "/" {
            return Err(OidcError::InvalidUrl(format!(
                "issuer must not carry a path, got {}",
                url.path()
            )));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(OidcError::InvalidUrl(
                "issuer must not carry query or fragment".into(),
            ));
        }
        Ok(Self(url))
    }

    /// The issuer's URL representation.
    pub fn as_url(&self) -> &Url {
        &self.0
    }

    /// The discovery endpoint URL — `{issuer}/.well-known/openid-configuration`.
    pub fn discovery_url(&self) -> Url {
        let mut u = self.0.clone();
        // Strip trailing slash so we always join to `/.well-known/...`.
        u.set_path("/.well-known/openid-configuration");
        u
    }
}

impl AsRef<str> for Issuer {
    fn as_ref(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Display for Issuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl PartialEq for Issuer {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

impl Eq for Issuer {}

impl Hash for Issuer {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

/// OpenID Connect discovery document — the subset [`discover`] parses
/// from `{issuer}/.well-known/openid-configuration`.
///
/// Additional fields the OIDC spec lists (userinfo_endpoint,
/// registration_endpoint, scopes_supported, subject_types_supported,
/// etc.) are ignored today. Slice D consumers do not need them; when
/// they do, add them here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryDocument {
    /// The issuer identifier — MUST match the `Issuer` used to fetch
    /// this document, per OIDC discovery §3 and design §29 S5.
    pub issuer: String,
    /// Authorization endpoint for the authorization-code flow.
    /// Optional today because Slice D does not implement that flow.
    #[serde(default)]
    pub authorization_endpoint: Option<Url>,
    /// Token endpoint — POST target for `client_credentials` /
    /// `refresh_token` / `authorization_code` / etc.
    pub token_endpoint: Url,
    /// JWKS endpoint URI — hands back a [`Jwks`] on GET.
    pub jwks_uri: Url,
    /// Response types the provider supports. Slice D doesn't inspect
    /// this beyond passing it through for logging.
    #[serde(default)]
    pub response_types_supported: Vec<String>,
    /// OAuth 2 grant types the provider supports. `wasmos-tokens`'
    /// `ClientCredentialsProvider` requires `"client_credentials"`
    /// to appear here for its acquire path to make sense.
    #[serde(default)]
    pub grant_types_supported: Vec<String>,
    /// Signing algorithms the provider will use on id_tokens.
    /// [`verify_jwt`] rejects tokens signed with algorithms not in
    /// this list when the caller opts in.
    #[serde(default)]
    pub id_token_signing_alg_values_supported: Vec<String>,
}

/// JWKS payload as returned by the `jwks_uri` endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jwks {
    /// Keys the provider advertises. During rotation more than one
    /// may appear (design §28 rotation semantic).
    pub keys: Vec<Jwk>,
}

impl Jwks {
    /// Look up a JWK by `kid`. Returns the first match (kids are
    /// spec-required unique per JWKS).
    pub fn find_by_kid(&self, kid: &str) -> Option<&Jwk> {
        self.keys.iter().find(|k| k.kid.as_deref() == Some(kid))
    }

    /// Look up the sole JWK for a given `alg` — returns `Some` only
    /// when exactly one key matches. Used when a JWT header carries
    /// no `kid` but the JWKS narrows to one candidate.
    pub fn find_unique_by_alg(&self, alg: &str) -> Option<&Jwk> {
        let mut matches = self.keys.iter().filter(|k| k.alg.as_deref() == Some(alg));
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }
}

/// A JSON Web Key.
///
/// Parses OKP Ed25519 (RFC 8037), EC P-256 (RFC 7518 §6.2), and RSA
/// (RFC 7518 §6.3). Extra fields ignored by `serde` — real-world
/// providers (Auth0, Google, Microsoft, Okta) attach `x5c`,
/// `x5t#S256`, `key_ops`, `iat`, etc., so `Jwk` is tolerant.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jwk {
    /// Key ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>,
    /// Algorithm — `EdDSA`, `ES256`, `RS256`, etc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    /// Key type — `OKP` for Ed25519, `EC` for P-256, `RSA` for RSA.
    pub kty: String,
    /// Curve name — `Ed25519` for OKP, `P-256` for EC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crv: Option<String>,
    /// Public-key material — the Ed25519 point (OKP) or the EC x
    /// coordinate (base64url).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    /// EC y coordinate (base64url). Ignored for OKP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<String>,
    /// RSA modulus (base64url).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<String>,
    /// RSA public exponent (base64url).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<String>,
    /// Public key use — `sig` or `enc`. Slice D does not enforce it.
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>,
}

impl Jwk {
    /// Convert this JWK into a [`KeyKind`] the verifier can consume.
    /// Returns [`KeyKind::Unsupported`] for algorithms this crate does
    /// not implement.
    pub fn key_kind(&self) -> Result<KeyKind, OidcError> {
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;

        // OKP Ed25519 (RFC 8037).
        if self.kty == "OKP" && self.crv.as_deref() == Some("Ed25519") {
            let x = self.x.as_deref().ok_or(OidcError::ParseError(
                "OKP Ed25519 JWK missing `x` public key".into(),
            ))?;
            let bytes = engine
                .decode(x)
                .map_err(|e| OidcError::ParseError(format!("bad base64url in JWK `x`: {e}")))?;
            if bytes.len() != 32 {
                return Err(OidcError::ParseError(format!(
                    "Ed25519 public key must be 32 bytes, got {}",
                    bytes.len()
                )));
            }
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            return Ok(KeyKind::Ed25519(arr));
        }

        // EC P-256 (RFC 7518 §6.2, JWA ES256).
        if self.kty == "EC" && self.crv.as_deref() == Some("P-256") {
            let x_b64 = self.x.as_deref().ok_or(OidcError::ParseError(
                "EC P-256 JWK missing `x`".into(),
            ))?;
            let y_b64 = self.y.as_deref().ok_or(OidcError::ParseError(
                "EC P-256 JWK missing `y`".into(),
            ))?;
            let x = engine
                .decode(x_b64)
                .map_err(|e| OidcError::ParseError(format!("bad base64url in JWK `x`: {e}")))?;
            let y = engine
                .decode(y_b64)
                .map_err(|e| OidcError::ParseError(format!("bad base64url in JWK `y`: {e}")))?;
            if x.len() != 32 || y.len() != 32 {
                return Err(OidcError::ParseError(format!(
                    "P-256 coordinates must each be 32 bytes, got x={} y={}",
                    x.len(),
                    y.len()
                )));
            }
            return Ok(KeyKind::Es256 {
                x: Bytes::from(x),
                y: Bytes::from(y),
            });
        }

        // RSA (RFC 7518 §6.3, JWA RS256).
        if self.kty == "RSA" {
            let n_b64 = self
                .n
                .as_deref()
                .ok_or(OidcError::ParseError("RSA JWK missing `n`".into()))?;
            let e_b64 = self
                .e
                .as_deref()
                .ok_or(OidcError::ParseError("RSA JWK missing `e`".into()))?;
            let n = engine
                .decode(n_b64)
                .map_err(|err| OidcError::ParseError(format!("bad base64url in JWK `n`: {err}")))?;
            let e = engine
                .decode(e_b64)
                .map_err(|err| OidcError::ParseError(format!("bad base64url in JWK `e`: {err}")))?;
            return Ok(KeyKind::Rs256 {
                n: Bytes::from(n),
                e: Bytes::from(e),
            });
        }

        Ok(KeyKind::Unsupported)
    }
}

/// Post-parse view of a JWK.
///
/// [`Jwk::key_kind`] projects the raw JWK shape into this enum so
/// [`verify_jwt`] does not have to reason about `kty` / `crv` /
/// base64url encoding — it just matches on this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyKind {
    /// Ed25519 public key (32 bytes of the Edwards y coordinate + sign
    /// bit encoded per RFC 8032).
    Ed25519([u8; 32]),
    /// ECDSA P-256 public key — the raw curve coordinates. Downstream
    /// [`verify_jwt`] rebuilds the SEC1 uncompressed point
    /// (`0x04 || x || y`) and calls `p256::ecdsa::VerifyingKey::from_sec1_bytes`.
    Es256 {
        /// P-256 curve x coordinate (32 bytes big-endian).
        x: Bytes,
        /// P-256 curve y coordinate (32 bytes big-endian).
        y: Bytes,
    },
    /// RSA public key — modulus (`n`) and public exponent (`e`) as
    /// big-endian bytes. Downstream [`verify_jwt`] rebuilds
    /// `rsa::RsaPublicKey::new(BigUint::from_bytes_be(n), BigUint::from_bytes_be(e))`.
    Rs256 {
        /// RSA modulus, big-endian.
        n: Bytes,
        /// RSA public exponent, big-endian (typically `0x01 0x00 0x01`).
        e: Bytes,
    },
    /// JWK is well-formed but its algorithm is not one this crate
    /// verifies. Callers must not treat this as a hard error at parse
    /// time — a JWKS may carry a mix of algorithms during rotation.
    Unsupported,
}

/// HTTP response shape consumed by [`HttpClient`] callers.
///
/// Slice D only reads GET bodies. `content-type` is not inspected —
/// discovery + JWKS endpoints are spec-required to serve JSON.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Bytes,
}

/// Abstract HTTP GET.
///
/// Callers hand this trait to [`discover`] and [`fetch_jwks`]. The
/// production implementation (reqwest-backed) lives in its own
/// follow-on crate so this substrate stays runtime-agnostic — a
/// browser-side wasmos consumer using the browser `fetch` API can
/// implement `HttpClient` the same way, and tests use an in-file
/// mock.
#[async_trait]
pub trait HttpClient: Send + Sync {
    /// GET `url` and return the response.
    ///
    /// Implementations MUST propagate transport errors as
    /// [`OidcError::Http`] with `status = 0`; a non-2xx server
    /// response comes back as [`OidcError::Http`] with the actual
    /// status. Callers only accept `200`.
    async fn get(&self, url: &str) -> Result<HttpResponse, OidcError>;
}

/// Fetch and parse the discovery document at
/// `{issuer}/.well-known/openid-configuration`.
///
/// Validates that the returned `issuer` claim matches the issuer used
/// to fetch it (OIDC discovery §3, design §29 S5). Returns an
/// [`OidcError::IssuerMismatch`] on drift — this is a security
/// invariant, not a parse convenience.
pub async fn discover(
    issuer: &Issuer,
    http: &dyn HttpClient,
) -> Result<DiscoveryDocument, OidcError> {
    let url = issuer.discovery_url();
    let resp = http.get(url.as_str()).await?;
    if resp.status != 200 {
        return Err(OidcError::Http {
            status: resp.status,
            body: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    let doc: DiscoveryDocument = serde_json::from_slice(&resp.body)
        .map_err(|e| OidcError::ParseError(format!("discovery document: {e}")))?;
    if doc.issuer != issuer.as_ref().trim_end_matches('/') && doc.issuer != issuer.as_ref() {
        return Err(OidcError::IssuerMismatch {
            expected: issuer.as_ref().to_owned(),
            actual: doc.issuer.clone(),
        });
    }
    Ok(doc)
}

/// Fetch and parse a JWKS payload from `uri`.
///
/// No trust decision happens here — the returned [`Jwks`] is data.
/// [`verify_jwt`] is what actually decides which of its keys signs
/// a given token.
pub async fn fetch_jwks(uri: &Url, http: &dyn HttpClient) -> Result<Jwks, OidcError> {
    let resp = http.get(uri.as_str()).await?;
    if resp.status != 200 {
        return Err(OidcError::Http {
            status: resp.status,
            body: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| OidcError::ParseError(format!("jwks: {e}")))
}

/// Parameters for [`verify_jwt`] — what the caller expects the token
/// to say about itself.
///
/// The default `clock_skew_seconds` of 60 is design §17's
/// "configurable skew" default. Callers running on strict clocks
/// (e.g. attested TPM time) may pass `0`.
#[derive(Debug, Clone)]
pub struct VerifyOptions {
    /// The `iss` claim MUST equal this exactly.
    pub expected_issuer: String,
    /// The token's `aud` claim (string or list) MUST intersect this.
    /// Empty here means "no audience check" — Slice D allows it but
    /// callers doing real bearer-token verification should always
    /// pin at least one audience.
    pub expected_audiences: Vec<String>,
    /// Clock skew tolerance in seconds. `exp` must satisfy
    /// `exp > now - skew`; `nbf` (if present) must satisfy
    /// `nbf <= now + skew`.
    pub clock_skew_seconds: u64,
}

impl VerifyOptions {
    /// Constructor with the design §17 default skew (60 s).
    pub fn new(expected_issuer: impl Into<String>) -> Self {
        Self {
            expected_issuer: expected_issuer.into(),
            expected_audiences: Vec::new(),
            clock_skew_seconds: 60,
        }
    }

    /// Add an expected audience. May be called multiple times.
    pub fn with_audience(mut self, audience: impl Into<String>) -> Self {
        self.expected_audiences.push(audience.into());
        self
    }

    /// Override the clock skew.
    pub fn with_clock_skew(mut self, seconds: u64) -> Self {
        self.clock_skew_seconds = seconds;
        self
    }
}

/// Parsed JWT header (JOSE §4). Slice D only inspects `alg` and `kid`.
#[derive(Debug, Clone, Deserialize)]
pub struct JwtHeader {
    /// JOSE algorithm — `EdDSA`, `ES256`, `RS256`, etc.
    pub alg: String,
    /// Key ID pointing into the JWKS. Optional per JOSE spec.
    #[serde(default)]
    pub kid: Option<String>,
    /// Header `typ` — `JWT`, `at+jwt`, `logout+jwt`, etc.
    /// Not enforced today; carried through for consumer inspection.
    #[serde(default)]
    #[allow(dead_code)]
    pub typ: Option<String>,
}

/// A verified JWT — the return of [`verify_jwt`] on the happy path.
#[derive(Debug, Clone)]
pub struct VerifiedJwt {
    /// The parsed JOSE header.
    pub header: JwtHeader,
    /// Raw claims payload. Callers deserialize their own claim shape
    /// with `serde_json::from_value` when they need structure.
    pub claims: serde_json::Value,
    /// The JWK id that verified this token (either from the header's
    /// `kid` or the JWKS's single matching key).
    pub kid: Option<String>,
}

/// Verify a JWT.
///
/// The check sequence, in order:
/// 1. Split on `.` into three base64url segments.
/// 2. Base64url-decode the header, parse into [`JwtHeader`].
/// 3. Resolve the JWK — by `kid` if present, else by unique `alg`.
/// 4. If the JWK's algorithm is not Ed25519, return
///    [`OidcError::Unsupported`] (Slice D scope).
/// 5. Signature-verify `<header>.<claims>` (ASCII bytes) against the
///    JWK's Ed25519 public key.
/// 6. Parse claims as JSON; validate `iss`, `aud`, `exp`, `nbf`.
/// 7. Return [`VerifiedJwt`].
///
/// Time comes in via `now` (unix seconds) so tests can inject a
/// clock and production callers pass wall-clock time. This crate
/// deliberately does not call `SystemTime::now()` — that mixes
/// non-determinism into a verifier that is otherwise pure.
pub fn verify_jwt(
    token: &str,
    jwks: &Jwks,
    opts: &VerifyOptions,
    now: u64,
) -> Result<VerifiedJwt, OidcError> {
    let mut parts = token.split('.');
    let header_b64 = parts.next().ok_or(OidcError::ParseError("empty JWT".into()))?;
    let claims_b64 = parts.next().ok_or(OidcError::ParseError(
        "JWT missing claims segment".into(),
    ))?;
    let sig_b64 = parts.next().ok_or(OidcError::ParseError(
        "JWT missing signature segment".into(),
    ))?;
    if parts.next().is_some() {
        return Err(OidcError::ParseError(
            "JWT has more than three segments".into(),
        ));
    }

    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let header_bytes = engine
        .decode(header_b64)
        .map_err(|e| OidcError::ParseError(format!("bad base64url in JWT header: {e}")))?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| OidcError::ParseError(format!("JWT header not JSON: {e}")))?;

    // Resolve JWK.
    let (jwk_kid, jwk) = match header.kid.as_deref() {
        Some(kid) => {
            let jwk = jwks.find_by_kid(kid).ok_or_else(|| OidcError::UnknownKey {
                kid: Some(kid.to_owned()),
            })?;
            (Some(kid.to_owned()), jwk)
        }
        None => {
            let jwk = jwks
                .find_unique_by_alg(&header.alg)
                .ok_or(OidcError::UnknownKey { kid: None })?;
            (jwk.kid.clone(), jwk)
        }
    };

    let key_kind = jwk.key_kind()?;

    // Signature covers `<header_b64>.<claims_b64>` — ASCII bytes.
    let mut signed = Vec::with_capacity(header_b64.len() + 1 + claims_b64.len());
    signed.extend_from_slice(header_b64.as_bytes());
    signed.push(b'.');
    signed.extend_from_slice(claims_b64.as_bytes());

    let sig_bytes = engine
        .decode(sig_b64)
        .map_err(|e| OidcError::ParseError(format!("bad base64url in JWT signature: {e}")))?;

    // Dispatch verify by JOSE `alg` header. The JWK's key_kind must
    // agree — a mismatched alg/kty pair is a signature-invalid case,
    // not a parse case: forging a header does not become a soft error.
    match header.alg.as_str() {
        "EdDSA" => {
            let pk_bytes = match key_kind {
                KeyKind::Ed25519(bytes) => bytes,
                KeyKind::Es256 { .. } | KeyKind::Rs256 { .. } | KeyKind::Unsupported => {
                    return Err(OidcError::SignatureInvalid);
                }
            };
            let verifying_key = VerifyingKey::from_bytes(&pk_bytes)
                .map_err(|e| OidcError::ParseError(format!("bad Ed25519 public key: {e}")))?;
            if sig_bytes.len() != 64 {
                return Err(OidcError::SignatureInvalid);
            }
            let mut arr = [0u8; 64];
            arr.copy_from_slice(&sig_bytes);
            let sig = EdSignature::from_bytes(&arr);
            verifying_key
                .verify(&signed, &sig)
                .map_err(|_| OidcError::SignatureInvalid)?;
        }
        "ES256" => {
            let (x, y) = match key_kind {
                KeyKind::Es256 { x, y } => (x, y),
                _ => return Err(OidcError::SignatureInvalid),
            };
            // Rebuild SEC1 uncompressed point (0x04 || X || Y).
            let mut sec1 = Vec::with_capacity(1 + x.len() + y.len());
            sec1.push(0x04);
            sec1.extend_from_slice(&x);
            sec1.extend_from_slice(&y);
            let verifying_key = P256VerifyingKey::from_sec1_bytes(&sec1)
                .map_err(|e| OidcError::ParseError(format!("bad P-256 public key: {e}")))?;
            // ES256 wire signature is IEEE P1363 (r || s, 64 bytes).
            if sig_bytes.len() != 64 {
                return Err(OidcError::SignatureInvalid);
            }
            let sig = P256Signature::from_slice(&sig_bytes)
                .map_err(|_| OidcError::SignatureInvalid)?;
            verifying_key
                .verify(&signed, &sig)
                .map_err(|_| OidcError::SignatureInvalid)?;
        }
        "RS256" => {
            let (n, e) = match key_kind {
                KeyKind::Rs256 { n, e } => (n, e),
                _ => return Err(OidcError::SignatureInvalid),
            };
            let n = BigUint::from_bytes_be(&n);
            let e = BigUint::from_bytes_be(&e);
            let public_key = RsaPublicKey::new(n, e)
                .map_err(|err| OidcError::ParseError(format!("bad RSA public key: {err}")))?;
            let verifying_key = RsaVerifyingKey::<Sha256>::new(public_key);
            let sig = RsaSignature::try_from(sig_bytes.as_slice())
                .map_err(|_| OidcError::SignatureInvalid)?;
            verifying_key
                .verify(&signed, &sig)
                .map_err(|_| OidcError::SignatureInvalid)?;
        }
        other => {
            return Err(OidcError::Unsupported(match other {
                "ES384" => "ES384 signature verify not supported",
                "ES512" => "ES512 signature verify not supported",
                "RS384" => "RS384 signature verify not supported",
                "RS512" => "RS512 signature verify not supported",
                "PS256" => "PS256 signature verify not supported",
                "PS384" => "PS384 signature verify not supported",
                "PS512" => "PS512 signature verify not supported",
                _ => "JWT alg not supported",
            }));
        }
    }

    // Signature good — now parse and validate claims.
    let claims_bytes = engine
        .decode(claims_b64)
        .map_err(|e| OidcError::ParseError(format!("bad base64url in JWT claims: {e}")))?;
    let claims: serde_json::Value = serde_json::from_slice(&claims_bytes)
        .map_err(|e| OidcError::ParseError(format!("JWT claims not JSON: {e}")))?;

    // iss check.
    let iss_actual = claims
        .get("iss")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if iss_actual != opts.expected_issuer {
        return Err(OidcError::IssuerMismatch {
            expected: opts.expected_issuer.clone(),
            actual: iss_actual.to_owned(),
        });
    }

    // aud check — intersection with expected list.
    if !opts.expected_audiences.is_empty() {
        let mut token_auds: Vec<String> = Vec::new();
        match claims.get("aud") {
            Some(serde_json::Value::String(s)) => token_auds.push(s.clone()),
            Some(serde_json::Value::Array(arr)) => {
                for a in arr {
                    if let Some(s) = a.as_str() {
                        token_auds.push(s.to_owned());
                    }
                }
            }
            _ => {}
        }
        let intersects = token_auds
            .iter()
            .any(|a| opts.expected_audiences.iter().any(|e| e == a));
        if !intersects {
            return Err(OidcError::AudienceMismatch {
                expected: opts.expected_audiences.clone(),
                actual: token_auds,
            });
        }
    }

    // exp check.
    if let Some(exp) = claims.get("exp").and_then(serde_json::Value::as_u64) {
        // Underflow-safe skew subtraction.
        let floor = now.saturating_sub(opts.clock_skew_seconds);
        if exp <= floor {
            return Err(OidcError::Expired);
        }
    }

    // nbf check (optional per spec).
    if let Some(nbf) = claims.get("nbf").and_then(serde_json::Value::as_u64) {
        let ceiling = now.saturating_add(opts.clock_skew_seconds);
        if nbf > ceiling {
            return Err(OidcError::NotYetValid);
        }
    }

    Ok(VerifiedJwt {
        header,
        claims,
        kid: jwk_kid,
    })
}

/// Errors from OIDC client operations.
///
/// Follows design §27 shape: distinguish failure modes so callers
/// render meaningful UX and audit without parsing strings. A `deny`
/// decision from higher layers is not modelled here; this enum is
/// strictly about client-side plumbing + JWT verify.
#[derive(Debug, Error)]
pub enum OidcError {
    /// HTTP transport or non-2xx server response. `status = 0` means
    /// the transport itself failed (DNS, connect, TLS).
    #[error("HTTP error {status}: {body}")]
    Http {
        /// HTTP status code, or 0 on transport failure.
        status: u16,
        /// Body or transport error text.
        body: String,
    },

    /// Malformed URL — issuer, JWKS URI, or discovery endpoint URL.
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    /// JSON deserialization failure or malformed base64url.
    #[error("parse error: {0}")]
    ParseError(String),

    /// JWT signature failed to verify.
    #[error("JWT signature invalid")]
    SignatureInvalid,

    /// JWT `exp` is in the past (with skew applied).
    #[error("JWT expired")]
    Expired,

    /// JWT `nbf` is in the future (with skew applied).
    #[error("JWT not yet valid")]
    NotYetValid,

    /// The token's `iss` claim did not match the caller's expectation.
    #[error("issuer mismatch: expected `{expected}`, got `{actual}`")]
    IssuerMismatch {
        /// The issuer the caller expected.
        expected: String,
        /// The `iss` claim the token actually carried.
        actual: String,
    },

    /// The token's `aud` claim did not intersect the caller's
    /// expected audience set.
    #[error("audience mismatch: expected one of {expected:?}, got {actual:?}")]
    AudienceMismatch {
        /// The audiences the caller expected.
        expected: Vec<String>,
        /// The audiences the token actually carried.
        actual: Vec<String>,
    },

    /// The JWKS did not contain a key matching the JWT header's `kid`
    /// (or, absent `kid`, no unique key of the header's `alg`).
    #[error("no JWKS entry for kid {kid:?}")]
    UnknownKey {
        /// The JWT header's `kid`, if any.
        kid: Option<String>,
    },

    /// The requested operation is not implemented in Slice D.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),

    /// Anything else — provider-side surprise. Log with detail.
    #[error("internal error: {0}")]
    Internal(String),
}
