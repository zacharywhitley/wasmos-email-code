//! Raw-extern `env.host_memory_*` closures.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).

use wasmtime::{AsContextMut, Caller, Linker};

use crate::errors::{HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_IO};

use super::wire::{caller_memory, clear_err, read_bytes, write_err};
use super::HostState;

pub(super) fn install_memory_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_memory_type_of",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, out_ptr: u32| {
            let mut buf = [0u8; 24];
            if let Some(target) = caller.data().memories.get(memory_handle) {
                let pages = u64::try_from(target.data(&mut caller).len() / 65_536).unwrap_or(0);
                buf[0..8].copy_from_slice(&pages.to_le_bytes());
            }
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let _ = mem.write(caller.as_context_mut(), out_ptr as usize, &buf);
        },
    )?;

    linker.func_wrap(
        "env",
        "host_memory_size_pages",
        |mut caller: Caller<'_, HostState>, memory_handle: u64| -> u64 {
            let Some(target) = caller.data().memories.get(memory_handle) else {
                return 0;
            };
            u64::try_from(target.data(&mut caller).len() / 65_536).unwrap_or(0)
        },
    )?;

    linker.func_wrap(
        "env",
        "host_memory_grow",
        |mut caller: Caller<'_, HostState>,
         memory_handle: u64,
         delta_pages: u64,
         out_err_ptr: u32|
         -> u64 {
            let Some(mem) = caller_memory(&mut caller) else {
                return u64::MAX;
            };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(target) = caller.data().memories.get(memory_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return u64::MAX;
            };
            match target.grow(caller.as_context_mut(), delta_pages) {
                Ok(before) => before,
                Err(_) => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                    u64::MAX
                }
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "host_memory_read",
        |mut caller: Caller<'_, HostState>,
         memory_handle: u64,
         offset: u64,
         length: u64,
         dest_ptr: u32,
         out_err_ptr: u32|
         -> u32 {
            let Some(mem) = caller_memory(&mut caller) else {
                return 0;
            };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(target) = caller.data().memories.get(memory_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let src: Vec<u8> = {
                let data = target.data(&mut caller);
                let start = offset as usize;
                let end = start.saturating_add(length as usize);
                if end > data.len() {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                    return 0;
                }
                data[start..end].to_vec()
            };
            let _ = mem.write(caller.as_context_mut(), dest_ptr as usize, &src);
            0
        },
    )?;

    linker.func_wrap(
        "env",
        "host_memory_write",
        |mut caller: Caller<'_, HostState>,
         memory_handle: u64,
         offset: u64,
         src_ptr: u32,
         length: u64,
         out_err_ptr: u32|
         -> u32 {
            let Some(mem) = caller_memory(&mut caller) else {
                return 0;
            };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(target) = caller.data().memories.get(memory_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(src) = read_bytes(
                mem,
                &mut caller,
                src_ptr,
                u32::try_from(length).unwrap_or(0),
            ) else {
                return 0;
            };
            let _ = target.write(caller.as_context_mut(), offset as usize, &src);
            0
        },
    )?;

    // Fixed-width read/write ops. Small enough to inline with macro_rules!
    // rather than 12 hand-written closures.
    macro_rules! typed_read {
        ($name:literal, $ty:ty, $ret:ty) => {
            linker.func_wrap(
                "env",
                $name,
                |mut caller: Caller<'_, HostState>,
                 memory_handle: u64,
                 offset: u64,
                 _out_err_ptr: u32|
                 -> $ret {
                    let Some(target) = caller.data().memories.get(memory_handle) else {
                        return 0 as $ret;
                    };
                    let data = target.data(&mut caller);
                    let start = offset as usize;
                    let end = start + std::mem::size_of::<$ty>();
                    if end > data.len() {
                        return 0 as $ret;
                    }
                    let raw = <$ty>::from_le_bytes(data[start..end].try_into().unwrap_or_default());
                    raw as $ret
                },
            )?;
        };
    }
    typed_read!("host_memory_read_u8", u8, u32);
    typed_read!("host_memory_read_u16", u16, u32);
    typed_read!("host_memory_read_u32", u32, u32);
    typed_read!("host_memory_read_u64", u64, u64);

    // f32/f64 need dedicated closures (no `as` between float types).
    linker.func_wrap(
        "env",
        "host_memory_read_f32",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, _err: u32| -> f32 {
            let Some(target) = caller.data().memories.get(memory_handle) else {
                return 0.0;
            };
            let data = target.data(&mut caller);
            let start = offset as usize;
            if start + 4 > data.len() {
                return 0.0;
            }
            f32::from_le_bytes(data[start..start + 4].try_into().unwrap_or([0; 4]))
        },
    )?;
    linker.func_wrap(
        "env",
        "host_memory_read_f64",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, _err: u32| -> f64 {
            let Some(target) = caller.data().memories.get(memory_handle) else {
                return 0.0;
            };
            let data = target.data(&mut caller);
            let start = offset as usize;
            if start + 8 > data.len() {
                return 0.0;
            }
            f64::from_le_bytes(data[start..start + 8].try_into().unwrap_or([0; 8]))
        },
    )?;

    macro_rules! typed_write {
        ($name:literal, $vt:ty, $ty:ty) => {
            linker.func_wrap(
                "env",
                $name,
                |mut caller: Caller<'_, HostState>,
                 memory_handle: u64,
                 offset: u64,
                 v: $vt,
                 _err: u32|
                 -> u32 {
                    let Some(target) = caller.data().memories.get(memory_handle) else {
                        return 0;
                    };
                    let bytes = (v as $ty).to_le_bytes();
                    let _ = target.write(caller.as_context_mut(), offset as usize, &bytes);
                    0
                },
            )?;
        };
    }
    typed_write!("host_memory_write_u8", u32, u8);
    typed_write!("host_memory_write_u16", u32, u16);
    typed_write!("host_memory_write_u32", u32, u32);
    typed_write!("host_memory_write_u64", u64, u64);

    linker.func_wrap(
        "env",
        "host_memory_write_f32",
        |mut caller: Caller<'_, HostState>,
         memory_handle: u64,
         offset: u64,
         v: f32,
         _err: u32|
         -> u32 {
            let Some(target) = caller.data().memories.get(memory_handle) else {
                return 0;
            };
            let _ = target.write(caller.as_context_mut(), offset as usize, &v.to_le_bytes());
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_memory_write_f64",
        |mut caller: Caller<'_, HostState>,
         memory_handle: u64,
         offset: u64,
         v: f64,
         _err: u32|
         -> u32 {
            let Some(target) = caller.data().memories.get(memory_handle) else {
                return 0;
            };
            let _ = target.write(caller.as_context_mut(), offset as usize, &v.to_le_bytes());
            0
        },
    )?;

    Ok(())
}
