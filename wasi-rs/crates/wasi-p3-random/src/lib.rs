//! `wasi:random@0.3.0` implemented over `wasip2:host/primitives`.
//!
//! Cryptographic-strength bytes via the single `random_get_bytes`
//! primitive. `insecure` and `insecure-seed` derive from the same
//! CSPRNG stream — sufficient for the shape-proof scaffold, will be
//! swapped for a guest-side PRNG once wit-bindgen integration lands
//! (matches the wasi-p2-random plan).
//!
//! ## Differences from wasi:random@0.2
//!
//! - `get-random-bytes` param widened `u32 → u64`. Host primitive
//!   still takes `u32`; we truncate on the boundary and document the
//!   ceiling (u32::MAX bytes per call — 4 GiB, orders of magnitude
//!   past any real caller's need).
//! - New `get-random-u64` companion.
//! - New `insecure` interface (`get-insecure-random-bytes`,
//!   `get-insecure-random-u64`).
//! - New `insecure-seed` interface (`get-insecure-seed -> tuple<u64,u64>`).

use wasi_p2_common::host_primitives;

// -----------------------------------------------------------------------------
// random (cryptographic)
// -----------------------------------------------------------------------------

/// `wasi:random/random.get-random-bytes(max-len: u64) -> list<u8>`
///
/// # Safety
/// `out_ptr` must point to at least `out_len` writable bytes in the
/// guest linear memory.
#[no_mangle]
pub unsafe extern "C" fn wasi_random_get_random_bytes(out_ptr: *mut u8, out_len: u64) {
    // Host primitive caps at u32; anything past u32::MAX truncates
    // silently (short-read semantics per the WIT).
    let n = if out_len > u64::from(u32::MAX) { u32::MAX } else { out_len as u32 };
    unsafe { host_primitives::random_get_bytes(out_ptr, n) };
}

/// `wasi:random/random.get-random-u64() -> u64`
#[no_mangle]
pub extern "C" fn wasi_random_get_random_u64() -> u64 {
    let mut buf = [0u8; 8];
    unsafe {
        host_primitives::random_get_bytes(buf.as_mut_ptr(), buf.len() as u32);
    }
    u64::from_le_bytes(buf)
}

// -----------------------------------------------------------------------------
// insecure (non-cryptographic)
// -----------------------------------------------------------------------------

/// `wasi:random/insecure.get-insecure-random-bytes(max-len: u64) -> list<u8>`
///
/// Bounces to the cryptographic primitive for now; a guest-side
/// PRNG derivation lands with the wit-bindgen integration.
///
/// # Safety
/// See `wasi_random_get_random_bytes`.
#[no_mangle]
pub unsafe extern "C" fn wasi_random_get_insecure_random_bytes(out_ptr: *mut u8, out_len: u64) {
    unsafe { wasi_random_get_random_bytes(out_ptr, out_len) };
}

/// `wasi:random/insecure.get-insecure-random-u64() -> u64`
#[no_mangle]
pub extern "C" fn wasi_random_get_insecure_random_u64() -> u64 {
    wasi_random_get_random_u64()
}

// -----------------------------------------------------------------------------
// insecure-seed
// -----------------------------------------------------------------------------

/// `wasi:random/insecure-seed.get-insecure-seed() -> tuple<u64, u64>` — low half.
#[no_mangle]
pub extern "C" fn wasi_random_get_insecure_seed_lo() -> u64 {
    wasi_random_get_random_u64()
}

/// `wasi:random/insecure-seed.get-insecure-seed() -> tuple<u64, u64>` — high half.
#[no_mangle]
pub extern "C" fn wasi_random_get_insecure_seed_hi() -> u64 {
    wasi_random_get_random_u64()
}
