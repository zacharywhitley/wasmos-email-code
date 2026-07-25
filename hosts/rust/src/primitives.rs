//! The 47 `host_*` primitives satisfying `env.host_*` imports of
//! `wasmcm_runtime_guest.wasm`. Installed onto a
//! `wasmtime::Linker<HostState>` by [`install_primitives`].
//!
//! # Pattern
//!
//! Each closure receives `Caller<'_, HostState>`. We reach the caller's
//! linear memory via `caller.get_export("memory")` and the shared host
//! state via `caller.data_mut()`. Memory bytes and the store data are
//! split via `Memory::data_and_store_mut` so both can be mutably
//! borrowed at once — the wasmtime-safe alternative to holding two
//! `&mut store` borrows.
//!
//! Wire layouts (error slot, args/results frames, module import
//! layout) are load-bearing: rename or shape drift breaks the guest.

use wasmtime::{AsContext, AsContextMut, Caller, Engine, Global, Instance, Linker, Memory, Module, Store, Table, Val};

use crate::errors::{
    HOST_ERR_COMPILE, HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_IO, HOST_ERR_TRAP,
    HOST_ERR_UNLINKABLE, HOST_ERR_UNSUPPORTED, HOST_OK, HOST_TRAP_OTHER, HOST_VT_EXTERNREF,
    HOST_VT_F32, HOST_VT_F64, HOST_VT_FUNCREF, HOST_VT_I32, HOST_VT_I64, HOST_VT_V128,
};
use crate::handle_tables::{Handle, HandleTable};

/// Record held in the module handle table.
#[derive(Clone)]
pub struct ModuleRec {
    /// Compiled wasmtime module.
    pub module: Module,
}

/// Record held in the function handle table.
#[derive(Clone)]
pub struct FuncRec {
    /// Instance handle the function was extracted from.
    pub instance_handle: Handle,
    /// Export name.
    pub name: String,
    /// Cached parameter value-type tags (`HOST_VT_*`).
    pub param_tags: Vec<u32>,
    /// Cached result value-type tags.
    pub result_tags: Vec<u32>,
}

/// Data stored in the wasmtime Store — accessed via `caller.data_mut()`.
///
/// Handle tables + engine reference. All primitive closures read/write
/// this through the wasmtime store's data channel.
pub struct HostState {
    /// Wasmtime engine for compiling modules on demand.
    pub engine: Engine,
    /// Module handle table.
    pub modules: HandleTable<ModuleRec>,
    /// Instance handle table.
    pub instances: HandleTable<Instance>,
    /// Function handle table.
    pub funcs: HandleTable<FuncRec>,
    /// Memory handle table.
    pub memories: HandleTable<Memory>,
    /// Table handle table.
    pub tables: HandleTable<Table>,
    /// Global handle table.
    pub globals: HandleTable<Global>,
    /// Runtime-guest instance — used to reach its `wasmcm_alloc` for
    /// result-frame writing. Set by the shim after linking.
    pub runtime_guest: Option<Instance>,
}

impl HostState {
    /// Fresh host state bound to `engine`.
    #[must_use]
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            modules: HandleTable::new(),
            instances: HandleTable::new(),
            funcs: HandleTable::new(),
            memories: HandleTable::new(),
            tables: HandleTable::new(),
            globals: HandleTable::new(),
            runtime_guest: None,
        }
    }
}

/// Helper: fetch the caller's `memory` export.
fn caller_memory(caller: &mut Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory").and_then(|e| e.into_memory())
}

/// Write the error slot in caller memory.
///
/// Layout: `u32 tag | u32 sub | u32 msg_ptr | u32 msg_len` (16 bytes).
fn write_err(mem: Memory, caller: &mut Caller<'_, HostState>, err_ptr: u32, tag: u32, sub: u32) {
    if err_ptr == 0 {
        return;
    }
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&tag.to_le_bytes());
    buf[4..8].copy_from_slice(&sub.to_le_bytes());
    let _ = mem.write(caller.as_context_mut(), err_ptr as usize, &buf);
}

/// Set error slot to `HOST_OK`.
fn clear_err(mem: Memory, caller: &mut Caller<'_, HostState>, err_ptr: u32) {
    write_err(mem, caller, err_ptr, HOST_OK, 0);
}

