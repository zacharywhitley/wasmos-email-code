//! The 47 `host_*` primitives satisfying `env.host_*` imports of
//! `wasmcm_runtime_guest.wasm`. Installed onto a
//! `wasmtime::Linker<HostState>` by [`install_primitives`].
//!
//! # Navigation — parallel wires (raw-extern + WIT-wire)
//!
//! Many host primitives exist as TWO bindings on the linker: a raw-
//! extern `env.<name>` variant AND a WIT-wire dual under
//! `wasmos:host/transport@0.1.0::<name-with-dashes>` or
//! `wasmos:host/embedder-callbacks@0.1.0::<name>`. The two paths were
//! introduced in parallel during the ADR-008 raw-C-ABI + WIT-canonical
//! split; the runtime-guest picks which to call based on generated
//! wit-bindings vs `--features trampoline-inline`.
//!
//! **This file's raw-extern side is 90% functional but a handful of
//! host-provider-callback primitives are stubs;** their WIT-wire
//! duals below carry the real implementation. If you're diagnosing a
//! callback that trips `HOST_ERR_UNSUPPORTED` or "no
//! HostCallbackDispatcher registered", check the WIT-wire dual before
//! assuming the primitive is missing.
//!
//! | Primitive | raw-extern (env.*) | WIT-wire dual |
//! |---|---|---|
//! | Callback mint (sync) | `host_create_host_func` **STUB** (L~731) | `WIT_TRANSPORT_MODULE::host-create-host-func` **functional** (L~1329) |
//! | Callback mint (suspending) | `host_create_host_func_suspending` **STUB** (L~749) | `WIT_TRANSPORT_MODULE::host-create-host-func-suspending` **functional** (L~1357) |
//! | Instantiate w/ imports | `host_instantiate_with_imports` **STUB for non-empty** (L~763) | `WIT_TRANSPORT_MODULE::host-instantiate-with-imports` **functional** (L~1021, `dispatch_m12c_callback` body) |
//! | Host-provider callback dispatch | `env.wasmcm_host_call_v2` — bound elsewhere (`hosts/rust-cm::CmHostedLinker`); this crate does NOT provide it | `WIT_EMBEDDER_CALLBACKS_MODULE::host-call` **always-error stub** (L~1979) — CmHostedLinker shadows both |
//!
//! See ADR-017 (`docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`)
//! for the raw-extern-vs-WIT-wire rationale and the
//! `trampoline-inline` feature. See
//! `docs/reviews/2026-08-15-structural-review.md` §1-2 for the
//! motivation behind this NAV block.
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

use wasmtime::{AsContextMut, Caller, Engine, Global, Instance, Linker, Memory, Module, Table, Val};

use crate::errors::{
    HOST_ERR_COMPILE, HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_IO, HOST_ERR_TRAP,
    HOST_ERR_UNLINKABLE, HOST_ERR_UNSUPPORTED, HOST_OK, HOST_TRAP_OTHER,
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

/// String encoding for a memory-mode canon-lower trampoline. Mirrors
/// the `wasmos:host/embedder-api@0.1.0::string-encoding` WIT variant
/// (Holdout-3.5, wasm-cm@9c2d606). Tag ordering is load-bearing —
/// matches the guest-side `wasmcm_canonical::StringEncoding` fold in
/// `crates/wasmcm-runtime-guest/src/wit_bindings.rs` and the raw-extern
/// `wasmcm_host_provider_attach_memory` tag decode in `exports.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringEncoding {
    /// UTF-8. Wire tag `0`.
    Utf8,
    /// UTF-16. Wire tag `1`.
    Utf16,
    /// Latin-1-or-UTF-16. Wire tag `2`.
    Latin1OrUtf16,
}

/// Opt-in memory-mode context attached to a host provider via
/// `wasmos:host/embedder-api@0.1.0::host-provider.attach-memory`
/// (Holdout-3.5, wasm-cm@9c2d606).
///
/// `memory` and `realloc` are opaque 64-bit handles the host interprets
/// against its own tables; the guest passes them back verbatim on
/// dispatch and never introspects them. Wire encoding matches
/// `wasmcm_host_api::MemoryHandle::from_raw` / `FuncHandle::from_raw`.
/// See the doc comment on `record host-provider-memory` in
/// `wit/wasmos-host/embedder.wit` for the full contract.
#[derive(Clone, Copy, Debug)]
pub struct ProviderMemoryContext {
    /// Opaque host-side memory handle.
    pub memory: u64,
    /// Opaque host-side realloc-func handle.
    pub realloc: u64,
    /// String encoding the memory-mode trampoline should use.
    pub string_encoding: StringEncoding,
}

/// Host-side registration record for a WIT interface the host provides.
///
/// Populated on `host-provider` construction (WIT-native via the guest-
/// exported `wasmos:host/embedder-api@0.1.0` constructor, raw-extern
/// via `wasmcm_register_host_provider`). The `memory` slot is `None`
/// until `attach-memory` opt-in is called (Holdout-3.5); once populated
/// it carries the memory-mode dispatch triple. Replace-semantics on
/// repeated `attach-memory` calls mirrors the guest-side
/// `RuntimeState::attach_host_provider_memory` (wasm-cm@9c2d606).
#[derive(Clone, Debug)]
pub struct ProviderEntry {
    /// Fully-qualified WIT interface name this provider satisfies.
    pub interface_name: String,
    /// Number of functions on the interface (used for guest-side
    /// bounds-checking on dispatch; not enforced by this host today).
    pub num_funcs: u32,
    /// Memory-mode context attached via `attach-memory`, or `None`
    /// for pre-Holdout-3.5 providers (backwards-compat).
    pub memory: Option<ProviderMemoryContext>,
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
    /// Host-provider registration table (Holdout-3.5, wasm-cm@9c2d606).
    ///
    /// A row is inserted per registered provider; the `memory` slot on
    /// each entry stays `None` until `host-provider.attach-memory`
    /// opt-in is called. Pre-Holdout-3.5 embedders never populate this
    /// table and every downstream primitive that inspects it treats
    /// absence as "no memory-mode context" — backwards-compat with
    /// providers registered before the WIT surface grew `attach-memory`.
    pub providers: HandleTable<ProviderEntry>,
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
            providers: HandleTable::new(),
            runtime_guest: None,
        }
    }

    /// Register a host-provider row. Convenience helper analogous to
    /// the guest-side `wasmcm_register_host_provider` / WIT
    /// `host-provider.constructor` — populates the [`providers`] table
    /// with `memory: None`. Returns the fresh non-zero handle.
    ///
    /// [`providers`]: HostState::providers
    pub fn register_provider(&self, interface_name: impl Into<String>, num_funcs: u32) -> Handle {
        self.providers.insert(ProviderEntry {
            interface_name: interface_name.into(),
            num_funcs,
            memory: None,
        })
    }

    /// Attach a memory-mode context to a previously registered provider.
    ///
    /// Returns `false` when `handle` is not currently live (matches the
    /// guest-side `attach_memory_on_unknown_handle_returns_false`
    /// semantics on `RuntimeState::attach_host_provider_memory` in
    /// `crates/wasmcm-runtime-guest/src/runtime_state.rs`).
    ///
    /// Additive: providers whose `attach-memory` is never called stay
    /// with `memory: None`. Replace-semantics on repeated calls — the
    /// prior context is silently dropped (mirrors the WIT doc comment
    /// on `host-provider.attach-memory` in `wit/wasmos-host/embedder.wit`).
    #[must_use]
    pub fn attach_provider_memory(&self, handle: Handle, ctx: ProviderMemoryContext) -> bool {
        let Some(mut entry) = self.providers.get(handle) else {
            return false;
        };
        entry.memory = Some(ctx);
        self.providers.replace(handle, entry)
    }
}

