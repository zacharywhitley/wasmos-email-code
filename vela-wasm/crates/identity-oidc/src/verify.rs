//! id_token signature + claims verification.
//!
//! Runs the id_token through [`crate::jwt::decode`] — a small wrapper
//! that uses the exact same RustCrypto primitives (`rsa`, `p256`,
//! `ed25519-dalek`, `sha2`) as the sibling `tegmentum:jwt/tokens@0.1.0`
//! component (`jwt-wasm`). See [`crate::jwt`]'s module docstring for
//! why the RustCrypto call happens inline here rather than via a
//! path-dep on the `jwt-wasm` crate (multi-worktree symlink resolution
//! wrinkle in cargo; the direct-dep swap is a mechanical follow-up).
//!
//! # Claim validation
//!
//! Beyond signature + `exp` / `nbf` (which `crate::jwt::decode`
//! handles), this module enforces the OIDC-specific claim invariants:
//!
//! - `iss` MUST equal the configured issuer (§3.1.3.7 rule 2)
//! - `aud` MUST include the configured `client_id` (§3.1.3.7 rule 3)
//! - `nonce`, if present in the request, MUST match the id_token's
//!   `nonce` claim (§3.1.3.7 rule 11)
//! - `sub` MUST be present (§2 core `sub` REQUIRED)

use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;

use crate::error::{OidcError, OidcErrorKind};
use crate::jwks::{jwk_to_verify_key, Jwk, Jwks};

/// The set of algorithms Vela's id_token verifier accepts.
///
/// HMAC is deliberately refused for id_tokens (see
/// [`crate::jwks::jwk_to_verify_key`] for the rationale). RS256 is the
/// mainstream default; ES256 and EdDSA are supported for OPs that ship
/// modern signing keys.
pub fn parse_alg(alg: &str) -> Result<crate::jwt::Algorithm, OidcError> {
    use crate::jwt::Algorithm;
    let a = match alg {
        "RS256" => Algorithm::Rs256,
        "ES256" => Algorithm::Es256,
        "EdDSA" => Algorithm::EdDsa,
        other => {
            return Err(OidcError::new(
                OidcErrorKind::UnsupportedAlg,
                format!("id_token alg {other:?} is not supported (RS256, ES256, EdDSA)"),
            ));
        }
    };
    Ok(a)
}

/// The verified id_token, split into the fields the callback uses to
/// mint a [`wasmos_auth::PrincipalRecord`].
#[derive(Debug, Clone)]
pub struct VerifiedIdToken {
    pub raw: String,
    pub sub: String,
    pub iss: String,
    pub aud: Vec<String>,
    pub exp: Option<i64>,
    pub iat: Option<i64>,
    pub nonce: Option<String>,
    pub claims: serde_json::Map<String, Value>,
}

/// Decode the JWT header without verifying, so callers can look up
/// the signing key by `kid` before running the full verification.
///
/// Mirrors the `decode-unverified` op in `jwt-wasm/wit/jwt.wit` but
/// returns a typed shape.
pub fn unverified_header(token: &str) -> Result<UnverifiedHeader, OidcError> {
    let (h, _p) = token
        .split_once('.')
        .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "id_token is not a JWS"))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(h)
        .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("header not base64url: {e}")))?;
    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("header not JSON: {e}")))?;
    let alg = v
        .get("alg")
        .and_then(Value::as_str)
        .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "id_token header missing `alg`"))?
        .to_owned();
    let kid = v.get("kid").and_then(Value::as_str).map(str::to_owned);
    Ok(UnverifiedHeader { alg, kid })
}

/// Header shape callers need for key lookup.
#[derive(Debug, Clone)]
pub struct UnverifiedHeader {
    pub alg: String,
    pub kid: Option<String>,
}

/// The knobs a caller passes to [`verify_id_token`].
#[derive(Debug, Clone)]
pub struct VerifyOptions<'a> {
    /// The expected issuer (`OidcConfig::issuer_url`). id_token's
    /// `iss` must match this — trailing-slash-normalized on both sides.
    pub expected_issuer: &'a str,
    /// The client ID — id_token's `aud` must contain this.
    pub expected_audience: &'a str,
    /// Wall-clock unix seconds. `0` means "skip exp/nbf checks" per
    /// the semantics `crate::jwt::decode` documents.
    pub now_secs: i64,
    /// Optional nonce the RP sent on the authorize request. If
    /// `Some(_)`, the id_token's `nonce` must equal it.
    pub expected_nonce: Option<&'a str>,
}

