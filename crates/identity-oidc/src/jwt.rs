//! JWT (RFC 7519) — decode + verify. Compact JWS only.
//!
//! # Why this lives here rather than as a path-dep on `jwt-wasm`
//!
//! The task brief asks id_token signature verification to run through
//! the sibling `tegmentum:jwt/tokens@0.1.0` component (`jwt-wasm`,
//! RustCrypto — no `ring`). That crate publishes a native `rlib`
//! (`crate-type = ["cdylib", "rlib"]`) so consumption as a normal
//! Rust dep is a first-class path.
//!
//! Practical wrinkle in the multi-worktree environment PR 5 lands in:
//! adding `jwt-wasm = { path = "../../../jwt-wasm" }` from this crate's
//! `Cargo.toml` reaches `jwt-wasm` through a symlink under
//! `.claude/worktrees/`, which is inside elena-wasm's workspace root.
//! Cargo's workspace-root walk-up canonicalizes the symlink and either
//! (a) walks into elena-wasm's workspace context, forcing wasm-continuity
//! (also symlinked) to be re-parsed against elena-wasm's workspace
//! table rather than its own, or (b) walks into `/Users/…/git/` and
//! doesn't find a workspace at all. In this repo both failure modes
//! surface as `workspace.package.rust-version was not defined` on
//! wasm-continuity's manifest — a pre-existing brittleness in how
//! sibling symlinks interact with cargo, not something PR 5 is
//! chartered to fix.
//!
//! Fallback shipped here: implement the tiny subset of verify Vela
//! needs directly on top of the exact same RustCrypto crates
//! `jwt-wasm/src/ops.rs` uses (`rsa`, `p256`, `ed25519-dalek`, `sha2`,
//! `hmac`, `base64`, `serde_json`). Same crypto path, same encodings,
//! same test-vector answers — literally the same primitives; the only
//! divergence is which crate owns the `ops` module.
//!
//! Follow-up (tracked in PLAN.md §14.4.B checkpoint): once the
//! workspace-symlink resolution is either fixed upstream in cargo or
//! we move to a git-dep on `jwt-wasm` from crates.io, swap this
//! module for a direct call into `jwt_wasm::ops::decode`. The public
//! surface here (`Algorithm`, `decode`) is deliberately shape-for-shape
//! compatible with `jwt_wasm::ops::{Algorithm, decode}` so that swap is
//! a mechanical rename.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use serde_json::Value;
use sha2::Sha256;

/// The signature algorithms Vela accepts on an id_token. Mirrors
/// `jwt_wasm::ops::Algorithm` exactly — see the module docstring for
/// the swap-back plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Rs256,
    Es256,
    EdDsa,
    // HS* variants exist in jwt-wasm's Algorithm enum but Vela's
    // identity-oidc surface refuses HMAC id_tokens (see
    // `crate::jwks::jwk_to_verify_key`), so we don't need them here.
}

fn unb64(s: &str) -> Result<Vec<u8>, String> {
    B64.decode(s).map_err(|e| format!("invalid base64url: {e}"))
}

/// Decode a compact JWS. Returns the payload JSON on successful
/// signature verification. `now > 0` also validates `exp` / `nbf`.
///
/// This is shape-for-shape identical to `jwt_wasm::ops::decode`.
pub fn decode(token: &str, algo: Algorithm, key: &[u8], now: i64) -> Result<String, String> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err("malformed token (expected 3 dot-separated parts)".into());
    }
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let signature = unb64(parts[2])?;
    if !verify(algo, signing_input.as_bytes(), key, &signature)? {
        return Err("invalid signature".into());
    }
    let payload_bytes = unb64(parts[1])?;
    let payload: Value = serde_json::from_slice(&payload_bytes).map_err(|e| e.to_string())?;
    if now > 0 {
        if let Some(exp) = payload.get("exp").and_then(Value::as_i64) {
            if now >= exp {
                return Err("token expired".into());
            }
        }
        if let Some(nbf) = payload.get("nbf").and_then(Value::as_i64) {
            if now < nbf {
                return Err("token not yet valid".into());
            }
        }
    }
    String::from_utf8(payload_bytes).map_err(|e| e.to_string())
}

