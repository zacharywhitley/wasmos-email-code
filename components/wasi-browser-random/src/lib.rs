//! wasi:random implementor over wasmos:browser/crypto.
//!
//! Exports `wasi:random/random@0.2.12`.
//! `get-random-bytes` passes through; `get-random-u64` derives
//! from an 8-byte call.
//!
//! Uses std for allocator + panic handler.  wasm32-wasip2's
//! wasi-libc supplies both; the resulting .wasm is still ~2 KB
//! after size-tuned release profile.

wit_bindgen::generate!({
    world: "random",
    path: "wit",
    generate_all,
});

use exports::wasi::random::random;
use wasmos::browser::crypto as browser;

struct Component;

impl random::Guest for Component {
    fn get_random_bytes(len: u64) -> Vec<u8> {
        browser::random_bytes(len)
    }

    fn get_random_u64() -> u64 {
        let bytes = browser::random_bytes(8);
        // Little-endian u64 from the 8 random bytes.
        let mut buf = [0u8; 8];
        for (i, b) in bytes.iter().take(8).enumerate() {
            buf[i] = *b;
        }
        u64::from_le_bytes(buf)
    }
}

export!(Component);
