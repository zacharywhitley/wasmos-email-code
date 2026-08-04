//! Native host impl of the WIT `tegmentum:aead-algorithm/cipher-provider`
//! import the guest declares (Track 3A).
//!
//! Uses the same `chacha20poly1305` crate ZeroFS uses natively, hard-coded to
//! XChaCha20-Poly1305 (the algorithm ZeroFS's FrameCodec expects). On-disk
//! format is byte-identical whether the guest's `seal`/`open` hop lands here
//! or in a wac-composed `xchacha20poly1305-wasm` plug.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};

use crate::bindings::tegmentum::aead_algorithm::cipher_provider::{
    CipherInfo, Host as CipherProviderHost,
};
use crate::state::HostState;
use crate::stats::ObjectStoreObserver;

/// Hard-coded to XChaCha20-Poly1305 (32-byte key, 24-byte nonce, 16-byte
/// tag) so the wire format matches ZeroFS's native FrameCodec output.
impl<O: ObjectStoreObserver> CipherProviderHost for HostState<O> {
    async fn seal(
        &mut self,
        key: Vec<u8>,
        nonce: Vec<u8>,
        aad: Vec<u8>,
        plaintext: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        if key.len() != 32 {
            return Err(format!("key must be 32 bytes, got {}", key.len()));
        }
        if nonce.len() != 24 {
            return Err(format!("nonce must be 24 bytes, got {}", nonce.len()));
        }
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&key));
        let n = XNonce::from_slice(&nonce);
        cipher
            .encrypt(
                n,
                Payload {
                    msg: &plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| "encryption failed".to_string())
    }

    async fn open(
        &mut self,
        key: Vec<u8>,
        nonce: Vec<u8>,
        aad: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        if key.len() != 32 {
            return Err(format!("key must be 32 bytes, got {}", key.len()));
        }
        if nonce.len() != 24 {
            return Err(format!("nonce must be 24 bytes, got {}", nonce.len()));
        }
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&key));
        let n = XNonce::from_slice(&nonce);
        cipher
            .decrypt(
                n,
                Payload {
                    msg: &ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| "decryption failed (wrong key, AAD mismatch, or corrupt frame)".to_string())
    }

    async fn get_info(&mut self) -> CipherInfo {
        CipherInfo {
            name: "xchacha20poly1305".to_string(),
            version: "1.0".to_string(),
            key_size: 32,
            nonce_size: 24,
            tag_size: 16,
        }
    }
}
