//! Linux 32-bit boot protocol: bypass SeaBIOS and hand control to a real
//! Linux kernel bzImage.  We jump directly to `code32_start` with the CPU
//! already in 32-bit protected mode, a flat GDT in place, and a fully
//! populated `boot_params` zero-page in ESI.  See the reference at
//! Documentation/x86/boot.txt in the Linux source tree.
//!
//! Reference JavaScript implementation: vendor/v86/src/kernel.js
//! (which uses the 16-bit boot protocol via SeaBIOS + option ROM).
//!
//! # Memory layout for linux mode
//!
//! | Range                | Purpose                                  |
//! |----------------------|------------------------------------------|
//! | 0x00000..0x00500     | Real-mode IVT + BDA (untouched)          |
//! | 0x00500..0x00600     | GDT (null, null, code32, data32)         |
//! | 0x01000..0x02000     | boot_params / zero-page (4 KiB)          |
//! | 0x02000..0x02800     | kernel command line (2 KiB)              |
//! | 0x09000..0x0A000     | initial kernel stack (4 KiB, ESP=0xA000) |
//! | 0x100000..end        | protected-mode kernel                    |

use v86_core::cpu::{cpu as v86cpu, global_pointers, memory};

// ---- Boot header field offsets (within bzImage and boot_params) -----------
const HDR_SETUP_SECTS: usize = 0x1F1;
const HDR_BOOT_FLAG: usize = 0x1FE;
const HDR_HEADER: usize = 0x202;
const HDR_VERSION: usize = 0x206;
const HDR_TYPE_OF_LOADER: usize = 0x210;
const HDR_LOADFLAGS: usize = 0x211;
const HDR_CODE32_START: usize = 0x214;
const HDR_RAMDISK_IMAGE: usize = 0x218;
const HDR_RAMDISK_SIZE: usize = 0x21C;
const HDR_HEAP_END_PTR: usize = 0x224;
const HDR_CMD_LINE_PTR: usize = 0x228;
const HDR_CMDLINE_SIZE: usize = 0x238;
const HDR_INIT_SIZE: usize = 0x260;
const HDR_END: usize = 0x264;

const LOADFLAGS_LOADED_HIGH: u8 = 1 << 0;
const LOADFLAGS_QUIET_FLAG: u8 = 1 << 5;
const LOADFLAGS_KEEP_SEGMENTS: u8 = 1 << 6;
const LOADFLAGS_CAN_USE_HEAPS: u8 = 1 << 7;

// ---- boot_params field offsets --------------------------------------------
const BP_E820_ENTRIES: usize = 0x1E8;
const BP_E820_TABLE: usize = 0x2D0;

// ---- Memory layout --------------------------------------------------------
const GDT_ADDR: u32 = 0x0500;
const BOOT_PARAMS_ADDR: u32 = 0x1000;
const CMDLINE_ADDR: u32 = 0x2000;
const INITIAL_ESP: u32 = 0xA000;
const KERNEL_LOAD_ADDR: u32 = 0x100000;

// ---- GDT selectors (matching Linux's __BOOT_CS / __BOOT_DS) --------------
const BOOT_CS: u16 = 0x10; // entry 2
const BOOT_DS: u16 = 0x18; // entry 3

// Register indices inside reg32 (standard x86 encoding)
const EAX: isize = 0;
const ECX: isize = 1;
const EDX: isize = 2;
const EBX: isize = 3;
const ESP_R: isize = 4;
const EBP: isize = 5;
const ESI_R: isize = 6;
const EDI: isize = 7;

// v86 segment indices
const SEG_ES: isize = 0;
const SEG_CS: isize = 1;
const SEG_SS: isize = 2;
const SEG_DS: isize = 3;
const SEG_FS: isize = 4;
const SEG_GS: isize = 5;

/// Address where we drop the initramfs in guest RAM.  Sits well above
/// the kernel's decompression work area (kernel loads at 1 MiB and needs
/// ~15 MiB of init_size, so top of kernel is ~16 MiB).  32 MiB is a safe
/// distance with headroom for the kernel image to grow.
const INITRD_ADDR: u32 = 0x0200_0000;

