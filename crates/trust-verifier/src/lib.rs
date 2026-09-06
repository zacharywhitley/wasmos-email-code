//! trust-verifier — compose:dynlink provider that verifies Ed25519
//! signatures over provider .wasm digests, gated on a signed time
//! window read from wasi:clocks/wall-clock.
//!
//! Wire protocol on endpoint#handle — v0.2:
//!   handle("verify", cbor) → () on trust / error on fail
//!     where cbor = { public_key, digest, signature, issued_at, expires_at }
//!
//! Signature covers a fixed 48-byte pre-image:
//!   digest (32) || issued_at.to_le_bytes(8) || expires_at.to_le_bytes(8)
//!
//! Verification order:
//!   1. issued_at < expires_at
//!   2. wall_clock.now().seconds ∈ [issued_at, expires_at)
//!   3. Ed25519_verify(public_key, pre_image, signature)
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
//! with an operator-controlled expiry.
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
use bindings::wasi::clocks::wall_clock;

#[derive(Deserialize)]
struct VerifyRequest {
    public_key: serde_bytes::ByteBuf,
    digest: serde_bytes::ByteBuf,
    signature: serde_bytes::ByteBuf,
    issued_at: u64,
    expires_at: u64,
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
    if req.digest.len() != 32 {
        return Err(Error {
            code: ErrorCode::InvalidInput,
            message: format!("verify: digest must be 32 bytes (SHA-256), got {}", req.digest.len()),
            context: None,
        });
    }

    // Structural check: reject any manifest where the window itself is
    // empty or inverted. Cheap and eliminates a class of confusion
    // bugs in signing tools.
    if req.issued_at >= req.expires_at {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: signed window empty or inverted (issued_at={} >= expires_at={})",
                req.issued_at, req.expires_at),
            context: None,
        });
    }

    // Time check against wall clock — WASI clock is guaranteed to
    // read Unix seconds (§ wall-clock.wit). Compare in u64 seconds
    // only; the nanoseconds fraction of the clock doesn't matter for
    // second-granularity windows.
    let now_s = wall_clock::now().seconds;
    if now_s < req.issued_at {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: signature not yet valid — now={now_s}s < issued_at={}s (skew {} s)",
                req.issued_at, req.issued_at - now_s),
            context: None,
        });
    }
    if now_s >= req.expires_at {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: signature expired — now={now_s}s >= expires_at={}s (age {} s past expiry)",
                req.expires_at, now_s - req.expires_at + 1),
            context: None,
        });
    }

    let vk = VerificationKey::from_bytes(Algorithm::Ed25519, &req.public_key)
        .map_err(|e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: verification-key parse failed: {e:?}"),
            context: None,
        })?;

    // Signature pre-image: digest || issued_at LE || expires_at LE
    // (48 bytes). Same layout signing tools MUST produce; if signers
    // and verifier disagree here every verify() rejects with an
    // opaque AuthenticationFailed, so keep this crisp.
    let mut pre_image = Vec::with_capacity(48);
    pre_image.extend_from_slice(&req.digest);
    pre_image.extend_from_slice(&req.issued_at.to_le_bytes());
    pre_image.extend_from_slice(&req.expires_at.to_le_bytes());

    bindings::tegmentum::crypto::signatures::verify(&vk, &pre_image, &req.signature)
        .map_err(|e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: Ed25519 verify failed: {e:?}"),
            context: None,
        })?;

    Ok(Vec::new())
}

bindings::export!(Provider with_types_in bindings);