/// Helper: fetch the caller's `memory` export.
fn caller_memory(caller: &mut Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory").and_then(|e| e.into_memory())
}

/// Task #10: real body for the callback stub minted by
/// `host-create-host-func`. Routes back into runtime-guest via its
/// exported `wasmcm_dispatch_host_func(cb_id, args_ptr, args_len,
/// out_result_ptr_slot, out_result_len_slot, out_err_ptr) -> i32`.
///
/// Wire — args-frame (matches `wit_host_call`'s decode):
///     [u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count]
///
/// Wire — err slot (matches runtime-guest's `write_err` in
/// `exports.rs`): `[u32 tag, u32 payload_len, u32 payload_ptr, u32 trap_subtag]`.
///
/// Signals the callback panicked / errored via `wasmtime::Error`,
/// which wasmtime will convert into a Trap the calling wasm body
/// (the async-lift) observes. That matches the pre-task-#10 stub's
/// error-propagation shape.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap, clippy::cast_sign_loss)]
fn dispatch_m12c_callback(
    caller: &mut Caller<'_, HostState>,
    cb_id: u64,
    args: &[Val],
    results: &mut [Val],
) -> Result<(), wasmtime::Error> {
    let rt_guest = caller
        .data()
        .runtime_guest
        .ok_or_else(|| wasmtime::Error::msg(
            "m12c-callback: HostState.runtime_guest is None — attach the runtime-guest instance before invoking a host-created callback",
        ))?;
    let dispatch = rt_guest
        .get_typed_func::<(u64, u32, u32, u32, u32, u32), u32>(
            caller.as_context_mut(),
            "wasmcm_dispatch_host_func",
        )
        .map_err(|e| wasmtime::Error::msg(format!(
            "m12c-callback: runtime-guest missing wasmcm_dispatch_host_func: {e}"
        )))?;
    let alloc = rt_guest
        .get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc")
        .map_err(|e| wasmtime::Error::msg(format!(
            "m12c-callback: runtime-guest missing wasmcm_alloc: {e}"
        )))?;
    let mem = rt_guest
        .get_memory(caller.as_context_mut(), "memory")
        .ok_or_else(|| wasmtime::Error::msg(
            "m12c-callback: runtime-guest has no exported memory named 'memory'",
        ))?;

    // Encode value-frame from args.
    let count = args.len();
    let frame_len = 4 + count * 24;
    let mut buf: Vec<u8> = Vec::with_capacity(frame_len);
    buf.extend_from_slice(&(count as u32).to_le_bytes());
    for val in args {
        let (tag, lo) = match val {
            Val::I32(v) => (HOST_VT_I32, u64::from(*v as u32)),
            Val::I64(v) => (HOST_VT_I64, *v as u64),
            Val::F32(bits) => (HOST_VT_F32, u64::from(*bits)),
            Val::F64(bits) => (HOST_VT_F64, *bits),
            _ => (HOST_VT_I32, 0u64),
        };
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&lo.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
    }

    // Allocate args frame in guest memory.
    let args_ptr = alloc
        .call(caller.as_context_mut(), (frame_len as u32, 8))?;
    if args_ptr == 0 {
        return Err(wasmtime::Error::msg(
            "m12c-callback: wasmcm_alloc returned null for args frame",
        ));
    }
    mem.write(caller.as_context_mut(), args_ptr as usize, &buf)?;

    // Allocate output slots: out_result_ptr (u32), out_result_len (u32), out_err (16 bytes) = 24 bytes.
    let out_slots_len: u32 = 24;
    let out_slots_ptr = alloc
        .call(caller.as_context_mut(), (out_slots_len, 4))?;
    if out_slots_ptr == 0 {
        return Err(wasmtime::Error::msg(
            "m12c-callback: wasmcm_alloc returned null for output slots",
        ));
    }
    // Zero-init the slot region.
    mem.write(
        caller.as_context_mut(),
        out_slots_ptr as usize,
        &[0u8; 24],
    )?;
    let out_result_ptr_slot = out_slots_ptr;
    let out_result_len_slot = out_slots_ptr + 4;
    let out_err_ptr = out_slots_ptr + 8;

    // Call dispatch. Return value is unused per the JS docs; err slot signals success/failure.
    let _ret = dispatch.call(
        caller.as_context_mut(),
        (
            cb_id,
            args_ptr,
            frame_len as u32,
            out_result_ptr_slot,
            out_result_len_slot,
            out_err_ptr,
        ),
    )?;

    // Read err slot (runtime-guest's format: tag | len | ptr | trap_subtag).
    let mut err_buf = [0u8; 16];
    mem.read(caller.as_context_mut(), out_err_ptr as usize, &mut err_buf)?;
    let err_tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
    if err_tag != 0 {
        let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap()) as usize;
        let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
        let trap_subtag = u32::from_le_bytes(err_buf[12..16].try_into().unwrap());
        let mut msg_buf = vec![0u8; payload_len];
        if payload_ptr != 0 && payload_len > 0 {
            let _ = mem.read(caller.as_context_mut(), payload_ptr as usize, &mut msg_buf);
        }
        let msg = String::from_utf8_lossy(&msg_buf);
        return Err(wasmtime::Error::msg(format!(
            "m12c-callback dispatch (cb={cb_id}): tag={err_tag} sub={trap_subtag} msg='{msg}'"
        )));
    }

    // Read out_result_ptr + out_result_len.
    let mut ptr_bytes = [0u8; 4];
    mem.read(caller.as_context_mut(), out_result_ptr_slot as usize, &mut ptr_bytes)?;
    let mut len_bytes = [0u8; 4];
    mem.read(caller.as_context_mut(), out_result_len_slot as usize, &mut len_bytes)?;
    let result_ptr = u32::from_le_bytes(ptr_bytes);
    let result_len = u32::from_le_bytes(len_bytes) as usize;

    if result_len == 0 {
        if !results.is_empty() {
            return Err(wasmtime::Error::msg(format!(
                "m12c-callback (cb={cb_id}): dispatch returned empty frame but stub declares {} result(s)",
                results.len()
            )));
        }
        return Ok(());
    }

    let mut rbuf = vec![0u8; result_len];
    mem.read(caller.as_context_mut(), result_ptr as usize, &mut rbuf)?;
    if rbuf.len() < 4 {
        return Err(wasmtime::Error::msg(format!(
            "m12c-callback (cb={cb_id}): result frame too short ({} bytes)",
            rbuf.len()
        )));
    }
    let rcount = u32::from_le_bytes(rbuf[0..4].try_into().unwrap()) as usize;
    if rcount != results.len() {
        return Err(wasmtime::Error::msg(format!(
            "m12c-callback (cb={cb_id}): expected {} result(s), got {rcount}",
            results.len()
        )));
    }
    for i in 0..rcount {
        let base = 4 + i * 24;
        if base + 24 > rbuf.len() {
            return Err(wasmtime::Error::msg(format!(
                "m12c-callback (cb={cb_id}): result frame truncated at row {i}"
            )));
        }
        let tag = u32::from_le_bytes(rbuf[base..base + 4].try_into().unwrap());
        let lo = u64::from_le_bytes(rbuf[base + 8..base + 16].try_into().unwrap());
        results[i] = match tag {
            HOST_VT_I32 => Val::I32(lo as u32 as i32),
            HOST_VT_I64 => Val::I64(lo as i64),
            HOST_VT_F32 => Val::F32((lo & 0xffff_ffff) as u32),
            HOST_VT_F64 => Val::F64(lo),
            other => return Err(wasmtime::Error::msg(format!(
                "m12c-callback (cb={cb_id}): unsupported result tag {other} at row {i}"
            ))),
        };
    }

    Ok(())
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
    linker.func_wrap("env", "host_func_type_size", |caller: Caller<'_, HostState>, func_handle: u64| -> u32 {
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
    // Wall-27b two-tier dispatch stub. wasmtime has no native
    // suspender; the suspending mint is equivalent to the sync one.
    linker.func_wrap(
        "env",
        "host_create_host_func_suspending",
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

    // --- ADR-010 Phase 2A WIT handlers ------------------------------
    //
    // Post-Task-48 the runtime-guest binds the CM-native
    // `wasmos:host/transport@0.1.0` interface (12 primitives) plus
    // `wasmos:host/embedder-callbacks@0.1.0::host-call` at the
    // core-Wasm import boundary via wit-bindgen. Each handler decodes
    // Canonical-ABI-shaped arguments (list<u8> -> (ptr, len); u64
    // handles verbatim) and writes the `result<T, error>` return into
    // the caller-supplied ret area passed as the trailing i32 parameter.
    // See `adapters/endive/src/main/java/…/WasmcmRuntimeGuestLoader.java`
    // (Task 50, commit `b93b7c1`) for the JVM reference implementation.
    install_wit_transport(linker)?;
    install_wit_embedder_callbacks(linker)?;

    Ok(())
}

/// Import module name wit-bindgen 0.36 emits for the CM-native
/// `wasmos:host/transport@0.1.0` interface (ADR-010 Phase 2A).
const WIT_TRANSPORT_MODULE: &str = "wasmos:host/transport@0.1.0";

/// Import module name wit-bindgen 0.36 emits for the CM-native
/// `wasmos:host/embedder-callbacks@0.1.0` interface.
const WIT_EMBEDDER_CALLBACKS_MODULE: &str = "wasmos:host/embedder-callbacks@0.1.0";

// ---------------------------------------------------------------------
// Canonical-ABI helpers for the WIT handlers.
//
// Ret area layouts (wit-bindgen 0.36 for wasm32):
//   result<u64, error>       : 24 bytes  (disc@0, pad, body@8)
//   result<u32, error>       : 20 bytes  (disc@0, body@4)
//   result<_,   error>       : 20 bytes  (disc@0, err-body@4)
//   result<list<u8>, error>  : 20 bytes  (disc@0, body@4)
//   result<list<u8>, string> : 12 bytes  (disc@0, body@4)
//
// `error = { tag: u32, message: string, trap-subtag: u32 }` is a
// 16-byte struct: tag@0, msg_ptr@4, msg_len@8, trap_subtag@12.
// Strings that live in the ret area (message, list contents) are
// allocated inside the guest via `cabi_realloc`.
// ---------------------------------------------------------------------

/// Allocate `size` bytes at `align` inside the guest via the
/// wit-bindgen-emitted `cabi_realloc(0, 0, align, size)` export.
///
/// Returns `None` when the runtime-guest instance isn't registered on
/// [`HostState`], the export is missing, or the allocation surfaces 0.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn guest_cabi_realloc(caller: &mut Caller<'_, HostState>, size: u32, align: u32) -> Option<u32> {
    if size == 0 {
        return Some(0);
    }
    let rg = caller.data().runtime_guest?;
    let f = rg
        .get_typed_func::<(u32, u32, u32, u32), u32>(caller.as_context_mut(), "cabi_realloc")
        .ok()?;
    let ptr = f.call(caller.as_context_mut(), (0, 0, align, size)).ok()?;
    if ptr == 0 { None } else { Some(ptr) }
}

