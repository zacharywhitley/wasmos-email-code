//! Host primitives the runtime-guest calls to reach the underlying
//! core-Wasm engine.
//!
//! # ADR-010 Phase 2A migration
//!
//! The raw `extern "C"` block that previously lived here is retired.
//! Each primitive is now serviced by
//! `crate::wit_bindings::wasmos::host::transport::*` — the wit-bindgen
//! generated imports for the CM-native `wasmos:host/transport@0.1.0`
//! interface (see `wit/wasmos-host/transport.wit`). This module
//! preserves the raw pointer-shape wrapper surface downstream call
//! sites in [`crate::host_engine`] and [`crate::exports`] speak, so
//! Phase 2A landed the shape change without a cascading rewrite of
//! every call site. Phase 2B/2C (host bodies + JVM Endive re-bind)
//! flip against the new WIT signatures on the host side.
//!
//! # Wire encoding (preserved shim contract)
//!
//! Complex arguments (byte slices, string slices, lists of values)
//! travel through *scratch pointers*: the caller allocates the buffer
//! on the dispatch stack, writes the encoded bytes, then hands
//! `(ptr, len)` into a wrapper. The wrapper reconstitutes the slice
//! and hands it to the wit-bindgen import, which the Canonical ABI
//! marshals into the host's memory via its own `cabi_realloc`. Return
//! buffers arrive as `Vec<u8>` from the wit-bindgen import; the
//! wrapper allocates dispatch scratch, memcpys the bytes in, and
//! writes `(ptr, len)` back to the caller's slots.
//!
//! Handles are encoded as `u64` verbatim: `(generation << 32) | slot`,
//! matching [`wasmcm_host_api::handle::Handle::to_raw`]. The value `0`
//! is reserved for "null" / "missing"; every real handle has a
//! non-zero raw encoding.
//!
//! # Error encoding (preserved shim contract)
//!
//! The 16-byte error slot the caller allocates (layout
//! `u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag`)
//! is still populated on failure — the wrapper unpacks the WIT
//! `error` record (`tag: u32, message: string, trap-subtag: u32`),
//! writes the tag into the slot, copies the message into a fresh
//! dispatch-scratch allocation, and writes `(ptr, len, trap_subtag)`
//! into the remaining three slots. Callers keep using
//! `crate::host_engine::ErrSlot::read_tag` / `read_payload`
//! unchanged.

#![allow(
    clippy::too_many_arguments,
    // Each host_* wrapper is documented globally via the ABI section
    // in `docs/engine-onboarding.md` and its wit-bindgen twin. Item-level
    // docs would just be one-line paraphrases that drift over time.
    missing_docs,
)]

// -----------------------------------------------------------------------------
// Success/error tag words. Kept as a stable u32 wire so downstream
// callers (`crate::host_engine::decode_err`, the JVM/Rust host lanes)
// share a fixed enum. Numbering mirrors the `tag: u32` field on the
// WIT `wasmos:host/transport@0.1.0::error` record.
// -----------------------------------------------------------------------------

/// Result tag: success.
pub const HOST_OK: u32 = 0;
/// Result tag: `Error::Malformed`.
pub const HOST_ERR_MALFORMED: u32 = 1;
/// Result tag: `Error::Invalid`.
pub const HOST_ERR_INVALID: u32 = 2;
/// Result tag: `Error::Unlinkable`.
pub const HOST_ERR_UNLINKABLE: u32 = 3;
/// Result tag: `Error::Uninstantiable`.
pub const HOST_ERR_UNINSTANTIABLE: u32 = 4;
/// Result tag: `Error::Compile`.
pub const HOST_ERR_COMPILE: u32 = 5;
/// Result tag: `Error::Trap` (see `HOST_TRAP_*`).
pub const HOST_ERR_TRAP: u32 = 6;
/// Result tag: `Error::UnsupportedFeature`.
pub const HOST_ERR_UNSUPPORTED: u32 = 7;
/// Result tag: `Error::InvalidHandle`.
pub const HOST_ERR_INVALID_HANDLE: u32 = 8;
/// Result tag: `Error::Io`.
pub const HOST_ERR_IO: u32 = 9;

