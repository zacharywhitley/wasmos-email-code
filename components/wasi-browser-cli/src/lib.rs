//! wasi:cli implementor over wasmos:browser/env.
//!
//! Exports environment + exit + 5 terminal-* interfaces at @0.2.12.
//! no_std — clean import surface.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::Layout;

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
    world: "cli",
    path: "wit",
    generate_all,
});

use exports::wasi::cli::{
    environment, exit,
    terminal_input::{self, GuestTerminalInput},
    terminal_output::{self, GuestTerminalOutput},
    terminal_stdin, terminal_stdout, terminal_stderr,
};
use wasmos::browser::env as b_env;

struct Component;

impl environment::Guest for Component {
    fn get_environment() -> Vec<(String, String)> {
        b_env::get_env()
    }
    fn get_arguments() -> Vec<String> {
        b_env::get_args()
    }
    fn initial_cwd() -> Option<String> {
        None
    }
}

impl exit::Guest for Component {
    fn exit(status: Result<(), ()>) {
        // Trap via unreachable; wasmcm-runtime-guest surfaces the
        // trap as a terminate signal to the host.
        let _ = status;
        unsafe { core::arch::wasm32::unreachable() }
    }
    fn exit_with_code(_code: u8) {
        unsafe { core::arch::wasm32::unreachable() }
    }
}

pub struct TerminalInputResource;
impl GuestTerminalInput for TerminalInputResource {}

pub struct TerminalOutputResource;
impl GuestTerminalOutput for TerminalOutputResource {}

impl terminal_input::Guest for Component {
    type TerminalInput = TerminalInputResource;
}
impl terminal_output::Guest for Component {
    type TerminalOutput = TerminalOutputResource;
}
impl terminal_stdin::Guest for Component {
    fn get_terminal_stdin() -> Option<terminal_stdin::TerminalInput> {
        None
    }
}
impl terminal_stdout::Guest for Component {
    fn get_terminal_stdout() -> Option<terminal_stdout::TerminalOutput> {
        None
    }
}
impl terminal_stderr::Guest for Component {
    fn get_terminal_stderr() -> Option<terminal_stderr::TerminalOutput> {
        None
    }
}

export!(Component);
