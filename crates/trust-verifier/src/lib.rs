//! trust-verifier v0.4 — Ed25519 signature verification anchored in
//! an installed keyring, with optional certificate-chain delegation.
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
//!   cbor = { key_id: u32,
//!            cert_chain: [Cert, ...],       // optional, default []
//!            digest: bytes(32), signature: bytes(64),
//!            issued_at: u64, expires_at: u64 }
//!   Cert = { subject_public_key: bytes(32),
//!            valid_from: u64, valid_until: u64,
//!            cert_signature: bytes(64) }
//! ```
//!
//! # Pre-images
//!
//! **Cert (80 bytes)** — signed by ISSUER (previous key in chain):
//!
//! ```text
//! subject_public_key (32) || valid_from LE (8) || valid_until LE (8)
//!                                              || issuer_public_key (32)
//! ```
//!
//! The issuer pubkey comes from verifier context (keyring entry or
//! previous cert's subject), never from cert data — this binds each
//! cert to a specific issuer so certs can't be rewrapped into other
//! chains.
//!
//! **Message (52 bytes)** — signed by LEAF (end of chain or keyring
//! entry if chain empty), unchanged from v0.3:
//!
//! ```text
//! digest (32) || issued_at LE (8) || expires_at LE (8) || key_id LE (4)
//! ```
//!
//! # Verification order
//!
//! 1. Envelope shape: signature=64B, digest=32B; issued_at < expires_at.
//! 2. `now ∈ [issued_at, expires_at)`.
//! 3. `cert_chain.len() ≤ MAX_CHAIN_LEN` (DoS bound).
//! 4. Keyring installed.
//! 5. Keyring entry for key_id: exists, status=active, now ∈ its window.
//! 6. `current_key := entry.public_key`. For each cert in chain:
//!    - shape (subject=32B, cert_signature=64B; valid_from < valid_until)
//!    - `now ∈ [cert.valid_from, cert.valid_until)`
//!    - `Ed25519_verify(current_key, cert_preimage_80B, cert.cert_signature)`
//!    - `current_key := cert.subject_public_key`
//! 7. `Ed25519_verify(current_key, message_preimage_52B, envelope.signature)`.
//!
//! # v0.3 → v0.4
//!
//! Non-breaking wire extension. Empty (or absent) cert_chain
//! reduces to v0.3 direct signing — current_key stays at
//! entry.public_key through step 6, and step 7 verifies exactly as
//! v0.3 did. v0.3 signatures continue to verify unchanged.
//!
//! # Delegation model
//!
//! The operator root (a keyring entry) issues a cert to a producer
//! key with `scripts/sign_cert.py`. Producers rotate their own keys
//! by minting new certs; the keyring never has to change. Revoking
//! a single signature = remove from manifest (or let expire).
//! Revoking a producer entirely = flip the operator root's keyring
//! status to "revoked" and reissue under a fresh root.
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

/// Maximum cert-chain length. Bounds per-verify work so a malicious
/// envelope can't force unbounded Ed25519 verifies. Deep enough for
/// realistic org/team/producer/service hierarchies, shallow enough
/// to keep verify times bounded (~1 ms per hop at libsodium speed).
const MAX_CHAIN_LEN: usize = 8;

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
struct Cert {
    subject_public_key: serde_bytes::ByteBuf,
    valid_from: u64,
    valid_until: u64,
    cert_signature: serde_bytes::ByteBuf,
}

#[derive(Deserialize)]
struct VerifyRequest {
    key_id: u32,
    /// Optional — v0.3 envelopes omit this field entirely and it
    /// defaults to empty. Empty chain reduces to v0.3 direct signing.
    #[serde(default)]
    cert_chain: Vec<Cert>,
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

