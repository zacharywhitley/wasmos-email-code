//! Link-time stubs for the Berkeley SoftFloat C library symbols that
//! v86-core/src/softfloat.rs imports. Upstream links lib/softfloat/
//! compiled to softfloat.o; we replace it with no-ops so v86-component
//! can link today. Anything touching the x87 FPU at runtime will hit an
//! `unreachable!()` until the real C library is built via wasi-sdk.
//!
//! Pointer arguments are taken as opaque `*mut core::ffi::c_void` — wasm
//! collapses all pointer types to i32, so link-time signature matching
//! doesn't care about the pointee.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

static LINK_SINK: AtomicBool = AtomicBool::new(false);

pub fn link() {
    LINK_SINK.store(true, Ordering::Relaxed);
}

// ---- arithmetic ------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn extF80M_add(_x: *const c_void, _y: *const c_void, _dst: *mut c_void) {
    unreachable!("softfloat stub: extF80M_add")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_sub(_x: *const c_void, _y: *const c_void, _dst: *mut c_void) {
    unreachable!("softfloat stub: extF80M_sub")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_mul(_x: *const c_void, _y: *const c_void, _dst: *mut c_void) {
    unreachable!("softfloat stub: extF80M_mul")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_div(_x: *const c_void, _y: *const c_void, _dst: *mut c_void) {
    unreachable!("softfloat stub: extF80M_div")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_sqrt(_x: *const c_void, _dst: *mut c_void) {
    unreachable!("softfloat stub: extF80M_sqrt")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_roundToInt(
    _x: *const c_void,
    _rounding_mode: u8,
    _raise_inexact: bool,
    _dst: *mut c_void,
) {
    unreachable!("softfloat stub: extF80M_roundToInt")
}

// ---- comparisons -----------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn extF80M_eq(_x: *const c_void, _y: *const c_void) -> bool {
    unreachable!("softfloat stub: extF80M_eq")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_lt(_x: *const c_void, _y: *const c_void) -> bool {
    unreachable!("softfloat stub: extF80M_lt")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_lt_quiet(_x: *const c_void, _y: *const c_void) -> bool {
    unreachable!("softfloat stub: extF80M_lt_quiet")
}

// ---- conversions -----------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn extF80M_to_i32(
    _src: *const c_void,
    _rounding_mode: u8,
    _raise_inexact: bool,
) -> i32 {
    unreachable!("softfloat stub: extF80M_to_i32")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_to_i64(
    _src: *const c_void,
    _rounding_mode: u8,
    _raise_inexact: bool,
) -> i64 {
    unreachable!("softfloat stub: extF80M_to_i64")
}

#[no_mangle]
pub unsafe extern "C" fn i32_to_extF80M(_src: i32, _dst: *mut c_void) {
    unreachable!("softfloat stub: i32_to_extF80M")
}

#[no_mangle]
pub unsafe extern "C" fn i64_to_extF80M(_src: i64, _dst: *mut c_void) {
    unreachable!("softfloat stub: i64_to_extF80M")
}

#[no_mangle]
pub unsafe extern "C" fn f32_to_extF80M(_src: i32, _dst: *mut c_void) {
    unreachable!("softfloat stub: f32_to_extF80M")
}

#[no_mangle]
pub unsafe extern "C" fn f64_to_extF80M(_src: u64, _dst: *mut c_void) {
    unreachable!("softfloat stub: f64_to_extF80M")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_to_f32(_src: *const c_void) -> i32 {
    unreachable!("softfloat stub: extF80M_to_f32")
}

#[no_mangle]
pub unsafe extern "C" fn extF80M_to_f64(_src: *const c_void) -> u64 {
    unreachable!("softfloat stub: extF80M_to_f64")
}

// ---- global state ----------------------------------------------------------

#[no_mangle]
pub static mut softfloat_roundingMode: u8 = 0;

#[no_mangle]
pub static mut extF80_roundingPrecision: u8 = 80;

#[no_mangle]
pub static mut softfloat_exceptionFlags: u8 = 0;
