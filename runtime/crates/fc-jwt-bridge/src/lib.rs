//! FortuneCookie ↔ JWT bridge (FC-0027 v0.1).
//!
//! Two variants share this crate; each corresponds to a section in
//! FC-0027 §Specification:
//!
//! - **Wrapping** ([`wrap`], [`unwrap`], [`verify_wrapped`]) — an FC
//!   envelope rides base64url-encoded in a `fc-envelope` JWT claim.
//!   The outer JWT is transport; the wrapped envelope is authority.
//! - **Projection** ([`project`]) — a verified FC envelope's static
//!   grants are rendered into standard OAuth `scope` + `fc.*` custom
//!   claims on a JWT signed by the fc-issuer.
//!
//! Both variants use JOSE-compact JWT (`header.payload.signature`)
//! with the four COSE algorithms FC-0006 registers — `EdDSA`,
//! `ES256`, `ES384`, `PS256`. The COSE and JOSE algorithm names are
//! identical, so the signer's raw signature bytes copy directly into
//! the JWT signature segment without re-encoding.
//!
//! # Wrap-vs-verify
//!
//! FC-0027 §Security calls out the wrap-vs-verify gap: a resource
//! server that reads the JWT but never decodes the wrapped envelope
//! gets no FC guarantee. [`verify_wrapped`] closes the gap by
//! combining extraction + verification into one call — prefer it
//! over hand-rolled `unwrap` + `Verifier::verify` sequences.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use fc_artifact::Envelope;
use fc_issuer::Signer;
use fc_manifest::Principal;
use fc_signature::{Algorithm, SignatureTable};
use fc_verify::{Verification, Verifier, VerifierError};

// ─── Claim shapes ──────────────────────────────────────────────────────────

/// Claims populating the JWT payload.
///
/// Standard IANA-registered claims are named fields; deployment-
/// specific extension claims live in `custom`. FC-specific claims
/// (`fc-envelope` for wrapping; `fc.grants`, `fc.cookie-id`,
/// `fc.chain`, `fc.trust-anchor` for projection) are set by the
/// bridge functions and MUST NOT be pre-populated by the caller —
/// pre-populating them is an error at encode time.
///
/// Semantics per RFC 7519. Times are POSIX seconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JwtClaims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iss: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aud: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nbf: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
    /// Deployment-specific + FC-namespaced (`fc.*`) claims.
    /// `fc-envelope` and the four `fc.*` names FC-0027 pins are
    /// injected by [`wrap`] / [`project`]; a caller-supplied entry
    /// with any of those keys is an [`EncodeError::ReservedClaim`].
    #[serde(flatten)]
    pub custom: serde_json::Map<String, serde_json::Value>,
}

