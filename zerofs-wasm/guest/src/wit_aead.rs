//! Guest-side adapter that implements ZeroFS's `WasmAead` trait on top of
//! the WIT-imported `tegmentum:aead-algorithm/cipher-provider@0.1.0`.
//!
//! `fs_api::build_state` wires an instance into `FrameCodec::with_wasm_aead`
//! at mount time; the composed component's plugged `xchacha20poly1305-wasm`
//! (or equivalent) then services every seal/open.

use zerofs::frame_codec::WasmAead;

use crate::bindings::tegmentum::aead_algorithm::cipher_provider as imp;

/// Zero-state adapter -- each call passes key/nonce/aad/data through to the
/// stateless WIT interface.
pub struct WitAead;

impl WasmAead for WitAead {
    fn seal(
        &self,
        key: &[u8],
        nonce: &[u8],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, String> {
        imp::seal(key, nonce, aad, plaintext)
    }

    fn open(
        &self,
        key: &[u8],
        nonce: &[u8],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, String> {
        imp::open(key, nonce, aad, ciphertext)
    }
}
