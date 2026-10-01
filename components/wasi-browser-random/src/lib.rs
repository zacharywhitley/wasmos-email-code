//! wasi:random implementor over wasmos:browser/crypto.
//!
//! no_std cdylib — sheds wasi-libc so the outer imports are just
//! the WIT contract (wasmos:browser/crypto import; wasi:random
//! export).  Prerequisite for Phase 3.1 wac composition.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::alloc::Layout;

// Static heap claimed at init.  32 KB is plenty for wit-bindgen's
// per-call allocations in a RNG workload (one Vec<u8> for the
// result).
const HEAP_SIZE: usize = 32 * 1024;
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];

#[global_allocator]
static ALLOCATOR: talc::Talck<spin::Mutex<()>, talc::ClaimOnOom> =
    talc::Talc::new(unsafe {
        talc::ClaimOnOom::new(talc::Span::from_array(core::ptr::addr_of_mut!(HEAP)))
    })
    .lock();

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

/// Canonical ABI realloc — invoked by wit-bindgen's lowering
/// helpers to resize lists/strings crossing the boundary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cabi_realloc(
    old_ptr: *mut u8,
    old_size: usize,
    align: usize,
    new_size: usize,
) -> *mut u8 {
    use alloc::alloc::{alloc, dealloc, realloc};
    if new_size == 0 {
        if !old_ptr.is_null() {
            let layout = Layout::from_size_align_unchecked(old_size, align);
            dealloc(old_ptr, layout);
        }
        return align as *mut u8;
    }
    let new_layout = Layout::from_size_align_unchecked(new_size, align);
    if old_ptr.is_null() {
        return alloc(new_layout);
    }
    let old_layout = Layout::from_size_align_unchecked(old_size, align);
    realloc(old_ptr, old_layout, new_size)
}

wit_bindgen::generate!({
    world: "random",
    path: "wit",
    generate_all,
});

use exports::wasi::random::random;
use wasmos::browser::crypto as browser;

struct Component;

impl random::Guest for Component {
    fn get_random_bytes(len: u64) -> Vec<u8> {
        browser::random_bytes(len)
    }

    fn get_random_u64() -> u64 {
        let bytes = browser::random_bytes(8);
        let mut buf = [0u8; 8];
        for (i, b) in bytes.iter().take(8).enumerate() {
            buf[i] = *b;
        }
        u64::from_le_bytes(buf)
    }
}

export!(Component);