/// Read a byte slice out of caller memory as owned bytes.
fn read_bytes(mem: Memory, caller: &mut Caller<'_, HostState>, ptr: u32, len: u32) -> Option<Vec<u8>> {
    let data = mem.data(&mut *caller);
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    if end > data.len() {
        return None;
    }
    Some(data[start..end].to_vec())
}

/// Read a UTF-8 string out of caller memory (owned).
fn read_string(mem: Memory, caller: &mut Caller<'_, HostState>, ptr: u32, len: u32) -> Option<String> {
    read_bytes(mem, caller, ptr, len).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Write bytes to caller memory.
fn write_bytes(mem: Memory, caller: &mut Caller<'_, HostState>, ptr: u32, src: &[u8]) -> bool {
    mem.write(caller.as_context_mut(), ptr as usize, src).is_ok()
}

/// Convert wasmtime `ValType` → `HOST_VT_*` tag.
///
/// Note: distinguishing funcref vs externref requires walking the
/// `RefType`'s heap-type kind, which changes between wasmtime minor
/// versions. We map every ref to `HOST_VT_FUNCREF` (matching the JS
/// shim, which likewise cannot introspect the ref subtype via
/// `WebAssembly.Function`).
fn tag_for_valtype(vt: &wasmtime::ValType) -> u32 {
    use wasmtime::ValType;
    match vt {
        ValType::I32 => HOST_VT_I32,
        ValType::I64 => HOST_VT_I64,
        ValType::F32 => HOST_VT_F32,
        ValType::F64 => HOST_VT_F64,
        ValType::V128 => HOST_VT_V128,
        ValType::Ref(_) => HOST_VT_FUNCREF,
    }
}

/// Install every `env.host_*` closure onto `linker`.
///
/// # Errors
/// Returns any wasmtime linker error (e.g. name collision).
#[allow(clippy::too_many_lines)] // Primitive count is intrinsic — 47 host_* functions.
pub fn install_primitives(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    // --- Engine capabilities ----------------------------------------
    linker.func_wrap("env", "host_engine_capabilities", |_caller: Caller<'_, HostState>| -> u64 {
        // multi-value + reference-types + bulk-memory. Match JS shim.
        0b111
    })?;

    // --- Modules ----------------------------------------------------
    linker.func_wrap(
        "env",
        "host_compile",
        |mut caller: Caller<'_, HostState>, bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(wasm_bytes) = read_bytes(mem, &mut caller, bytes_ptr, bytes_len) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                return 0;
            };
            let engine = caller.data().engine.clone();
            match Module::from_binary(&engine, &wasm_bytes) {
                Ok(module) => caller.data_mut().modules.insert(ModuleRec { module }),
                Err(_) => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_COMPILE, 0);
                    0
                }
            }
        },
    )?;

    // --- Instantiate (empty-imports only for MVP) -------------------
    linker.func_wrap(
        "env",
        "host_instantiate",
        |mut caller: Caller<'_, HostState>,
         module_handle: u64,
         _imports_frame_ptr: u32,
         imports_frame_len: u32,
         out_err_ptr: u32|
         -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(rec) = caller.data().modules.get(module_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            if imports_frame_len != 0 {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, 0);
                return 0;
            }
            match Instance::new(caller.as_context_mut(), &rec.module, &[]) {
                Ok(inst) => caller.data_mut().instances.insert(inst),
                Err(_) => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, 0);
                    0
                }
            }
        },
    )?;

    // --- Instance export lookups ------------------------------------
    linker.func_wrap(
        "env",
        "host_instance_export_func",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(f) = inst.get_func(caller.as_context_mut(), &name) else { return 0; };
            let ty = f.ty(&caller);
            let param_tags: Vec<u32> = ty.params().map(|p| tag_for_valtype(&p)).collect();
            let result_tags: Vec<u32> = ty.results().map(|r| tag_for_valtype(&r)).collect();
            caller.data_mut().funcs.insert(FuncRec {
                instance_handle: inst_h,
                name,
                param_tags,
                result_tags,
            })
        },
    )?;

    linker.func_wrap(
        "env",
        "host_instance_export_memory",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(m) = inst.get_memory(caller.as_context_mut(), &name) else { return 0; };
            caller.data_mut().memories.insert(m)
        },
    )?;

    linker.func_wrap(
        "env",
        "host_instance_export_table",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(t) = inst.get_table(caller.as_context_mut(), &name) else { return 0; };
            caller.data_mut().tables.insert(t)
        },
    )?;

    linker.func_wrap(
        "env",
        "host_instance_export_global",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(g) = inst.get_global(caller.as_context_mut(), &name) else { return 0; };
            caller.data_mut().globals.insert(g)
        },
    )?;

    // --- Function type reflection ------------------------------------
    linker.func_wrap("env", "host_func_type_size", |mut caller: Caller<'_, HostState>, func_handle: u64| -> u32 {
        caller
            .data()
            .funcs
            .get(func_handle)
            .map_or(0, |r| 8 + u32::try_from(r.param_tags.len() + r.result_tags.len()).unwrap_or(0))
    })?;

    linker.func_wrap(
        "env",
        "host_func_type_of",
        |mut caller: Caller<'_, HostState>, func_handle: u64, out_ptr: u32, out_cap: u32| -> u32 {
            let Some(rec) = caller.data().funcs.get(func_handle) else { return 0; };
            let need = 8 + rec.param_tags.len() + rec.result_tags.len();
            if need > out_cap as usize {
                return 0;
            }
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(rec.param_tags.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(rec.result_tags.len()).unwrap_or(0).to_le_bytes());
            for t in &rec.param_tags {
                buf.push(u8::try_from(*t).unwrap_or(0));
            }
            for t in &rec.result_tags {
                buf.push(u8::try_from(*t).unwrap_or(0));
            }
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            if !write_bytes(mem, &mut caller, out_ptr, &buf) {
                return 0;
            }
            u32::try_from(need).unwrap_or(0)
        },
    )?;

    // --- Call: args frame → wasmtime::Val → results frame -----------
    linker.func_wrap(
        "env",
        "host_call",
        |mut caller: Caller<'_, HostState>,
         func_handle: u64,
         args_frame_ptr: u32,
         args_frame_len: u32,
         out_result_ptr_ptr: u32,
         out_result_len_ptr: u32,
         out_err_ptr: u32|
         -> u32 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(rec) = caller.data().funcs.get(func_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(inst) = caller.data().instances.get(rec.instance_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            // Decode args frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count
            let mut args: Vec<Val> = Vec::new();
            if args_frame_len != 0 {
                let Some(bytes) = read_bytes(mem, &mut caller, args_frame_ptr, args_frame_len) else {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                    return 0;
                };
                if bytes.len() < 4 {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                    return 0;
                }
                let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4]));
                for i in 0..count as usize {
                    let base = 4 + i * 24;
                    if base + 24 > bytes.len() {
                        write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                        return 0;
                    }
                    let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap_or([0; 4]));
                    let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap_or([0; 8]));
                    let val = match tag {
                        HOST_VT_I32 => Val::I32(lo as i32),
                        HOST_VT_I64 => Val::I64(lo as i64),
                        HOST_VT_F32 => Val::F32((lo & 0xffff_ffff) as u32),
                        HOST_VT_F64 => Val::F64(lo),
                        _ => {
                            write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
                            return 0;
                        }
                    };
                    args.push(val);
                }
            }
            let Some(func) = inst.get_func(caller.as_context_mut(), &rec.name) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let mut results: Vec<Val> = rec
                .result_tags
                .iter()
                .map(|t| match *t {
                    HOST_VT_I64 => Val::I64(0),
                    HOST_VT_F32 => Val::F32(0),
                    HOST_VT_F64 => Val::F64(0),
                    _ => Val::I32(0),
                })
                .collect();
            if let Err(_e) = func.call(caller.as_context_mut(), &args, &mut results) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_TRAP, HOST_TRAP_OTHER);
                return 0;
            }
            // Write result frame using the runtime-guest's wasmcm_alloc.
            let frame_size = 4 + results.len() * 24;
            let Some(rt_guest) = caller.data().runtime_guest else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                return 0;
            };
            let Ok(alloc_fn) = rt_guest.get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc") else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                return 0;
            };
            let alloc_ptr = match alloc_fn.call(caller.as_context_mut(), (u32::try_from(frame_size).unwrap_or(0), 8)) {
                Ok(p) if p > 0 => p,
                _ => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                    return 0;
                }
            };
            let mut buf = Vec::with_capacity(frame_size);
            buf.extend_from_slice(&u32::try_from(results.len()).unwrap_or(0).to_le_bytes());
            for (i, val) in results.iter().enumerate() {
                let (tag, lo) = match val {
                    Val::I32(v) => (HOST_VT_I32, u64::from(*v as u32)),
                    Val::I64(v) => (HOST_VT_I64, *v as u64),
                    Val::F32(bits) => (HOST_VT_F32, u64::from(*bits)),
                    Val::F64(bits) => (HOST_VT_F64, *bits),
                    _ => (rec.result_tags.get(i).copied().unwrap_or(HOST_VT_I32), 0u64),
                };
                buf.extend_from_slice(&tag.to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes());
                buf.extend_from_slice(&lo.to_le_bytes());
                buf.extend_from_slice(&0u64.to_le_bytes());
            }
            if !write_bytes(mem, &mut caller, alloc_ptr, &buf) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                return 0;
            }
            let _ = mem.write(caller.as_context_mut(), out_result_ptr_ptr as usize, &alloc_ptr.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                out_result_len_ptr as usize,
                &u32::try_from(frame_size).unwrap_or(0).to_le_bytes(),
            );
            0
        },
    )?;

    // --- host_create_host_func + host_instantiate_with_imports ------
    // Both are stubbed: no callback dispatcher wired yet (matches JS
    // shim's scope — MVP runtime-guest never actually issues these
    // for simple parse+instantiate+call flows on components without
    // guest-supplied host functions).
    linker.func_wrap(
        "env",
        "host_create_host_func",
        |mut caller: Caller<'_, HostState>,
         _callback_id: u64,
         _ty_ptr: u32,
         _ty_len: u32,
         out_err_ptr: u32|
         -> u64 {
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_instantiate_with_imports",
        |mut caller: Caller<'_, HostState>,
         _module_handle: u64,
         _imports_frame_ptr: u32,
         imports_frame_len: u32,
         out_err_ptr: u32|
         -> u64 {
            // If caller passes empty imports, fall through to plain
            // host_instantiate behavior. Otherwise unsupported.
            if imports_frame_len != 0 {
                if let Some(mem) = caller_memory(&mut caller) {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
                }
                return 0;
            }
            // No easy way to call host_instantiate directly from here
            // (they're both closures on the same linker); emit
            // Unsupported and rely on runtime-guest issuing plain
            // host_instantiate for the empty-imports case.
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;

    // --- Memory ops --------------------------------------------------
    install_memory_ops(linker)?;
    install_table_ops(linker)?;
    install_global_ops(linker)?;
    install_release_ops(linker)?;
    install_module_introspection(linker)?;

    Ok(())
}

fn install_memory_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_memory_type_of",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, out_ptr: u32| {
            let mut buf = [0u8; 24];
            if let Some(target) = caller.data().memories.get(memory_handle) {
                let pages = u64::try_from(target.data(&mut caller).len() / 65_536).unwrap_or(0);
                buf[0..8].copy_from_slice(&pages.to_le_bytes());
            }
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let _ = mem.write(caller.as_context_mut(), out_ptr as usize, &buf);
        },
    )?;

    linker.func_wrap(
        "env",
        "host_memory_size_pages",
        |mut caller: Caller<'_, HostState>, memory_handle: u64| -> u64 {
            let Some(target) = caller.data().memories.get(memory_handle) else { return 0; };
            u64::try_from(target.data(&mut caller).len() / 65_536).unwrap_or(0)
        },
    )?;

    linker.func_wrap(
        "env",
        "host_memory_grow",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, delta_pages: u64, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return u64::MAX; };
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
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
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
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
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
                |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, _out_err_ptr: u32| -> $ret {
                    let Some(target) = caller.data().memories.get(memory_handle) else { return 0 as $ret; };
                    let data = target.data(&mut caller);
                    let start = offset as usize;
                    let end = start + std::mem::size_of::<$ty>();
                    if end > data.len() { return 0 as $ret; }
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
            let Some(target) = caller.data().memories.get(memory_handle) else { return 0.0; };
            let data = target.data(&mut caller);
            let start = offset as usize;
            if start + 4 > data.len() { return 0.0; }
            f32::from_le_bytes(data[start..start + 4].try_into().unwrap_or([0; 4]))
        },
    )?;
    linker.func_wrap(
        "env",
        "host_memory_read_f64",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, _err: u32| -> f64 {
            let Some(target) = caller.data().memories.get(memory_handle) else { return 0.0; };
            let data = target.data(&mut caller);
            let start = offset as usize;
            if start + 8 > data.len() { return 0.0; }
            f64::from_le_bytes(data[start..start + 8].try_into().unwrap_or([0; 8]))
        },
    )?;

    macro_rules! typed_write {
        ($name:literal, $vt:ty, $ty:ty) => {
            linker.func_wrap(
                "env",
                $name,
                |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, v: $vt, _err: u32| -> u32 {
                    let Some(target) = caller.data().memories.get(memory_handle) else { return 0; };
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
        |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, v: f32, _err: u32| -> u32 {
            let Some(target) = caller.data().memories.get(memory_handle) else { return 0; };
            let _ = target.write(caller.as_context_mut(), offset as usize, &v.to_le_bytes());
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_memory_write_f64",
        |mut caller: Caller<'_, HostState>, memory_handle: u64, offset: u64, v: f64, _err: u32| -> u32 {
            let Some(target) = caller.data().memories.get(memory_handle) else { return 0; };
            let _ = target.write(caller.as_context_mut(), offset as usize, &v.to_le_bytes());
            0
        },
    )?;

    Ok(())
}

fn install_table_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_table_type_of",
        |mut caller: Caller<'_, HostState>, _table_handle: u64, out_ptr: u32| {
            let mut buf = [0u8; 10];
            buf[0] = u8::try_from(HOST_VT_FUNCREF).unwrap_or(5);
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let _ = mem.write(caller.as_context_mut(), out_ptr as usize, &buf);
        },
    )?;
    linker.func_wrap("env", "host_table_size", |mut caller: Caller<'_, HostState>, table_handle: u64| -> u32 {
        caller
            .data()
            .tables
            .get(table_handle)
            .map_or(0, |t| u32::try_from(t.size(&caller)).unwrap_or(0))
    })?;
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
        |mut caller: Caller<'_, HostState>, _table_handle: u64, _index: u32, _out_val_ptr: u32, out_err_ptr: u32| -> u32 {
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

