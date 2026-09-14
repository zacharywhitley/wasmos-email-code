//! JWKS fetch + parse + convert-to-jwt-wasm-key.
//!
//! Vela's id_token verification runs through `jwt-wasm`'s native `ops`
//! module (see `jwt-wasm/src/ops.rs`). That module takes keys in a
//! specific encoding per algorithm:
//!
//! | alg    | key format             |
//! |--------|------------------------|
//! | RS256  | SPKI DER (public key)  |
//! | ES256  | SEC1 (compressed 33-byte or uncompressed 65-byte) |
//! | EdDSA  | 32-byte raw public key |
//! | HS*    | raw bytes (shared)     |
//!
//! JWKS ships the key material as base64url-encoded JWK members. This
//! module handles the JWK → jwt-wasm-key conversion for the two
//! signing algorithms every mainstream OP publishes: **RS256** (the
//! default for Google, Auth0, Okta, etc.) and **ES256**. EdDSA support
//! is opportunistic — no mainstream OP publishes Ed25519 keys as of
//! 2026, but the RustCrypto path handles it.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;

use crate::cache::TtlCache;
use crate::error::{OidcError, OidcErrorKind};

/// One JSON Web Key. Only the fields Vela's flow reads are captured;
/// serde ignores anything else (`use`, `key_ops`, `x5c`, …).
#[derive(Debug, Clone, Deserialize)]
pub struct Jwk {
    pub kty: String,
    #[serde(default)]
    pub kid: Option<String>,
    #[serde(default)]
    pub alg: Option<String>,

    // RSA
    #[serde(default)]
    pub n: Option<String>,
    #[serde(default)]
    pub e: Option<String>,

    // EC
    #[serde(default)]
    pub crv: Option<String>,
    #[serde(default)]
    pub x: Option<String>,
    #[serde(default)]
    pub y: Option<String>,
}

/// A JSON Web Key Set — the wire shape at `jwks_uri`.
#[derive(Debug, Clone, Deserialize)]
pub struct Jwks {
    pub keys: Vec<Jwk>,
}

impl Jwks {
    /// Find a key by `kid`. Returns `None` if not present. When the
    /// caller's id_token doesn't advertise a `kid` (rare — only some
    /// symmetric-only OPs) callers use [`Self::single`] as a fallback.
    #[must_use]
    pub fn find_kid(&self, kid: &str) -> Option<&Jwk> {
        self.keys.iter().find(|k| k.kid.as_deref() == Some(kid))
    }

    /// If the JWKS has exactly one key, return it. Used only when the
    /// id_token doesn't carry a `kid` header.
    #[must_use]
    pub fn single(&self) -> Option<&Jwk> {
        if self.keys.len() == 1 {
            self.keys.first()
        } else {
            None
        }
    }
}

/// Async fetcher for JWKS. Caches by JWKS URL with the caller-clamped
/// TTL from [`crate::OidcConfig::jwks_min_ttl_secs`] +
/// [`crate::OidcConfig::jwks_max_ttl_secs`].
#[derive(Debug)]
pub struct JwksFetcher {
    http: reqwest::Client,
    cache: TtlCache<String, Jwks>,
}

impl JwksFetcher {
    #[must_use]
    pub fn new(http: reqwest::Client) -> Self {
        Self { http, cache: TtlCache::default() }
    }

    /// Fetch (or return cached) JWKS for `jwks_uri`. Caches for the
    /// caller-configured TTL, clamped to `[min_ttl_secs, max_ttl_secs]`.
    ///
    /// The Cache-Control-driven adaptive TTL isn't implemented here —
    /// we take the caller's clamp as authoritative. Refresh on `kid`
    /// miss is handled by [`Self::refresh_and_find`] below.
    pub async fn fetch(
        &self,
        jwks_uri: &str,
        min_ttl_secs: u64,
        max_ttl_secs: u64,
    ) -> Result<Arc<Jwks>, OidcError> {
        if let Some(hit) = self.cache.get(&jwks_uri.to_string()).await {
            return Ok(hit);
        }
        let doc = self.fetch_uncached(jwks_uri).await?;
        let ttl = Duration::from_secs(min_ttl_secs.max(1).min(max_ttl_secs.max(1)));
        Ok(self.cache.insert(jwks_uri.to_string(), doc, ttl).await)
    }

    async fn fetch_uncached(&self, jwks_uri: &str) -> Result<Jwks, OidcError> {
        let resp = self.http.get(jwks_uri).send().await.map_err(|e| {
            OidcError::new(OidcErrorKind::Jwks, format!("JWKS GET {jwks_uri} failed: {e}"))
        })?;
        if !resp.status().is_success() {
            return Err(OidcError::new(
                OidcErrorKind::Jwks,
                format!("JWKS GET {jwks_uri} returned {}", resp.status()),
            ));
        }
        resp.json::<Jwks>().await.map_err(|e| {
            OidcError::new(OidcErrorKind::Jwks, format!("JWKS body was not valid JSON: {e}"))
        })
    }

