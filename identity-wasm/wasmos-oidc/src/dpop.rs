//! DPoP proof-of-possession JWT construction (RFC 9449).
//!
//! DPoP binds a client's private key to an access token — the client
//! signs a fresh short-lived JWT (a "proof") for each protected-resource
//! request, and the resource server checks both the access-token's
//! `cnf.jkt` claim (set by the AS at token-issue time; the WIT
//! `token-extensions.cnf-jkt` field carries this) and the proof's own
//! signature. If a bearer token leaks, the interceptor cannot forge a
//! matching proof because the private key never leaves the credential
//! provider.
//!
//! This module owns the **proof** side of DPoP — signing a JWT that
//! carries the request's HTTP method + URL + a fresh JTI, optionally
//! also the access-token's SHA-256 hash (`ath`) and a server-supplied
//! nonce. The AS side of DPoP (issuing the `cnf.jkt`-bound access
//! token) is a token-endpoint concern and lives in [`wasmos_tokens`].
//!
//! ## Zero-secret discipline
//!
//! [`DpopKey`] holds an [`Arc<CredentialHandle>`], never raw key
//! material. `sign_proof` delegates to
//! [`CredentialHandle::sign`](wasmos_credentials::CredentialHandle::sign)
//! — the private key stays inside the credential provider (software /
//! file / hardware). Design §29 S7 (hardware non-exportability) flows
//! through whichever provider backs the key.
//!
//! ## Deliberate scope
//!
//! - Slice D.d ships proof construction against Ed25519, ES256, RS256.
//!   The credential's algorithm dictates the JOSE `alg`; the JWK
//!   embedded in the header uses the same shape [`crate::Jwk`] does,
//!   so a downstream verifier can consume the header's `jwk` directly.
//! - `htu` normalization strips query + fragment per RFC 9449 §4.3.
//! - RFC 7638 JWK Thumbprint (RFC 9449 §6 `jkt`) is computed with the
//!   canonical member ordering the spec requires.
//! - mTLS-bound tokens (RFC 8705) are a distinct binding mechanism —
//!   not implemented here.

use std::sync::Arc;

use base64::Engine;
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;
use wasmos_credentials::{CredentialError, CredentialHandle, SignatureAlgorithm};

use crate::Jwk;

/// A DPoP signing key — a credential handle plus the caller-chosen
/// `kid` for `cnf.jkt` binding.
///
/// Constructing one binds a workload's signing capability to the DPoP
/// scheme. The `kid` is what a resource server will match against the
/// access token's `cnf.jkt` claim indirectly — the actual match is
/// against the JWK thumbprint (see [`DpopKey::jkt`]), but callers use
/// the `kid` on their side to label which key they mean.
pub struct DpopKey {
    credential: Arc<CredentialHandle>,
    kid: String,
}

impl DpopKey {
    /// Construct a DPoP key wrapping a credential.
    pub fn new(credential: Arc<CredentialHandle>, kid: impl Into<String>) -> Self {
        Self {
            credential,
            kid: kid.into(),
        }
    }

    /// The caller-chosen key identifier. Not the same as `jkt` — the
    /// AS uses `jkt` for the `cnf.jkt` binding; this `kid` is for the
    /// client's own bookkeeping.
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Publish the DPoP public key as a JWK, suitable for embedding
    /// in a DPoP JWT header per RFC 9449 §4.2.
    ///
    /// Field encoding matches [`crate::Jwk`]'s parse-side shape so the
    /// resulting JWK round-trips through [`crate::verify_jwt`] when a
    /// resource server verifies the proof.
    pub async fn public_jwk(&self) -> Result<Jwk, DpopError> {
        let pk = self.credential.public_key().await?;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        match pk.algorithm {
            SignatureAlgorithm::Ed25519 => Ok(Jwk {
                kid: Some(self.kid.clone()),
                alg: Some("EdDSA".into()),
                kty: "OKP".into(),
                crv: Some("Ed25519".into()),
                x: Some(engine.encode(pk.raw.as_ref())),
                y: None,
                n: None,
                e: None,
                use_: None,
            }),
            SignatureAlgorithm::Es256 => {
                let raw = pk.raw.as_ref();
                if raw.len() != 65 || raw[0] != 0x04 {
                    return Err(DpopError::Internal(format!(
                        "ES256 public key has unexpected shape (len={}, prefix={:#x})",
                        raw.len(),
                        raw.first().copied().unwrap_or(0)
                    )));
                }
                let x = engine.encode(&raw[1..33]);
                let y = engine.encode(&raw[33..65]);
                Ok(Jwk {
                    kid: Some(self.kid.clone()),
                    alg: Some("ES256".into()),
                    kty: "EC".into(),
                    crv: Some("P-256".into()),
                    x: Some(x),
                    y: Some(y),
                    n: None,
                    e: None,
                    use_: None,
                })
            }
            SignatureAlgorithm::Rs256 => {
                let raw = pk.raw.as_ref();
                let (n, e) = split_rsa_public(raw)?;
                Ok(Jwk {
                    kid: Some(self.kid.clone()),
                    alg: Some("RS256".into()),
                    kty: "RSA".into(),
                    crv: None,
                    x: None,
                    y: None,
                    n: Some(engine.encode(n)),
                    e: Some(engine.encode(e)),
                    use_: None,
                })
            }
        }
    }