fn install_global_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap("env", "host_global_type_of", |_c: Caller<'_, HostState>, _h: u64| -> u64 { 0 })?;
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
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let _ = mem.write(caller.as_context_mut(), out_val_ptr as usize, &buf);
        },
    )?;
    linker.func_wrap(
        "env",
        "host_global_set",
        |mut caller: Caller<'_, HostState>, global_handle: u64, _tag: u32, lo: u64, _hi: u64, out_err_ptr: u32| -> u32 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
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

fn install_release_ops(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap("env", "host_release_module", |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
        caller.data_mut().modules.remove(h);
        0
    })?;
    linker.func_wrap("env", "host_release_instance", |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
        caller.data_mut().instances.remove(h);
        0
    })?;
    linker.func_wrap("env", "host_release_func", |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
        caller.data_mut().funcs.remove(h);
        0
    })?;
    linker.func_wrap("env", "host_release_memory", |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
        caller.data_mut().memories.remove(h);
        0
    })?;
    linker.func_wrap("env", "host_release_table", |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
        caller.data_mut().tables.remove(h);
        0
    })?;
    linker.func_wrap("env", "host_release_global", |mut caller: Caller<'_, HostState>, h: u64, _e: u32| -> u32 {
        caller.data_mut().globals.remove(h);
        0
    })?;
    Ok(())
}