    /// Force-refresh + find by `kid`. Callers use this when the JWKS
    /// cache missed a `kid` — the OP may have rotated keys between
    /// their last cache-fill and now.
    pub async fn refresh_and_find(
        &self,
        jwks_uri: &str,
        kid: &str,
        min_ttl_secs: u64,
        max_ttl_secs: u64,
    ) -> Result<Arc<Jwks>, OidcError> {
        self.cache.invalidate(&jwks_uri.to_string()).await;
        let jwks = self.fetch(jwks_uri, min_ttl_secs, max_ttl_secs).await?;
        if jwks.find_kid(kid).is_none() {
            return Err(OidcError::new(
                OidcErrorKind::UnknownKid,
                format!("no key with kid={kid:?} in JWKS at {jwks_uri} (even after refresh)"),
            ));
        }
        Ok(jwks)
    }
}

/// Convert a JWK to the byte encoding [`crate::jwt::decode`] expects
/// for `algorithm`. Returns the key bytes on success. See the module
/// docstring for the encoding table.
pub fn jwk_to_verify_key(jwk: &Jwk, algorithm: crate::jwt::Algorithm) -> Result<Vec<u8>, OidcError> {
    use crate::jwt::Algorithm;
    match algorithm {
        Algorithm::Rs256 => {
            if jwk.kty != "RSA" {
                return Err(OidcError::new(
                    OidcErrorKind::Signature,
                    format!("RS256 requires an RSA key; JWK kty is {:?}", jwk.kty),
                ));
            }
            let n = jwk
                .n
                .as_deref()
                .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "RSA JWK missing `n`"))?;
            let e = jwk
                .e
                .as_deref()
                .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "RSA JWK missing `e`"))?;
            rsa_jwk_to_spki_der(n, e)
        }
        Algorithm::Es256 => {
            if jwk.kty != "EC" {
                return Err(OidcError::new(
                    OidcErrorKind::Signature,
                    format!("ES256 requires an EC key; JWK kty is {:?}", jwk.kty),
                ));
            }
            if jwk.crv.as_deref() != Some("P-256") {
                return Err(OidcError::new(
                    OidcErrorKind::Signature,
                    format!("ES256 requires P-256 curve; JWK crv is {:?}", jwk.crv),
                ));
            }
            let x = jwk
                .x
                .as_deref()
                .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "EC JWK missing `x`"))?;
            let y = jwk
                .y
                .as_deref()
                .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "EC JWK missing `y`"))?;
            ec_jwk_to_sec1_uncompressed(x, y)
        }
        Algorithm::EdDsa => {
            // Ed25519 in JWK: kty=OKP, crv=Ed25519, x=<32 raw bytes url-safe base64>
            if jwk.kty != "OKP" || jwk.crv.as_deref() != Some("Ed25519") {
                return Err(OidcError::new(
                    OidcErrorKind::Signature,
                    format!(
                        "EdDSA requires kty=OKP crv=Ed25519; got kty={:?} crv={:?}",
                        jwk.kty, jwk.crv
                    ),
                ));
            }
            let x = jwk
                .x
                .as_deref()
                .ok_or_else(|| OidcError::new(OidcErrorKind::Signature, "OKP JWK missing `x`"))?;
            URL_SAFE_NO_PAD
                .decode(x)
                .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("bad OKP `x`: {e}")))
        }
    }
}

/// Encode `(n, e)` from a JWK as an SPKI DER — the format
/// `jwt-wasm`'s `RsaPublicKey::from_public_key_der` consumes.
///
/// Rather than pulling in the `rsa` / `spki` crates just for this one
/// conversion, we emit the DER by hand. SPKI for RSA is a small,
/// well-known ASN.1 structure:
///
/// ```asn.1
/// SubjectPublicKeyInfo ::= SEQUENCE {
///     algorithm       AlgorithmIdentifier,   -- rsaEncryption
///     subjectPublicKey BIT STRING            -- RSAPublicKey
/// }
/// RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }
/// AlgorithmIdentifier ::= SEQUENCE { algorithm OID, parameters NULL }
/// ```
fn rsa_jwk_to_spki_der(n_b64: &str, e_b64: &str) -> Result<Vec<u8>, OidcError> {
    let n = URL_SAFE_NO_PAD
        .decode(n_b64)
        .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("bad RSA `n`: {e}")))?;
    let e = URL_SAFE_NO_PAD
        .decode(e_b64)
        .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("bad RSA `e`: {e}")))?;

    // Inner RSAPublicKey SEQUENCE { modulus INTEGER, publicExponent INTEGER }
    let mut rsa_pk = Vec::with_capacity(n.len() + e.len() + 16);
    rsa_pk.extend(der_integer(&n));
    rsa_pk.extend(der_integer(&e));
    let rsa_pk_seq = der_sequence(&rsa_pk);

    // Wrap in BIT STRING (unused-bits=0)
    let mut bit_string_body = Vec::with_capacity(rsa_pk_seq.len() + 1);
    bit_string_body.push(0);
    bit_string_body.extend_from_slice(&rsa_pk_seq);
    let bit_string = der_tlv(0x03, &bit_string_body);

    // AlgorithmIdentifier { rsaEncryption OID, NULL }
    // rsaEncryption = 1.2.840.113549.1.1.1
    // encoded OID bytes: 2A 86 48 86 F7 0D 01 01 01
    let rsa_oid: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    let mut alg_id = Vec::new();
    alg_id.extend(der_tlv(0x06, rsa_oid)); // OBJECT IDENTIFIER
    alg_id.extend(der_tlv(0x05, &[])); // NULL
    let alg_id_seq = der_sequence(&alg_id);

    // Outer SEQUENCE { AlgorithmIdentifier, BIT STRING }
    let mut spki_body = Vec::new();
    spki_body.extend(alg_id_seq);
    spki_body.extend(bit_string);
    Ok(der_sequence(&spki_body))
}

