use v86_core::cpu::{cpu as v86cpu, global_pointers, memory};
use v86_devices::io as devio;

const GUEST_MEMORY_SIZE: u32 = 16 * 1024 * 1024;

// Upstream v86 ships two ROM images we can embed directly into the component
// instead of opening them through WASI filesystem. The VGA BIOS maps to the
// standard 0xC0000 window, and the 128 KiB SeaBIOS fills 0xE0000..0xFFFFF.
const SEABIOS: &[u8] = include_bytes!("../../../vendor/v86/bios/seabios.bin");
const VGABIOS: &[u8] = include_bytes!("../../../vendor/v86/bios/vgabios.bin");

const SEABIOS_LOAD_ADDR: u32 = 0x1_0000_0 - SEABIOS.len() as u32; // 0xE0000 for 128 KiB
const VGABIOS_LOAD_ADDR: u32 = 0xC_0000;

/// Cap how long we let the guest run before giving up, so runaway execution
/// can't lock the whole component up. Each main_loop call is ~100k
/// instructions of interpreter work.
const MAX_MAIN_LOOP_CYCLES: u32 = 20;

fn main() {
    v86_host_shim::link_all_stubs();

    eprintln!(
        "v86 wasip2: allocating {} MiB of guest RAM",
        GUEST_MEMORY_SIZE >> 20,
    );
    memory::allocate_memory(GUEST_MEMORY_SIZE);

    unsafe {
        *global_pointers::memory_size = GUEST_MEMORY_SIZE;
    }

    // Copy both ROMs into guest RAM at their canonical addresses.
    unsafe {
        load_rom_into_guest("seabios", SEABIOS, SEABIOS_LOAD_ADDR);
        load_rom_into_guest("vgabios", VGABIOS, VGABIOS_LOAD_ADDR);
    }

    let result = std::panic::catch_unwind(|| unsafe {
        eprintln!("v86 wasip2: reset_cpu()");
        v86cpu::reset_cpu();

        let reset_ip = *global_pointers::instruction_pointer;
        eprintln!(
            "v86 wasip2: reset vector at CS:IP = {:#06x}:{:#06x} — opcode = {:#04x}",
            v86cpu::get_seg_cs() as u32 >> 4,
            reset_ip,
            *memory::mem8.offset(reset_ip as isize),
        );

        eprintln!(
            "v86 wasip2: running main_loop up to {} cycles",
            MAX_MAIN_LOOP_CYCLES,
        );
        let mut last_ip: i32 = -1;
        for cycle in 0..MAX_MAIN_LOOP_CYCLES {
            let t = v86cpu::main_loop();
            let ip = *global_pointers::instruction_pointer;
            let insns = *global_pointers::instruction_counter;
            if ip == last_ip {
                eprintln!(
                    "v86 wasip2: cycle {}: EIP stuck at {:#010x} after {} insns — stopping",
                    cycle, ip, insns,
                );
                break;
            }
            last_ip = ip;
            eprintln!(
                "v86 wasip2: cycle {:>2} t={:>5.1} EIP={:#010x} insns={}",
                cycle, t, ip, insns,
            );
        }
    });

    match result {
        Ok(()) => eprintln!("v86 wasip2: run completed without panic"),
        Err(_) => eprintln!("v86 wasip2: run panicked (caught)"),
    }

    dump_io_log();
}

unsafe fn load_rom_into_guest(name: &str, rom: &[u8], dst: u32) {
    let dst_end = dst + rom.len() as u32;
    eprintln!(
        "v86 wasip2: loading {} ({} KiB) -> guest 0x{:05x}..0x{:05x}",
        name,
        rom.len() >> 10,
        dst,
        dst_end,
    );
    let dst_ptr = memory::mem8.offset(dst as isize);
    core::ptr::copy_nonoverlapping(rom.as_ptr(), dst_ptr, rom.len());
}

fn dump_io_log() {
    let entries = devio::take_log();
    if entries.is_empty() {
        eprintln!("v86 wasip2: no port I/O observed");
        return;
    }
    eprintln!("v86 wasip2: observed {} unique port accesses", entries.len());
    for e in entries.iter().take(64) {
        let w = match e.width {
            devio::Width::Byte => 'b',
            devio::Width::Word => 'w',
            devio::Width::Dword => 'd',
        };
        let d = match e.dir {
            devio::Dir::Read => "rd",
            devio::Dir::Write => "wr",
        };
        match e.first_value_written {
            Some(v) => eprintln!(
                "  {} {} 0x{:04x}  x{:<6}  (first value = 0x{:0x})",
                w, d, e.port, e.count, v,
            ),
            None => eprintln!("  {} {} 0x{:04x}  x{}", w, d, e.port, e.count),
        }
    }
    if entries.len() > 64 {
        eprintln!("  ... {} more", entries.len() - 64);
    }
}
