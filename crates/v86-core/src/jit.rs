//! Stub `jit` module used when the `no_jit` feature is enabled.
//!
//! Upstream v86's jit.rs emits wasm bytecode at runtime and expects the host
//! to instantiate fresh modules and splice them into a shared function table.
//! A wasip2 component cannot do that from within itself, so we replace the
//! entire module with no-ops. `jit_find_cache_entry` always returns NONE, so
//! callers in cpu/cpu.rs fall through to the `jit_run_interpreted` path and
//! dispatch through crate::gen::interpreter[0f].
//!
//! Every public item below matches the shape expected by the interpreter-
//! facing callers (cpu/cpu.rs, cpu/memory.rs, cpu/string.rs).

use crate::page::Page;
use crate::state_flags::CachedStateFlags;

#[derive(Copy, Clone, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub struct WasmTableIndex(u16);

impl WasmTableIndex {
    pub fn to_u16(self) -> u16 { self.0 }
}

#[derive(Copy, Clone, PartialEq)]
pub struct CachedCode {
    pub wasm_table_index: WasmTableIndex,
    pub initial_state: u16,
}

impl CachedCode {
    pub const NONE: CachedCode = CachedCode {
        wasm_table_index: WasmTableIndex(0),
        initial_state: 0,
    };
}

pub const CHECK_JIT_STATE_INVARIANTS: bool = false;

pub fn is_near_end_of_page(_address: u32) -> bool { false }

pub fn jit_find_cache_entry(_phys_address: u32, _state_flags: CachedStateFlags) -> CachedCode {
    CachedCode::NONE
}

pub fn check_missed_entry_points(_phys_address: u32, _state_flags: CachedStateFlags) {}

pub fn jit_increase_hotness_and_maybe_compile(
    _virt_address: i32,
    _phys_address: u32,
    _cs_offset: u32,
    _state_flags: CachedStateFlags,
    _heat: u32,
) {
}

pub fn update_tlb_code(_virt_page: Page, _phys_page: Page) {}

pub fn jit_dirty_page(_page: Page) {}

pub fn jit_dirty_cache_small(_start_addr: u32, _end_addr: u32) {}

pub fn jit_clear_cache_js() {}

pub fn jit_page_has_code(_page: Page) -> bool { false }
