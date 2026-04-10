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
const MAX_MAIN_LOOP_CYCLES: u32 = 50_000;

/// If the guest EIP doesn't advance for this many consecutive cycles we
/// treat it as truly wedged (not just running a long memset or waiting
/// on the PIT). PIT rollover is ~55 ms virtual; main_loop iterations are
/// short, so the guest can easily wait 100+ cycles between IRQs.
const STUCK_CYCLE_LIMIT: u32 = 2_000;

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

    v86_devices::init(GUEST_MEMORY_SIZE);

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
        // Track the last (ip, insns) pair. The interpreter breaks out at
        // every backward jump, so EIP tends to snap back to the top of any
        // loop — we can't use that as a progress signal. Instead, look at
        // both: if neither the instruction counter nor the EIP has moved,
        // the guest is genuinely wedged.
        let mut last_ip: i32 = -1;
        let mut last_insns: u32 = 0;
        let mut stuck_cycles: u32 = 0;
        let mut last_report_cycle: u32 = 0;
        let mut last_report_ip: i32 = -1;
        for cycle in 0..MAX_MAIN_LOOP_CYCLES {
            v86cpu::main_loop();
            let ip = *global_pointers::instruction_pointer;
            let insns = *global_pointers::instruction_counter;

            let moved_ip = ip != last_ip;
            let moved_insns = insns != last_insns;

            if !moved_ip && !moved_insns {
                stuck_cycles += 1;
                if stuck_cycles >= STUCK_CYCLE_LIMIT {
                    eprintln!(
                        "v86 wasip2: cycle {}: wedged at EIP={:#010x}, insns={} ({} cycles no progress)",
                        cycle, ip, insns, stuck_cycles,
                    );
                    let dump_start = (ip as u32).saturating_sub(8);
                    eprint!("v86 wasip2: bytes @ {:#010x} :", dump_start);
                    for i in 0..32 {
                        let b = *memory::mem8.offset((dump_start + i) as isize);
                        eprint!(" {:02x}", b);
                    }
                    eprintln!();
                    let flags_val = *global_pointers::flags;
                    let in_hlt_val = *global_pointers::in_hlt;
                    eprintln!(
                        "v86 wasip2: FLAGS = {:#010x} (IF={}), in_hlt = {}",
                        flags_val,
                        (flags_val & 0x200) != 0,
                        in_hlt_val,
                    );
                    use std::sync::atomic::Ordering;
                    eprintln!(
                        "v86 wasip2: PIT ticks={}, IRQ0 raises={}, ctr0 mode={} reload={} start_value={} last_now_ms={}",
                        v86_devices::pit::TICK_CALL_COUNT.load(Ordering::Relaxed),
                        v86_devices::pit::IRQ0_RAISE_COUNT.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_MODE.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_RELOAD.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_LAST_START_VALUE.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_LAST_NOW_MS.load(Ordering::Relaxed),
                    );
                    // Peek at IVT[8] (= real-mode interrupt 8 vector, i.e. IRQ0).
                    // Lives at guest physical 0x20.
                    let ivt8_off = *(memory::mem8.offset(0x20) as *const u16);
                    let ivt8_seg = *(memory::mem8.offset(0x22) as *const u16);
                    let handler_linear = ((ivt8_seg as u32) << 4) + ivt8_off as u32;
                    eprintln!(
                        "v86 wasip2: IVT[8] = {:04x}:{:04x} (linear {:#07x})",
                        ivt8_seg, ivt8_off, handler_linear,
                    );
                    eprint!("v86 wasip2: handler bytes:");
                    for i in 0..32 {
                        let b = *memory::mem8.offset((handler_linear + i) as isize);
                        eprint!(" {:02x}", b);
                    }
                    eprintln!();
                    eprintln!(
                        "v86 wasip2: cpu_event_halt={} stop_idling={}",
                        v86_host_shim::cpu_hostcalls::CPU_EVENT_HALT_COUNT.load(Ordering::Relaxed),
                        v86_host_shim::cpu_hostcalls::STOP_IDLING_COUNT.load(Ordering::Relaxed),
                    );

                    let pic_addr = v86_core::cpu::pic::get_pic_addr_master() as *const u8;
                    eprintln!(
                        "v86 wasip2: master PIC mask=0x{:02x} map=0x{:02x} isr=0x{:02x} irr=0x{:02x} \
                         irq_value=0x{:02x} elcr=0x{:02x}",
                        *pic_addr,
                        *pic_addr.offset(1),
                        *pic_addr.offset(2),
                        *pic_addr.offset(3),
                        *pic_addr.offset(11),
                        *pic_addr.offset(10),
                    );
                    break;
                }
            } else {
                stuck_cycles = 0;
            }

            if cycle == 0 || ip != last_report_ip || cycle - last_report_cycle >= 50 {
                eprintln!(
                    "v86 wasip2: cycle {:>3} EIP={:#010x} insns={}",
                    cycle, ip, insns,
                );
                last_report_cycle = cycle;
                last_report_ip = ip;
            }

            last_ip = ip;
            last_insns = insns;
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