    if req.cert_chain.len() > MAX_CHAIN_LEN {
        return Err(Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: cert_chain too long ({} > MAX_CHAIN_LEN={MAX_CHAIN_LEN})",
                req.cert_chain.len()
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

    // Walk the cert chain. current_key advances one hop per cert.
    // Buffer reused across hops to avoid re-allocation.
    let mut current_key: Vec<u8> = entry.public_key.to_vec();
    let mut cert_preimage = Vec::with_capacity(80);

    for (i, cert) in req.cert_chain.iter().enumerate() {
        if cert.subject_public_key.len() != 32 {
            return Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "verify: cert[{i}] subject_public_key must be 32 bytes, got {}",
                    cert.subject_public_key.len()
                ),
                context: None,
            });
        }
        if cert.cert_signature.len() != 64 {
            return Err(Error {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "verify: cert[{i}] cert_signature must be 64 bytes, got {}",
                    cert.cert_signature.len()
                ),
                context: None,
            });
        }
        if cert.valid_from >= cert.valid_until {
            return Err(Error {
                code: ErrorCode::TrustVerificationFailed,
                message: format!(
                    "verify: cert[{i}] window empty or inverted (valid_from={} >= valid_until={})",
                    cert.valid_from, cert.valid_until
                ),
                context: None,
            });
        }
        if now_s < cert.valid_from {
            return Err(Error {
                code: ErrorCode::TrustVerificationFailed,
                message: format!(
                    "verify: cert[{i}] not yet valid — now={now_s}s < valid_from={}s",
                    cert.valid_from
                ),
                context: None,
            });
        }
        if now_s >= cert.valid_until {
            return Err(Error {
                code: ErrorCode::TrustVerificationFailed,
                message: format!(
                    "verify: cert[{i}] expired — now={now_s}s >= valid_until={}s",
                    cert.valid_until
                ),
                context: None,
            });
        }

        // Cert pre-image: subject || valid_from LE || valid_until LE
        //                                          || issuer (current_key)
        cert_preimage.clear();
        cert_preimage.extend_from_slice(&cert.subject_public_key);
        cert_preimage.extend_from_slice(&cert.valid_from.to_le_bytes());
        cert_preimage.extend_from_slice(&cert.valid_until.to_le_bytes());
        cert_preimage.extend_from_slice(&current_key);

        let issuer_vk = VerificationKey::from_bytes(Algorithm::Ed25519, &current_key)
            .map_err(|e| Error {
                code: ErrorCode::TrustVerificationFailed,
                message: format!(
                    "verify: cert[{i}] issuer verification-key parse failed: {e:?}"
                ),
                context: None,
            })?;
        bindings::tegmentum::crypto::signatures::verify(
            &issuer_vk,
            &cert_preimage,
            &cert.cert_signature,
        )
        .map_err(|e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: cert[{i}] Ed25519 verify failed: {e:?}"),
            context: None,
        })?;

        current_key.clear();
        current_key.extend_from_slice(&cert.subject_public_key);
    }

    // Leaf message verify. current_key is the keyring entry pubkey
    // if the chain was empty, else the last cert's subject.
    let leaf_vk = VerificationKey::from_bytes(Algorithm::Ed25519, &current_key)
        .map_err(|e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!(
                "verify: leaf verification-key parse failed: {e:?}"
            ),
            context: None,
        })?;

    // Message pre-image (52 bytes, unchanged from v0.3):
    //   digest (32) || issued_at LE (8) || expires_at LE (8) || key_id LE (4)
    let mut msg_preimage = Vec::with_capacity(52);
    msg_preimage.extend_from_slice(&req.digest);
    msg_preimage.extend_from_slice(&req.issued_at.to_le_bytes());
    msg_preimage.extend_from_slice(&req.expires_at.to_le_bytes());
    msg_preimage.extend_from_slice(&req.key_id.to_le_bytes());

    bindings::tegmentum::crypto::signatures::verify(&leaf_vk, &msg_preimage, &req.signature).map_err(
        |e| Error {
            code: ErrorCode::TrustVerificationFailed,
            message: format!("verify: Ed25519 verify failed: {e:?}"),
            context: None,
        },
    )?;

    Ok(Vec::new())
}

bindings::export!(Provider with_types_in bindings);
