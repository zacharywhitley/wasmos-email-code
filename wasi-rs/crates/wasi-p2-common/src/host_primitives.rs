//! Safe wrappers on top of the auto-generated
//! [`crate::generated_host_primitives`] extern-C bindings.
//!
//! The extern bindings themselves are produced by the
//! `tools/host-primitives-codegen` crate from `wit/host-primitives.wit`
//! and re-exported here so callers keep using the historical
//! `wasi_p2_common::host_primitives::*` path. Editing them by hand is
//! a no-op: `just codegen` overwrites the file.
//!
//! ## Byte transport
//!
//! Every string / byte-list value crosses the boundary via a
//! `(len, read)` pair — see the module doc on
//! [`crate::generated_host_primitives`]. The safe helpers in this file
//! wrap that dance into idiomatic Rust: [`args`], [`env_pairs`],
//! [`fill_random`], [`write_stdout`], [`write_stderr`].

use crate::HostError;
use alloc::string::String;
use alloc::vec::Vec;

// The C ABI surface — auto-generated. Re-exported so callers keep
// reaching into `host_primitives::foo` without having to know about
// the split.
pub use crate::generated_host_primitives::*;

// -----------------------------------------------------------------------------
// Safe wrappers.
//
// The wasi-p2-* crates should call these from safe code; only host_primitives
// itself and, occasionally, hot paths that want to skip the alloc need to
// touch the extern C surface directly.
// -----------------------------------------------------------------------------

/// Read a UTF-8 string produced by a `(len, read)` primitive pair.
///
/// # Safety
/// `len_fn` and `read_fn` must be a matched pair from this module.
unsafe fn read_string(
    len_fn: unsafe extern "C" fn(u32) -> u32,
    read_fn: unsafe extern "C" fn(u32, *mut u8, u32) -> u32,
    index: u32,
) -> String {
    let len = unsafe { len_fn(index) } as usize;
    let mut buf: Vec<u8> = alloc::vec![0u8; len];
    if len > 0 {
        let written = unsafe { read_fn(index, buf.as_mut_ptr(), len as u32) } as usize;
        buf.truncate(written);
    }
    // Host guarantees UTF-8 for text-shaped primitives. If it lies,
    // fall back to a lossy conversion rather than panic.
    match String::from_utf8(buf) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(&e.into_bytes()).into_owned(),
    }
}

/// Materialise the argv list (argv[0] included).
#[must_use]
pub fn args() -> Vec<String> {
    unsafe {
        let n = args_count();
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            out.push(read_string(args_get_len, args_get_read, i));
        }
        out
    }
}

/// Materialise the environment as `(name, value)` pairs.
#[must_use]
pub fn env_pairs() -> Vec<(String, String)> {
    unsafe {
        let n = env_count();
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let name = read_string(env_name_len, env_name_read, i);
            let value = read_string(env_value_len, env_value_read, i);
            out.push((name, value));
        }
        out
    }
}

/// Fill `buf` with cryptographic-strength random bytes.
pub fn fill_random(buf: &mut [u8]) {
    unsafe {
        random_get_bytes(buf.as_mut_ptr(), buf.len() as u32);
    }
}

/// Write bytes to stdout, returning the number accepted or an error.
pub fn write_stdout(bytes: &[u8]) -> Result<u32, HostError> {
    let rc = unsafe { stream_stdout_write(bytes.as_ptr(), bytes.len() as u32) };
    if rc >= 0 {
        Ok(rc as u32)
    } else {
        Err(HostError::from_c_code(rc))
    }
}

/// Write bytes to stderr, returning the number accepted or an error.
pub fn write_stderr(bytes: &[u8]) -> Result<u32, HostError> {
    let rc = unsafe { stream_stderr_write(bytes.as_ptr(), bytes.len() as u32) };
    if rc >= 0 {
        Ok(rc as u32)
    } else {
        Err(HostError::from_c_code(rc))
    }
}