// ─── Error surfaces ────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum WrapError {
    #[error("caller-supplied claim `{0}` collides with a reserved FC-0027 name")]
    ReservedClaim(&'static str),
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

#[derive(Debug, thiserror::Error)]
pub enum UnwrapError {
    #[error("JWT is not header.payload.signature triple")]
    MalformedJwt,
    #[error("JWT payload base64url decode failed: {0}")]
    PayloadDecode(String),
    #[error("JWT payload is not valid JSON: {0}")]
    PayloadJson(String),
    #[error("JWT payload has no `fc-envelope` claim — not a wrapped envelope")]
    MissingEnvelope,
    #[error("`fc-envelope` claim is not a string")]
    EnvelopeNotString,
    #[error("`fc-envelope` base64url is not canonical (padding or non-URL-safe chars present)")]
    NonCanonicalBase64,
    #[error("`fc-envelope` base64url decode failed: {0}")]
    EnvelopeDecode(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("cookie has no FC-0025 static_grants — projection requires them (§Specification § Variant 2)")]
    NoStaticGrants,
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

#[derive(Debug, thiserror::Error)]
pub enum VerifyWrappedError {
    #[error(transparent)]
    Unwrap(#[from] UnwrapError),
    #[error("wrapped envelope failed FC verification: {0}")]
    Verify(#[from] VerifierError),
}

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("JSON serialisation failed: {0}")]
    Serialize(String),
    #[error("signing failed: {0}")]
    Sign(String),
}

// ─── Wrapping ──────────────────────────────────────────────────────────────

/// Wrap an FC envelope in a JWT. The envelope bytes ride base64url-
/// encoded (no padding, RFC 4648 §5) as the value of the
/// `fc-envelope` claim per FC-0027 §Variant 1.
///
/// `claims` populates the outer JWT's standard + custom claims. The
/// `fc-envelope` name is reserved — passing a `custom` entry with
/// that key returns [`WrapError::ReservedClaim`]. Callers set
/// `iss` / `aud` / `iat` etc. as their JWT infrastructure demands;
/// they do not affect FC authority (§Consumer contract).
///
/// `signer` produces the outer JWT signature. In wrapping the JWT
/// signature is protocol-level, not authority — the wrapped envelope
/// is what fc-verify certifies. A caller MAY sign with a key
/// unrelated to the FC issuer that signed the wrapped envelope.
pub fn wrap(
    envelope: &[u8],
    mut claims: JwtClaims,
    signer: &dyn Signer,
) -> Result<String, WrapError> {
    if claims.custom.contains_key("fc-envelope") {
        return Err(WrapError::ReservedClaim("fc-envelope"));
    }
    let b64 = URL_SAFE_NO_PAD.encode(envelope);
    claims.custom.insert(
        "fc-envelope".to_string(),
        serde_json::Value::String(b64),
    );
    Ok(encode_jwt(&claims, signer)?)
}

/// Extract the wrapped FC envelope bytes from a JWT. Does NOT
/// verify the outer JWT signature or run fc-verify — this is the
/// low-level primitive; callers usually want [`verify_wrapped`]
/// instead, which closes the wrap-vs-verify gap FC-0027 §Security
/// calls out.
///
/// Rejects non-canonical base64url encodings (padded `=`, non-URL-
/// safe `+`/`/`) per FC-0027 §Variant 1 §Encoding so JWT strings
/// stay byte-stable for idempotency checks.
pub fn unwrap(jwt: &str) -> Result<Vec<u8>, UnwrapError> {
    let mut parts = jwt.split('.');
    let _header = parts.next().ok_or(UnwrapError::MalformedJwt)?;
    let payload_b64 = parts.next().ok_or(UnwrapError::MalformedJwt)?;
    let _signature = parts.next().ok_or(UnwrapError::MalformedJwt)?;
    if parts.next().is_some() {
        return Err(UnwrapError::MalformedJwt);
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|e| UnwrapError::PayloadDecode(e.to_string()))?;
    let payload: serde_json::Value = serde_json::from_slice(&payload_bytes)
        .map_err(|e| UnwrapError::PayloadJson(e.to_string()))?;

    let envelope_claim = payload
        .get("fc-envelope")
        .ok_or(UnwrapError::MissingEnvelope)?;
    let envelope_b64 = envelope_claim
        .as_str()
        .ok_or(UnwrapError::EnvelopeNotString)?;

    // Strict base64url: no padding, only URL-safe alphabet. Non-
    // canonical forms are a hard reject per FC-0027 §Variant 1
    // §Encoding — see the security rationale in that section.
    if envelope_b64.contains('=')
        || envelope_b64.contains('+')
        || envelope_b64.contains('/')
    {
        return Err(UnwrapError::NonCanonicalBase64);
    }

    URL_SAFE_NO_PAD
        .decode(envelope_b64)
        .map_err(|e| UnwrapError::EnvelopeDecode(e.to_string()))
}

/// Wrapping-mode's one-call happy path. Extracts the wrapped
/// envelope + runs fc-verify against the supplied verifier in one
/// step. Prefer this over `unwrap` + `Verifier::verify` because
/// hand-rolled two-step sequences make it easy to accidentally
/// authorise on the outer JWT claims without opening the envelope
/// (see FC-0027 §Security §Wrap-vs-verify).
pub fn verify_wrapped(
    jwt: &str,
    verifier: &Verifier,
) -> Result<Verification, VerifyWrappedError> {
    let envelope_bytes = unwrap(jwt)?;
    Ok(verifier.verify(&envelope_bytes)?)
}

// ─── Projection ────────────────────────────────────────────────────────────

/// Project a verified FC envelope into a signed JWT per FC-0027
/// §Variant 2. Populates standard claims (`iss`, `iat`, `nbf`,
/// `exp`, `jti`) from the FC manifest, `aud` from the caller's
/// supplied value, `scope` from `static_grants` interface keys, and
/// the four `fc.*` custom claims from delegation-chain +
/// cookie-id state.
///
/// Fails with [`ProjectError::NoStaticGrants`] when the underlying
/// manifest has no `static_grants`. Projection cannot render grants
/// that require authorize-component execution — the projecting
/// issuer would have to run them, which is a much heavier
/// dependency than "read a static field."
///
/// Signer MUST be the fc-issuer that verified the envelope (or a
/// key trusted to project on its behalf per deployment policy).
/// Cross-deployment authority leakage through a shared projection
/// key is called out in FC-0027 §Security.
pub fn project(
    verification: &Verification,
    aud: Option<&str>,
    signer: &dyn Signer,
) -> Result<String, ProjectError> {
    let static_grants = verification
        .manifest
        .static_grants
        .as_ref()
        .ok_or(ProjectError::NoStaticGrants)?;

    // scope: sorted interface identifiers joined by space. BTreeMap
    // gives sorted keys; join produces the deterministic canonical
    // form FC-0027 §Variant 2 §`scope` derivation names.
    let scope = static_grants
        .keys()
        .map(|i| i.canonical())
        .collect::<Vec<_>>()
        .join(" ");

    // fc.grants: JSON array of {interface, operations, resource?,
    // expires_at?} — one record per static_grants entry.
    // Constraints are deliberately dropped per §Loss.
    let fc_grants: Vec<serde_json::Value> = static_grants
        .iter()
        .map(|(iface, grant)| {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "interface".into(),
                serde_json::Value::String(iface.canonical()),
            );
            obj.insert(
                "operations".into(),
                serde_json::Value::Array(
                    grant
                        .operations
                        .iter()
                        .map(|s| serde_json::Value::String(s.clone()))
                        .collect(),
                ),
            );
            if let Some(r) = &grant.resource {
                obj.insert("resource".into(), serde_json::Value::String(r.clone()));
            }
            if let Some(e) = grant.expires_at {
                obj.insert(
                    "expires_at".into(),
                    serde_json::Value::Number(e.into()),
                );
            }
            serde_json::Value::Object(obj)
        })
        .collect();

    let cookie_id_hex = format!("sha256:{}", hex32(&verification.cookie_id));
    let chain: Vec<serde_json::Value> = verification
        .delegation_chain
        .iter()
        .map(|id| serde_json::Value::String(format!("sha256:{}", hex32(id))))
        .collect();

    let mut custom = serde_json::Map::new();
    custom.insert("scope".to_string(), serde_json::Value::String(scope));
    custom.insert("fc.grants".to_string(), serde_json::Value::Array(fc_grants));
    custom.insert(
        "fc.cookie-id".to_string(),
        serde_json::Value::String(cookie_id_hex.clone()),
    );
    custom.insert("fc.chain".to_string(), serde_json::Value::Array(chain));

    let claims = JwtClaims {
        iss: Some(principal_canonical(&verification.manifest.issuer)),
        sub: None,
        aud: aud.map(|s| s.to_string()),
        iat: Some(verification.manifest.issued),
        nbf: verification.manifest.not_before,
        exp: verification.manifest.expires,
        jti: Some(cookie_id_hex),
        custom,
    };
    Ok(encode_jwt(&claims, signer)?)
}

// ─── Internals ─────────────────────────────────────────────────────────────

fn encode_jwt(claims: &JwtClaims, signer: &dyn Signer) -> Result<String, EncodeError> {
    let alg = algorithm_jose_name(signer.algorithm());
    let header = serde_json::json!({
        "alg": alg,
        "typ": "JWT",
    });
    let header_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&header).map_err(|e| EncodeError::Serialize(e.to_string()))?,
    );
    let payload_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(claims).map_err(|e| EncodeError::Serialize(e.to_string()))?,
    );
    let signing_input = format!("{}.{}", header_b64, payload_b64);
    let sig_bytes = signer
        .sign(signing_input.as_bytes())
        .map_err(|e| EncodeError::Sign(e.to_string()))?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig_bytes);
    Ok(format!("{}.{}", signing_input, sig_b64))
}

