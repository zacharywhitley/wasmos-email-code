//! Substrate bridge: apply a `BootHandoff` to v86's `global_pointers`.
//!
//! This is the only file in the boot subsystem that depends on
//! v86-core internals.  Everything else (`types`, `provider`,
//! `linux_direct`, `manager`) is substrate-agnostic.  Keeping the
//! coupling localised here means a future implementation could swap
//! the substrate without rewriting any provider.
//!
//! All operations are unsafe because v86-core's CPU state is a flat
//! `*mut u8`-style address space at compile-time-fixed offsets.

use v86_core::cpu::{global_pointers, memory};

use super::types::{BootHandoff, CpuInit, CpuStartState, SegmentReg};

// v86 segment indices (matches the layout of `global_pointers::sreg`).
const SEG_ES: isize = 0;
const SEG_CS: isize = 1;
const SEG_SS: isize = 2;
const SEG_DS: isize = 3;
const SEG_FS: isize = 4;
const SEG_GS: isize = 5;

// v86 reg32 indices (standard x86 encoding).
const R_EAX: isize = 0;
const R_ECX: isize = 1;
const R_EDX: isize = 2;
const R_EBX: isize = 3;
const R_ESP: isize = 4;
const R_EBP: isize = 5;
const R_ESI: isize = 6;
const R_EDI: isize = 7;

/// Apply a fully-prepared boot handoff to the v86 substrate.  After
/// this returns, `v86cpu::main_loop()` will start executing the guest.
///
/// Segments whose `guest_pa` is above the current RAM size are treated
/// as firmware-window installs: v86 maps them at their physical base
/// via the ROM-window machinery in `v86_core::cpu::memory` rather than
/// copying into the flat RAM buffer.  v1 supports a single firmware
/// window per boot; a second above-RAM segment is a misconfiguration
/// and panics.  Segments that straddle the RAM/firmware boundary are
/// also rejected.
pub unsafe fn apply_handoff(handoff: &BootHandoff) {
    // 1. Reset CPU to a clean baseline so we don't inherit stale
    //    state from a previous run or partial init.  This is the
    //    real-mode reset state — CS=0xF000:IP=0xFFF0, no GDT, no
    //    IDT, real-mode segment caches set up via switch_cs_real_mode.
    v86_core::cpu::cpu::reset_cpu();

    // Zero all of guest RAM so firmware (OVMF) doesn't see residual
    // data at addresses it uses for AP rendezvous, page tables, etc.
    let ram_size = *global_pointers::memory_size;
    memory::zero_memory(0, ram_size);

    // Clear any firmware window left over from a previous run so we
    // don't accidentally keep stale ROM bytes visible.
    memory::clear_firmware_window();

    // 2. Place every memory segment — in RAM or in the firmware window.
    let ram_size = *global_pointers::memory_size;
    let mut firmware_installed = false;
    for seg in &handoff.memory {
        if seg.data.is_empty() {
            continue;
        }
        let end = seg.guest_pa.saturating_add(seg.data.len() as u64);
        let base = seg.guest_pa;
        if end <= ram_size as u64 {
            // Pure RAM segment.
            let dst = memory::mem8.offset(base as isize);
            core::ptr::copy_nonoverlapping(seg.data.as_ptr(), dst, seg.data.len());
        }
        else if base >= ram_size as u64 {
            // Pure above-RAM segment — install as firmware window.
            assert!(
                !firmware_installed,
                "apply_handoff: multiple firmware segments above RAM \
                 (second segment tag={:?} at 0x{:x}) — v1 supports one \
                 firmware window per boot",
                seg.tag, base,
            );
            assert!(
                base <= u32::MAX as u64 && end <= (u32::MAX as u64) + 1,
                "apply_handoff: firmware segment tag={:?} at 0x{:x}+{} \
                 exceeds the 32-bit physical address space",
                seg.tag, base, seg.data.len(),
            );
            memory::install_firmware_window(base as u32, seg.data.clone(), seg.writable);
            firmware_installed = true;
        }
        else {
            panic!(
                "apply_handoff: segment tag={:?} straddles the RAM/firmware \
                 boundary at 0x{:x}+{} (RAM ends at 0x{:x})",
                seg.tag, base, seg.data.len(), ram_size,
            );
        }
    }

    // 3. Apply CPU state, if the provider wants something other than
    //    the reset defaults.
    match &handoff.cpu {
        CpuStartState::Reset => {
            // Firmware boot — leave the substrate in its reset state
            // so the firmware's own setup code runs from the reset
            // vector.
        }
        CpuStartState::Explicit(init) => {
            apply_cpu_init(init);
        }
    }

    // 4. Misc state v86 needs us to set explicitly.
    *global_pointers::page_fault = false;
    *global_pointers::in_hlt = false;
}

unsafe fn apply_cpu_init(init: &CpuInit) {
    // ---- General-purpose registers --------------------------------
    *global_pointers::reg32.offset(R_EAX) = init.eax as i32;
    *global_pointers::reg32.offset(R_EBX) = init.ebx as i32;
    *global_pointers::reg32.offset(R_ECX) = init.ecx as i32;
    *global_pointers::reg32.offset(R_EDX) = init.edx as i32;
    *global_pointers::reg32.offset(R_ESI) = init.esi as i32;
    *global_pointers::reg32.offset(R_EDI) = init.edi as i32;
    *global_pointers::reg32.offset(R_EBP) = init.ebp as i32;
    *global_pointers::reg32.offset(R_ESP) = init.esp as i32;

    // ---- Instruction pointer + flags ------------------------------
    *global_pointers::instruction_pointer = init.eip as i32;
    *global_pointers::previous_ip = init.eip as i32;
    *global_pointers::flags = init.eflags as i32;

    // ---- Control registers ----------------------------------------
    *global_pointers::cr.offset(0) = init.cr0 as i32;
    *global_pointers::cr.offset(2) = init.cr2 as i32;
    *global_pointers::cr.offset(3) = init.cr3 as i32;
    *global_pointers::cr.offset(4) = init.cr4 as i32;

    // ---- CPU mode flags -------------------------------------------
    *global_pointers::protected_mode = init.protected_mode;
    *global_pointers::is_32 = init.is_32;
    *global_pointers::stack_size_32 = init.stack_size_32;
    *global_pointers::cpl = init.cpl;

    // ---- Descriptor table registers -------------------------------
    *global_pointers::gdtr_size = init.gdtr.limit as i32;
    *global_pointers::gdtr_offset = init.gdtr.base as i32;
    *global_pointers::idtr_size = init.idtr.limit as i32;
    *global_pointers::idtr_offset = init.idtr.base as i32;

    // ---- Segment caches -------------------------------------------
    apply_segment(SEG_ES, &init.es);
    apply_segment(SEG_CS, &init.cs);
    apply_segment(SEG_SS, &init.ss);
    apply_segment(SEG_DS, &init.ds);
    apply_segment(SEG_FS, &init.fs);
    apply_segment(SEG_GS, &init.gs);
}

unsafe fn apply_segment(idx: isize, seg: &SegmentReg) {
    *global_pointers::sreg.offset(idx) = seg.selector;
    *global_pointers::segment_offsets.offset(idx) = seg.base as i32;
    *global_pointers::segment_limits.offset(idx) = seg.limit;
    *global_pointers::segment_is_null.offset(idx) = seg.is_null;
    *global_pointers::segment_access_bytes.offset(idx) = seg.access;
}
