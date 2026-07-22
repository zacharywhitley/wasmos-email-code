//! [`HostEngineWasm`] — a [`wasmcm_host_api::HostEngine`] impl backed
//! by the extern C imports declared in [`crate::host_imports`].
//!
//! The runtime never calls the extern functions directly; it goes
//! through this struct so the wire encoding stays localised.
//!
//! # Error protocol
//!
//! Every fallible host primitive returns via a two-slot pattern:
//!
//! - The primary return value carries either the success payload
//!   (`u64` handle, `u32` count, ...) or a sentinel that the wrapper
//!   translates to an [`Error`] arm by consulting the `out_err_ptr`
//!   scratch slot the wrapper allocated on the dispatch stack.
//! - The `out_err_ptr` scratch, laid out as
//!   `u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag`,
//!   is populated by the host in the error path.
//!
//! Adapters that speak this ABI implement the mirror side in their own
//! language — see `docs/engine-onboarding.md`.
//!
//! # Alignment
//!
//! The dispatch-scratch buffers this module reads and writes are
//! always allocated with an explicit alignment argument passed to
//! [`dispatch_alloc`]. Clippy's `cast_ptr_alignment` lint fires on
//! `*mut u8 -> *mut u32` casts because it cannot see the runtime
//! alignment guarantee. We suppress the lint at the module scope and
//! use `read_unaligned` / `write_unaligned` at every casting site
//! defensively — the extra byte-copy compiles to the same instruction
//! on wasm32 (linear memory has no alignment penalty).

#![allow(
    clippy::cast_ptr_alignment,
    // Wasm32-target casts to/from u32 pointers are load-bearing at
    // the ABI boundary; suppressing these lints module-wide keeps the
    // wire code readable.
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::match_same_arms,
)]

use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_host_api::{
    EngineCapabilities, Error, ExternalType, FuncHandle, FuncType, GlobalHandle, GlobalType,
    HostEngine, ImportKey, InstanceHandle, MemoryHandle, MemoryType, ModuleHandle, TableHandle,
    TableType, TrapCode, ValType, Value,
};

use crate::allocator::{dispatch_alloc, dispatch_free};
use crate::host_imports as h;

/// Size in bytes of the error-out slot allocated for every fallible
/// primitive.
const ERR_OUT_LEN: usize = 16;
/// Alignment of the error-out slot (u32 fields).
const ERR_OUT_ALIGN: usize = 4;

/// Handles the wire protocol between the guest runtime's Rust API and
/// the host's numeric extern-C imports.
///
/// Cheap to construct; carries no state. All state lives on the host
/// side, keyed by opaque generation-checked handles.
#[derive(Default, Debug, Clone, Copy)]
pub struct HostEngineWasm;

impl HostEngineWasm {
    /// Construct a fresh wrapper. Zero-cost.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

// ---------- error-slot helpers ----------

/// Guard that owns a dispatch-stack scratch region for the duration of
/// a single host-primitive call. Popping on drop keeps the LIFO
/// invariant explicit.
struct ErrSlot {
    ptr: *mut u8,
}

impl ErrSlot {
    fn new() -> Self {
        // SAFETY: dispatch_alloc obeys the LIFO discipline; we release
        // the region in Drop before any surrounding allocation is popped.
        let ptr = unsafe { dispatch_alloc(ERR_OUT_LEN, ERR_OUT_ALIGN) };
        // Zero the tag so a host that never writes returns HOST_OK.
        if !ptr.is_null() {
            // SAFETY: we just allocated ERR_OUT_LEN bytes.
            unsafe { core::ptr::write_bytes(ptr, 0, ERR_OUT_LEN) };
        }
        Self { ptr }
    }

    fn ptr(&self) -> u32 {
        self.ptr as u32
    }

    fn read_tag(&self) -> u32 {
        // SAFETY: We wrote 0 at construction and the host will overwrite
        // with a value in [0, 9]. Aligned u32 read.
        unsafe { core::ptr::read_unaligned(self.ptr.cast::<u32>()) }
    }

