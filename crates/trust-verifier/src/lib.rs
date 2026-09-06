//! trust-verifier v0.3 — Ed25519 signature verification anchored in
//! an installed keyring, gated on a signed time window read from
//! wasi:clocks/wall-clock.
//!
//! # Wire protocol on endpoint#handle
//!
//! Two methods.
//!
//! ```text
//! handle("set_keyring", cbor) → () / error
//!   cbor = { keys: [ KeyEntry, ... ] }
//!   KeyEntry = { key_id: u32, public_key: bytes(32),
//!                valid_from: u64, valid_until: u64,
//!                status: text ("active" | "revoked") }
//!
//! handle("verify", cbor) → () / error
//!   cbor = { key_id: u32, digest: bytes(32), signature: bytes(64),
//!            issued_at: u64, expires_at: u64 }
//! ```
//!
//! # Pre-image (52 bytes)
//!
//! ```text
//! digest (32) || issued_at.to_le_bytes(8) || expires_at.to_le_bytes(8)
//!                                         || key_id.to_le_bytes(4)
//! ```
//!
//! `key_id` is in the pre-image so a signature commits to which
//! keyring entry was intended to verify it. Signing tools MUST
//! produce this layout byte-for-byte; a mismatch surfaces as an
//! opaque `AuthenticationFailed`, not a decode error.
//!
//! # Verification order
//!
//! 1. Envelope shape: signature=64B, digest=32B; issued_at < expires_at.
//! 2. `wall_clock.now().seconds ∈ [issued_at, expires_at)`.
//! 3. Keyring installed (via `set_keyring`).
//! 4. Keyring entry for `key_id` exists.
//! 5. `entry.status == "active"`.
//! 6. `now ∈ [entry.valid_from, entry.valid_until)`.
//! 7. `Ed25519_verify(entry.public_key, pre_image, signature)`.
//!
//! # v0.2 → v0.3
//!
//! - Envelope drops inline `public_key`; adds `key_id: u32`.
//! - New method `set_keyring` installs the trust root.
//! - Pre-image grows 48 → 52 bytes (appended `key_id LE`).
//! - Signers built for v0.2 produce signatures v0.3 rejects with
//!   `AuthenticationFailed`.
//!
//! Rotation = mint a new key entry (new `key_id`), re-sign providers
//! with it, and either flip the old entry's status to `"revoked"`
//! or let its `valid_until` pass. Revocation is immediate on the
//! next `set_keyring` call.
//!
//! # Module-static keyring
//!
//! The verifier is a `wasm32-wasip1` cdylib, single-threaded and
//! non-reentrant on `handle()`. A plain `static mut Option<Keyring>`
//! is safe under those constraints and avoids pulling a mutex crate
//! into the composed image.

#![allow(unsafe_code)]

#[allow(warnings)]
mod bindings;

extern crate alloc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::Deserialize;

use bindings::exports::compose::dynlink::endpoint::Guest;
use bindings::sys::compose::types::{Error, ErrorCode};
use bindings::tegmentum::crypto::signatures::{Algorithm, VerificationKey};
use bindings::wasi::clocks::wall_clock;

#[derive(Deserialize)]
struct Keyring {
    keys: Vec<KeyEntry>,
}

#[derive(Deserialize)]
struct KeyEntry {
    key_id: u32,
    public_key: serde_bytes::ByteBuf,
    valid_from: u64,
    valid_until: u64,
    status: String,
}

impl Keyring {
    fn find(&self, key_id: u32) -> Option<&KeyEntry> {
        self.keys.iter().find(|k| k.key_id == key_id)
    }
}

#[derive(Deserialize)]
struct VerifyRequest {
    key_id: u32,
    digest: serde_bytes::ByteBuf,
    signature: serde_bytes::ByteBuf,
    issued_at: u64,
    expires_at: u64,
}

static mut KEYRING: Option<Keyring> = None;

fn keyring() -> Option<&'static Keyring> {
    // SAFETY: single-threaded wasm guest; handle() calls are
    // serialized by the host and non-reentrant.
    unsafe { (*core::ptr::addr_of!(KEYRING)).as_ref() }
}

fn install_keyring(k: Keyring) {
    // SAFETY: single-threaded wasm guest; handle() calls are
    // serialized by the host and non-reentrant.
    unsafe {
        *core::ptr::addr_of_mut!(KEYRING) = Some(k);
    }
}

struct Provider;

impl Guest for Provider {
    fn handle(method: String, payload: Vec<u8>) -> Result<Vec<u8>, Error> {
        match method.as_str() {
            "set_keyring" => op_set_keyring(payload),
            "verify" => op_verify(payload),
            other => Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "trust-verifier: unknown method {other:?} (expected 'set_keyring' or 'verify')"
                ),
                context: None,
            }),
        }
    }
}

