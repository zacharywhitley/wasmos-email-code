//! `hello-wasi` — the smallest end-to-end demo of the sandwich.
//!
//! Exports a single `run` function that:
//!
//! 1. Reads the value of `USER` from the environment (via
//!    wasi-p2-cli, which in turn uses wasip2:host/primitives).
//! 2. Reads the current monotonic time (via wasi-p2-clocks).
//! 3. Writes a greeting to stdout (via wasip2:host/primitives'
//!    `stream-stdout-write`).
//!
//! The Java Endive shim resolves every host import; the guest binary
//! itself has no idea it is running on the JVM.

use wasi_p2_common::host_primitives::{
    args, clock_monotonic_now_ns, env_pairs, write_stdout,
};

/// Entry point invoked by the Endive shim after instantiation. Returns
/// `0` on success, a non-zero status code on failure. The shim treats
/// this as the process exit code.
#[no_mangle]
pub extern "C" fn run() -> i32 {
    let now = unsafe { clock_monotonic_now_ns() };
    let user = env_pairs()
        .into_iter()
        .find(|(k, _)| k == "USER")
        .map_or_else(|| "world".to_string(), |(_, v)| v);
    let argv0 = args().into_iter().next().unwrap_or_default();

    let msg = format!(
        "hello, {user}! (argv[0]={argv0}, monotonic_ns={now})\n",
    );
    match write_stdout(msg.as_bytes()) {
        Ok(_) => 0,
        Err(_) => 1,
    }
}
