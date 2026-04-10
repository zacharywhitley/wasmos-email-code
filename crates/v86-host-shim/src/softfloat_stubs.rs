//! Host-provided Berkeley SoftFloat replacement symbols.
//!
//! Upstream v86 links against Berkeley SoftFloat's C library for Intel
//! 80-bit extended float (x87) emulation.  Building the real library
//! against wasi-sdk is a substantial yak-shave, so we instead bridge every
//! operation through the host's native f64:
//!
//!   1. Convert both operands to f64 via direct bit manipulation.
//!   2. Do the operation with Rust's native f64 arithmetic.
//!   3. Convert the result back to extF80.
//!
//! This loses the lower 11 mantissa bits of x87 precision, which is fine
//! for anything Linux does during early boot (the only FP operations the
//! kernel hits are conversions and sanity initialisations).  Real user
//! code that relies on the x87 guard/round/sticky bits will compute
//! slightly different results than a real CPU — that's an accepted
//! tradeoff until someone actually needs exact x87 semantics.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

static LINK_SINK: AtomicBool = AtomicBool::new(false);

pub fn link() {
    LINK_SINK.store(true, Ordering::Relaxed);
}

/// Binary-compatible with `v86_core::softfloat::F80`.
#[repr(C)]
#[derive(Copy, Clone)]
struct F80 {
    mantissa: u64,
    sign_exponent: u16,
}

#[inline]
unsafe fn load_f80(ptr: *const c_void) -> F80 {
    *(ptr as *const F80)
}

#[inline]
unsafe fn store_f80(ptr: *mut c_void, value: F80) {
    *(ptr as *mut F80) = value;
}

// ---- f64 ↔ extF80 core conversions ---------------------------------------

/// Convert an IEEE-754 binary64 bit pattern to an Intel 80-bit extended
/// float.  Uses direct bit manipulation (no Rust f64 ops) so this is safe
/// to call on denormals / NaN / infinity bit patterns.
fn f64_bits_to_f80(bits: u64) -> F80 {
    let sign = (bits >> 63) & 1;
    let exp = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & 0x000F_FFFF_FFFF_FFFF;

    let (f80_exp, f80_mant) = if exp == 0 {
        if frac == 0 {
            // Signed zero.
            (0i32, 0u64)
        } else {
            // Subnormal — normalise into extF80.
            let lz = frac.leading_zeros() - 11; // 64 - 52 - 1 implicit
            let mant = (frac << (lz + 12)) | 0x8000_0000_0000_0000;
            let e = 1i32 - 1023 + 16383 - lz as i32;
            (e, mant)
        }
    } else if exp == 0x7FF {
        if frac == 0 {
            // ±Infinity
            (0x7FFFi32, 0x8000_0000_0000_0000)
        } else {
            // NaN: keep the high mantissa bits, force quiet.
            let mant = (frac << 11) | 0xC000_0000_0000_0000;
            (0x7FFFi32, mant)
        }
    } else {
        // Normal number.
        let e = exp - 1023 + 16383;
        let mant = (frac << 11) | 0x8000_0000_0000_0000;
        (e, mant)
    };

    F80 {
        mantissa: f80_mant,
        sign_exponent: ((sign as u16) << 15) | ((f80_exp as u16) & 0x7FFF),
    }
}

/// Convert an Intel 80-bit extended float to an IEEE-754 binary64 bit
/// pattern.  Saturates to infinity on overflow and flushes to zero on
/// underflow — no subnormal synthesis.
fn f80_to_f64_bits(x: F80) -> u64 {
    let sign = ((x.sign_exponent >> 15) & 1) as u64;
    let f80_exp = (x.sign_exponent & 0x7FFF) as i32;
    let mant = x.mantissa;

    if f80_exp == 0 && mant == 0 {
        return sign << 63;
    }
    if f80_exp == 0x7FFF {
        if mant & 0x7FFF_FFFF_FFFF_FFFF == 0 {
            // infinity
            return (sign << 63) | (0x7FFu64 << 52);
        }
        // NaN — canonical quiet NaN
        return (sign << 63) | (0x7FFu64 << 52) | (1u64 << 51);
    }

    let f64_exp = f80_exp - 16383 + 1023;
    if f64_exp >= 0x7FF {
        return (sign << 63) | (0x7FFu64 << 52); // overflow → infinity
    }
    if f64_exp <= 0 {
        return sign << 63; // underflow → zero
    }

    // Drop the explicit leading 1 (bit 63) and keep 52 mantissa bits.
    let f64_frac = (mant >> 11) & 0x000F_FFFF_FFFF_FFFF;
    (sign << 63) | ((f64_exp as u64) << 52) | f64_frac
}