/// Encode `(x, y)` from a JWK as an SEC1 uncompressed point — the
/// format `p256::ecdsa::VerifyingKey::from_sec1_bytes` accepts.
///
/// Uncompressed SEC1 = 0x04 || X (32 bytes) || Y (32 bytes) for P-256.
fn ec_jwk_to_sec1_uncompressed(x_b64: &str, y_b64: &str) -> Result<Vec<u8>, OidcError> {
    let x = URL_SAFE_NO_PAD
        .decode(x_b64)
        .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("bad EC `x`: {e}")))?;
    let y = URL_SAFE_NO_PAD
        .decode(y_b64)
        .map_err(|e| OidcError::new(OidcErrorKind::Signature, format!("bad EC `y`: {e}")))?;
    if x.len() != 32 || y.len() != 32 {
        return Err(OidcError::new(
            OidcErrorKind::Signature,
            format!("P-256 x/y must be 32 bytes each; got {}/{}", x.len(), y.len()),
        ));
    }
    let mut out = Vec::with_capacity(65);
    out.push(0x04);
    out.extend_from_slice(&x);
    out.extend_from_slice(&y);
    Ok(out)
}

// --- Small DER helpers (no dep) -------------------------------------

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    out.push(tag);
    encode_len(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

fn der_sequence(body: &[u8]) -> Vec<u8> {
    der_tlv(0x30, body)
}

fn der_integer(bytes: &[u8]) -> Vec<u8> {
    // If the high bit of the first byte is set, prepend 0x00 so the
    // value stays unsigned (ASN.1 INTEGER is signed two's complement).
    let mut body = Vec::with_capacity(bytes.len() + 1);
    if bytes.first().is_some_and(|&b| b & 0x80 != 0) {
        body.push(0x00);
    }
    body.extend_from_slice(bytes);
    der_tlv(0x02, &body)
}

fn encode_len(out: &mut Vec<u8>, len: usize) {
    if len < 128 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
        let n = bytes.len() - start;
        out.push(0x80 | (n as u8));
        out.extend_from_slice(&bytes[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsa_jwk_round_trips_through_spki() {
        // Generate an RSA key on the fly, encode as SPKI via our
        // encoder, and decode it with the `rsa` crate to confirm the
        // structure is well-formed.
        //
        // Deliberately not comparing against `rsa`'s own SPKI encoder
        // — this test asserts the *externally verifiable* property that
        // a mainstream RSA library reads our DER back into the same
        // `(n, e)` pair.
        use rsa::pkcs8::DecodePublicKey;
        use rsa::traits::PublicKeyParts;

        let rng = &mut rand::thread_rng();
        let priv_key = rsa::RsaPrivateKey::new(rng, 2048).expect("gen");
        let pub_key = priv_key.to_public_key();
        let n = pub_key.n().to_bytes_be();
        let e = pub_key.e().to_bytes_be();
        let n_b64 = URL_SAFE_NO_PAD.encode(&n);
        let e_b64 = URL_SAFE_NO_PAD.encode(&e);
        let der = rsa_jwk_to_spki_der(&n_b64, &e_b64).expect("encode");
        let back = rsa::RsaPublicKey::from_public_key_der(&der).expect("decode");
        assert_eq!(back.n().to_bytes_be(), n);
        assert_eq!(back.e().to_bytes_be(), e);
    }

    #[test]
    fn rsa_alg_refuses_ec_jwk() {
        let jwk = Jwk {
            kty: "EC".into(),
            kid: None,
            alg: None,
            n: None,
            e: None,
            crv: Some("P-256".into()),
            x: Some(URL_SAFE_NO_PAD.encode([0u8; 32])),
            y: Some(URL_SAFE_NO_PAD.encode([0u8; 32])),
        };
        let r = jwk_to_verify_key(&jwk, crate::jwt::Algorithm::Rs256);
        assert!(matches!(
            r,
            Err(e) if e.kind() == OidcErrorKind::Signature
        ));
    }
}
