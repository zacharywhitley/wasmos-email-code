use v86_core::cpu::{cpu as v86cpu, global_pointers, memory};

const GUEST_MEMORY_SIZE: u32 = 16 * 1024 * 1024;

fn main() {
    // Retain every extern-C stub so wasm-ld resolves v86-core's imports
    // against v86-host-shim instead of leaving them as wasm imports.
    v86_host_shim::link_all_stubs();

    eprintln!(
        "v86 wasip2: allocating {} MiB of guest RAM",
        GUEST_MEMORY_SIZE >> 20,
    );
    let base = memory::allocate_memory(GUEST_MEMORY_SIZE);
    eprintln!("v86 wasip2: guest RAM base = 0x{:08x}", base);

    // memory_size is a "JS-shaped" global: upstream JS writes to address 812
    // directly to tell the Rust core how much guest RAM exists. The Rust side
    // only ever reads it. We write it through the raw pointer here.
    unsafe {
        *global_pointers::memory_size = GUEST_MEMORY_SIZE;
    }

    let result = std::panic::catch_unwind(|| unsafe {
        eprintln!("v86 wasip2: reset_cpu()");
        v86cpu::reset_cpu();

        eprintln!(
            "v86 wasip2: main_loop() — starting at CS:IP = {:#06x}:{:#06x}",
            v86cpu::get_seg_cs() as u32 >> 4,
            *global_pointers::instruction_pointer,
        );
        let t = v86cpu::main_loop();
        eprintln!(
            "v86 wasip2: main_loop() returned {} — EIP = {:#010x}, instructions = {}",
            t,
            *global_pointers::instruction_pointer,
            *global_pointers::instruction_counter,
        );
    });

    match result {
        Ok(()) => eprintln!("v86 wasip2: main_loop completed without panic"),
        Err(_) => eprintln!("v86 wasip2: main_loop panicked (caught)"),
    }
}
