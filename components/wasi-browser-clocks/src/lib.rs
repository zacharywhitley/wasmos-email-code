//! wasi:clocks implementor over wasmos:browser/clock.
//!
//! Exports `wasi:clocks/wall-clock@0.2.12` + `monotonic-clock@0.2.12`.
//! no_std — clean import surface.

#![no_std]

extern crate alloc;

use core::alloc::Layout;

const HEAP_SIZE: usize = 16 * 1024;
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
    world: "clocks",
    path: "wit",
    generate_all,
});

use exports::wasi::clocks::{monotonic_clock, wall_clock};
use wasmos::browser::clock as browser;

struct Component;

impl wall_clock::Guest for Component {
    fn now() -> wall_clock::Datetime {
        let ns = browser::wall_now_ns();
        wall_clock::Datetime {
            seconds: ns / 1_000_000_000,
            nanoseconds: (ns % 1_000_000_000) as u32,
        }
    }

    fn resolution() -> wall_clock::Datetime {
        wall_clock::Datetime {
            seconds: 0,
            nanoseconds: 1_000_000,
        }
    }
}

impl monotonic_clock::Guest for Component {
    fn now() -> monotonic_clock::Instant {
        browser::monotonic_now_ns()
    }

    fn resolution() -> monotonic_clock::Duration {
        browser::monotonic_resolution_ns()
    }

    fn subscribe_instant(_when: monotonic_clock::Instant) -> monotonic_clock::Pollable {
        unimplemented!("subscribe-instant: needs wasi-browser-io pollable integration")
    }

    fn subscribe_duration(_when: monotonic_clock::Duration) -> monotonic_clock::Pollable {
        unimplemented!("subscribe-duration: needs wasi-browser-io pollable integration")
    }
}

export!(Component);