/// Trap subtag: `TrapCode::Unreachable`.
pub const HOST_TRAP_UNREACHABLE: u32 = 0;
/// Trap subtag: `TrapCode::MemoryOutOfBounds`.
pub const HOST_TRAP_MEMORY_OUT_OF_BOUNDS: u32 = 1;
/// Trap subtag: `TrapCode::TableOutOfBounds`.
pub const HOST_TRAP_TABLE_OUT_OF_BOUNDS: u32 = 2;
/// Trap subtag: `TrapCode::IndirectCallTypeMismatch`.
pub const HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH: u32 = 3;
/// Trap subtag: `TrapCode::IntegerDivideByZero`.
pub const HOST_TRAP_INTEGER_DIVIDE_BY_ZERO: u32 = 4;
/// Trap subtag: `TrapCode::IntegerOverflow`.
pub const HOST_TRAP_INTEGER_OVERFLOW: u32 = 5;
/// Trap subtag: `TrapCode::InvalidConversionToInteger`.
pub const HOST_TRAP_INVALID_CONVERSION_TO_INTEGER: u32 = 6;
/// Trap subtag: `TrapCode::NullReference`.
pub const HOST_TRAP_NULL_REFERENCE: u32 = 7;
/// Trap subtag: `TrapCode::CastFailure`.
pub const HOST_TRAP_CAST_FAILURE: u32 = 8;
/// Trap subtag: `TrapCode::StackOverflow`.
pub const HOST_TRAP_STACK_OVERFLOW: u32 = 9;
/// Trap subtag: `TrapCode::Interrupted`.
pub const HOST_TRAP_INTERRUPTED: u32 = 10;
/// Trap subtag: `TrapCode::Other(_)`.
pub const HOST_TRAP_OTHER: u32 = 11;

// -----------------------------------------------------------------------------
// Encoded value discriminators, matching the dispatcher-frame v1
// per-type layout.
// -----------------------------------------------------------------------------

/// Encoded ValType: `i32`.
pub const HOST_VT_I32: u32 = 0;
/// Encoded ValType: `i64`.
pub const HOST_VT_I64: u32 = 1;
/// Encoded ValType: `f32`.
pub const HOST_VT_F32: u32 = 2;
/// Encoded ValType: `f64`.
pub const HOST_VT_F64: u32 = 3;
/// Encoded ValType: `v128`.
pub const HOST_VT_V128: u32 = 4;
/// Encoded ValType: `funcref`.
pub const HOST_VT_FUNCREF: u32 = 5;
/// Encoded ValType: `externref`.
pub const HOST_VT_EXTERNREF: u32 = 6;

// -----------------------------------------------------------------------------
// Extern-binding kinds, matching the `host_instantiate_with_imports`
// row wire layout used by `host_engine::HostEngineWasm::instantiate`.
// -----------------------------------------------------------------------------

/// Extern-binding kind: core-engine func handle.
pub const HOST_EBK_CORE_FUNC: u32 = 1;
/// Extern-binding kind: memory handle.
pub const HOST_EBK_MEMORY: u32 = 2;
/// Extern-binding kind: table handle.
pub const HOST_EBK_TABLE: u32 = 3;
/// Extern-binding kind: global handle.
pub const HOST_EBK_GLOBAL: u32 = 4;

// -----------------------------------------------------------------------------
// Extern-type kinds, matching the Wall 9 import/export descriptor wire
// layout. Values reuse the extern-binding numbering deliberately —
// both discriminate over the same four core-Wasm extern kinds.
// -----------------------------------------------------------------------------

/// Extern-type kind: function.
pub const HOST_ETK_FUNC: u32 = 1;
/// Extern-type kind: memory.
pub const HOST_ETK_MEMORY: u32 = 2;
/// Extern-type kind: table.
pub const HOST_ETK_TABLE: u32 = 3;
/// Extern-type kind: global.
pub const HOST_ETK_GLOBAL: u32 = 4;

// -----------------------------------------------------------------------------
// Wasm32 wrapper surface.
//
// Each `pub unsafe fn host_*` below preserves the pre-Phase-2A raw
// C-ABI signature so `crate::host_engine` and `crate::exports` continue
// to speak the wire they've always spoken. Under the hood every call
// dispatches into the wit-bindgen-generated
// `wasmos:host/transport@0.1.0` free functions.
// -----------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
mod wasm32_wrappers {
    #![allow(clippy::cast_possible_truncation, clippy::missing_safety_doc)]

