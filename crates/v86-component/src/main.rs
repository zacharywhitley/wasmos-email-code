fn main() {
    // Force the linker to keep the entire v86-core dependency graph. `main_loop`
    // transitively references nearly every CPU/MMU/device function in the
    // crate, so observing its address pulls the whole rlib into the link.
    // `v86-host-shim` then supplies every extern "C" symbol v86-core imports.
    // Without this reference, rustc dead-strips v86-core and the "can it link?"
    // test becomes trivially green.
    let entry = v86_core::cpu::cpu::main_loop as *const ();
    std::hint::black_box(entry);

    v86_host_shim::link_all_stubs();

    println!(
        "v86 wasip2 skeleton: linked v86-core + host-shim, CPU entry = {:p}",
        entry,
    );
}