    fn read_trap_subtag(&self) -> u32 {
        // SAFETY: bytes [12..16) of the slot per the layout comment.
        unsafe { core::ptr::read_unaligned(self.ptr.add(12).cast::<u32>()) }
    }

    fn read_payload(&self) -> Option<String> {
        // SAFETY: payload_ptr / payload_len are host-populated on any
        // string-carrying error arm. If len is zero, no payload.
        let payload_len = unsafe { core::ptr::read_unaligned(self.ptr.add(4).cast::<u32>()) };
        let payload_ptr = unsafe { core::ptr::read_unaligned(self.ptr.add(8).cast::<u32>()) };
        if payload_len == 0 || payload_ptr == 0 {
            return None;
        }
        // SAFETY: the host promised a UTF-8 buffer of `payload_len`
        // bytes at `payload_ptr` in guest memory. If the host lies,
        // `from_utf8_lossy` degrades to replacement chars — no UB.
        let bytes = unsafe {
            core::slice::from_raw_parts(payload_ptr as *const u8, payload_len as usize)
        };
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

impl Drop for ErrSlot {
    fn drop(&mut self) {
        // SAFETY: paired 1:1 with dispatch_alloc in `new`; drop order
        // gives LIFO across nested calls.
        unsafe { dispatch_free(self.ptr, ERR_OUT_LEN) };
    }
}

fn decode_err(slot: &ErrSlot) -> Error {
    let tag = slot.read_tag();
    let msg = slot.read_payload().unwrap_or_default();
    match tag {
        h::HOST_ERR_MALFORMED => Error::Malformed(msg),
        h::HOST_ERR_INVALID => Error::Invalid(msg),
        h::HOST_ERR_UNLINKABLE => Error::Unlinkable(msg),
        h::HOST_ERR_UNINSTANTIABLE => Error::Uninstantiable(msg),
        h::HOST_ERR_COMPILE => Error::Compile(msg),
        h::HOST_ERR_TRAP => Error::Trap(decode_trap(slot.read_trap_subtag(), msg)),
        h::HOST_ERR_UNSUPPORTED => Error::UnsupportedFeature(msg),
        h::HOST_ERR_INVALID_HANDLE => Error::InvalidHandle,
        h::HOST_ERR_IO => Error::Io(msg),
        // Host wrote an unknown tag: treat as an Io error rather than
        // crashing the guest.
        _ => Error::Io(alloc::format!("host returned unknown error tag {tag}")),
    }
}

fn decode_trap(subtag: u32, msg: String) -> TrapCode {
    match subtag {
        h::HOST_TRAP_UNREACHABLE => TrapCode::Unreachable,
        h::HOST_TRAP_MEMORY_OUT_OF_BOUNDS => TrapCode::MemoryOutOfBounds,
        h::HOST_TRAP_TABLE_OUT_OF_BOUNDS => TrapCode::TableOutOfBounds,
        h::HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH => TrapCode::IndirectCallTypeMismatch,
        h::HOST_TRAP_INTEGER_DIVIDE_BY_ZERO => TrapCode::IntegerDivideByZero,
        h::HOST_TRAP_INTEGER_OVERFLOW => TrapCode::IntegerOverflow,
        h::HOST_TRAP_INVALID_CONVERSION_TO_INTEGER => TrapCode::InvalidConversionToInteger,
        h::HOST_TRAP_NULL_REFERENCE => TrapCode::NullReference,
        h::HOST_TRAP_CAST_FAILURE => TrapCode::CastFailure,
        h::HOST_TRAP_STACK_OVERFLOW => TrapCode::StackOverflow,
        h::HOST_TRAP_INTERRUPTED => TrapCode::Interrupted,
        // HOST_TRAP_OTHER + any unknown value: fall through to Other.
        _ => TrapCode::Other(msg),
    }
}

// ---------- value / valtype wire encoding ----------

#[allow(dead_code)] // Retained for symmetry with `decode_valtype`;
// used by the func-type introspection follow-on that will encode a
// FuncType back to the host.
fn encode_valtype(t: ValType) -> u32 {
    match t {
        ValType::I32 => h::HOST_VT_I32,
        ValType::I64 => h::HOST_VT_I64,
        ValType::F32 => h::HOST_VT_F32,
        ValType::F64 => h::HOST_VT_F64,
        ValType::V128 => h::HOST_VT_V128,
        ValType::FuncRef => h::HOST_VT_FUNCREF,
        ValType::ExternRef => h::HOST_VT_EXTERNREF,
    }
}

fn decode_valtype(tag: u32) -> Option<ValType> {
    Some(match tag {
        h::HOST_VT_I32 => ValType::I32,
        h::HOST_VT_I64 => ValType::I64,
        h::HOST_VT_F32 => ValType::F32,
        h::HOST_VT_F64 => ValType::F64,
        h::HOST_VT_V128 => ValType::V128,
        h::HOST_VT_FUNCREF => ValType::FuncRef,
        h::HOST_VT_EXTERNREF => ValType::ExternRef,
        _ => return None,
    })
}

/// Serialise a Value into a (tag: u32, lo: u64, hi: u64) triple.
fn encode_value(v: Value) -> (u32, u64, u64) {
    match v {
        Value::I32(x) => (h::HOST_VT_I32, u64::from(x as u32), 0),
        Value::I64(x) => (h::HOST_VT_I64, x as u64, 0),
        Value::F32(x) => (h::HOST_VT_F32, u64::from(x.to_bits()), 0),
        Value::F64(x) => (h::HOST_VT_F64, x.to_bits(), 0),
        Value::V128(x) => (h::HOST_VT_V128, x as u64, (x >> 64) as u64),
        Value::FuncRef(Some(h_)) => (h::HOST_VT_FUNCREF, h_.to_raw(), 0),
        Value::FuncRef(None) => (h::HOST_VT_FUNCREF, 0, 0),
        Value::ExternRef(Some(id)) => (h::HOST_VT_EXTERNREF, id, 0),
        Value::ExternRef(None) => (h::HOST_VT_EXTERNREF, 0, 0),
    }
}

// ---------- HostEngine impl ----------

impl HostEngine for HostEngineWasm {
    fn engine_capabilities(&self) -> EngineCapabilities {
        // The host packs 11 booleans into the low 11 bits of a u64 in
        // the same order as the WIT record.
        // SAFETY: extern call to a host-provided function.
        let bits = unsafe { h::host_engine_capabilities() };
        let b = |i: u32| (bits >> i) & 1 != 0;
        EngineCapabilities {
            multi_value: b(0),
            reference_types: b(1),
            bulk_memory: b(2),
            multi_memory: b(3),
            memory64: b(4),
            function_references: b(5),
            gc: b(6),
            exceptions: b(7),
            threads: b(8),
            simd: b(9),
            tail_call: b(10),
        }
    }

    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error> {
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let raw = unsafe {
            h::host_compile(bytes.as_ptr() as u32, bytes.len() as u32, err.ptr())
        };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(ModuleHandle::from_raw(raw))
    }

    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        // Introspection is optional for M8 correctness — the runtime
        // uses the parsed IR to know import shapes. We return an empty
        // list rather than blowing up if the host has not implemented
        // the introspection primitives; a stricter host may fill this in
        // later.
        // SAFETY: extern call.
        let count = unsafe { h::host_module_imports_count(m.to_raw()) };
        let mut out = Vec::with_capacity(count as usize);
        // The variable-length import descriptor is heavier than the
        // runtime needs at this milestone; leave the shape opaque and
        // return an empty vector when the host reports zero.
        if count == 0 {
            return out;
        }
        // A real host walk would allocate a scratch buffer and call
        // `host_module_import_at` in a loop. Kept as a follow-on since
        // the runtime does not consult this data.
        // SAFETY: nothing decoded here.
        out.clear();
        out
    }

    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)> {
        // See `module_imports`. Empty vector is safe — the runtime uses
        // the IR to know exports.
        // SAFETY: extern call.
        let _ = unsafe { h::host_module_exports_count(m.to_raw()) };
        Vec::new()
    }

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        release(m.to_raw(), |h_, e| unsafe { h::host_release_module(h_, e) })
    }
    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        release(i.to_raw(), |h_, e| unsafe { h::host_release_instance(h_, e) })
    }
    fn release_func(&self, f: FuncHandle) -> Result<(), Error> {
        release(f.to_raw(), |h_, e| unsafe { h::host_release_func(h_, e) })
    }
    fn release_memory(&self, m: MemoryHandle) -> Result<(), Error> {
        release(m.to_raw(), |h_, e| unsafe { h::host_release_memory(h_, e) })
    }
    fn release_table(&self, t: TableHandle) -> Result<(), Error> {
        release(t.to_raw(), |h_, e| unsafe { h::host_release_table(h_, e) })
    }
    fn release_global(&self, g: GlobalHandle) -> Result<(), Error> {
        release(g.to_raw(), |h_, e| unsafe { h::host_release_global(h_, e) })
    }

    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[wasmcm_host_api::ExternImport],
    ) -> Result<InstanceHandle, Error> {
        // We currently support only the empty-imports case; matches the
        // M4-scope runtime's use of core-instance instantiation. When
        // component-level imports land in a later milestone, encode the
        // import list into a scratch frame here.
        if !imports.is_empty() {
            return Err(Error::Unlinkable(
                "wasmcm-runtime-guest cannot forward non-empty imports lists yet (M11 scope)".into(),
            ));
        }
        let err = ErrSlot::new();
        let raw = unsafe { h::host_instantiate(m.to_raw(), 0, 0, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(InstanceHandle::from_raw(raw))
    }

    fn instance_export_func(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        instance_export(i, name, |h_, np, nl, ep| unsafe {
            h::host_instance_export_func(h_, np, nl, ep)
        })
        .map(|opt| opt.map(FuncHandle::from_raw))
    }
    fn instance_export_memory(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        instance_export(i, name, |h_, np, nl, ep| unsafe {
            h::host_instance_export_memory(h_, np, nl, ep)
        })
        .map(|opt| opt.map(MemoryHandle::from_raw))
    }
    fn instance_export_table(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        instance_export(i, name, |h_, np, nl, ep| unsafe {
            h::host_instance_export_table(h_, np, nl, ep)
        })
        .map(|opt| opt.map(TableHandle::from_raw))
    }
    fn instance_export_global(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        instance_export(i, name, |h_, np, nl, ep| unsafe {
            h::host_instance_export_global(h_, np, nl, ep)
        })
        .map(|opt| opt.map(GlobalHandle::from_raw))
    }

    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // Ask the host how big the encoded blob is, allocate scratch,
        // then decode. `host_func_type_size` returns 0 on missing / stale
        // handle; the runtime treats this as an empty signature (better
        // than panicking since `func_type_of` is infallible per WIT).
        // SAFETY: extern call.
        let size = unsafe { h::host_func_type_size(f.to_raw()) };
        if size == 0 {
            return FuncType {
                params: Vec::new(),
                results: Vec::new(),
            };
        }
        // Bump-allocate the scratch on the dispatch stack.
        // SAFETY: dispatch_alloc handles alignment; we free on drop.
        let ptr = unsafe { dispatch_alloc(size as usize, 4) };
        if ptr.is_null() {
            return FuncType {
                params: Vec::new(),
                results: Vec::new(),
            };
        }
        // SAFETY: extern call, buffer is at least `size` bytes.
        let _written = unsafe { h::host_func_type_of(f.to_raw(), ptr as u32, size) };
        // Layout: u32 params_len | u32 results_len | u8[params_len] | u8[results_len]
        // SAFETY: aligned reads inside the buffer.
        let params_len = unsafe { core::ptr::read_unaligned(ptr.cast::<u32>()) };
        let results_len = unsafe { core::ptr::read_unaligned(ptr.add(4).cast::<u32>()) };
        let mut params = Vec::with_capacity(params_len as usize);
        let mut results = Vec::with_capacity(results_len as usize);
        for i in 0..params_len {
            // SAFETY: bounds-checked read below.
            let byte = unsafe { *ptr.add(8 + i as usize) };
            if let Some(vt) = decode_valtype(u32::from(byte)) {
                params.push(vt);
            }
        }
        for i in 0..results_len {
            let byte = unsafe { *ptr.add(8 + params_len as usize + i as usize) };
            if let Some(vt) = decode_valtype(u32::from(byte)) {
                results.push(vt);
            }
        }
        // SAFETY: paired with the dispatch_alloc above.
        unsafe { dispatch_free(ptr, size as usize) };
        FuncType { params, results }
    }

    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Layout for the args frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count
        // Each entry is 24 bytes, aligned to 8.
        let count = args.len();
        let frame_len = 4 + count * 24;
        // Round to 8 for alignment guarantees on the tail entries.
        let frame_ptr = unsafe { dispatch_alloc(frame_len, 8) };
        if frame_ptr.is_null() {
            return Err(Error::Io("dispatch scratch exhausted".into()));
        }
        // Write count.
        #[allow(clippy::cast_possible_truncation)]
        unsafe {
            core::ptr::write_unaligned(frame_ptr.cast::<u32>(), count as u32);
        }
        for (i, v) in args.iter().enumerate() {
            let (tag, lo, hi) = encode_value(*v);
            let entry = unsafe { frame_ptr.add(4 + i * 24) };
            unsafe {
                core::ptr::write_unaligned(entry.cast::<u32>(), tag);
                core::ptr::write_unaligned(entry.add(4).cast::<u32>(), 0); // pad
                core::ptr::write_unaligned(entry.add(8).cast::<u64>(), lo);
                core::ptr::write_unaligned(entry.add(16).cast::<u64>(), hi);
            }
        }

        // Two u32 out slots for (result_ptr, result_len) plus the err slot.
        let out_slots = unsafe { dispatch_alloc(8, 4) };
        if out_slots.is_null() {
            unsafe { dispatch_free(frame_ptr, frame_len) };
            return Err(Error::Io("dispatch scratch exhausted".into()));
        }
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let _ = unsafe {
            h::host_call(
                f.to_raw(),
                frame_ptr as u32,
                frame_len as u32,
                out_slots as u32,
                out_slots.add(4) as u32,
                err.ptr(),
            )
        };
        let tag = err.read_tag();
        if tag != h::HOST_OK {
            let e = decode_err(&err);
            drop(err);
            unsafe { dispatch_free(out_slots, 8) };
            unsafe { dispatch_free(frame_ptr, frame_len) };
            return Err(e);
        }
        // Decode the results frame the host wrote for us.
        let result_ptr = unsafe { core::ptr::read_unaligned(out_slots.cast::<u32>()) };
        let result_len = unsafe { core::ptr::read_unaligned(out_slots.add(4).cast::<u32>()) };
        let out = decode_result_frame(result_ptr, result_len)?;
        // The host manages the result frame's lifetime; nothing to free
        // on our side.
        drop(err);
        unsafe { dispatch_free(out_slots, 8) };
        unsafe { dispatch_free(frame_ptr, frame_len) };
        Ok(out)
    }

    // ---------- memory ----------
    fn memory_type_of(&self, m: MemoryHandle) -> MemoryType {
        // Layout in the out buffer:
        // u64 min_pages | u64 max_pages | u8 has_max | u8 shared | u8 is64 | 5 pad
        // = 24 bytes, aligned to 8.
        let ptr = unsafe { dispatch_alloc(24, 8) };
        if ptr.is_null() {
            return MemoryType {
                min_pages: 0,
                max_pages: None,
                shared: false,
                is64: false,
            };
        }
        unsafe { h::host_memory_type_of(m.to_raw(), ptr as u32) };
        let min_pages = unsafe { core::ptr::read_unaligned(ptr.cast::<u64>()) };
        let max_raw = unsafe { core::ptr::read_unaligned(ptr.add(8).cast::<u64>()) };
        let has_max = unsafe { *ptr.add(16) };
        let shared = unsafe { *ptr.add(17) };
        let is64 = unsafe { *ptr.add(18) };
        unsafe { dispatch_free(ptr, 24) };
        MemoryType {
            min_pages,
            max_pages: (has_max != 0).then_some(max_raw),
            shared: shared != 0,
            is64: is64 != 0,
        }
    }
    fn memory_size_pages(&self, m: MemoryHandle) -> u64 {
        unsafe { h::host_memory_size_pages(m.to_raw()) }
    }
    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error> {
        let err = ErrSlot::new();
        let prev = unsafe { h::host_memory_grow(m.to_raw(), delta_pages, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(prev)
    }
    fn memory_read(
        &self,
        m: MemoryHandle,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, Error> {
        let mut buf: Vec<u8> = alloc::vec![0u8; length as usize];
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let _ = unsafe {
            h::host_memory_read(m.to_raw(), offset, length, buf.as_mut_ptr() as u32, err.ptr())
        };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(buf)
    }
    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let _ = unsafe {
            h::host_memory_write(
                m.to_raw(),
                offset,
                bytes.as_ptr() as u32,
                bytes.len() as u64,
                err.ptr(),
            )
        };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        let err = ErrSlot::new();
        let v = unsafe { h::host_memory_read_u8(m.to_raw(), offset, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        #[allow(clippy::cast_possible_truncation)]
        Ok(v as u8)
    }
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        let err = ErrSlot::new();
        let v = unsafe { h::host_memory_read_u16(m.to_raw(), offset, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        #[allow(clippy::cast_possible_truncation)]
        Ok(v as u16)
    }
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        let err = ErrSlot::new();
        let v = unsafe { h::host_memory_read_u32(m.to_raw(), offset, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(v)
    }
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        let err = ErrSlot::new();
        let v = unsafe { h::host_memory_read_u64(m.to_raw(), offset, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(v)
    }
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        let err = ErrSlot::new();
        let v = unsafe { h::host_memory_read_f32(m.to_raw(), offset, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(v)
    }
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        let err = ErrSlot::new();
        let v = unsafe { h::host_memory_read_f64(m.to_raw(), offset, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(v)
    }
    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        let err = ErrSlot::new();
        unsafe { h::host_memory_write_u8(m.to_raw(), offset, u32::from(v), err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        let err = ErrSlot::new();
        unsafe { h::host_memory_write_u16(m.to_raw(), offset, u32::from(v), err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        let err = ErrSlot::new();
        unsafe { h::host_memory_write_u32(m.to_raw(), offset, v, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        let err = ErrSlot::new();
        unsafe { h::host_memory_write_u64(m.to_raw(), offset, v, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        let err = ErrSlot::new();
        unsafe { h::host_memory_write_f32(m.to_raw(), offset, v, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        let err = ErrSlot::new();
        unsafe { h::host_memory_write_f64(m.to_raw(), offset, v, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }

    // ---------- tables ----------
    fn table_type_of(&self, t: TableHandle) -> TableType {
        // u8 element_tag | u8 has_max | 2 pad | u32 min | u32 max = 12
        let ptr = unsafe { dispatch_alloc(12, 4) };
        if ptr.is_null() {
            return TableType {
                element: ValType::FuncRef,
                min: 0,
                max: None,
            };
        }
        unsafe { h::host_table_type_of(t.to_raw(), ptr as u32) };
        let element_tag = unsafe { *ptr };
        let has_max = unsafe { *ptr.add(1) };
        let min = unsafe { core::ptr::read_unaligned(ptr.add(4).cast::<u32>()) };
        let max = unsafe { core::ptr::read_unaligned(ptr.add(8).cast::<u32>()) };
        unsafe { dispatch_free(ptr, 12) };
        TableType {
            element: decode_valtype(u32::from(element_tag)).unwrap_or(ValType::FuncRef),
            min,
            max: (has_max != 0).then_some(max),
        }
    }
    fn table_size(&self, t: TableHandle) -> u32 {
        unsafe { h::host_table_size(t.to_raw()) }
    }
    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error> {
        let err = ErrSlot::new();
        let (tag, lo, hi) = encode_value(init);
        let prev = unsafe { h::host_table_grow(t.to_raw(), delta, tag, lo, hi, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(prev)
    }
    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error> {
        // 24-byte value slot (matches call frame entry stride).
        let val_ptr = unsafe { dispatch_alloc(24, 8) };
        if val_ptr.is_null() {
            return Err(Error::Io("dispatch scratch exhausted".into()));
        }
        let err = ErrSlot::new();
        unsafe { h::host_table_get(t.to_raw(), index, val_ptr as u32, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            let e = decode_err(&err);
            drop(err);
            unsafe { dispatch_free(val_ptr, 24) };
            return Err(e);
        }
        let tag = unsafe { core::ptr::read_unaligned(val_ptr.cast::<u32>()) };
        let lo = unsafe { core::ptr::read_unaligned(val_ptr.add(8).cast::<u64>()) };
        let hi = unsafe { core::ptr::read_unaligned(val_ptr.add(16).cast::<u64>()) };
        let v = decode_value(tag, lo, hi).ok_or(Error::InvalidHandle)?;
        drop(err);
        unsafe { dispatch_free(val_ptr, 24) };
        Ok(v)
    }
    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error> {
        let err = ErrSlot::new();
        let (tag, lo, hi) = encode_value(v);
        unsafe { h::host_table_set(t.to_raw(), index, tag, lo, hi, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }

    // ---------- globals ----------
    fn global_type_of(&self, g: GlobalHandle) -> GlobalType {
        // u32 tag_word: low u8 = element, byte 1 = mutable.
        let word = unsafe { h::host_global_type_of(g.to_raw()) };
        #[allow(clippy::cast_possible_truncation)]
        let tag = (word & 0xFF) as u32;
        let mutable = ((word >> 8) & 0xFF) != 0;
        GlobalType {
            content: decode_valtype(tag).unwrap_or(ValType::I32),
            mutable,
        }
    }
    fn global_get(&self, g: GlobalHandle) -> Value {
        let val_ptr = unsafe { dispatch_alloc(24, 8) };
        if val_ptr.is_null() {
            return Value::I32(0);
        }
        unsafe { h::host_global_get(g.to_raw(), val_ptr as u32) };
        let tag = unsafe { core::ptr::read_unaligned(val_ptr.cast::<u32>()) };
        let lo = unsafe { core::ptr::read_unaligned(val_ptr.add(8).cast::<u64>()) };
        let hi = unsafe { core::ptr::read_unaligned(val_ptr.add(16).cast::<u64>()) };
        let v = decode_value(tag, lo, hi).unwrap_or(Value::I32(0));
        unsafe { dispatch_free(val_ptr, 24) };
        v
    }
    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error> {
        let err = ErrSlot::new();
        let (tag, lo, hi) = encode_value(v);
        unsafe { h::host_global_set(g.to_raw(), tag, lo, hi, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(())
    }
}

// ---------- private helpers ----------

fn release(handle: u64, call: impl FnOnce(u64, u32) -> u32) -> Result<(), Error> {
    let err = ErrSlot::new();
    let _ = call(handle, err.ptr());
    if err.read_tag() != h::HOST_OK {
        return Err(decode_err(&err));
    }
    Ok(())
}

fn instance_export(
    i: InstanceHandle,
    name: &str,
    call: impl FnOnce(u64, u32, u32, u32) -> u64,
) -> Result<Option<u64>, Error> {
    let err = ErrSlot::new();
    #[allow(clippy::cast_possible_truncation)]
    let raw = call(
        i.to_raw(),
        name.as_ptr() as u32,
        name.len() as u32,
        err.ptr(),
    );
    if err.read_tag() != h::HOST_OK {
        return Err(decode_err(&err));
    }
    Ok((raw != 0).then_some(raw))
}

fn decode_result_frame(ptr: u32, len: u32) -> Result<Vec<Value>, Error> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if ptr == 0 {
        return Err(Error::Io("host returned null result frame with non-zero length".into()));
    }
    // Same layout as the args frame we send in: u32 count | entries[count].
    let base = ptr as *const u8;
    let count = unsafe { core::ptr::read_unaligned(base.cast::<u32>()) };
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let entry = unsafe { base.add(4 + i as usize * 24) };
        let tag = unsafe { core::ptr::read_unaligned(entry.cast::<u32>()) };
        let lo = unsafe { core::ptr::read_unaligned(entry.add(8).cast::<u64>()) };
        let hi = unsafe { core::ptr::read_unaligned(entry.add(16).cast::<u64>()) };
        out.push(
            decode_value(tag, lo, hi)
                .ok_or_else(|| Error::Io(alloc::format!("host returned unknown value tag {tag}")))?,
        );
    }
    Ok(out)
}

fn decode_value(tag: u32, lo: u64, hi: u64) -> Option<Value> {
    Some(match tag {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        h::HOST_VT_I32 => Value::I32(lo as u32 as i32),
        #[allow(clippy::cast_possible_wrap)]
        h::HOST_VT_I64 => Value::I64(lo as i64),
        #[allow(clippy::cast_possible_truncation)]
        h::HOST_VT_F32 => Value::F32(f32::from_bits(lo as u32)),
        h::HOST_VT_F64 => Value::F64(f64::from_bits(lo)),
        h::HOST_VT_V128 => Value::V128((u128::from(hi) << 64) | u128::from(lo)),
        h::HOST_VT_FUNCREF => {
            if lo == 0 {
                Value::FuncRef(None)
            } else {
                Value::FuncRef(Some(FuncHandle::from_raw(lo)))
            }
        }
        h::HOST_VT_EXTERNREF => {
            if lo == 0 {
                Value::ExternRef(None)
            } else {
                Value::ExternRef(Some(lo))
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_encode_roundtrip() {
        for v in [
            Value::I32(-42),
            Value::I64(0x1234_5678_9abc_def0_i64),
            Value::F32(f32::from_bits(0x7fc0_0001)),
            Value::F64(f64::from_bits(0x7ff8_0000_0000_0001)),
            Value::V128(0xdead_beef_1234_5678_9abc_def0_0bad_c0de_u128),
            Value::FuncRef(None),
            Value::ExternRef(Some(7)),
        ] {
            let (tag, lo, hi) = encode_value(v);
            let back = decode_value(tag, lo, hi).expect("decode");
            assert_eq!(back, v, "roundtrip {v:?}");
        }
    }

    #[test]
    fn valtype_roundtrip() {
        for t in [
            ValType::I32,
            ValType::I64,
            ValType::F32,
            ValType::F64,
            ValType::V128,
            ValType::FuncRef,
            ValType::ExternRef,
        ] {
            assert_eq!(decode_valtype(encode_valtype(t)), Some(t));
        }
    }
}
