//! trust-verifier — compose:dynlink provider that verifies Ed25519
//! signatures over provider .wasm digests.
//!
//! Wire protocol on endpoint#handle:
//!   handle("verify", cbor) → () on trust / error on fail
//!     where cbor = { public_key: bytes, digest: bytes, signature: bytes }
//!
//! Ed25519 primitive comes from libsodium via
//! `tegmentum:crypto/signatures@0.2.0-preview.2` (see wit/world.wit).
//! At build time `trust-verifier.wasm` is wac-plugged with
//! libsodium's `crypto.composed.wasm` to produce a self-contained
//! provider bundle that any compose:dynlink adapter can register.
//!
//! Any adapter (native satisfier, wasm-guest adapter) implementing
//! compose:dynlink/linker can invoke this provider to gate
//! `resolve_by_id` / `resolve_by_digest` on cryptographic trust
//! instead of a byte-equality allowlist.
//!
//! See README.md for the setup + composition dance.

#[allow(warnings)]
mod bindings;

extern crate alloc;
use alloc::vec::Vec;

use serde::Deserialize;

use bindings::exports::compose::dynlink::endpoint::Guest;
use bindings::sys::compose::types::{Error, ErrorCode};
use bindings::tegmentum::crypto::signatures::{Algorithm, VerificationKey};

#[derive(Deserialize)]
struct VerifyRequest {
    public_key: serde_bytes::ByteBuf,
    digest: serde_bytes::ByteBuf,
    signature: serde_bytes::ByteBuf,
}

struct Provider;

impl Guest for Provider {
    fn handle(method: String, payload: Vec<u8>) -> Result<Vec<u8>, Error> {
        match method.as_str() {
            "verify" => op_verify(payload),
            other => Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "trust-verifier: unknown method {other:?} (expected 'verify')"
                ),
                context: None,
            }),
        }
    }
}

fn op_verify(payload: Vec<u8>) -> Result<Vec<u8>, Error> {
    let req: VerifyRequest = ciborium::from_reader(payload.as_slice())
        .map_err(|e| Error {
            code: ErrorCode::PlanInvalidCbor,
            message: format!("verify: CBOR decode failed: {e}"),
            context: None,
        })?;

    // Shape checks first — libsodium's own errors on wrong-length keys
    // are less specific than a per-field length assert here.
    if req.public_key.len() != 32 {
        return Err(Error {
            code: ErrorCode::InvalidInput,
            message: format!("verify: public_key must be 32 bytes (Ed25519), got {}", req.public_key.len()),
            context: None,
        });
    }
    if req.signature.len() != 64 {
        return Err(Error {
            code: ErrorCode::InvalidInput,
            message: format!("verify: signature must be 64 bytes (Ed25519), got {}", req.signature.len()),
            context: None,
        });
    }

    let vk = VerificationKey::from_bytes(Algorithm::Ed25519, &req.public_key)
        .map_err(|e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: verification-key parse failed: {e:?}"),
            context: None,
        })?;

    // The `digest` field IS the message signed (SHA-256 of the target
    // .wasm) — passing the digest itself rather than the .wasm bytes
    // means the verifier stays small AND callers don't need to move
    // 14 MB of model wasm through the invoke channel each check.
    bindings::tegmentum::crypto::signatures::verify(&vk, &req.digest, &req.signature)
        .map_err(|e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: Ed25519 verify failed: {e:?}"),
            context: None,
        })?;

    // Trust granted. Empty ok payload — callers only care about the
    // ok/err discriminant.
    Ok(Vec::new())
}

bindings::export!(Provider with_types_in bindings);
