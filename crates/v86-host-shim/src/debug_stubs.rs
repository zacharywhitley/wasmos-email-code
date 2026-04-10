/// Stubs for v86-core's debug hostcalls (normally fulfilled by a JS embedder).
///
/// `log_from_wasm` and `console_log_from_wasm` print the guest's debug string
/// to stderr. `dbg_trace_from_wasm` is a no-op (no JS console.trace here).

#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_from_wasm(ptr: *const u8, len: usize) {
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    if let Ok(s) = core::str::from_utf8(bytes) {
        eprintln!("v86 dbg: {}", s);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn console_log_from_wasm(ptr: *const u8, len: usize) {
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    if let Ok(s) = core::str::from_utf8(bytes) {
        eprintln!("v86 console: {}", s);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dbg_trace_from_wasm() {
    // no-op: no JS console.trace in a wasip2 component
}

pub fn link() {
    // Keep symbols alive by taking their address.
    std::hint::black_box(log_from_wasm as *const ());
    std::hint::black_box(console_log_from_wasm as *const ());
    std::hint::black_box(dbg_trace_from_wasm as *const ());
}
