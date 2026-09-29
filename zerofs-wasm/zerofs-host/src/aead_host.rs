//! Native host impl of the WIT `tegmentum:aead-algorithm/cipher-provider`
//! import the guest declares (Track 3A).
//!
//! Uses the same `chacha20poly1305` crate ZeroFS uses natively, hard-coded
//! to XChaCha20-Poly1305 (the algorithm ZeroFS's FrameCodec expects).
//! On-disk format is byte-identical whether the guest's `seal`/`open` hop
//! lands here or in a wac-composed `xchacha20poly1305-wasm` plug.
//!
//! Migrated 2026-09-28 from the wasmtime `Host` trait shape to the wasmos-
//! bindgen `Host` trait shape (`&self` + `HostCallContext` first arg).

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use wasmos_runtime_api::{HostCallContext, RuntimeResult};

use crate::bindings::CipherInfo;
use crate::bindings::tegmentum::aead_algorithm::cipher_provider::Host;

/// Stateless AEAD provider — hard-coded to XChaCha20-Poly1305.
pub struct AeadProvider;

#[wasmos_runtime_api::async_trait]
impl Host for AeadProvider {
    async fn seal(
        &self,
        _ctx: &mut HostCallContext<'_>,
        key: Vec<u8>,
        nonce: Vec<u8>,
        aad: Vec<u8>,
        plaintext: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, String>> {
        Ok(seal_impl(&key, &nonce, &aad, &plaintext))
    }

    async fn open(
        &self,
        _ctx: &mut HostCallContext<'_>,
        key: Vec<u8>,
        nonce: Vec<u8>,
        aad: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, String>> {
        Ok(open_impl(&key, &nonce, &aad, &ciphertext))
    }

    async fn get_info(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<CipherInfo> {
        Ok(CipherInfo {
            name: "xchacha20poly1305".to_string(),
            version: "1.0".to_string(),
            key_size: 32,
            nonce_size: 24,
            tag_size: 16,
        })
    }
}

fn seal_impl(key: &[u8], nonce: &[u8], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 32 {
        return Err(format!("key must be 32 bytes, got {}", key.len()));
    }
    if nonce.len() != 24 {
        return Err(format!("nonce must be 24 bytes, got {}", nonce.len()));
    }
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
    let n = XNonce::from_slice(nonce);
    cipher
        .encrypt(n, Payload { msg: plaintext, aad })
        .map_err(|_| "encryption failed".to_string())
}

fn open_impl(key: &[u8], nonce: &[u8], aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 32 {
        return Err(format!("key must be 32 bytes, got {}", key.len()));
    }
    if nonce.len() != 24 {
        return Err(format!("nonce must be 24 bytes, got {}", nonce.len()));
    }
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
    let n = XNonce::from_slice(nonce);
    cipher
        .decrypt(n, Payload { msg: ciphertext, aad })
        .map_err(|_| "decryption failed (wrong key, AAD mismatch, or corrupt frame)".to_string())
}