#[inline]
unsafe fn load_f64(ptr: *const c_void) -> f64 {
    f64::from_bits(f80_to_f64_bits(load_f80(ptr)))
}

#[inline]
unsafe fn store_f64(ptr: *mut c_void, value: f64) {
    store_f80(ptr, f64_bits_to_f80(value.to_bits()));
}

// ---- arithmetic ------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_add(x: *const c_void, y: *const c_void, dst: *mut c_void) {
    store_f64(dst, load_f64(x) + load_f64(y));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_sub(x: *const c_void, y: *const c_void, dst: *mut c_void) {
    store_f64(dst, load_f64(x) - load_f64(y));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_mul(x: *const c_void, y: *const c_void, dst: *mut c_void) {
    store_f64(dst, load_f64(x) * load_f64(y));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_div(x: *const c_void, y: *const c_void, dst: *mut c_void) {
    store_f64(dst, load_f64(x) / load_f64(y));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_sqrt(x: *const c_void, dst: *mut c_void) {
    store_f64(dst, load_f64(x).sqrt());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_roundToInt(
    x: *const c_void,
    rounding_mode: u8,
    _raise_inexact: bool,
    dst: *mut c_void,
) {
    let v = load_f64(x);
    let rounded = match rounding_mode {
        0 => v.round(),  // near-even (approximation — Rust rounds half away from zero)
        1 => v.trunc(),  // truncate toward zero
        2 => v.floor(),  // round down
        3 => v.ceil(),   // round up
        _ => v.round(),
    };
    store_f64(dst, rounded);
}

// ---- comparisons -----------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_eq(x: *const c_void, y: *const c_void) -> bool {
    load_f64(x) == load_f64(y)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_lt(x: *const c_void, y: *const c_void) -> bool {
    load_f64(x) < load_f64(y)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_lt_quiet(x: *const c_void, y: *const c_void) -> bool {
    load_f64(x) < load_f64(y)
}

// ---- conversions -----------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_to_i32(
    src: *const c_void,
    rounding_mode: u8,
    _raise_inexact: bool,
) -> i32 {
    let v = load_f64(src);
    let rounded = match rounding_mode {
        0 => v.round(),
        1 => v.trunc(),
        2 => v.floor(),
        3 => v.ceil(),
        _ => v.round(),
    };
    rounded as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_to_i64(
    src: *const c_void,
    rounding_mode: u8,
    _raise_inexact: bool,
) -> i64 {
    let v = load_f64(src);
    let rounded = match rounding_mode {
        0 => v.round(),
        1 => v.trunc(),
        2 => v.floor(),
        3 => v.ceil(),
        _ => v.round(),
    };
    rounded as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i32_to_extF80M(src: i32, dst: *mut c_void) {
    store_f64(dst, src as f64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i64_to_extF80M(src: i64, dst: *mut c_void) {
    store_f64(dst, src as f64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn f32_to_extF80M(src: i32, dst: *mut c_void) {
    let f = f32::from_bits(src as u32) as f64;
    store_f64(dst, f);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn f64_to_extF80M(src: u64, dst: *mut c_void) {
    store_f80(dst, f64_bits_to_f80(src));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_to_f32(src: *const c_void) -> i32 {
    (load_f64(src) as f32).to_bits() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extF80M_to_f64(src: *const c_void) -> u64 {
    f80_to_f64_bits(load_f80(src))
}

// ---- global state ----------------------------------------------------------

#[unsafe(no_mangle)]
pub static mut softfloat_roundingMode: u8 = 0;

#[unsafe(no_mangle)]
pub static mut extF80_roundingPrecision: u8 = 80;

#[unsafe(no_mangle)]
pub static mut softfloat_exceptionFlags: u8 = 0;
