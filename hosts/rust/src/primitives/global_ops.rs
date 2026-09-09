//! Raw-extern `env.host_global_*` closures.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).

use wasmtime::{AsContextMut, Caller, Linker, Val};

use crate::errors::{HOST_ERR_INVALID_HANDLE, HOST_VT_I32};

use super::wire::{caller_memory, clear_err, write_err};
use super::HostState;

pub(super) fn install_global_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_global_type_of",
        |_c: Caller<'_, HostState>, _h: u64| -> u64 { 0 },
    )?;
    linker.func_wrap(
        "env",
        "host_global_get",
        |mut caller: Caller<'_, HostState>, global_handle: u64, out_val_ptr: u32| {
            let mut buf = [0u8; 24];
            buf[0..4].copy_from_slice(&HOST_VT_I32.to_le_bytes());
            if let Some(g) = caller.data().globals.get(global_handle) {
                if let Val::I32(v) = g.get(caller.as_context_mut()) {
                    buf[8..16].copy_from_slice(&u64::from(v as u32).to_le_bytes());
                }
            }
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let _ = mem.write(caller.as_context_mut(), out_val_ptr as usize, &buf);
        },
    )?;
    linker.func_wrap(
        "env",
        "host_global_set",
        |mut caller: Caller<'_, HostState>,
         global_handle: u64,
         _tag: u32,
         lo: u64,
         _hi: u64,
         out_err_ptr: u32|
         -> u32 {
            let Some(mem) = caller_memory(&mut caller) else {
                return 0;
            };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(g) = caller.data().globals.get(global_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let _ = g.set(caller.as_context_mut(), Val::I32(lo as i32));
            0
        },
    )?;
    Ok(())
}