    /// Compute the JWK SHA-256 thumbprint (RFC 7638 / RFC 9449 §6).
    ///
    /// The AS binds this to the access token via the `cnf.jkt` claim;
    /// a resource server compares the value it recomputes from the
    /// DPoP proof's header JWK against the access-token's `cnf.jkt` to
    /// prove the proof was minted by the key the AS knew about.
    ///
    /// The thumbprint canonicalization uses only the JWK members
    /// required by RFC 7638 §3.2 for each `kty`, in alphabetical
    /// order, with no whitespace.
    pub async fn jkt(&self) -> Result<String, DpopError> {
        let jwk = self.public_jwk().await?;
        let canonical = canonical_jwk_json(&jwk)?;
        let digest = Sha256::digest(canonical.as_bytes());
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        Ok(engine.encode(digest))
    }

    /// Sign a fresh DPoP proof JWT (RFC 9449 §4).
    ///
    /// Produces the compact `<b64_header>.<b64_payload>.<b64_signature>`
    /// serialisation. Callers attach the result to the outgoing HTTP
    /// request as `DPoP: <proof>` alongside `Authorization: DPoP <access_token>`.
    ///
    /// # Parameters
    ///
    /// - `method` — HTTP method for the target request, uppercased
    ///   (`GET`, `POST`, …). Emitted verbatim into the `htm` claim.
    /// - `url` — target URL. The `htu` claim carries the normalised
    ///   form (see [`normalize_htu`]).
    /// - `access_token` — when Some, the SHA-256(access_token) hash
    ///   goes into the `ath` claim per RFC 9449 §4.2 — the proof is
    ///   then bound not just to this request but to the specific
    ///   bearer token being presented.
    /// - `nonce` — when Some, echoed into the `nonce` claim per
    ///   RFC 9449 §8 (server-supplied replay-prevention nonces).
    /// - `envelope` — ambient inputs the caller controls
    ///   deterministically (`now`, `jti`).
    pub async fn sign_proof(
        &self,
        method: &str,
        url: &Url,
        access_token: Option<&str>,
        nonce: Option<&str>,
        envelope: &DpopEnvelope,
    ) -> Result<String, DpopError> {
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let alg = match self.credential.algorithm() {
            SignatureAlgorithm::Ed25519 => "EdDSA",
            SignatureAlgorithm::Es256 => "ES256",
            SignatureAlgorithm::Rs256 => "RS256",
        };
        let jwk = self.public_jwk().await?;
        let header = DpopJwtHeader {
            typ: "dpop+jwt",
            alg,
            jwk,
        };
        let payload = build_proof_payload(method, url, access_token, nonce, envelope);

        let header_bytes =
            serde_json::to_vec(&header).map_err(|e| DpopError::Serialization(e.to_string()))?;
        let payload_bytes = serde_json::to_vec(&payload)
            .map_err(|e| DpopError::Serialization(e.to_string()))?;
        let header_b64 = engine.encode(&header_bytes);
        let payload_b64 = engine.encode(&payload_bytes);
        let signing_input = format!("{header_b64}.{payload_b64}");
        let sig = self
            .credential
            .sign(signing_input.as_bytes())
            .await
            .map_err(DpopError::from)?;
        let sig_b64 = engine.encode(sig.raw.as_ref());
        Ok(format!("{signing_input}.{sig_b64}"))
    }
}

/// Ambient / injectable inputs for [`DpopKey::sign_proof`].
///
/// Split from the request shape so tests can pin `now` + `jti` for
/// deterministic byte-level assertions; production callers construct
/// this from `SystemTime::now()` + a UUID-ish random string.
#[derive(Debug, Clone)]
pub struct DpopEnvelope {
    /// Unix-seconds clock reading used for the `iat` claim.
    pub now: u64,
    /// JWT id — a fresh unique value per proof, replay-prevention.
    pub jti: String,
}

