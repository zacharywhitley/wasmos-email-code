//! Raw `extern "C"` bindings to the `wasip2:host/primitives` interface.
//!
//! One-for-one with `wit/host-primitives.wit`, projected into a C ABI
//! for core-Wasm interop. All imports live in the Wasm module named
//! `wasip2_host` — the Endive shim (adapters/endive) binds every entry
//! here to a JVM implementation of the same shape.
//!
//! ## Scalar-only surface
//!
//! Every extern in this module returns either a scalar (`u32`, `u64`,
//! `i32`) or writes bytes into a caller-provided buffer. Strings and
//! byte lists are exchanged via the pattern:
//!
//! 1. Guest calls a `*_len` primitive to learn the required length.
//! 2. Guest allocates a buffer of that length on the guest heap.
//! 3. Guest calls a `*_read` primitive with `(ptr, len)` to copy the
//!    bytes.
//!
//! This keeps the host free of any knowledge about guest allocators
//! (`cabi_realloc`, `wee_alloc`, `dlmalloc`, ...). The `wasi-p2-*` crates
//! wrap these leaves in ergonomic Rust APIs.
//!
//! ## Safety
//!
//! Every entry is `unsafe`. Callers must uphold:
//! - buffer pointers point to at least `len` writable / readable bytes
//!   inside the guest linear memory;
//! - the descriptors / preopens passed in were previously produced by
//!   the host itself.

use crate::HostError;
use alloc::string::String;
use alloc::vec::Vec;

// -----------------------------------------------------------------------------
// wasm target: the actual imports.
// -----------------------------------------------------------------------------

#[cfg(target_family = "wasm")]
#[allow(missing_docs)]
#[link(wasm_import_module = "wasip2_host")]
extern "C" {
    // Args.
    pub fn args_count() -> u32;
    pub fn args_get_len(index: u32) -> u32;
    pub fn args_get_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    // Environment.
    pub fn env_count() -> u32;
    pub fn env_name_len(index: u32) -> u32;
    pub fn env_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;
    pub fn env_value_len(index: u32) -> u32;
    pub fn env_value_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    // Exit.
    pub fn proc_exit(status: u32) -> !;

    // Clocks (nanosecond resolution).
    pub fn clock_monotonic_now_ns() -> u64;
    pub fn clock_wall_now_ns() -> u64;
    pub fn clock_monotonic_resolution_ns() -> u64;

    // Random.
    pub fn random_get_bytes(out_ptr: *mut u8, out_len: u32);

    // Byte streams.
    pub fn stream_stdin_read(out_ptr: *mut u8, out_cap: u32) -> i32;
    pub fn stream_stdout_write(in_ptr: *const u8, in_len: u32) -> i32;
    pub fn stream_stderr_write(in_ptr: *const u8, in_len: u32) -> i32;

    // Filesystem.
    pub fn fs_preopen_count() -> u32;
    pub fn fs_preopen_name_len(index: u32) -> u32;
    pub fn fs_preopen_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;
    pub fn fs_open(
        dir: u32,
        path_ptr: *const u8,
        path_len: u32,
        flags: u32,
    ) -> i32;
    pub fn fs_read(fd: u32, out_ptr: *mut u8, out_cap: u32) -> i32;
    pub fn fs_write(fd: u32, in_ptr: *const u8, in_len: u32) -> i32;
    pub fn fs_close(fd: u32) -> i32;
    /// Writes a 24-byte payload: `u32 kind_tag | u32 pad | u64 size | u64 mtime_ns`.
    pub fn fs_stat(fd: u32, out_ptr: *mut u8) -> i32;
}

// -----------------------------------------------------------------------------
// Non-wasm targets: unimplemented stubs so cargo check / clippy work.
// Tests that need real behaviour should target wasm32-unknown-unknown or
// mock the primitives at the wasi-p2-* crate level.
// -----------------------------------------------------------------------------

#[cfg(not(target_family = "wasm"))]
mod stubs {
    #![allow(clippy::missing_safety_doc)]
    #![allow(unused_variables)]
    #![allow(missing_docs)]

    macro_rules! stub {
        ($vis:vis unsafe fn $name:ident ( $($arg:ident : $ty:ty),* $(,)? ) -> ! ) => {
            $vis unsafe extern "C" fn $name($($arg: $ty),*) -> ! {
                unimplemented!(concat!(stringify!($name), " is only defined on wasm targets"))
            }
        };
        ($vis:vis unsafe fn $name:ident ( $($arg:ident : $ty:ty),* $(,)? ) $(-> $ret:ty)? ) => {
            $vis unsafe extern "C" fn $name($($arg: $ty),*) $(-> $ret)? {
                unimplemented!(concat!(stringify!($name), " is only defined on wasm targets"))
            }
        };
    }

    stub!(pub unsafe fn args_count() -> u32);
    stub!(pub unsafe fn args_get_len(index: u32) -> u32);
    stub!(pub unsafe fn args_get_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32);

    stub!(pub unsafe fn env_count() -> u32);
    stub!(pub unsafe fn env_name_len(index: u32) -> u32);
    stub!(pub unsafe fn env_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32);
    stub!(pub unsafe fn env_value_len(index: u32) -> u32);
    stub!(pub unsafe fn env_value_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32);

    stub!(pub unsafe fn proc_exit(status: u32) -> !);

    stub!(pub unsafe fn clock_monotonic_now_ns() -> u64);
    stub!(pub unsafe fn clock_wall_now_ns() -> u64);
    stub!(pub unsafe fn clock_monotonic_resolution_ns() -> u64);

    stub!(pub unsafe fn random_get_bytes(out_ptr: *mut u8, out_len: u32));

    stub!(pub unsafe fn stream_stdin_read(out_ptr: *mut u8, out_cap: u32) -> i32);
    stub!(pub unsafe fn stream_stdout_write(in_ptr: *const u8, in_len: u32) -> i32);
    stub!(pub unsafe fn stream_stderr_write(in_ptr: *const u8, in_len: u32) -> i32);

    stub!(pub unsafe fn fs_preopen_count() -> u32);
    stub!(pub unsafe fn fs_preopen_name_len(index: u32) -> u32);
    stub!(pub unsafe fn fs_preopen_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32);
    stub!(pub unsafe fn fs_open(dir: u32, path_ptr: *const u8, path_len: u32, flags: u32) -> i32);
    stub!(pub unsafe fn fs_read(fd: u32, out_ptr: *mut u8, out_cap: u32) -> i32);
    stub!(pub unsafe fn fs_write(fd: u32, in_ptr: *const u8, in_len: u32) -> i32);
    stub!(pub unsafe fn fs_close(fd: u32) -> i32);
    stub!(pub unsafe fn fs_stat(fd: u32, out_ptr: *mut u8) -> i32);
}

#[cfg(not(target_family = "wasm"))]
pub use stubs::*;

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
