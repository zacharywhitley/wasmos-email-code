//! `wasi:random/random@0.2` implemented over `wasip2:host/primitives`.
//!
//! Cryptographic-strength bytes only. `wasi:random/insecure` and
//! `wasi:random/insecure-seed` are guest-side derivations from this
//! stream and land alongside the wit-bindgen integration.

use wasi_p2_common::host_primitives;

/// Fill `(out_ptr, out_len)` with cryptographic-strength random bytes.
///
/// # Safety
/// `out_ptr` must point to at least `out_len` writable bytes in the
/// guest linear memory.
#[no_mangle]
pub unsafe extern "C" fn wasi_random_get_random_bytes(out_ptr: *mut u8, out_len: u32) {
    unsafe { host_primitives::random_get_bytes(out_ptr, out_len) };
}

/// Convenience: return a random `u64` via a two-byte-round-trip on the
/// shared primitive. Useful for `wasi:random/random.get-random-u64`
/// without a guest buffer.
#[no_mangle]
pub extern "C" fn wasi_random_get_random_u64() -> u64 {
    let mut buf = [0u8; 8];
    unsafe {
        host_primitives::random_get_bytes(buf.as_mut_ptr(), buf.len() as u32);
    }
    u64::from_le_bytes(buf)
}