/// Load a Linux bzImage into guest RAM, set CPU state to the 32-bit boot
/// protocol entry conditions, and return.  After this, main_loop will
/// start executing the kernel.
pub unsafe fn load_and_enter(
    bzimage: &[u8],
    cmdline: &str,
    initramfs: Option<&[u8]>,
    guest_memory_size: u32,
) {
    eprintln!("v86 linux: loading bzImage ({} bytes)", bzimage.len());

    // ---- Validate the bzImage header ----------------------------------
    let boot_flag = u16::from_le_bytes([bzimage[HDR_BOOT_FLAG], bzimage[HDR_BOOT_FLAG + 1]]);
    assert_eq!(boot_flag, 0xAA55, "bad bzImage boot_flag");
    assert_eq!(&bzimage[HDR_HEADER..HDR_HEADER + 4], b"HdrS", "bad bzImage header magic");

    let version = u16::from_le_bytes([bzimage[HDR_VERSION], bzimage[HDR_VERSION + 1]]);
    assert!(version >= 0x0202, "need boot protocol >= 2.02");

    let setup_sects_raw = bzimage[HDR_SETUP_SECTS];
    let setup_sects = if setup_sects_raw == 0 { 4 } else { setup_sects_raw } as usize;
    let prot_mode_offset = (setup_sects + 1) * 512;
    let prot_mode_len = bzimage.len() - prot_mode_offset;

    let code32_start = u32::from_le_bytes([
        bzimage[HDR_CODE32_START],
        bzimage[HDR_CODE32_START + 1],
        bzimage[HDR_CODE32_START + 2],
        bzimage[HDR_CODE32_START + 3],
    ]);
    let init_size = u32::from_le_bytes([
        bzimage[HDR_INIT_SIZE],
        bzimage[HDR_INIT_SIZE + 1],
        bzimage[HDR_INIT_SIZE + 2],
        bzimage[HDR_INIT_SIZE + 3],
    ]);

    eprintln!(
        "v86 linux: version=0x{:04x} setup_sects={} prot_mode_len={} code32_start=0x{:x} init_size=0x{:x}",
        version, setup_sects, prot_mode_len, code32_start, init_size
    );

    let load_flags = bzimage[HDR_LOADFLAGS];
    assert!(
        load_flags & LOADFLAGS_LOADED_HIGH != 0,
        "kernel must be loaded-high (bzImage, not zImage)",
    );

    assert!(
        KERNEL_LOAD_ADDR + init_size < guest_memory_size,
        "guest RAM too small: need {} bytes, have {}",
        KERNEL_LOAD_ADDR + init_size,
        guest_memory_size,
    );

    // ---- Copy the protected-mode kernel to 0x100000 -------------------
    let dst = memory::mem8.offset(KERNEL_LOAD_ADDR as isize);
    core::ptr::copy_nonoverlapping(
        bzimage.as_ptr().add(prot_mode_offset),
        dst,
        prot_mode_len,
    );

    // ---- Build boot_params --------------------------------------------
    // Zero the 4K page first.
    core::ptr::write_bytes(memory::mem8.offset(BOOT_PARAMS_ADDR as isize), 0, 4096);

    // Copy the setup_header slice (0x1F1..0x264) from the bzImage into
    // boot_params.  Field offsets inside the header are identical in
    // both places.
    core::ptr::copy_nonoverlapping(
        bzimage.as_ptr().add(HDR_SETUP_SECTS),
        memory::mem8.offset((BOOT_PARAMS_ADDR + HDR_SETUP_SECTS as u32) as isize),
        HDR_END - HDR_SETUP_SECTS,
    );

    // Fill in the fields only we know.
    write_u8(BOOT_PARAMS_ADDR + HDR_TYPE_OF_LOADER as u32, 0xFF);

    let mut new_loadflags = load_flags;
    new_loadflags &= !LOADFLAGS_QUIET_FLAG;
    new_loadflags |= LOADFLAGS_KEEP_SEGMENTS;
    new_loadflags |= LOADFLAGS_CAN_USE_HEAPS;
    write_u8(BOOT_PARAMS_ADDR + HDR_LOADFLAGS as u32, new_loadflags);

    // Heap end isn't used by the 32-bit protocol, but some kernels sanity
    // check it.  Use an arbitrary in-range value.
    write_u16(BOOT_PARAMS_ADDR + HDR_HEAP_END_PTR as u32, 0xE000);

    if let Some(initrd) = initramfs {
        assert!(
            INITRD_ADDR + initrd.len() as u32 <= guest_memory_size,
            "initramfs ({} bytes) past end of guest RAM",
            initrd.len(),
        );
        eprintln!(
            "v86 linux: loading initramfs ({} bytes) -> 0x{:08x}",
            initrd.len(),
            INITRD_ADDR,
        );
        core::ptr::copy_nonoverlapping(
            initrd.as_ptr(),
            memory::mem8.offset(INITRD_ADDR as isize),
            initrd.len(),
        );
        write_u32(BOOT_PARAMS_ADDR + HDR_RAMDISK_IMAGE as u32, INITRD_ADDR);
        write_u32(BOOT_PARAMS_ADDR + HDR_RAMDISK_SIZE as u32, initrd.len() as u32);
    } else {
        write_u32(BOOT_PARAMS_ADDR + HDR_RAMDISK_IMAGE as u32, 0);
        write_u32(BOOT_PARAMS_ADDR + HDR_RAMDISK_SIZE as u32, 0);
    }

    // ---- Command line --------------------------------------------------
    let cmdline_bytes = cmdline.as_bytes();
    let cmdline_size = u32::from_le_bytes([
        bzimage[HDR_CMDLINE_SIZE],
        bzimage[HDR_CMDLINE_SIZE + 1],
        bzimage[HDR_CMDLINE_SIZE + 2],
        bzimage[HDR_CMDLINE_SIZE + 3],
    ]);
    assert!((cmdline_bytes.len() as u32) < cmdline_size, "cmdline too long");

    core::ptr::copy_nonoverlapping(
        cmdline_bytes.as_ptr(),
        memory::mem8.offset(CMDLINE_ADDR as isize),
        cmdline_bytes.len(),
    );
    write_u8(CMDLINE_ADDR + cmdline_bytes.len() as u32, 0);
    write_u32(BOOT_PARAMS_ADDR + HDR_CMD_LINE_PTR as u32, CMDLINE_ADDR);

    // ---- E820 memory map -----------------------------------------------
    write_u8(BOOT_PARAMS_ADDR + BP_E820_ENTRIES as u32, 3);
    let e820_base = BOOT_PARAMS_ADDR + BP_E820_TABLE as u32;
    // usable: 0..640 KiB
    write_e820_entry(e820_base + 0, 0, 0xA0000, 1);
    // reserved: VGA + BIOS shadow region
    write_e820_entry(e820_base + 20, 0xA0000, 0x60000, 2);
    // usable: 1 MiB..end of RAM
    write_e820_entry(
        e820_base + 40,
        0x100000,
        guest_memory_size as u64 - 0x100000,
        1,
    );

    // ---- GDT at 0x500 --------------------------------------------------
    // Entry 0: null
    write_u64(GDT_ADDR + 0, 0);
    // Entry 1: null placeholder
    write_u64(GDT_ADDR + 8, 0);
    // Entry 2 (selector 0x10): flat code32, base=0, limit=0xFFFFFFFF, 4K G
    write_u64(GDT_ADDR + 16, 0x00CF_9B00_0000_FFFF);
    // Entry 3 (selector 0x18): flat data32
    write_u64(GDT_ADDR + 24, 0x00CF_9300_0000_FFFF);

    // ---- Program the CPU directly -------------------------------------
    // Start from a clean reset state and override it to our boot state.
    v86cpu::reset_cpu();

    *global_pointers::protected_mode = true;
    *global_pointers::is_32 = true;
    *global_pointers::stack_size_32 = true;

    // CR0: PE (protected) | ET (extension type, always 1).
    *global_pointers::cr.offset(0) = 0x0000_0011u32 as i32;
    *global_pointers::cr.offset(2) = 0;
    *global_pointers::cr.offset(3) = 0;
    *global_pointers::cr.offset(4) = 0;

    // Clear paging state just to be safe.
    *global_pointers::page_fault = false;

    // Install the GDT we wrote to 0x500.  limit = 4 descriptors × 8 − 1.
    *global_pointers::gdtr_size = 4 * 8 - 1;
    *global_pointers::gdtr_offset = GDT_ADDR as i32;

    // Leave the IDT empty — the kernel installs its own shortly.
    *global_pointers::idtr_size = 0;
    *global_pointers::idtr_offset = 0;

    // Segment caches: all flat for CS/DS/ES/SS/FS/GS.
    let flat_base: i32 = 0;
    let flat_limit: u32 = 0xFFFF_FFFF;
    for i in [SEG_ES, SEG_SS, SEG_DS, SEG_FS, SEG_GS] {
        *global_pointers::sreg.offset(i) = BOOT_DS;
        *global_pointers::segment_offsets.offset(i) = flat_base;
        *global_pointers::segment_limits.offset(i) = flat_limit;
        *global_pointers::segment_is_null.offset(i) = false;
        *global_pointers::segment_access_bytes.offset(i) = 0x93;
    }
    *global_pointers::sreg.offset(SEG_CS) = BOOT_CS;
    *global_pointers::segment_offsets.offset(SEG_CS) = flat_base;
    *global_pointers::segment_limits.offset(SEG_CS) = flat_limit;
    *global_pointers::segment_is_null.offset(SEG_CS) = false;
    *global_pointers::segment_access_bytes.offset(SEG_CS) = 0x9B;

    *global_pointers::cpl = 0;

    // General-purpose registers per the 32-bit boot protocol:
    //   EAX = 0, EBX = 0, EDI = 0, EBP = 0
    //   ESI = physical address of boot_params
    //   ESP = valid stack pointer
    *global_pointers::reg32.offset(EAX) = 0;
    *global_pointers::reg32.offset(ECX) = 0;
    *global_pointers::reg32.offset(EDX) = 0;
    *global_pointers::reg32.offset(EBX) = 0;
    *global_pointers::reg32.offset(ESP_R) = INITIAL_ESP as i32;
    *global_pointers::reg32.offset(EBP) = 0;
    *global_pointers::reg32.offset(ESI_R) = BOOT_PARAMS_ADDR as i32;
    *global_pointers::reg32.offset(EDI) = 0;

    // EFLAGS: reserved bit 1 set, IF/DF cleared.
    *global_pointers::flags = 0x0000_0002;

    // Jump to the 32-bit entry point.
    *global_pointers::instruction_pointer = code32_start as i32;
    *global_pointers::previous_ip = code32_start as i32;
    *global_pointers::in_hlt = false;

    eprintln!(
        "v86 linux: handing off at EIP=0x{:08x} ESI=0x{:08x} ESP=0x{:08x}",
        code32_start, BOOT_PARAMS_ADDR, INITIAL_ESP,
    );
}