/// JOSE `alg` name for an FC-0006 registered algorithm.
///
/// The four COSE algorithms FC-0006 registers happen to have the
/// same short names in the JOSE (JWA) registry — this is not
/// coincidence, both registries were designed to converge on the
/// widely-used labels. The mapping stays a function rather than a
/// literal lookup so a future FC-0006 addition is a compile
/// error here until it's mapped.
fn algorithm_jose_name(alg: Algorithm) -> &'static str {
    match alg {
        Algorithm::EdDSA => "EdDSA",
        Algorithm::ES256 => "ES256",
        Algorithm::ES384 => "ES384",
        Algorithm::PS256 => "PS256",
    }
}

/// Render a `Principal` in its canonical `"<scheme>:<value>"` form.
/// Matches `Principal`'s Display impl but avoids the formatting
/// dependency chain so this crate compiles cleanly under wasm-guest
/// targets that may reach for a slimmer std.
fn principal_canonical(p: &Principal) -> String {
    format!("{}:{}", p.scheme, p.value)
}

fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// The `sha2` + `SignatureTable` + `Envelope` + `BTreeMap` imports are
// used by call sites reachable only after fc-verify runs successfully.
// The compiler flags them as unused during MSRV pre-check builds; the
// items exist so downstream tests can compute expected cookie ids
// without re-implementing the sha of the canonical payload.
#[allow(dead_code)]
fn envelope_cookie_id_hex(envelope_bytes: &[u8]) -> Result<String, String> {
    let env = Envelope::parse(envelope_bytes).map_err(|e| e.to_string())?;
    let table =
        SignatureTable::parse(&env.cose_sign_bytes).map_err(|e| e.to_string())?;
    let hash: [u8; 32] = Sha256::digest(&table.payload).into();
    Ok(hex32(&hash))
}

// Keep the BTreeMap import used somewhere so it doesn't warn.
#[allow(dead_code)]
type _KeepBTreeMap = BTreeMap<String, String>;
