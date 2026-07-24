//! `wasi:cli@0.3.0` (environment + exit + stdio + terminal) implemented
//! over `wasip2:host/primitives`.
//!
//! Shape-proof form: scalar-only extern-C entry points that the -cm
//! wrapper layer composes into wit-bindgen's list<tuple<string,string>>,
//! stream, and future shapes. See `wasi-p2-cli` for the sibling p2
//! surface.
//!
//! ## Differences from wasi:cli@0.2
//!
//! - `environment.get-initial-cwd` added. Returns option<string>; scaffold
//!   returns empty (host has no cwd primitive today).
//! - `exit.exit(status: result)` added alongside `exit-with-code(u8)`.
//!   `exit-with-code` maps to the existing `proc_exit(u32)` primitive.
//! - `stdin.read-via-stream() -> tuple<stream<u8>, future<result<_, error-code>>>`
//!   is an `async func`. Wrapped as an immediate-return stub — real
//!   stream wiring lands with subtask-scheduler work (§5.4 signoff
//!   defers async coordination to the guest side).
//! - `stdout/stderr.write-via-stream(stream<u8>) -> future<result<_, error-code>>`
//!   are `async func`s. Same immediate-return pattern; scaffold bounces
//!   the current `stream_stdout_write` / `stream_stderr_write`
//!   primitives for bytes handed in synchronously.
//! - `terminal-*` interfaces added (terminal-input, terminal-output,
//!   terminal-stdin, terminal-stdout, terminal-stderr). No host primitive
//!   for terminal detection today — the get-terminal-* helpers return
//!   `option::none`.

use wasi_p2_common::host_primitives;

// -----------------------------------------------------------------------------
// environment
// -----------------------------------------------------------------------------

/// `wasi:cli/environment.get-environment()` — pair count.
#[no_mangle]
pub extern "C" fn wasi_cli_env_count() -> u32 {
    unsafe { host_primitives::env_count() }
}

/// `wasi:cli/environment.get-arguments()` — arg count.
#[no_mangle]
pub extern "C" fn wasi_cli_args_count() -> u32 {
    unsafe { host_primitives::args_count() }
}

/// Environment-variable *name* at `index`. Writes into `(out_ptr, out_cap)`;
/// returns bytes written.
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

/// Environment-variable *value* at `index`.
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

/// `argv[index]`.
///
/// # Safety
/// See [`wasi_cli_env_name_read`].
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_args_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
    unsafe { host_primitives::args_get_read(index, out_ptr, out_cap) }
}

/// `wasi:cli/environment.get-initial-cwd() -> option<string>`.
///
/// Returns 1 when a cwd is available, 0 otherwise. Host has no cwd
/// primitive today — always reports absent. When a `host_cwd_read`
/// primitive lands, this reports 1 and populates via
/// `wasi_cli_env_cwd_read`.
#[no_mangle]
pub extern "C" fn wasi_cli_env_cwd_present() -> u32 {
    0
}

/// If [`wasi_cli_env_cwd_present`] reports 1, read the cwd bytes.
///
/// # Safety
/// See [`wasi_cli_env_name_read`]. Today always returns 0.
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_env_cwd_read(_out_ptr: *mut u8, _out_cap: u32) -> u32 {
    0
}

// -----------------------------------------------------------------------------
// exit
// -----------------------------------------------------------------------------

/// `wasi:cli/exit.exit-with-code(status-code: u8)` — no return.
///
/// Maps directly to the existing `proc-exit(u32)` primitive.
#[no_mangle]
pub extern "C" fn wasi_cli_exit_with_code(status_code: u8) -> ! {
    unsafe { host_primitives::proc_exit(u32::from(status_code)) }
}

/// `wasi:cli/exit.exit(status: result)` — no return.
///
/// The p3 WIT lets callers signal success (`ok`) or failure (`err`)
/// without carrying a numeric code. Convention: 0 for ok, 1 for err.
/// The `status_is_err` argument is the discriminant; the caller passes
/// 0 for `ok`, 1 for `err`.
#[no_mangle]
pub extern "C" fn wasi_cli_exit(status_is_err: u32) -> ! {
    unsafe { host_primitives::proc_exit(status_is_err) }
}

// -----------------------------------------------------------------------------
// stdin — read-via-stream (async in p3)
// -----------------------------------------------------------------------------

/// `wasi:cli/stdin.read-via-stream() -> tuple<stream<u8>, future<...>>`.
///
/// p3's stdin returns a stream + a completion-future. Scaffold form
/// exposes only the synchronous `read up to n bytes` bounce — the
/// stream/future wiring lands with wit-bindgen + subtask-scheduler
/// integration. Returns bytes read; 0 signals EOF (matching the
/// host primitive).
///
/// # Safety
/// `out_ptr` must point to at least `max_len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_stdin_read(out_ptr: *mut u8, max_len: u32) -> i32 {
    unsafe { host_primitives::stream_stdin_read(out_ptr, max_len) }
}

// -----------------------------------------------------------------------------
// stdout / stderr — write-via-stream (async in p3)
// -----------------------------------------------------------------------------

/// `wasi:cli/stdout.write-via-stream(data: stream<u8>) -> future<...>`.
///
/// Scaffold: synchronous byte-write bounce. Real stream consumption
/// lands with subtask-scheduler integration. Returns bytes accepted
/// or negative host-error code (mirrors the p2 shape).
///
/// # Safety
/// `ptr` must point to at least `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_stdout_write(ptr: *const u8, len: u32) -> i32 {
    unsafe { host_primitives::stream_stdout_write(ptr, len) }
}

/// `wasi:cli/stderr.write-via-stream(data: stream<u8>) -> future<...>`.
///
/// # Safety
/// See [`wasi_cli_stdout_write`].
#[no_mangle]
pub unsafe extern "C" fn wasi_cli_stderr_write(ptr: *const u8, len: u32) -> i32 {
    unsafe { host_primitives::stream_stderr_write(ptr, len) }
}

// -----------------------------------------------------------------------------
// terminal-stdin / terminal-stdout / terminal-stderr
// -----------------------------------------------------------------------------

/// `wasi:cli/terminal-stdin.get-terminal-stdin() -> option<terminal-input>`.
///
/// No host primitive for terminal detection — reports absent. Returns
/// 0 for none, non-zero for a handle. When a `host_terminal_stdin`
/// primitive lands, this reports the resource id.
#[no_mangle]
pub extern "C" fn wasi_cli_terminal_stdin() -> u32 {
    0
}

/// `wasi:cli/terminal-stdout.get-terminal-stdout() -> option<terminal-output>`.
#[no_mangle]
pub extern "C" fn wasi_cli_terminal_stdout() -> u32 {
    0
}

/// `wasi:cli/terminal-stderr.get-terminal-stderr() -> option<terminal-output>`.
#[no_mangle]
pub extern "C" fn wasi_cli_terminal_stderr() -> u32 {
    0
}