// ---- Small helpers --------------------------------------------------------

unsafe fn write_u8(addr: u32, value: u8) {
    *memory::mem8.offset(addr as isize) = value;
}

unsafe fn write_u16(addr: u32, value: u16) {
    let bytes = value.to_le_bytes();
    for (i, b) in bytes.iter().enumerate() {
        *memory::mem8.offset(addr as isize + i as isize) = *b;
    }
}

unsafe fn write_u32(addr: u32, value: u32) {
    let bytes = value.to_le_bytes();
    for (i, b) in bytes.iter().enumerate() {
        *memory::mem8.offset(addr as isize + i as isize) = *b;
    }
}

unsafe fn write_u64(addr: u32, value: u64) {
    let bytes = value.to_le_bytes();
    for (i, b) in bytes.iter().enumerate() {
        *memory::mem8.offset(addr as isize + i as isize) = *b;
    }
}

unsafe fn write_e820_entry(addr: u32, base: u64, size: u64, kind: u32) {
    let base_bytes = base.to_le_bytes();
    let size_bytes = size.to_le_bytes();
    let kind_bytes = kind.to_le_bytes();
    for i in 0..8 {
        *memory::mem8.offset(addr as isize + i) = base_bytes[i as usize];
    }
    for i in 0..8 {
        *memory::mem8.offset(addr as isize + 8 + i) = size_bytes[i as usize];
    }
    for i in 0..4 {
        *memory::mem8.offset(addr as isize + 16 + i) = kind_bytes[i as usize];
    }
}