    use super::{
        HOST_ERR_IO, HOST_ERR_TRAP, HOST_OK,
    };
    use crate::allocator::dispatch_alloc;
    use crate::wit_bindings::wasmos::host::transport as t;

    // ---- error-slot writer (mirrors exports::write_err) -----------

    /// Write the WIT `error` record into a caller-supplied 16-byte
    /// scratch slot laid out as
    /// `u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag`.
    ///
    /// Silently no-ops if `out_err_ptr == 0` — callers that pass a
    /// null slot have opted out of diagnostics.
    fn write_err_slot(out_err_ptr: u32, err: &t::Error) {
        if out_err_ptr == 0 {
            return;
        }
        let (payload_ptr, payload_len) = if err.message.is_empty() {
            (0u32, 0u32)
        } else {
            let bytes = err.message.as_bytes();
            // SAFETY: dispatch_alloc with 1-byte alignment; the host
            // will free via `wasmcm_free(payload_ptr, payload_len)`
            // once it has consumed the message.
            let ptr = unsafe { dispatch_alloc(bytes.len(), 1) };
            if ptr.is_null() {
                (0u32, 0u32)
            } else {
                // SAFETY: buffer just allocated at `bytes.len()`.
                unsafe {
                    core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                }
                (ptr as u32, bytes.len() as u32)
            }
        };
        // SAFETY: caller warrants a 16-byte writable region.
        unsafe {
            let slot = out_err_ptr as *mut u8;
            core::ptr::write_unaligned(slot.cast::<u32>(), err.tag);
            core::ptr::write_unaligned(slot.add(4).cast::<u32>(), payload_len);
            core::ptr::write_unaligned(slot.add(8).cast::<u32>(), payload_ptr);
            core::ptr::write_unaligned(slot.add(12).cast::<u32>(), err.trap_subtag);
        }
    }

    /// Write a synthesised host-side error into the slot. Used by the
    /// wrappers when dispatch scratch is exhausted mid-marshal.
    fn write_local_err(out_err_ptr: u32, tag: u32, msg: &str) {
        write_err_slot(
            out_err_ptr,
            &t::Error {
                tag,
                message: alloc::string::String::from(msg),
                trap_subtag: 0,
            },
        );
    }

    // -----------------------------------------------------------------
    // Byte-slice / string reconstitution helpers.
    // -----------------------------------------------------------------

