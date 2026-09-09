//! Raw-extern `env.host_table_*` closures.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).
//!
//! grow / get / set surface `HOST_ERR_UNSUPPORTED` per the JS shim's
//! scope — the Rust portable-CM lane does not currently drive tables.

use wasmtime::{AsContextMut, Caller, Linker};

use crate::errors::{HOST_ERR_UNSUPPORTED, HOST_VT_FUNCREF};

use super::wire::{caller_memory, write_err};
use super::HostState;

pub(super) fn install_table_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_table_type_of",
        |mut caller: Caller<'_, HostState>, _table_handle: u64, out_ptr: u32| {
            let mut buf = [0u8; 10];
            buf[0] = u8::try_from(HOST_VT_FUNCREF).unwrap_or(5);
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let _ = mem.write(caller.as_context_mut(), out_ptr as usize, &buf);
        },
    )?;
    linker.func_wrap(
        "env",
        "host_table_size",
        |caller: Caller<'_, HostState>, table_handle: u64| -> u32 {
            caller
                .data()
                .tables
                .get(table_handle)
                .map_or(0, |t| u32::try_from(t.size(&caller)).unwrap_or(0))
        },
    )?;
    // grow / get / set return unsupported per JS shim.
    linker.func_wrap(
        "env",
        "host_table_grow",
        |mut caller: Caller<'_, HostState>,
         _table_handle: u64,
         _delta: u32,
         _tag: u32,
         _lo: u64,
         _hi: u64,
         out_err_ptr: u32|
         -> u32 {
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            u32::MAX
        },
    )?;
    linker.func_wrap(
        "env",
        "host_table_get",
        |mut caller: Caller<'_, HostState>,
         _table_handle: u64,
         _index: u32,
         _out_val_ptr: u32,
         out_err_ptr: u32|
         -> u32 {
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_table_set",
        |mut caller: Caller<'_, HostState>,
         _table_handle: u64,
         _index: u32,
         _tag: u32,
         _lo: u64,
         _hi: u64,
         out_err_ptr: u32|
         -> u32 {
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;
    Ok(())
}