/// Write the 16-byte `error` record at `record_ptr`. If `msg` is
/// non-empty a copy is allocated inside the guest via `cabi_realloc`
/// and its `(ptr, len)` recorded in the `message` field; on allocation
/// failure the message is silently dropped (best-effort, tag preserved).
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn write_wit_error_record(
    caller: &mut Caller<'_, HostState>,
    mem: Memory,
    record_ptr: u32,
    tag: u32,
    msg: &str,
    trap_sub: u32,
) {
    let mut msg_ptr = 0u32;
    let mut msg_len = 0u32;
    if !msg.is_empty() {
        let msg_bytes = msg.as_bytes();
        if let Some(p) = guest_cabi_realloc(caller, u32::try_from(msg_bytes.len()).unwrap_or(0), 1)
        {
            if mem.write(caller.as_context_mut(), p as usize, msg_bytes).is_ok() {
                msg_ptr = p;
                msg_len = u32::try_from(msg_bytes.len()).unwrap_or(0);
            }
        }
    }
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&tag.to_le_bytes());
    buf[4..8].copy_from_slice(&msg_ptr.to_le_bytes());
    buf[8..12].copy_from_slice(&msg_len.to_le_bytes());
    buf[12..16].copy_from_slice(&trap_sub.to_le_bytes());
    let _ = mem.write(caller.as_context_mut(), record_ptr as usize, &buf);
}

/// Write the discriminant byte (padded to 4 bytes) for the ok branch.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn write_wit_ok_disc(mem: Memory, caller: &mut Caller<'_, HostState>, ret_ptr: u32) {
    let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
}

/// Write disc=1 + full error record. `body_offset` is where the error
/// record lives relative to `ret_ptr` (4 for `result<_/u32/list<u8>, error>`,
/// 8 for `result<u64, error>`).
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn write_wit_err_result(
    caller: &mut Caller<'_, HostState>,
    mem: Memory,
    ret_ptr: u32,
    body_offset: u32,
    tag: u32,
    msg: &str,
    trap_sub: u32,
) {
    let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &1u32.to_le_bytes());
    write_wit_error_record(caller, mem, ret_ptr + body_offset, tag, msg, trap_sub);
}

/// Convenience: write a `result::err(invalid-handle)` value into the
/// ret area at `body_offset` with a canned "<site>: invalid handle" message.
fn write_wit_invalid_handle(
    caller: &mut Caller<'_, HostState>,
    mem: Memory,
    ret_ptr: u32,
    body_offset: u32,
    site: &str,
) {
    let msg = format!("{site}: invalid handle");
    write_wit_err_result(caller, mem, ret_ptr, body_offset, HOST_ERR_INVALID_HANDLE, &msg, 0);
}