    unsafe fn as_slice(ptr: u32, len: u32) -> &'static [u8] {
        if len == 0 {
            return &[];
        }
        core::slice::from_raw_parts(ptr as *const u8, len as usize)
    }

    unsafe fn as_str(ptr: u32, len: u32) -> &'static str {
        core::str::from_utf8_unchecked(as_slice(ptr, len))
    }

    // -----------------------------------------------------------------
    // Capabilities / modules.
    // -----------------------------------------------------------------

    pub unsafe fn host_engine_capabilities() -> u64 {
        t::host_engine_capabilities()
    }

    pub unsafe fn host_compile(bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32) -> u64 {
        match t::host_compile(as_slice(bytes_ptr, bytes_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    // -----------------------------------------------------------------
    // Instances.
    // -----------------------------------------------------------------

    pub unsafe fn host_instantiate(
        module_handle: u64,
        _imports_frame_ptr: u32,
        _imports_frame_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        // Fast path: caller passed (0, 0) since imports are empty.
        match t::host_instantiate(module_handle) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_instantiate_with_imports(
        module_handle: u64,
        imports_frame_ptr: u32,
        imports_frame_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_instantiate_with_imports(
            module_handle,
            as_slice(imports_frame_ptr, imports_frame_len),
        ) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_instance_export_func(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_instance_export_func(instance_handle, as_str(name_ptr, name_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_instance_export_memory(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_instance_export_memory(instance_handle, as_str(name_ptr, name_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_instance_export_table(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_instance_export_table(instance_handle, as_str(name_ptr, name_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_instance_export_global(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_instance_export_global(instance_handle, as_str(name_ptr, name_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    // -----------------------------------------------------------------
    // Functions.
    // -----------------------------------------------------------------

    /// The write-if-fits probe/write contract collapses onto a single
    /// wit-bindgen call that returns the encoded bytes. Callers that
    /// probe (out_cap=0) get the length back; a real call copies as
    /// long as `out_cap >= needed`.
    pub unsafe fn host_func_type_of(func_handle: u64, out_ptr: u32, out_cap: u32) -> u32 {
        let bytes = t::host_func_type_of(func_handle);
        let needed = bytes.len() as u32;
        if needed == 0 {
            return 0;
        }
        if out_ptr != 0 && out_cap >= needed {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, bytes.len());
        }
        needed
    }

    pub unsafe fn host_func_type_size(func_handle: u64) -> u32 {
        t::host_func_type_size(func_handle)
    }

    pub unsafe fn host_call(
        func_handle: u64,
        args_frame_ptr: u32,
        args_frame_len: u32,
        out_result_ptr_ptr: u32,
        out_result_len_ptr: u32,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_call(func_handle, as_slice(args_frame_ptr, args_frame_len)) {
            Ok(bytes) => {
                let len = bytes.len();
                if len == 0 {
                    core::ptr::write_unaligned(out_result_ptr_ptr as *mut u32, 0);
                    core::ptr::write_unaligned(out_result_len_ptr as *mut u32, 0);
                    return 0;
                }
                let dest = dispatch_alloc(len, 4);
                if dest.is_null() {
                    write_local_err(out_err_ptr, HOST_ERR_IO, "dispatch scratch exhausted encoding host_call result");
                    return 0;
                }
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), dest, len);
                core::ptr::write_unaligned(out_result_ptr_ptr as *mut u32, dest as u32);
                core::ptr::write_unaligned(out_result_len_ptr as *mut u32, len as u32);
                0
            }
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                core::ptr::write_unaligned(out_result_ptr_ptr as *mut u32, 0);
                core::ptr::write_unaligned(out_result_len_ptr as *mut u32, 0);
                0
            }
        }
    }

    pub unsafe fn host_create_host_func(
        callback_id: u64,
        ty_ptr: u32,
        ty_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_create_host_func(callback_id, as_slice(ty_ptr, ty_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    /// Suspending-callback mint. Wall-27b two-tier dispatch — see
    /// `wit/wasmos-host/transport.wit` for the interface contract.
    /// Callable from wasm-cm's `_async` trampoline synthesiser (and any
    /// other suspending-body mint) so the host can route dispatches
    /// through a suspender-carrying entry on JSPI-capable hosts.
    ///
    /// Hosts without a native suspend mechanism satisfy this identically
    /// to `host_create_host_func` — the promising wrap is a no-op there.
    pub unsafe fn host_create_host_func_suspending(
        callback_id: u64,
        ty_ptr: u32,
        ty_len: u32,
        out_err_ptr: u32,
    ) -> u64 {
        match t::host_create_host_func_suspending(callback_id, as_slice(ty_ptr, ty_len)) {
            Ok(h) => h,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    // -----------------------------------------------------------------
    // Memory.
    // -----------------------------------------------------------------

    /// Encoded layout (24 bytes, matches host_engine's decoder):
    /// `u64 min | u64 max | u8 has_max | u8 shared | u8 is64 | 5 pad`.
    pub unsafe fn host_memory_type_of(memory_handle: u64, out_ptr: u32) {
        let bytes = t::host_memory_type_of(memory_handle);
        if out_ptr == 0 || bytes.is_empty() {
            return;
        }
        let n = core::cmp::min(bytes.len(), 24);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, n);
    }

    pub unsafe fn host_memory_size_pages(memory_handle: u64) -> u64 {
        t::host_memory_size_pages(memory_handle)
    }

    pub unsafe fn host_memory_grow(memory_handle: u64, delta_pages: u64, out_err_ptr: u32) -> u64 {
        match t::host_memory_grow(memory_handle, delta_pages) {
            Ok(v) => v,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_memory_read(
        memory_handle: u64,
        offset: u64,
        length: u64,
        dest_ptr: u32,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_memory_read(memory_handle, offset, length) {
            Ok(bytes) => {
                if dest_ptr != 0 && !bytes.is_empty() {
                    core::ptr::copy_nonoverlapping(bytes.as_ptr(), dest_ptr as *mut u8, bytes.len());
                }
                0
            }
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_memory_write(
        memory_handle: u64,
        offset: u64,
        src_ptr: u32,
        length: u64,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_memory_write(memory_handle, offset, as_slice(src_ptr, length as u32)) {
            Ok(()) => 0,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    macro_rules! mem_read_scalar {
        ($name:ident, $ret:ty, $wit:ident) => {
            pub unsafe fn $name(memory_handle: u64, offset: u64, out_err_ptr: u32) -> $ret {
                match t::$wit(memory_handle, offset) {
                    Ok(v) => v as $ret,
                    Err(e) => {
                        write_err_slot(out_err_ptr, &e);
                        <$ret as core::default::Default>::default()
                    }
                }
            }
        };
    }
    mem_read_scalar!(host_memory_read_u8, u32, host_memory_read_u8);
    mem_read_scalar!(host_memory_read_u16, u32, host_memory_read_u16);
    mem_read_scalar!(host_memory_read_u32, u32, host_memory_read_u32);
    mem_read_scalar!(host_memory_read_u64, u64, host_memory_read_u64);
    mem_read_scalar!(host_memory_read_f32, f32, host_memory_read_f32);
    mem_read_scalar!(host_memory_read_f64, f64, host_memory_read_f64);

    macro_rules! mem_write_scalar {
        ($name:ident, $ty:ty, $wit:ident) => {
            pub unsafe fn $name(memory_handle: u64, offset: u64, v: $ty, out_err_ptr: u32) -> u32 {
                match t::$wit(memory_handle, offset, v) {
                    Ok(()) => 0,
                    Err(e) => {
                        write_err_slot(out_err_ptr, &e);
                        0
                    }
                }
            }
        };
    }
    mem_write_scalar!(host_memory_write_u8, u32, host_memory_write_u8);
    mem_write_scalar!(host_memory_write_u16, u32, host_memory_write_u16);
    mem_write_scalar!(host_memory_write_u32, u32, host_memory_write_u32);
    mem_write_scalar!(host_memory_write_u64, u64, host_memory_write_u64);
    mem_write_scalar!(host_memory_write_f32, f32, host_memory_write_f32);
    mem_write_scalar!(host_memory_write_f64, f64, host_memory_write_f64);

    // -----------------------------------------------------------------
    // Tables.
    // -----------------------------------------------------------------

    /// Encoded layout (12 bytes, matches host_engine's decoder):
    /// `u8 element | u8 has_max | 2 pad | u32 min | u32 max`.
    pub unsafe fn host_table_type_of(table_handle: u64, out_ptr: u32) {
        let bytes = t::host_table_type_of(table_handle);
        if out_ptr == 0 || bytes.is_empty() {
            return;
        }
        let n = core::cmp::min(bytes.len(), 12);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, n);
    }

    pub unsafe fn host_table_size(table_handle: u64) -> u32 {
        t::host_table_size(table_handle)
    }

    pub unsafe fn host_table_grow(
        table_handle: u64,
        delta: u32,
        init_tag: u32,
        init_payload_lo: u64,
        init_payload_hi: u64,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_table_grow(table_handle, delta, init_tag, init_payload_lo, init_payload_hi) {
            Ok(v) => v,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    /// Value-frame entry layout (24 bytes, matches host_engine's decoder):
    /// `u32 tag | u32 pad | u64 lo | u64 hi`.
    pub unsafe fn host_table_get(
        table_handle: u64,
        index: u32,
        out_val_ptr: u32,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_table_get(table_handle, index) {
            Ok(bytes) => {
                if out_val_ptr != 0 && !bytes.is_empty() {
                    let n = core::cmp::min(bytes.len(), 24);
                    core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_val_ptr as *mut u8, n);
                }
                0
            }
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    pub unsafe fn host_table_set(
        table_handle: u64,
        index: u32,
        val_tag: u32,
        val_payload_lo: u64,
        val_payload_hi: u64,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_table_set(table_handle, index, val_tag, val_payload_lo, val_payload_hi) {
            Ok(()) => 0,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    // -----------------------------------------------------------------
    // Globals.
    // -----------------------------------------------------------------

    pub unsafe fn host_global_type_of(global_handle: u64) -> u64 {
        t::host_global_type_of(global_handle)
    }

    /// Value-frame entry layout (24 bytes, matches host_engine's decoder).
    pub unsafe fn host_global_get(global_handle: u64, out_val_ptr: u32) {
        let bytes = t::host_global_get(global_handle);
        if out_val_ptr == 0 || bytes.is_empty() {
            return;
        }
        let n = core::cmp::min(bytes.len(), 24);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_val_ptr as *mut u8, n);
    }

    pub unsafe fn host_global_set(
        global_handle: u64,
        val_tag: u32,
        val_payload_lo: u64,
        val_payload_hi: u64,
        out_err_ptr: u32,
    ) -> u32 {
        match t::host_global_set(global_handle, val_tag, val_payload_lo, val_payload_hi) {
            Ok(()) => 0,
            Err(e) => {
                write_err_slot(out_err_ptr, &e);
                0
            }
        }
    }

    // -----------------------------------------------------------------
    // Resource release.
    // -----------------------------------------------------------------

    macro_rules! release_fn {
        ($name:ident, $wit:ident) => {
            pub unsafe fn $name(handle: u64, out_err_ptr: u32) -> u32 {
                match t::$wit(handle) {
                    Ok(()) => 0,
                    Err(e) => {
                        write_err_slot(out_err_ptr, &e);
                        0
                    }
                }
            }
        };
    }
    release_fn!(host_release_module, host_release_module);
    release_fn!(host_release_instance, host_release_instance);
    release_fn!(host_release_func, host_release_func);
    release_fn!(host_release_memory, host_release_memory);
    release_fn!(host_release_table, host_release_table);
    release_fn!(host_release_global, host_release_global);

    // -----------------------------------------------------------------
    // Module introspection.
    // -----------------------------------------------------------------

    pub unsafe fn host_module_imports_count(module_handle: u64) -> u32 {
        t::host_module_imports_count(module_handle)
    }

    pub unsafe fn host_module_exports_count(module_handle: u64) -> u32 {
        t::host_module_exports_count(module_handle)
    }

    pub unsafe fn host_module_import_at(
        module_handle: u64,
        index: u32,
        out_ptr: u32,
        out_cap: u32,
    ) -> u32 {
        let bytes = t::host_module_import_at(module_handle, index);
        let needed = bytes.len() as u32;
        if needed == 0 {
            return 0;
        }
        if out_ptr != 0 && out_cap >= needed {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, bytes.len());
        }
        needed
    }

    pub unsafe fn host_module_export_at(
        module_handle: u64,
        index: u32,
        out_ptr: u32,
        out_cap: u32,
    ) -> u32 {
        let bytes = t::host_module_export_at(module_handle, index);
        let needed = bytes.len() as u32;
        if needed == 0 {
            return 0;
        }
        if out_ptr != 0 && out_cap >= needed {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, bytes.len());
        }
        needed
    }

    // -----------------------------------------------------------------
    // Retired: `wasmcm_host_call` (transport.wit ADR-010 Phase 2A).
    //
    // The inverse-direction callback dispatch that used to travel over
    // the `env.wasmcm_host_call` extern (and then through
    // `wasmos:host/transport.wasmcm-host-call`) now routes through the
    // CM-native `wasmos:host/embedder-callbacks.host-call` — already
    // declared with `list<u8>` args and `result<list<u8>, string>`
    // return, already implemented by every embedder. This wrapper
    // preserves the pre-Phase-2A wire so `crate::exports::host_callback_dispatch`
    // continues to speak the shape it always spoke while the
    // underlying transport moves to the CM-native surface.
    // -----------------------------------------------------------------

    pub unsafe fn wasmcm_host_call(
        provider_handle: u32,
        func_idx: u32,
        args_frame_ptr: u32,
        args_frame_len: u32,
        out_results_ptr: u32,
        out_results_len_ptr: u32,
        out_err_ptr: u32,
    ) -> u32 {
        let args = as_slice(args_frame_ptr, args_frame_len);
        match crate::wit_bindings::wasmos::host::embedder_callbacks::host_call(
            provider_handle,
            func_idx,
            args,
        ) {
            Ok(bytes) => {
                // Wall-27c fix: explicitly write HOST_OK to the err
                // slot on the success path. Callers zero it before the
                // call but under JSPI the scratch region can be
                // clobbered between the zero and the read (observed
                // tag=0x6F5F2074 garbage). Writing HOST_OK explicitly
                // makes the success wire self-describing regardless
                // of what happens to the slot's underlying bytes
                // during the extern call.
                if out_err_ptr != 0 {
                    core::ptr::write_unaligned(out_err_ptr as *mut u32, HOST_OK);
                }
                let len = bytes.len();
                if len == 0 {
                    core::ptr::write_unaligned(out_results_ptr as *mut u32, 0);
                    core::ptr::write_unaligned(out_results_len_ptr as *mut u32, 0);
                    return 0;
                }
                let dest = dispatch_alloc(len, 4);
                if dest.is_null() {
                    write_local_err(
                        out_err_ptr,
                        HOST_ERR_IO,
                        "dispatch scratch exhausted encoding host-callback result",
                    );
                    return 0;
                }
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), dest, len);
                core::ptr::write_unaligned(out_results_ptr as *mut u32, dest as u32);
                core::ptr::write_unaligned(out_results_len_ptr as *mut u32, len as u32);
                0
            }
            Err(msg) => {
                write_local_err(out_err_ptr, HOST_ERR_IO, &msg);
                core::ptr::write_unaligned(out_results_ptr as *mut u32, 0);
                core::ptr::write_unaligned(out_results_len_ptr as *mut u32, 0);
                0
            }
        }
    }

    // Silence dead-code warnings on constants used only by wrappers
    // whose failure paths are reachable in principle but rare.
    #[allow(dead_code)]
    const _: u32 = HOST_ERR_TRAP;
    #[allow(dead_code)]
    const _: u32 = HOST_OK;

    // -----------------------------------------------------------------
    // ADR-017 TRAMPOLINE-INLINE fast-path seam (Option C).
    //
    // Direct `env.wasmcm_host_call_v2` extern with the same 7-arg
    // C-ABI shape as the pre-Phase-2A `wasmcm_host_call`. Behind the
    // `trampoline-inline` feature so the extern is only linked when
    // an adopting embedder (JS via wit-js-bindgen loader) binds it.
    // See `docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`.
    //
    // Wire (identical to the retired `wasmcm_host_call`):
    //   provider_handle:      u32
    //   func_idx:             u32
    //   args_frame_ptr:       u32   (guest linear-memory pointer)
    //   args_frame_len:       u32
    //   out_results_ptr:      u32   (guest ptr to u32 out-slot; host writes buf ptr)
    //   out_results_len_ptr:  u32   (guest ptr to u32 out-slot; host writes buf len)
    //   out_err_ptr:          u32   (guest ptr to 16-byte err slot; HOST_OK on success)
    // -> u32                          (reserved; always 0 today)
    #[cfg(feature = "trampoline-inline")]
    #[link(wasm_import_module = "env")]
    unsafe extern "C" {
        pub fn wasmcm_host_call_v2(
            provider_handle: u32,
            func_idx: u32,
            args_frame_ptr: u32,
            args_frame_len: u32,
            out_results_ptr: u32,
            out_results_len_ptr: u32,
            out_err_ptr: u32,
        ) -> u32;
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm32_wrappers::*;

// -----------------------------------------------------------------------------
// Non-wasm32 stubs.
//
// A `cargo check`/test build for the host machine still needs symbols
// with the same signatures so the crate compiles for `cargo test`
// (workspace-wide) and for the `#[cfg(test)]` unit tests in
// `host_engine`. On non-wasm targets these panic — the crate only makes
// sense when linked into a wasm module.
// -----------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod host_stubs {
    #![allow(missing_docs, clippy::missing_safety_doc)]
    // Non-wasm32 host build: we only need the symbols to name-resolve
    // for downstream `use host_imports::host_*` calls.
    macro_rules! stub {
        ( $( fn $name:ident ( $( $arg:ident : $ty:ty ),* $(,)? ) -> $ret:ty );* $(;)? ) => {
            $(
                pub unsafe fn $name($( $arg : $ty ),*) -> $ret {
                    let _ = ( $( $arg, )* );
                    unimplemented!(concat!("host stub `", stringify!($name), "` invoked outside wasm32"))
                }
            )*
        };
    }

    stub! {
        fn host_engine_capabilities() -> u64;
        fn host_compile(bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32) -> u64;
        fn host_instantiate(module_handle: u64, imports_frame_ptr: u32, imports_frame_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_func(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_memory(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_table(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_global(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_func_type_of(func_handle: u64, out_ptr: u32, out_cap: u32) -> u32;
        fn host_func_type_size(func_handle: u64) -> u32;
        fn host_call(func_handle: u64, args_frame_ptr: u32, args_frame_len: u32, out_result_ptr_ptr: u32, out_result_len_ptr: u32, out_err_ptr: u32) -> u32;
        fn host_memory_type_of(memory_handle: u64, out_ptr: u32) -> ();
        fn host_memory_size_pages(memory_handle: u64) -> u64;
        fn host_memory_grow(memory_handle: u64, delta_pages: u64, out_err_ptr: u32) -> u64;
        fn host_memory_read(memory_handle: u64, offset: u64, length: u64, dest_ptr: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write(memory_handle: u64, offset: u64, src_ptr: u32, length: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u8(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u16(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u32(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u64(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u64;
        fn host_memory_read_f32(memory_handle: u64, offset: u64, out_err_ptr: u32) -> f32;
        fn host_memory_read_f64(memory_handle: u64, offset: u64, out_err_ptr: u32) -> f64;
        fn host_memory_write_u8(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write_u16(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write_u32(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write_u64(memory_handle: u64, offset: u64, v: u64, out_err_ptr: u32) -> u32;
        fn host_memory_write_f32(memory_handle: u64, offset: u64, v: f32, out_err_ptr: u32) -> u32;
        fn host_memory_write_f64(memory_handle: u64, offset: u64, v: f64, out_err_ptr: u32) -> u32;
        fn host_table_type_of(table_handle: u64, out_ptr: u32) -> ();
        fn host_table_size(table_handle: u64) -> u32;
        fn host_table_grow(table_handle: u64, delta: u32, init_tag: u32, init_payload_lo: u64, init_payload_hi: u64, out_err_ptr: u32) -> u32;
        fn host_table_get(table_handle: u64, index: u32, out_val_ptr: u32, out_err_ptr: u32) -> u32;
        fn host_table_set(table_handle: u64, index: u32, val_tag: u32, val_payload_lo: u64, val_payload_hi: u64, out_err_ptr: u32) -> u32;
        fn host_global_type_of(global_handle: u64) -> u64;
        fn host_global_get(global_handle: u64, out_val_ptr: u32) -> ();
        fn host_global_set(global_handle: u64, val_tag: u32, val_payload_lo: u64, val_payload_hi: u64, out_err_ptr: u32) -> u32;
        fn host_release_module(module_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_instance(instance_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_func(func_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_memory(memory_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_table(table_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_global(global_handle: u64, out_err_ptr: u32) -> u32;
        fn host_module_imports_count(module_handle: u64) -> u32;
        fn host_module_exports_count(module_handle: u64) -> u32;
        fn host_module_import_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32;
        fn host_module_export_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32;
        fn wasmcm_host_call(
            provider_handle: u32,
            func_idx: u32,
            args_frame_ptr: u32,
            args_frame_len: u32,
            out_results_ptr: u32,
            out_results_len_ptr: u32,
            out_err_ptr: u32,
        ) -> u32;
        // ADR-017 TRAMPOLINE-INLINE fast-path seam. Kept name-visible
        // off-wasm32 regardless of the `trampoline-inline` feature so
        // the exports.rs fast-path body always compiles under
        // `cargo check` / native `cargo test`.
        fn wasmcm_host_call_v2(
            provider_handle: u32,
            func_idx: u32,
            args_frame_ptr: u32,
            args_frame_len: u32,
            out_results_ptr: u32,
            out_results_len_ptr: u32,
            out_err_ptr: u32,
        ) -> u32;
        fn host_create_host_func(
            callback_id: u64,
            ty_ptr: u32,
            ty_len: u32,
            out_err_ptr: u32,
        ) -> u64;
        fn host_create_host_func_suspending(
            callback_id: u64,
            ty_ptr: u32,
            ty_len: u32,
            out_err_ptr: u32,
        ) -> u64;
        fn host_instantiate_with_imports(
            module_handle: u64,
            imports_frame_ptr: u32,
            imports_frame_len: u32,
            out_err_ptr: u32,
        ) -> u64;
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use host_stubs::*;