/// DPoP-side error taxonomy (design §27 shape).
#[derive(Debug, Error)]
pub enum DpopError {
    /// The underlying credential operation failed.
    #[error("credential error: {0}")]
    Credential(#[from] CredentialError),

    /// The provided URL cannot be normalised into an `htu` value.
    #[error("invalid URL for htu: {0}")]
    InvalidUrl(String),

    /// JSON encoding failure.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// The credential produced an unexpected signature payload.
    #[error("signing error: {0}")]
    Signing(String),

    /// The requested operation is not implemented for this credential
    /// shape.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),

    /// Any provider-side surprise. Log with detail.
    #[error("internal error: {0}")]
    Internal(String),
}

/// Normalize a URL for the DPoP `htu` claim per RFC 9449 §4.3.
///
/// The `htu` claim is the request's canonical URL with query and
/// fragment stripped. Scheme + host + port (if non-default) + path
/// survive. This routine emits the canonical form as a `String`.
pub fn normalize_htu(url: &Url) -> String {
    let mut buf = String::new();
    buf.push_str(url.scheme());
    buf.push_str("://");
    if let Some(host) = url.host_str() {
        buf.push_str(host);
    }
    // Preserve explicit non-default ports; drop default ports so
    // https://api.example.test/data (implicit :443) and
    // https://api.example.test:443/data serialize identically.
    let default_port = match url.scheme() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    };
    if let Some(port) = url.port() {
        if Some(port) != default_port {
            buf.push(':');
            buf.push_str(&port.to_string());
        }
    }
    buf.push_str(url.path());
    buf
}

// -----------------------------------------------------------------------------
// Internal serde shapes
// -----------------------------------------------------------------------------

#[derive(Serialize)]
struct DpopJwtHeader {
    typ: &'static str,
    alg: &'static str,
    jwk: Jwk,
}

#[derive(Serialize)]
struct DpopProofPayload {
    htm: String,
    htu: String,
    iat: u64,
    jti: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<String>,
}

fn build_proof_payload(
    method: &str,
    url: &Url,
    access_token: Option<&str>,
    nonce: Option<&str>,
    envelope: &DpopEnvelope,
) -> DpopProofPayload {
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let ath = access_token.map(|at| {
        let digest = Sha256::digest(at.as_bytes());
        engine.encode(digest)
    });
    DpopProofPayload {
        htm: method.to_owned(),
        htu: normalize_htu(url),
        iat: envelope.now,
        jti: envelope.jti.clone(),
        ath,
        nonce: nonce.map(str::to_owned),
    }
}

/// Build the RFC 7638 canonical JSON for a JWK — alphabetical member
/// order, no whitespace, only the members the spec calls out for the
/// key type.
fn canonical_jwk_json(jwk: &Jwk) -> Result<String, DpopError> {
    match jwk.kty.as_str() {
        "OKP" => {
            let crv = jwk
                .crv
                .as_deref()
                .ok_or_else(|| DpopError::Internal("OKP JWK missing `crv`".into()))?;
            let x = jwk
                .x
                .as_deref()
                .ok_or_else(|| DpopError::Internal("OKP JWK missing `x`".into()))?;
            Ok(format!(
                r#"{{"crv":"{}","kty":"OKP","x":"{}"}}"#,
                crv, x
            ))
        }
        "EC" => {
            let crv = jwk
                .crv
                .as_deref()
                .ok_or_else(|| DpopError::Internal("EC JWK missing `crv`".into()))?;
            let x = jwk
                .x
                .as_deref()
                .ok_or_else(|| DpopError::Internal("EC JWK missing `x`".into()))?;
            let y = jwk
                .y
                .as_deref()
                .ok_or_else(|| DpopError::Internal("EC JWK missing `y`".into()))?;
            Ok(format!(
                r#"{{"crv":"{}","kty":"EC","x":"{}","y":"{}"}}"#,
                crv, x, y
            ))
        }
        "RSA" => {
            let n = jwk
                .n
                .as_deref()
                .ok_or_else(|| DpopError::Internal("RSA JWK missing `n`".into()))?;
            let e = jwk
                .e
                .as_deref()
                .ok_or_else(|| DpopError::Internal("RSA JWK missing `e`".into()))?;
            Ok(format!(
                r#"{{"e":"{}","kty":"RSA","n":"{}"}}"#,
                e, n
            ))
        }
        other => Err(DpopError::Unsupported(match other {
            "oct" => "symmetric JWK not supported for DPoP",
            _ => "unknown kty for DPoP thumbprint",
        })),
    }
}

/// Parse a wasmos-credentials RS256 public-key blob.
///
/// The blob shape is `|n_len:u32 BE|n|e_len:u32 BE|e|` — documented in
/// `wasmos-credentials::software`.
fn split_rsa_public(raw: &[u8]) -> Result<(&[u8], &[u8]), DpopError> {
    if raw.len() < 8 {
        return Err(DpopError::Internal(
            "RSA public key blob shorter than length-prefix header".into(),
        ));
    }
    let n_len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let after_n_len: usize = 4;
    let end_of_n = after_n_len
        .checked_add(n_len)
        .ok_or_else(|| DpopError::Internal("RSA n_len overflows".into()))?;
    if raw.len() < end_of_n + 4 {
        return Err(DpopError::Internal(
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
        .ok_or_else(|| DpopError::Internal("RSA e_len overflows".into()))?;
    if raw.len() < end_of_e {
        return Err(DpopError::Internal(
            "RSA public key blob shorter than n + e".into(),
        ));
    }
    let e = &raw[start_of_e..end_of_e];
    Ok((n, e))
}