/// Install the 12 `wasmos:host/transport@0.1.0` handlers actually
/// exercised in-workload today. Any remaining primitives declared on
/// the runtime-guest's import list are wired as trap-on-call stubs by
/// [`crate::HostedLinker::instantiate_runtime_guest`] via
/// `Linker::define_unknown_imports_as_traps` — matching the JVM
/// `trapUnimplementedWit` pattern.
///
/// The `i32`/`i64` closure parameters come from wit-bindgen's Canonical
/// ABI emission (pointer values are non-negative but typed as `i32` at
/// the wasm boundary); the mechanical `as u32`/`as u64`/`as usize` casts
/// on those are load-bearing and safe on wasm32, hence the blanket
/// truncation/sign-loss allow.
#[allow(
    clippy::too_many_lines,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
fn install_wit_transport(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    // host-compile: func(bytes: list<u8>) -> result<module-handle, error>
    // wire: (i32 bytes_ptr, i32 bytes_len, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-compile",
        |mut caller: Caller<'_, HostState>, bytes_ptr: i32, bytes_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(bytes) = read_bytes(mem, &mut caller, bytes_ptr as u32, bytes_len as u32)
            else {
                write_wit_err_result(
                    &mut caller, mem, ret_ptr, 8,
                    HOST_ERR_INVALID, "host-compile: bytes out of bounds", 0,
                );
                return;
            };
            let engine = caller.data().engine.clone();
            match Module::from_binary(&engine, &bytes) {
                Ok(module) => {
                    let handle = caller.data_mut().modules.insert(ModuleRec { module });
                    write_wit_ok_disc(mem, &mut caller, ret_ptr);
                    let _ = mem.write(
                        caller.as_context_mut(),
                        (ret_ptr + 8) as usize,
                        &handle.to_le_bytes(),
                    );
                }
                Err(e) => {
                    let msg = format!("host-compile: {e}");
                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_COMPILE, &msg, 0);
                }
            }
        },
    )?;

    // host-instantiate: func(mh: module-handle) -> result<instance-handle, error>
    // wire: (i64 mh, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instantiate",
        |mut caller: Caller<'_, HostState>, mh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(rec) = caller.data().modules.get(mh) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 8, "host-instantiate");
                return;
            };
            match Instance::new(caller.as_context_mut(), &rec.module, &[]) {
                Ok(inst) => {
                    let handle = caller.data_mut().instances.insert(inst);
                    write_wit_ok_disc(mem, &mut caller, ret_ptr);
                    let _ = mem.write(
                        caller.as_context_mut(),
                        (ret_ptr + 8) as usize,
                        &handle.to_le_bytes(),
                    );
                }
                Err(e) => {
                    let msg = format!("host-instantiate: {e}");
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 8, HOST_ERR_UNLINKABLE, &msg, 0,
                    );
                }
            }
        },
    )?;

    // host-instantiate-with-imports:
    //   func(mh: module-handle, imports-frame: list<u8>)
    //     -> result<instance-handle, error>
    // wire: (i64 mh, i32 frame_ptr, i32 frame_len, i32 ret_ptr); ret area 24B; body@8
    //
    // Non-empty imports frame decoding matches the JVM's
    // `decodeImportsFrame` — a 32-byte-per-row format. Deferred until a
    // real caller drives it on the Rust host lane; empty-frame path
    // delegates to plain `Instance::new`.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instantiate-with-imports",
        |mut caller: Caller<'_, HostState>,
         mh: u64,
         frame_ptr: i32,
         frame_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            // Decode the imports frame per the runtime-guest wire (see
            // wasmcm-runtime-guest::host_engine::HostEngineWasm::instantiate):
            //   4-byte count header
            //   each row is 32 bytes: (mod_ptr, mod_len, name_ptr, name_len,
            //                          kind: EBK_CORE_FUNC/MEMORY/TABLE/GLOBAL,
            //                          pad u32, handle: u64)
            //   tail: UTF-8 module/name strings pointed at by row ptrs
            const ROW_LEN: usize = 32;
            let mut imports: Vec<wasmtime::Extern> = Vec::new();
            // Snapshot the target module's import FuncTypes so callback
            // stubs can mint a Func with the correct signature (kind=1
            // rows with inst_h=0 are m12c-callback stubs).
            let module_import_types: Vec<Option<wasmtime::FuncType>> = {
                let Some(rec) = caller.data().modules.get(mh) else {
                    write_wit_invalid_handle(&mut caller, mem, ret_ptr, 8, "host-instantiate-with-imports");
                    return;
                };
                rec.module
                    .imports()
                    .map(|i| match i.ty() {
                        wasmtime::ExternType::Func(ft) => Some(ft),
                        _ => None,
                    })
                    .collect()
            };
            if frame_len > 0 {
                let mut hdr = [0u8; 4];
                if mem.read(caller.as_context_mut(), frame_ptr as usize, &mut hdr).is_err() {
                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_IO, "host-instantiate-with-imports: header read failed", 0);
                    return;
                }
                let count = u32::from_le_bytes(hdr) as usize;
                for i in 0..count {
                    let row_off = 4 + i * ROW_LEN;
                    let mut row = [0u8; ROW_LEN];
                    if mem.read(caller.as_context_mut(), frame_ptr as usize + row_off, &mut row).is_err() {
                        write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_IO, "host-instantiate-with-imports: row read failed", 0);
                        return;
                    }
                    let _mod_ptr = u32::from_le_bytes(row[0..4].try_into().unwrap());
                    let _mod_len = u32::from_le_bytes(row[4..8].try_into().unwrap());
                    let _name_ptr = u32::from_le_bytes(row[8..12].try_into().unwrap());
                    let _name_len = u32::from_le_bytes(row[12..16].try_into().unwrap());
                    let kind = u32::from_le_bytes(row[16..20].try_into().unwrap());
                    let handle = u64::from_le_bytes(row[24..32].try_into().unwrap());
                    let extern_ = match kind {
                        1 => {
                            let Some(rec) = caller.data().funcs.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown func handle {handle}"), 0);
                                return;
                            };
                            let inst_h = rec.instance_handle;
                            let name = rec.name.clone();
                            if inst_h == 0 {
                                // Callback stub (m12c task #8) — mint a
                                // Func matching the module's declared
                                // import signature so linking succeeds.
                                // Task #10 (this) routes the body through
                                // `dispatch_m12c_callback`, which calls
                                // runtime-guest's exported
                                // `wasmcm_dispatch_host_func(cb_id, ...)`
                                // with a canonical value-frame — same
                                // wire the JS host uses.
                                let Some(Some(ft)) = module_import_types.get(i) else {
                                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID, &format!("host-instantiate-with-imports: callback row {i} lacks a module func-import type"), 0);
                                    return;
                                };
                                let ft = ft.clone();
                                // Extract callback ID from name "m12c-callback:{cb}".
                                let cb_id: u64 = name
                                    .strip_prefix("m12c-callback:")
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or_default();
                                let f = wasmtime::Func::new(&mut caller, ft, move |mut caller, args, results| {
                                    dispatch_m12c_callback(&mut caller, cb_id, args, results)
                                });
                                wasmtime::Extern::Func(f)
                            } else {
                                let Some(inst) = caller.data().instances.get(inst_h) else {
                                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, "host-instantiate-with-imports: func's instance vanished", 0);
                                    return;
                                };
                                let Some(f) = inst.get_func(caller.as_context_mut(), &name) else {
                                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: func '{name}' not on instance"), 0);
                                    return;
                                };
                                wasmtime::Extern::Func(f)
                            }
                        }
                        2 => {
                            let Some(m) = caller.data().memories.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown memory handle {handle}"), 0);
                                return;
                            };
                            wasmtime::Extern::Memory(m)
                        }
                        3 => {
                            let Some(t) = caller.data().tables.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown table handle {handle}"), 0);
                                return;
                            };
                            wasmtime::Extern::Table(t)
                        }
                        4 => {
                            let Some(g) = caller.data().globals.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown global handle {handle}"), 0);
                                return;
                            };
                            wasmtime::Extern::Global(g)
                        }
                        other => {
                            write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID, &format!("host-instantiate-with-imports: unknown extern kind {other}"), 0);
                            return;
                        }
                    };
                    imports.push(extern_);
                }
            }
            let Some(rec) = caller.data().modules.get(mh) else {
                write_wit_invalid_handle(
                    &mut caller, mem, ret_ptr, 8, "host-instantiate-with-imports",
                );
                return;
            };
            match Instance::new(caller.as_context_mut(), &rec.module, &imports) {
                Ok(inst) => {
                    let handle = caller.data_mut().instances.insert(inst);
                    write_wit_ok_disc(mem, &mut caller, ret_ptr);
                    let _ = mem.write(
                        caller.as_context_mut(),
                        (ret_ptr + 8) as usize,
                        &handle.to_le_bytes(),
                    );
                }
                Err(e) => {
                    let msg = format!("host-instantiate-with-imports: {e}");
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 8, HOST_ERR_UNLINKABLE, &msg, 0,
                    );
                }
            }
        },
    )?;

    // host-instance-export-func: func(ih, name: string) -> result<func-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-func",
        |mut caller: Caller<'_, HostState>,
         ih: u64,
         name_ptr: i32,
         name_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(inst) = caller.data().instances.get(ih) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 8, "host-instance-export-func");
                return;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr as u32, name_len as u32) else {
                write_wit_err_result(
                    &mut caller, mem, ret_ptr, 8,
                    HOST_ERR_INVALID, "host-instance-export-func: name out of bounds", 0,
                );
                return;
            };
            let handle = if let Some(f) = inst.get_func(caller.as_context_mut(), &name) {
                let ty = f.ty(&caller);
                let param_tags: Vec<u32> = ty.params().map(|p| tag_for_valtype(&p)).collect();
                let result_tags: Vec<u32> = ty.results().map(|r| tag_for_valtype(&r)).collect();
                caller.data_mut().funcs.insert(FuncRec {
                    instance_handle: ih,
                    name,
                    param_tags,
                    result_tags,
                })
            } else {
                // Match raw-extern semantics: missing export -> ok(0);
                // caller checks the handle rather than the discriminant.
                0
            };
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // host-instance-export-memory: func(ih, name: string) -> result<memory-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-memory",
        |mut caller: Caller<'_, HostState>,
         ih: u64,
         name_ptr: i32,
         name_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(inst) = caller.data().instances.get(ih) else {
                write_wit_invalid_handle(
                    &mut caller, mem, ret_ptr, 8, "host-instance-export-memory",
                );
                return;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr as u32, name_len as u32) else {
                write_wit_err_result(
                    &mut caller, mem, ret_ptr, 8,
                    HOST_ERR_INVALID, "host-instance-export-memory: name out of bounds", 0,
                );
                return;
            };
            let handle = inst
                .get_memory(caller.as_context_mut(), &name)
                .map_or(0, |m| caller.data_mut().memories.insert(m));
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // host-instance-export-table: func(ih, name: string) -> result<table-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    //
    // Mirror of host-instance-export-func / host-instance-export-memory — the
    // only wire difference is the resource type. Runs when adapter-wasm-cm's
    // bag-of-exports re-projects a CoreTable through the componentized
    // runtime-guest (M11 CoreTable wiring surfaced this import — see
    // `wasm-cm@d99ee16` for the JVM Endive analog).
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-table",
        |mut caller: Caller<'_, HostState>,
         ih: u64,
         name_ptr: i32,
         name_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(inst) = caller.data().instances.get(ih) else {
                write_wit_invalid_handle(
                    &mut caller, mem, ret_ptr, 8, "host-instance-export-table",
                );
                return;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr as u32, name_len as u32) else {
                write_wit_err_result(
                    &mut caller, mem, ret_ptr, 8,
                    HOST_ERR_INVALID, "host-instance-export-table: name out of bounds", 0,
                );
                return;
            };
            let handle = inst
                .get_table(caller.as_context_mut(), &name)
                .map_or(0, |t| caller.data_mut().tables.insert(t));
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // host-call: func(fh: func-handle, args-frame: list<u8>)
    //   -> result<list<u8>, error>
    // wire: (i64 fh, i32 args_ptr, i32 args_len, i32 ret_ptr); ret area 20B; body@4
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-call",
        |mut caller: Caller<'_, HostState>,
         fh: u64,
         args_ptr: i32,
         args_len: i32,
         ret_ptr: i32| {
            wit_host_call(&mut caller, fh, args_ptr as u32, args_len as u32, ret_ptr as u32);
        },
    )?;

    // host-create-host-func: func(cb: u64, ty: list<u8>) -> result<func-handle, error>
    // wire: (i64 cb, i32 ty_ptr, i32 ty_len, i32 ret_ptr); ret area 24B; body@8
    //
    // M12c call-export follow-up (task #8): the JS host wires this so
    // runtime-guest's async-lift path can mint callback funcs for the
    // dispatch loop. This is a MINIMAL reproducer dispatcher — mints a
    // fresh func handle via the existing funcs table (reuse gives us
    // monotonic IDs without adding infrastructure) and stashes the
    // callback_id in the FuncRec's `name` slot for later retrieval by
    // any dispatch site that needs it. Actually invoking these
    // callbacks isn't wired here; the goal is to unblock instantiation
    // so mount() can be called and the trap we're chasing fires.
    // ADR-011 says this path doesn't survive wasmtime #13976 in
    // production; a repro-only implementation is enough.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-create-host-func",
        |mut caller: Caller<'_, HostState>,
         cb: u64,
         _ty_ptr: i32,
         _ty_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let handle = caller.data_mut().funcs.insert(FuncRec {
                instance_handle: 0,
                name: format!("m12c-callback:{cb}"),
                param_tags: Vec::new(),
                result_tags: Vec::new(),
            });
            // disc=0 (ok) at ret_ptr; u64 payload at ret_ptr+8
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr as u32 + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // Wall-27b two-tier dispatch sibling — wasmtime has no native
    // suspender, so the suspending mint delegates to the sync body
    // (the wasm frame doesn't yield in the first place).
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-create-host-func-suspending",
        |mut caller: Caller<'_, HostState>,
         cb: u64,
         _ty_ptr: i32,
         _ty_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let handle = caller.data_mut().funcs.insert(FuncRec {
                instance_handle: 0,
                name: format!("m12c-callback:{cb}"),
                param_tags: Vec::new(),
                result_tags: Vec::new(),
            });
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr as u32 + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // ==================================================================
    // M12c call-export follow-up (task #8) — stub the runtime-guest
    // transport imports that JS wires but Rust doesn't. These exist so
    // the counter's mount call reaches wasmcm_call_export_v2 and the
    // async-lift dispatch trap fires (task #7). Real implementations
    // are the JS host's job today; ADR-011 says this Rust path doesn't
    // survive wasmtime #13976 in production, so repro-quality is fine.
    // Each stub returns a benign default or writes an err_result the
    // runtime-guest surfaces as a diagnostic.
    // ==================================================================

    // host-func-type-size: func(fh: u64) -> u32
    // Returns 0 — no type descriptor bytes. Runtime-guest may not
    // introspect the type for async-lift callbacks that we minted with
    // empty param/result tags.
    linker.func_wrap(WIT_TRANSPORT_MODULE, "host-func-type-size", |_: Caller<'_, HostState>, _fh: u64| -> u32 { 0 })?;

    // host-func-type-of: func(fh: u64) -> result<list<u8>, error>
    // Returns ok([]). See host-func-type-size rationale.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-func-type-of",
        |mut caller: Caller<'_, HostState>, _fh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
            let _ = mem.write(caller.as_context_mut(), (ret_ptr + 4) as usize, &0u32.to_le_bytes());
            let _ = mem.write(caller.as_context_mut(), (ret_ptr + 8) as usize, &0u32.to_le_bytes());
        },
    )?;

    // host-engine-capabilities: func() -> u32
    // Return 0 — no advertised extended capabilities. Runtime-guest's
    // capability-based branches should fall through to sync-safe paths.
    linker.func_wrap(WIT_TRANSPORT_MODULE, "host-engine-capabilities", |_: Caller<'_, HostState>| -> u64 { 0 })?;

    // host-module-exports-count: func(mh: u64) -> u32
    linker.func_wrap(WIT_TRANSPORT_MODULE, "host-module-exports-count", |_: Caller<'_, HostState>, _mh: u64| -> u32 { 0 })?;

    // host-module-export-at: func(mh, index) -> result<...>. Stub as
    // err(invalid-handle) since we advertise zero exports above.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-export-at",
        |mut caller: Caller<'_, HostState>, _mh: u64, _index: u32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_invalid_handle(&mut caller, mem, ret_ptr as u32, 4, "host-module-export-at");
        },
    )?;

    // host-instance-export-global: parallel to -func / -memory / -table.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-global",
        |mut caller: Caller<'_, HostState>, _ih: u64, _nptr: i32, _nlen: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_invalid_handle(&mut caller, mem, ret_ptr as u32, 8, "host-instance-export-global");
        },
    )?;

    // host-memory-type-of: func(mh: u64) -> result<list<u8>, error>
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-type-of",
        |mut caller: Caller<'_, HostState>, _mh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
            let _ = mem.write(caller.as_context_mut(), (ret_ptr + 4) as usize, &0u32.to_le_bytes());
            let _ = mem.write(caller.as_context_mut(), (ret_ptr + 8) as usize, &0u32.to_le_bytes());
        },
    )?;

    // host-memory-size-pages: func(mh: u64) -> u64
    linker.func_wrap(WIT_TRANSPORT_MODULE, "host-memory-size-pages", |_: Caller<'_, HostState>, _mh: u64| -> u64 { 0 })?;

    // host-memory-grow: func(mh, delta_pages: u64) -> result<u64, error>
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-grow",
        |mut caller: Caller<'_, HostState>, _mh: u64, _delta: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_err_result(&mut caller, mem, ret_ptr as u32, 8, HOST_ERR_UNSUPPORTED, "host-memory-grow: not wired on rust host (m12c-repro stub)", 0);
        },
    )?;

    // host-table-type-of / host-table-size / host-table-grow / host-table-get / host-table-set
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-type-of",
        |mut caller: Caller<'_, HostState>, _th: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
            let _ = mem.write(caller.as_context_mut(), (ret_ptr + 4) as usize, &0u32.to_le_bytes());
            let _ = mem.write(caller.as_context_mut(), (ret_ptr + 8) as usize, &0u32.to_le_bytes());
        },
    )?;
    linker.func_wrap(WIT_TRANSPORT_MODULE, "host-table-size", |_: Caller<'_, HostState>, _th: u64| -> u32 { 0 })?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-grow",
        |mut caller: Caller<'_, HostState>, _th: u64, _delta: u32, _init_tag: u32, _init_lo: u64, _init_hi: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_err_result(&mut caller, mem, ret_ptr as u32, 4, HOST_ERR_UNSUPPORTED, "host-table-grow: not wired (m12c-repro)", 0);
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-get",
        |mut caller: Caller<'_, HostState>, _th: u64, _index: u32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_err_result(&mut caller, mem, ret_ptr as u32, 4, HOST_ERR_UNSUPPORTED, "host-table-get: not wired (m12c-repro)", 0);
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-set",
        |mut caller: Caller<'_, HostState>, _th: u64, _index: u32, _val_tag: u32, _val_lo: u64, _val_hi: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_err_result(&mut caller, mem, ret_ptr as u32, 4, HOST_ERR_UNSUPPORTED, "host-table-set: not wired (m12c-repro)", 0);
        },
    )?;

    // host-global-type-of / -get / -set
    linker.func_wrap(WIT_TRANSPORT_MODULE, "host-global-type-of", |_: Caller<'_, HostState>, _gh: u64| -> u64 { 0 })?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-global-get",
        |mut caller: Caller<'_, HostState>, _gh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_err_result(&mut caller, mem, ret_ptr as u32, 4, HOST_ERR_UNSUPPORTED, "host-global-get: not wired (m12c-repro)", 0);
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-global-set",
        |mut caller: Caller<'_, HostState>, _gh: u64, _val_tag: u32, _val_lo: u64, _val_hi: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            write_wit_err_result(&mut caller, mem, ret_ptr as u32, 4, HOST_ERR_UNSUPPORTED, "host-global-set: not wired (m12c-repro)", 0);
        },
    )?;

    // host-release-*: unit results (writeResultUnit-shape). Stub as
    // successful no-ops — runtime-guest expects release to succeed.
    for name in [
        "host-release-module",
        "host-release-instance",
        "host-release-func",
        "host-release-memory",
        "host-release-table",
        "host-release-global",
    ] {
        linker.func_wrap(
            WIT_TRANSPORT_MODULE,
            name,
            |mut caller: Caller<'_, HostState>, _h: u64, ret_ptr: i32| {
                let Some(mem) = caller_memory(&mut caller) else { return; };
                // result<_, error> unit: disc=0 at ret_ptr, no body.
                let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
            },
        )?;
    }

    // host-memory-read: func(mh, offset: u64, length: u64) -> result<list<u8>, error>
    // wire: (i64 mh, i64 offset, i64 length, i32 ret_ptr); ret area 20B; body@4
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-read",
        |mut caller: Caller<'_, HostState>,
         mh: u64,
         offset: u64,
         length: u64,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(target) = caller.data().memories.get(mh) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 4, "host-memory-read");
                return;
            };
            let bytes: Vec<u8> = {
                let data = target.data(&mut caller);
                let start = offset as usize;
                let Some(end) = start.checked_add(length as usize) else {
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 4,
                        HOST_ERR_INVALID, "host-memory-read: offset+length overflow", 0,
                    );
                    return;
                };
                if end > data.len() {
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 4,
                        HOST_ERR_INVALID, "host-memory-read: out of bounds", 0,
                    );
                    return;
                }
                data[start..end].to_vec()
            };
            let list_len = u32::try_from(bytes.len()).unwrap_or(0);
            let list_ptr = if list_len == 0 {
                0
            } else {
                let Some(p) = guest_cabi_realloc(&mut caller, list_len, 1) else {
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 4,
                        HOST_ERR_IO, "host-memory-read: cabi_realloc failed", 0,
                    );
                    return;
                };
                if mem.write(caller.as_context_mut(), p as usize, &bytes).is_err() {
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 4,
                        HOST_ERR_IO, "host-memory-read: memory write failed", 0,
                    );
                    return;
                }
                p
            };
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &list_ptr.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &list_len.to_le_bytes(),
            );
        },
    )?;

    // host-memory-write: func(mh, offset: u64, src: list<u8>) -> result<_, error>
    // wire: (i64 mh, i64 offset, i32 src_ptr, i32 src_len, i32 ret_ptr); ret area 20B; err body@4
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-write",
        |mut caller: Caller<'_, HostState>,
         mh: u64,
         offset: u64,
         src_ptr: i32,
         src_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let Some(target) = caller.data().memories.get(mh) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 4, "host-memory-write");
                return;
            };
            let Some(src) = read_bytes(mem, &mut caller, src_ptr as u32, src_len as u32) else {
                write_wit_err_result(
                    &mut caller, mem, ret_ptr, 4,
                    HOST_ERR_INVALID, "host-memory-write: src out of bounds", 0,
                );
                return;
            };
            if let Err(e) = target.write(caller.as_context_mut(), offset as usize, &src) {
                let msg = format!("host-memory-write: {e}");
                write_wit_err_result(&mut caller, mem, ret_ptr, 4, HOST_ERR_IO, &msg, 0);
                return;
            }
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
        },
    )?;

    // host-provider.attach-memory: func(provider-handle: u64,
    //   memory: u64, realloc: u64, string-encoding: u32) -> result<_, error>
    // wire: (i64 provider, i64 memory, i64 realloc, i32 encoding, i32 ret_ptr);
    // ret area 20B — disc@0, err body@4.
    //
    // Holdout-3.5 memory-mode wire (wasm-cm@9c2d606). Opt-in setter
    // that stashes a memory context on the [`HostState::providers`]
    // slot; downstream `embedder-callbacks.host-call` dispatch (when a
    // real dispatcher is wired) consults this to build the canon-lower
    // trampoline's memory context. Mirrors:
    //   * the guest-side raw-extern `wasmcm_host_provider_attach_memory`
    //     (`crates/wasmcm-runtime-guest/src/exports.rs`)
    //   * the WIT-native `HostProviderImpl::attach_memory`
    //     (`crates/wasmcm-runtime-guest/src/wit_bindings.rs`)
    //
    // The current runtime-guest wasm does not import this method from
    // the transport interface (the WIT surface lives on the guest's
    // exported `embedder-api` resource). Registered here defensively so
    // a future runtime-guest that routes the setter through transport
    // for the Rust portable-CM lane links cleanly instead of tripping
    // `Linker::define_unknown_imports_as_traps` — the same pattern that
    // pre-armed `host-instance-export-table` at `wasm-cm@d61e714`
    // before the M11 CoreTable wiring surfaced its import.
    //
    // On success writes `ok` (disc=0). On unknown handle writes
    // `err(invalid-handle)`; on an out-of-range encoding tag writes
    // `err(invalid)`. Silently no-ops if the ret area cannot be
    // reached (missing caller memory).
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-provider.attach-memory",
        |mut caller: Caller<'_, HostState>,
         provider_handle: u64,
         memory: u64,
         realloc: u64,
         string_encoding_tag: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let string_encoding = match string_encoding_tag {
                0 => StringEncoding::Utf8,
                1 => StringEncoding::Utf16,
                2 => StringEncoding::Latin1OrUtf16,
                other => {
                    let msg = format!(
                        "host-provider.attach-memory: string-encoding tag {other} is out of range (expected 0=utf8, 1=utf16, 2=latin1+utf16)"
                    );
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 4, HOST_ERR_INVALID, &msg, 0,
                    );
                    return;
                }
            };
            let ctx = ProviderMemoryContext {
                memory,
                realloc,
                string_encoding,
            };
            let ok = caller.data().attach_provider_memory(provider_handle, ctx);
            if !ok {
                write_wit_invalid_handle(
                    &mut caller, mem, ret_ptr, 4, "host-provider.attach-memory",
                );
                return;
            }
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
        },
    )?;

    // host-module-imports-count: func(mh: module-handle) -> u32
    // wire: (i64 mh) -> i32
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-imports-count",
        |caller: Caller<'_, HostState>, mh: u64| -> u32 {
            caller
                .data()
                .modules
                .get(mh)
                .map_or(0, |r| u32::try_from(r.module.imports().len()).unwrap_or(0))
        },
    )?;

    // host-module-import-at: func(mh, index: u32) -> list<u8>
    // wire: (i64 mh, i32 index, i32 ret_ptr); ret area 8B (ptr, len)
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-import-at",
        |mut caller: Caller<'_, HostState>, mh: u64, index: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let write_empty = |caller: &mut Caller<'_, HostState>, mem: Memory| {
                let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &0u32.to_le_bytes());
                let _ = mem.write(
                    caller.as_context_mut(),
                    (ret_ptr + 4) as usize,
                    &0u32.to_le_bytes(),
                );
            };
            let (mod_bytes, name_bytes, kind_tag): (Vec<u8>, Vec<u8>, u32) = {
                let Some(rec) = caller.data().modules.get(mh) else {
                    write_empty(&mut caller, mem);
                    return;
                };
                let imports: Vec<_> = rec.module.imports().collect();
                let Ok(idx) = usize::try_from(index) else {
                    write_empty(&mut caller, mem);
                    return;
                };
                let Some(imp) = imports.get(idx) else {
                    write_empty(&mut caller, mem);
                    return;
                };
                let kind_tag = match imp.ty() {
                    wasmtime::ExternType::Func(_) => 0,
                    wasmtime::ExternType::Memory(_) => 1,
                    wasmtime::ExternType::Table(_) => 2,
                    wasmtime::ExternType::Global(_) => 3,
                    wasmtime::ExternType::Tag(_) => 4,
                };
                (imp.module().as_bytes().to_vec(), imp.name().as_bytes().to_vec(), kind_tag)
            };
            let need = 16 + mod_bytes.len() + name_bytes.len();
            let need_u32 = u32::try_from(need).unwrap_or(0);
            let Some(list_ptr) = guest_cabi_realloc(&mut caller, need_u32, 1) else {
                write_empty(&mut caller, mem);
                return;
            };
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(mod_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&kind_tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&mod_bytes);
            buf.extend_from_slice(&name_bytes);
            if mem.write(caller.as_context_mut(), list_ptr as usize, &buf).is_err() {
                write_empty(&mut caller, mem);
                return;
            }
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &list_ptr.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &need_u32.to_le_bytes(),
            );
        },
    )?;

    Ok(())
}