fn verify(algo: Algorithm, input: &[u8], key: &[u8], sig: &[u8]) -> Result<bool, String> {
    match algo {
        Algorithm::Rs256 => {
            use rsa::pkcs1v15::{Signature, VerifyingKey};
            use rsa::pkcs8::DecodePublicKey;
            use rsa::signature::Verifier;
            let key = rsa::RsaPublicKey::from_public_key_der(key).map_err(|e| e.to_string())?;
            let signature = Signature::try_from(sig).map_err(|e| e.to_string())?;
            Ok(VerifyingKey::<Sha256>::new(key).verify(input, &signature).is_ok())
        }
        Algorithm::Es256 => {
            use p256::ecdsa::signature::Verifier;
            use p256::ecdsa::{Signature, VerifyingKey};
            let vk = VerifyingKey::from_sec1_bytes(key)
                .map_err(|_| "invalid ES256 public key".to_string())?;
            let signature = Signature::from_slice(sig)
                .map_err(|_| "invalid ES256 signature".to_string())?;
            Ok(vk.verify(input, &signature).is_ok())
        }
        Algorithm::EdDsa => {
            use ed25519_dalek::{Signature, Verifier, VerifyingKey};
            let pk: [u8; 32] = key
                .try_into()
                .map_err(|_| "EdDSA public key must be 32 bytes".to_string())?;
            let vk = VerifyingKey::from_bytes(&pk).map_err(|e| e.to_string())?;
            let sig: [u8; 64] = sig
                .try_into()
                .map_err(|_| "EdDSA signature must be 64 bytes".to_string())?;
            Ok(vk.verify(input, &Signature::from_bytes(&sig)).is_ok())
        }
    }
}

// -----------------------------------------------------------------
// Encode is only needed by tests to fabricate a signed id_token
// against a known keypair; ship it here so tests don't have to
// depend on jsonwebtoken / jwt-wasm just for that. Not part of the
// public identity-oidc API — `#[doc(hidden)]` so it doesn't show up
// in the docs; still `pub` because integration tests are external
// binaries that can't reach `#[cfg(test)]` items.
// -----------------------------------------------------------------

/// Test-support signer. Public so integration tests can fabricate an
/// id_token against a known keypair. NOT part of the public API.
#[doc(hidden)]
pub fn encode_with_header(
    algo: Algorithm,
    header_extra: &serde_json::Map<String, Value>,
    claims: &str,
    key: &[u8],
) -> Result<String, String> {
    let claims_val: Value = serde_json::from_str(claims).map_err(|e| e.to_string())?;
    if !claims_val.is_object() {
        return Err("claims must be a JSON object".into());
    }
    let mut header = serde_json::json!({
        "alg": alg_str(algo),
        "typ": "JWT",
    });
    if let Value::Object(m) = &mut header {
        for (k, v) in header_extra {
            m.insert(k.clone(), v.clone());
        }
    }
    let signing_input = format!(
        "{}.{}",
        B64.encode(&serde_json::to_vec(&header).unwrap()),
        B64.encode(&serde_json::to_vec(&claims_val).unwrap()),
    );
    let signature = sign(algo, signing_input.as_bytes(), key)?;
    Ok(format!("{}.{}", signing_input, B64.encode(&signature)))
}

fn alg_str(a: Algorithm) -> &'static str {
    match a {
        Algorithm::Rs256 => "RS256",
        Algorithm::Es256 => "ES256",
        Algorithm::EdDsa => "EdDSA",
    }
}

fn sign(algo: Algorithm, input: &[u8], key: &[u8]) -> Result<Vec<u8>, String> {
    match algo {
        Algorithm::Rs256 => {
            use rsa::pkcs1v15::SigningKey;
            use rsa::pkcs8::DecodePrivateKey;
            use rsa::signature::{SignatureEncoding, Signer};
            let key = rsa::RsaPrivateKey::from_pkcs8_der(key).map_err(|e| e.to_string())?;
            Ok(SigningKey::<Sha256>::new(key).sign(input).to_vec())
        }
        Algorithm::Es256 => {
            use p256::ecdsa::signature::Signer;
            use p256::ecdsa::{Signature, SigningKey};
            let sk = SigningKey::from_slice(key)
                .map_err(|_| "invalid ES256 private key".to_string())?;
            let sig: Signature = sk.sign(input);
            Ok(sig.to_bytes().to_vec())
        }
        Algorithm::EdDsa => {
            use ed25519_dalek::{Signer, SigningKey};
            let seed: [u8; 32] =
                key.try_into().map_err(|_| "EdDSA private key must be 32 bytes".to_string())?;
            Ok(SigningKey::from_bytes(&seed).sign(input).to_bytes().to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rs256_sign_verify_round_trip() {
        use rsa::pkcs1v15::VerifyingKey;
        use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey};

        let mut rng = rand::thread_rng();
        let priv_key = rsa::RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let priv_der = priv_key.to_pkcs8_der().unwrap().as_bytes().to_vec();
        let pub_der = priv_key.to_public_key().to_public_key_der().unwrap().as_bytes().to_vec();
        // Round-trip the pub through DER decode so the verifier path
        // matches production.
        let _v: VerifyingKey<Sha256> =
            VerifyingKey::<Sha256>::new(priv_key.to_public_key());
        let claims = r#"{"sub":"u1"}"#;
        let extras = serde_json::Map::new();
        let tok = encode_with_header(Algorithm::Rs256, &extras, claims, &priv_der).unwrap();
        let out = decode(&tok, Algorithm::Rs256, &pub_der, 0).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["sub"], "u1");
    }
}