/// Verify signature + validate claims. Returns the parsed
/// [`VerifiedIdToken`] on success.
pub fn verify_id_token(
    token: &str,
    jwks: &Arc<Jwks>,
    opts: &VerifyOptions<'_>,
) -> Result<VerifiedIdToken, OidcError> {
    let header = unverified_header(token)?;
    let algorithm = parse_alg(&header.alg)?;

    // Look up the signing key. If the header has `kid`, we require an
    // exact match. If not, the JWKS must have exactly one key.
    let jwk: &Jwk = if let Some(kid) = header.kid.as_deref() {
        jwks.find_kid(kid).ok_or_else(|| {
            OidcError::new(
                OidcErrorKind::UnknownKid,
                format!("id_token kid={kid:?} not in JWKS"),
            )
        })?
    } else {
        jwks.single().ok_or_else(|| {
            OidcError::new(
                OidcErrorKind::Signature,
                "id_token header has no `kid` and JWKS has more than one key",
            )
        })?
    };

    let key = jwk_to_verify_key(jwk, algorithm)?;
    let claims_json = crate::jwt::decode(token, algorithm, &key, opts.now_secs).map_err(|e| {
        // jwt-wasm returns a single stringly-typed error; the string
        // starts with "invalid signature" / "token expired" /
        // "token not yet valid" so we map to the right kind by prefix.
        let kind = if e.contains("expired") || e.contains("not yet valid") {
            OidcErrorKind::ClaimValidation
        } else {
            OidcErrorKind::Signature
        };
        OidcError::new(kind, format!("jwt-wasm decode: {e}"))
    })?;
    let claims: Value = serde_json::from_str(&claims_json).map_err(|e| {
        OidcError::new(
            OidcErrorKind::ClaimValidation,
            format!("id_token payload not JSON object: {e}"),
        )
    })?;
    let obj = claims.as_object().ok_or_else(|| {
        OidcError::new(OidcErrorKind::ClaimValidation, "id_token payload not JSON object")
    })?;

    // sub — REQUIRED
    let sub = obj
        .get("sub")
        .and_then(Value::as_str)
        .ok_or_else(|| OidcError::new(OidcErrorKind::ClaimValidation, "id_token missing `sub`"))?
        .to_owned();

    // iss — MUST match expected
    let iss = obj
        .get("iss")
        .and_then(Value::as_str)
        .ok_or_else(|| OidcError::new(OidcErrorKind::ClaimValidation, "id_token missing `iss`"))?
        .to_owned();
    if trim_trailing_slash(&iss) != trim_trailing_slash(opts.expected_issuer) {
        return Err(OidcError::new(
            OidcErrorKind::ClaimValidation,
            format!("id_token iss {iss:?} does not match expected {:?}", opts.expected_issuer),
        ));
    }

    // aud — MUST contain expected. Per spec: string OR array of strings.
    let aud: Vec<String> = match obj.get("aud") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(xs)) => xs
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => {
            return Err(OidcError::new(
                OidcErrorKind::ClaimValidation,
                "id_token `aud` missing or not string/array",
            ));
        }
    };
    if !aud.iter().any(|a| a == opts.expected_audience) {
        return Err(OidcError::new(
            OidcErrorKind::ClaimValidation,
            format!(
                "id_token aud {aud:?} does not include expected client_id {:?}",
                opts.expected_audience
            ),
        ));
    }

    // nonce — MUST match if the RP requested one.
    let nonce = obj.get("nonce").and_then(Value::as_str).map(str::to_owned);
    if let Some(expected) = opts.expected_nonce {
        match nonce.as_deref() {
            Some(actual) if actual == expected => {}
            Some(actual) => {
                return Err(OidcError::new(
                    OidcErrorKind::ClaimValidation,
                    format!("id_token nonce {actual:?} does not match expected {expected:?}"),
                ));
            }
            None => {
                return Err(OidcError::new(
                    OidcErrorKind::ClaimValidation,
                    "id_token missing `nonce` (RP requested one)",
                ));
            }
        }
    }

    let exp = obj.get("exp").and_then(Value::as_i64);
    let iat = obj.get("iat").and_then(Value::as_i64);

    Ok(VerifiedIdToken {
        raw: token.to_owned(),
        sub,
        iss,
        aud,
        exp,
        iat,
        nonce,
        claims: obj.clone(),
    })
}

fn trim_trailing_slash(s: &str) -> &str {
    s.strip_suffix('/').unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_alg_rejects_hmac_and_random() {
        assert!(matches!(
            parse_alg("HS256"),
            Err(e) if e.kind() == OidcErrorKind::UnsupportedAlg
        ));
        assert!(matches!(
            parse_alg("PS256"),
            Err(e) if e.kind() == OidcErrorKind::UnsupportedAlg
        ));
    }

    #[test]
    fn unverified_header_reads_alg_and_kid() {
        // Header: {"alg":"RS256","kid":"abc","typ":"JWT"}
        let h = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"abc","typ":"JWT"}"#);
        let p = URL_SAFE_NO_PAD.encode(b"{}");
        let tok = format!("{h}.{p}.deadbeef");
        let hdr = unverified_header(&tok).unwrap();
        assert_eq!(hdr.alg, "RS256");
        assert_eq!(hdr.kid.as_deref(), Some("abc"));
    }
}