/// Body of the `wasmos:host/transport@0.1.0::host-call` handler, split
/// out so the closure that installs it stays under the linter's line
/// budget. See [`install_wit_transport`] for the truncation-safety
/// rationale on the ABI-shaped casts inside.
#[allow(
    clippy::too_many_lines,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
fn wit_host_call(
    caller: &mut Caller<'_, HostState>,
    fh: u64,
    args_ptr: u32,
    args_len: u32,
    ret_ptr: u32,
) {
    let Some(mem) = caller_memory(caller) else { return; };
    let Some(rec) = caller.data().funcs.get(fh) else {
        write_wit_invalid_handle(caller, mem, ret_ptr, 4, "host-call");
        return;
    };
    let Some(inst) = caller.data().instances.get(rec.instance_handle) else {
        write_wit_invalid_handle(caller, mem, ret_ptr, 4, "host-call");
        return;
    };
    // Decode args frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count
    let mut args: Vec<Val> = Vec::new();
    if args_len != 0 {
        let Some(bytes) = read_bytes(mem, caller, args_ptr, args_len) else {
            write_wit_err_result(
                caller, mem, ret_ptr, 4,
                HOST_ERR_INVALID, "host-call: args frame out of bounds", 0,
            );
            return;
        };
        if bytes.len() < 4 {
            write_wit_err_result(
                caller, mem, ret_ptr, 4,
                HOST_ERR_INVALID, "host-call: args frame too short", 0,
            );
            return;
        }
        let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4]));
        for i in 0..count as usize {
            let base = 4 + i * 24;
            if base + 24 > bytes.len() {
                write_wit_err_result(
                    caller, mem, ret_ptr, 4,
                    HOST_ERR_INVALID, "host-call: args frame truncated", 0,
                );
                return;
            }
            let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap_or([0; 4]));
            let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap_or([0; 8]));
            let val = match tag {
                HOST_VT_I32 => Val::I32(lo as i32),
                HOST_VT_I64 => Val::I64(lo as i64),
                HOST_VT_F32 => Val::F32((lo & 0xffff_ffff) as u32),
                HOST_VT_F64 => Val::F64(lo),
                _ => {
                    write_wit_err_result(
                        caller, mem, ret_ptr, 4,
                        HOST_ERR_UNSUPPORTED, "host-call: unsupported value tag", 0,
                    );
                    return;
                }
            };
            args.push(val);
        }
    }
    let Some(func) = inst.get_func(caller.as_context_mut(), &rec.name) else {
        write_wit_invalid_handle(caller, mem, ret_ptr, 4, "host-call");
        return;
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
    if let Err(e) = func.call(caller.as_context_mut(), &args, &mut results) {
        let msg = format!("host-call: {e}");
        write_wit_err_result(caller, mem, ret_ptr, 4, HOST_ERR_TRAP, &msg, HOST_TRAP_OTHER);
        return;
    }
    // Encode result frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count.
    let frame_len = 4 + results.len() * 24;
    let frame_len_u32 = u32::try_from(frame_len).unwrap_or(0);
    let list_ptr = if frame_len == 0 {
        0
    } else {
        let Some(p) = guest_cabi_realloc(caller, frame_len_u32, 8) else {
            write_wit_err_result(
                caller, mem, ret_ptr, 4,
                HOST_ERR_IO, "host-call: cabi_realloc failed for result frame", 0,
            );
            return;
        };
        let mut buf = Vec::with_capacity(frame_len);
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
        if mem.write(caller.as_context_mut(), p as usize, &buf).is_err() {
            write_wit_err_result(
                caller, mem, ret_ptr, 4,
                HOST_ERR_IO, "host-call: result frame write failed", 0,
            );
            return;
        }
        p
    };
    write_wit_ok_disc(mem, caller, ret_ptr);
    let _ = mem.write(caller.as_context_mut(), (ret_ptr + 4) as usize, &list_ptr.to_le_bytes());
    let _ = mem.write(
        caller.as_context_mut(),
        (ret_ptr + 8) as usize,
        &frame_len_u32.to_le_bytes(),
    );
}

