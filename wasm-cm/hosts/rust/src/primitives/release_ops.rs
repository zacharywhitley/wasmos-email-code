//! Raw-extern `env.host_release_*` closures — handle-table drops.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).

use wasmtime::{Caller, Linker};

use super::HostState;

pub(super) fn install_release_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_release_module",
        |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
            caller.data_mut().modules.remove(h);
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_release_instance",
        |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
            caller.data_mut().instances.remove(h);
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_release_func",
        |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
            caller.data_mut().funcs.remove(h);
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_release_memory",
        |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
            caller.data_mut().memories.remove(h);
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_release_table",
        |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
            caller.data_mut().tables.remove(h);
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_release_global",
        |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
            caller.data_mut().globals.remove(h);
            0
        },
    )?;
    Ok(())
}