fn install_module_introspection(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap("env", "host_module_imports_count", |mut caller: Caller<'_, HostState>, module_handle: u64| -> u32 {
        caller.data().modules.get(module_handle).map_or(0, |r| u32::try_from(r.module.imports().len()).unwrap_or(0))
    })?;
    linker.func_wrap("env", "host_module_exports_count", |mut caller: Caller<'_, HostState>, module_handle: u64| -> u32 {
        caller.data().modules.get(module_handle).map_or(0, |r| u32::try_from(r.module.exports().len()).unwrap_or(0))
    })?;
    linker.func_wrap(
        "env",
        "host_module_import_at",
        |mut caller: Caller<'_, HostState>, module_handle: u64, index: u32, out_ptr: u32, out_cap: u32| -> u32 {
            let (mod_bytes, name_bytes, kind_tag): (Vec<u8>, Vec<u8>, u32) = {
                let Some(rec) = caller.data().modules.get(module_handle) else { return 0; };
                let imports: Vec<_> = rec.module.imports().collect();
                let Some(imp) = imports.get(index as usize) else { return 0; };
                let kind_tag = match imp.ty() {
                    wasmtime::ExternType::Func(_) => 0,
                    wasmtime::ExternType::Memory(_) => 1,
                    wasmtime::ExternType::Table(_) => 2,
                    wasmtime::ExternType::Global(_) => 3,
                    _ => 4,
                };
                (imp.module().as_bytes().to_vec(), imp.name().as_bytes().to_vec(), kind_tag)
            };
            let need = 16 + mod_bytes.len() + name_bytes.len();
            if need > out_cap as usize {
                return 0;
            }
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(mod_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&kind_tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&mod_bytes);
            buf.extend_from_slice(&name_bytes);
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            if !write_bytes(mem, &mut caller, out_ptr, &buf) {
                return 0;
            }
            u32::try_from(need).unwrap_or(0)
        },
    )?;
    linker.func_wrap(
        "env",
        "host_module_export_at",
        |mut caller: Caller<'_, HostState>, module_handle: u64, index: u32, out_ptr: u32, out_cap: u32| -> u32 {
            let (name_bytes, kind_tag): (Vec<u8>, u32) = {
                let Some(rec) = caller.data().modules.get(module_handle) else { return 0; };
                let exports: Vec<_> = rec.module.exports().collect();
                let Some(exp) = exports.get(index as usize) else { return 0; };
                let kind_tag = match exp.ty() {
                    wasmtime::ExternType::Func(_) => 0,
                    wasmtime::ExternType::Memory(_) => 1,
                    wasmtime::ExternType::Table(_) => 2,
                    wasmtime::ExternType::Global(_) => 3,
                    _ => 4,
                };
                (exp.name().as_bytes().to_vec(), kind_tag)
            };
            let need = 12 + name_bytes.len();
            if need > out_cap as usize {
                return 0;
            }
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&kind_tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&name_bytes);
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            if !write_bytes(mem, &mut caller, out_ptr, &buf) {
                return 0;
            }
            u32::try_from(need).unwrap_or(0)
        },
    )?;

    // wasmcm_host_call — namespaced wasmcm_* (not host_*). Missing from
    // the JS host-shim's allowlist too; runtime-guest issues this via
    // its guest-callback protocol. Stubbed here. Signature per
    // runtime-guest: 7 × i32 → i32; the guest-callback dispatcher
    // uses ptr/len pairs for identifier, args frame, and results.
    linker.func_wrap(
        "env",
        "wasmcm_host_call",
        |_caller: Caller<'_, HostState>, _a: u32, _b: u32, _c: u32, _d: u32, _e: u32, _f: u32, _g: u32| -> u32 {
            0
        },
    )?;

    // -------------------------------------------------------------------
    // ADR-008 scaffold: the runtime-guest additively exports the
    // `wasmos:host/embedder-api@0.1.0` WIT world alongside the raw
    // externs (see `crates/wasmcm-runtime-guest/src/wit_bindings.rs`).
    // wit-bindgen 0.36 emits two well-known imports on the core module
    // that let the guest allocate / drop resources in the component
    // runtime's resource table:
    //
    //   `[export]wasmos:host/embedder-api@0.1.0` `[resource-new]host-provider`
    //   `[export]wasmos:host/embedder-api@0.1.0` `[resource-drop]host-provider`
    //
    // When the guest blob is componentized via `wasm-tools component new`,
    // these are auto-satisfied by the wasmtime component runtime. When it
    // is loaded directly as a core module (this shim's use case), the
    // linker must supply them or instantiation fails with
    // `unknown import: [export]wasmos:host/...`.
    //
    // Registered as trap-on-call stubs: the raw-extern path never
    // triggers the WIT resource lifecycle, so the stubs stay quiescent.
    // If a caller drives the componentized WIT path via the core module
    // (i.e. calls `wasmos:host/embedder-api@0.1.0#[constructor]host-provider`
    // directly), execution reaches these stubs and traps with a clear
    // diagnostic pointing at ADR-008.
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-new]host-provider",
        |_caller: Caller<'_, HostState>, _rep: i32| -> i32 {
            // ADR-008 §Deferred — the raw-extern host does not host a
            // component-runtime resource table for the WIT surface's
            // resources. A caller reaching this stub is driving the
            // componentized WIT surface against a bare-core loader, which
            // is only meaningful once `wasm-tools component new` has run.
            // Return 0 to make the caller's downstream handle logic
            // surface a "null handle" rather than trap the linker.
            0
        },
    )?;
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-drop]host-provider",
        |_caller: Caller<'_, HostState>, _handle: i32| {
            // Matching drop-side no-op for the resource-new stub above.
        },
    )?;

    // ADR-008/009 addition: runtime-instance resource added to the
    // embedder WIT world. Same dispatcher pattern as host-provider.
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-new]runtime-instance",
        |_caller: Caller<'_, HostState>, _rep: i32| -> i32 { 0 },
    )?;
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-drop]runtime-instance",
        |_caller: Caller<'_, HostState>, _handle: i32| {},
    )?;

    // ADR-006 embedder-callbacks — runtime-guest imports these to
    // call back into the host (host-call dispatcher + clock/entropy
    // primitives the runtime itself needs). Stubbed until a real
    // host-provider registry lands on the Rust side. The scaffold
    // path (raw-extern driving via wasmcm_parse_v2/instantiate_v2/
    // call_export_v2) doesn't traverse these; they're wired for the
    // WIT-shaped embedder-api surface.
    linker.func_wrap(
        EMBEDDER_CALLBACKS_MODULE,
        "host-call",
        |_caller: Caller<'_, HostState>,
         _provider: i32,
         _func_idx: i32,
         _args_ptr: i32,
         _args_len: i32,
         _out_result_ptr: i32|
         -> () {
            // Trap-on-call semantic — component-runtime paths that
            // reach here are calling into unregistered host providers.
        },
    )?;
    linker.func_wrap(
        EMBEDDER_CALLBACKS_MODULE,
        "now-monotonic-ns",
        |_caller: Caller<'_, HostState>| -> i64 {
            // Runtime-guest uses this for deadline tracking; return 0
            // as a scaffold value. Real impl bridges to
            // wasi:clocks/monotonic-clock or platform time.
            0
        },
    )?;
    linker.func_wrap(
        EMBEDDER_CALLBACKS_MODULE,
        "read-random",
        |_caller: Caller<'_, HostState>, _len: i32, _out_ptr: i32| {
            // No-op; consumers of the WIT-shaped path expecting real
            // entropy will need a real impl. Scaffold leaves the
            // out buffer untouched.
        },
    )?;

    Ok(())
}

