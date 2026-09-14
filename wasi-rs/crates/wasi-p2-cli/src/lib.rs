//! `wasi:cli/environment@0.2` and `wasi:cli/exit@0.2` implemented over
//! `wasip2:host/primitives`.
//!
//! The exports here are the shape-proof form: scalar-only entry
//! points that use a caller-supplied writer callback to hand strings
//! back to the guest. When wit-bindgen / cabi-realloc integration
//! lands, `wasi:cli/environment.get-environment() -> list<tuple<string,string>>`
//! is generated on top of the same underlying host-primitive calls.

use wasi_p2_common::host_primitives;

/// Number of `(name, value)` environment pairs the host is willing to
/// expose.
#[no_mangle]
pub extern "C" fn wasi_cli_env_count() -> u32 {
    unsafe { host_primitives::env_count() }
}

/// Number of process arguments (argv[0] included).
#[no_mangle]
pub extern "C" fn wasi_cli_args_count() -> u32 {
    unsafe { host_primitives::args_count() }
}

/// Copy the environment variable *name* at `index` into
/// `(out_ptr, out_cap)`. Returns bytes written.
///
/// # Safety
/// `out_ptr` must point to at least `out_cap` writable bytes in the
/// guest linear memory.
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_env_name_read(
    index: u32,
    out_ptr: *mut u8,
    out_cap: u32,
) -> u32 {
    unsafe { host_primitives::env_name_read(index, out_ptr, out_cap) }
}

/// Copy the environment variable *value* at `index` into
/// `(out_ptr, out_cap)`. Returns bytes written.
///
/// # Safety
/// See [`wasi_cli_env_name_read`].
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_env_value_read(
    index: u32,
    out_ptr: *mut u8,
    out_cap: u32,
) -> u32 {
    unsafe { host_primitives::env_value_read(index, out_ptr, out_cap) }
}

/// Copy argv[`index`] into `(out_ptr, out_cap)`. Returns bytes
/// written.
///
/// # Safety
/// See [`wasi_cli_env_name_read`].
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_args_read(
    index: u32,
    out_ptr: *mut u8,
    out_cap: u32,
) -> u32 {
    unsafe { host_primitives::args_get_read(index, out_ptr, out_cap) }
}

/// `wasi:cli/exit.exit(status)` — no return.
#[no_mangle]
pub extern "C" fn wasi_cli_exit(status: u32) -> ! {
    unsafe { host_primitives::proc_exit(status) }
}