/// Install the single `wasmos:host/embedder-callbacks@0.1.0::host-call`
/// handler. No dispatcher registry is wired on the Rust host today; the
/// stub surfaces `err(string)` on every call so a component-level import
/// that triggers a callback gets a clean diagnostic rather than a link
/// error. Matches the JVM lane's behaviour when
/// `hostCallbacks.get(providerHandle)` returns null.
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
fn install_wit_embedder_callbacks(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    // host-call: func(provider: u32, func: u32, args: list<u8>)
    //   -> result<list<u8>, string>
    // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr);
    // ret area 12B — disc@0, body@4 (list ptr+len) OR string ptr+len for err.
    linker.func_wrap(
        WIT_EMBEDDER_CALLBACKS_MODULE,
        "host-call",
        |mut caller: Caller<'_, HostState>,
         provider: i32,
         _func: i32,
         _args_ptr: i32,
         _args_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let msg = format!(
                "embedder-callbacks.host-call: no HostCallbackDispatcher registered for provider_handle={provider}",
            );
            let msg_bytes = msg.as_bytes();
            let (str_ptr, str_len) = if let Some(p) =
                guest_cabi_realloc(&mut caller, u32::try_from(msg_bytes.len()).unwrap_or(0), 1)
            {
                if mem.write(caller.as_context_mut(), p as usize, msg_bytes).is_ok() {
                    (p, u32::try_from(msg_bytes.len()).unwrap_or(0))
                } else {
                    (0u32, 0u32)
                }
            } else {
                (0u32, 0u32)
            };
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &1u32.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &str_ptr.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &str_len.to_le_bytes(),
            );
        },
    )?;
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
    linker.func_wrap("env", "host_table_size", |caller: Caller<'_, HostState>, table_handle: u64| -> u32 {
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
    linker.func_wrap("env", "host_module_imports_count", |caller: Caller<'_, HostState>, module_handle: u64| -> u32 {
        caller.data().modules.get(module_handle).map_or(0, |r| u32::try_from(r.module.imports().len()).unwrap_or(0))
    })?;
    linker.func_wrap("env", "host_module_exports_count", |caller: Caller<'_, HostState>, module_handle: u64| -> u32 {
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
                    wasmtime::ExternType::Tag(_) => 4,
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

    // ADR-006 embedder-callbacks — the `host-call` primitive here was
    // previously registered as a `() -> ()` no-op stub. ADR-010 Phase 2A
    // (Task 48+) moved to a Canonical-ABI-shaped
    // `result<list<u8>, string>` signature that writes into a ret area;
    // the real handler now lives in `install_wit_embedder_callbacks`
    // (called from `install_primitives`) and surfaces an err(string)
    // diagnostic pointing at the missing dispatcher registry.
    //
    // The Phase-2A guest blob only imports `host-call` from this
    // interface (see `wasm-tools print` on `wasmcm_runtime_guest.wasm`);
    // the earlier `now-monotonic-ns` and `read-random` stubs are gone —
    // if a future guest adds them they'll surface as unknown-import at
    // link time, which is the right failure mode.

    Ok(())
}

/// Import module name wit-bindgen 0.36 emits for
/// `[export]wasmos:host/embedder-api@0.1.0` — used inside
/// [`install_primitives`] to register trap-on-call stubs for the
/// resource-lifecycle imports (see ADR-008).
const EMBEDDER_API_EXPORT_MODULE: &str = "[export]wasmos:host/embedder-api@0.1.0";

/// Set of import names this shim understands. Diagnostic — surfaces
/// early if runtime-guest adds a new `env.host_*` we don't provide.
pub const KNOWN_HOST_IMPORTS: &[&str] = &[
    "host_engine_capabilities",
    "host_compile",
    "host_instantiate",
    "host_instantiate_with_imports",
    "host_create_host_func",
    "host_create_host_func_suspending",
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