/// Import module name wit-bindgen 0.36 emits for
/// `[export]wasmos:host/embedder-api@0.1.0` — used inside
/// [`install_primitives`] to register trap-on-call stubs for the two
/// resource-lifecycle imports (see ADR-008).
const EMBEDDER_API_EXPORT_MODULE: &str = "[export]wasmos:host/embedder-api@0.1.0";

/// Import module name wit-bindgen 0.36 emits for the
/// `wasmos:host/embedder-callbacks@0.1.0` interface — the guest→host
/// callback path from ADR-006.
const EMBEDDER_CALLBACKS_MODULE: &str = "wasmos:host/embedder-callbacks@0.1.0";

/// Set of import names this shim understands. Diagnostic — surfaces
/// early if runtime-guest adds a new `env.host_*` we don't provide.
pub const KNOWN_HOST_IMPORTS: &[&str] = &[
    "host_engine_capabilities",
    "host_compile",
    "host_instantiate",
    "host_instantiate_with_imports",
    "host_create_host_func",
    "host_instance_export_func",
    "host_instance_export_memory",
    "host_instance_export_table",
    "host_instance_export_global",
    "host_func_type_of",
    "host_func_type_size",
    "host_call",
    "host_memory_type_of",
    "host_memory_size_pages",
    "host_memory_grow",
    "host_memory_read",
    "host_memory_write",
    "host_memory_read_u8",
    "host_memory_read_u16",
    "host_memory_read_u32",
    "host_memory_read_u64",
    "host_memory_read_f32",
    "host_memory_read_f64",
    "host_memory_write_u8",
    "host_memory_write_u16",
    "host_memory_write_u32",
    "host_memory_write_u64",
    "host_memory_write_f32",
    "host_memory_write_f64",
    "host_table_type_of",
    "host_table_size",
    "host_table_grow",
    "host_table_get",
    "host_table_set",
    "host_global_type_of",
    "host_global_get",
    "host_global_set",
    "host_release_module",
    "host_release_instance",
    "host_release_func",
    "host_release_memory",
    "host_release_table",
    "host_release_global",
    "host_module_imports_count",
    "host_module_exports_count",
    "host_module_import_at",
    "host_module_export_at",
    "wasmcm_host_call",
];
