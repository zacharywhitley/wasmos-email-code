//! Link-time stubs for the libzstd decompression C symbols that
//! v86-core/src/zstd.rs imports. Upstream links lib/zstd/zstddeclib.c
//! to zstddeclib.o; we replace it with no-ops. These are only used by
//! the state-snapshot load path, which is not exercised during boot,
//! so stubbing is safe for the MVP slice.
//!
//! All stubs return "error" sentinels so any accidental caller fails
//! loudly rather than silently reading uninitialized memory.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

static LINK_SINK: AtomicBool = AtomicBool::new(false);

pub fn link() {
    LINK_SINK.store(true, Ordering::Relaxed);
}

#[no_mangle]
pub unsafe extern "C" fn ZSTD_createDStream() -> u32 {
    0
}

#[no_mangle]
pub unsafe extern "C" fn ZSTD_freeDStream(_ctx: u32) -> i32 {
    0
}

#[no_mangle]
pub unsafe extern "C" fn ZSTD_decompressStream_simpleArgs(
    _ctx: u32,
    _dst: *mut c_void,
    _dst_capacity: u32,
    _dst_pos: *mut u32,
    _src: *const c_void,
    _src_size: u32,
    _src_pos: *mut u32,
) -> i32 {
    -1
}

#[no_mangle]
pub unsafe extern "C" fn ZSTD_isError(_err: i32) -> bool {
    true
}