fn op_set_keyring(payload: Vec<u8>) -> Result<Vec<u8>, Error> {
    let k: Keyring = ciborium::from_reader(payload.as_slice()).map_err(|e| Error {
        code: ErrorCode::PlanInvalidCbor,
        message: format!("set_keyring: CBOR decode failed: {e}"),
        context: None,
    })?;

    if k.keys.is_empty() {
        return Err(Error {
            code: ErrorCode::InvalidInput,
            message: "set_keyring: keyring must have at least one entry".to_string(),
            context: None,
        });
    }

    for entry in &k.keys {
        if entry.public_key.len() != 32 {
            return Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "set_keyring: key_id={} public_key must be 32 bytes (Ed25519), got {}",
                    entry.key_id,
                    entry.public_key.len()
                ),
                context: None,
            });
        }
        if entry.valid_from >= entry.valid_until {
            return Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "set_keyring: key_id={} window empty or inverted (valid_from={} >= valid_until={})",
                    entry.key_id, entry.valid_from, entry.valid_until
                ),
                context: None,
            });
        }
        if entry.status != "active" && entry.status != "revoked" {
            return Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "set_keyring: key_id={} unknown status {:?} (expected \"active\" or \"revoked\")",
                    entry.key_id, entry.status
                ),
                context: None,
            });
        }
    }

    // Duplicate key_id detection — O(n²) is fine at keyring scale
    // (operators mint a handful of keys, not thousands).
    for (i, a) in k.keys.iter().enumerate() {
        for b in &k.keys[i + 1..] {
            if a.key_id == b.key_id {
                return Err(Error {
                    code: ErrorCode::InvalidInput,
                    message: format!("set_keyring: duplicate key_id {}", a.key_id),
                    context: None,
                });
            }
        }
    }

    install_keyring(k);
    Ok(Vec::new())
}

fn op_verify(payload: Vec<u8>) -> Result<Vec<u8>, Error> {
    let req: VerifyRequest = ciborium::from_reader(payload.as_slice()).map_err(|e| Error {
        code: ErrorCode::PlanInvalidCbor,
        message: format!("verify: CBOR decode failed: {e}"),
        context: None,
    })?;

    if req.signature.len() != 64 {
        return Err(Error {
            code: ErrorCode::InvalidInput,
            message: format!(
                "verify: signature must be 64 bytes (Ed25519), got {}",
                req.signature.len()
            ),
            context: None,
        });
    }
    if req.digest.len() != 32 {
        return Err(Error {
            code: ErrorCode::InvalidInput,
            message: format!(
                "verify: digest must be 32 bytes (SHA-256), got {}",
                req.digest.len()
            ),
            context: None,
        });
    }

    if req.issued_at >= req.expires_at {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: signed window empty or inverted (issued_at={} >= expires_at={})",
                req.issued_at, req.expires_at
            ),
            context: None,
        });
    }

    let now_s = wall_clock::now().seconds;
    if now_s < req.issued_at {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: signature not yet valid — now={now_s}s < issued_at={}s (skew {} s)",
                req.issued_at,
                req.issued_at - now_s
            ),
            context: None,
        });
    }
    if now_s >= req.expires_at {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: signature expired — now={now_s}s >= expires_at={}s (age {} s past expiry)",
                req.expires_at,
                now_s - req.expires_at + 1
            ),
            context: None,
        });
    }

    let ring = keyring().ok_or_else(|| Error {
        code: ErrorCode::TrustVerificationFailed,
        message: "verify: keyring not installed — call set_keyring first".to_string(),
        context: None,
    })?;

    let entry = ring.find(req.key_id).ok_or_else(|| Error {
        code: ErrorCode::TrustVerificationFailed,
        message: format!("verify: key_id={} not found in keyring", req.key_id),
        context: None,
    })?;

    if entry.status != "active" {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: key_id={} status is {:?} (must be \"active\")",
                entry.key_id, entry.status
            ),
            context: None,
        });
    }

    if now_s < entry.valid_from {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: key_id={} not yet valid — now={now_s}s < valid_from={}s",
                entry.key_id, entry.valid_from
            ),
            context: None,
        });
    }
    if now_s >= entry.valid_until {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: key_id={} expired — now={now_s}s >= valid_until={}s",
                entry.key_id, entry.valid_until
            ),
            context: None,
        });
    }

    let vk = VerificationKey::from_bytes(Algorithm::Ed25519, &entry.public_key).map_err(|e| Error {
        code: ErrorCode::TrustVerificationFailed,
        message: format!(
            "verify: key_id={} verification-key parse failed: {e:?}",
            entry.key_id
        ),
        context: None,
    })?;

    // Pre-image v0.3 (52 bytes):
    //   digest (32) || issued_at LE (8) || expires_at LE (8) || key_id LE (4)
    let mut pre_image = Vec::with_capacity(52);
    pre_image.extend_from_slice(&req.digest);
    pre_image.extend_from_slice(&req.issued_at.to_le_bytes());
    pre_image.extend_from_slice(&req.expires_at.to_le_bytes());
    pre_image.extend_from_slice(&req.key_id.to_le_bytes());

    bindings::tegmentum::crypto::signatures::verify(&vk, &pre_image, &req.signature).map_err(
        |e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: Ed25519 verify failed: {e:?}"),
            context: None,
        },
    )?;

    Ok(Vec::new())
}

bindings::export!(Provider with_types_in bindings);
