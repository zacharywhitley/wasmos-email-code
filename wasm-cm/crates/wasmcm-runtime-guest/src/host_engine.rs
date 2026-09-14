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
    // The instantiate / call frames encode variable-length rows;
    // pulling helper structs out into module scope hurts locality more
    // than it helps.
    clippy::items_after_statements,
)]

use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::{
    EngineCapabilities, Error, ExternBinding, ExternImport, ExternalType, FuncHandle, FuncType,
    GlobalHandle, GlobalType, HostEngine, ImportKey, InstanceHandle, MemoryHandle, MemoryType,
    ModuleHandle, TableHandle, TableType, TrapCode, ValType, Value,
};

use alloc::string::ToString;

use crate::allocator::{dispatch_alloc, dispatch_free};
use crate::host_func_registry;
use crate::host_imports as h;

/// Size in bytes of the error-out slot allocated for every fallible
/// primitive.
const ERR_OUT_LEN: usize = 16;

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

    /// Shared body of `create_host_func` and `create_host_func_async`.
    /// Wall-27b two-tier dispatch: `suspending` picks which host extern
    /// to invoke. Both externs have the same (callback_id, ty_ptr,
    /// ty_len, err_ptr) shape; only the host's routing of resulting
    /// dispatches differs (sync i32-return vs promising-wrapped for
    /// JSPI-safe suspension).
    fn create_host_func_common(
        ty: FuncType,
        callback: HostFuncCallback,
        suspending: bool,
    ) -> Result<FuncHandle, Error> {
        // Wall 8 — synthesise a core-engine func handle backed by
        // `callback`. Stash the closure locally under a fresh id, then
        // ask the host to mint a real handle whose body will trampoline
        // back through `wasmcm_dispatch_host_func` on invocation.
        //
        // SAFETY: single-threaded target; the registry uses its own
        // singleton and is not aliased by the outer `with_state`
        // borrow (see `host_func_registry`).
        let callback_id = unsafe { host_func_registry::register(callback) };
        // Serialise the func-type per the layout `host_func_type_of`
        // writes: `u32 params_len | u32 results_len | u8[params_len] |
        // u8[results_len]`. Fits in a single scratch allocation.
        let params_len = ty.params.len();
        let results_len = ty.results.len();
        let ty_len = 8 + params_len + results_len;
        // SAFETY: dispatch scratch; freed below.
        let ty_ptr = unsafe { dispatch_alloc(ty_len, 4) };
        if ty_ptr.is_null() {
            return Err(Error::Io(
                "dispatch scratch exhausted encoding host-func signature".into(),
            ));
        }
        #[allow(clippy::cast_possible_truncation)]
        unsafe {
            core::ptr::write_unaligned(ty_ptr.cast::<u32>(), params_len as u32);
            core::ptr::write_unaligned(ty_ptr.add(4).cast::<u32>(), results_len as u32);
        }
        for (i, p) in ty.params.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            unsafe {
                *ty_ptr.add(8 + i) = encode_valtype(*p) as u8;
            }
        }
        for (i, r) in ty.results.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            unsafe {
                *ty_ptr.add(8 + params_len + i) = encode_valtype(*r) as u8;
            }
        }
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let raw = unsafe {
            if suspending {
                h::host_create_host_func_suspending(
                    callback_id,
                    ty_ptr as u32,
                    ty_len as u32,
                    err.ptr(),
                )
            } else {
                h::host_create_host_func(callback_id, ty_ptr as u32, ty_len as u32, err.ptr())
            }
        };
        let tag = err.read_tag();
        if tag != h::HOST_OK {
            let e = decode_err(&err);
            drop(err);
            unsafe { dispatch_free(ty_ptr, ty_len) };
            return Err(e);
        }
        drop(err);
        unsafe { dispatch_free(ty_ptr, ty_len) };
        Ok(FuncHandle::from_raw(raw))
    }
}

// ---------- error-slot helpers ----------

/// Fixed 16-byte error slot backed by an inline `[u8; 16]` buffer.
///
/// # Why not dispatch-scratch backing
///
/// A prior revision allocated the slot via `dispatch_alloc(16, 4)` on
/// the per-fiber `HeapScratch { buf: Vec<u8> }`. That backing is
/// growable — any later `dispatch_alloc` in the same region that
/// pushes `buf.reserve(...)` past capacity reallocates the `Vec`,
/// freeing the old backing chunk to dlmalloc. A subsequent Rust or
/// wit-bindgen allocation reuses that freed chunk, and the `ErrSlot`'s
/// stashed pointer now aliases arbitrary bytes. The extern is called
/// with the stale (freed) address, its write lands in whatever now
/// owns those bytes, and `read_tag()` afterwards returns garbage —
/// symptom observed as `tag=0x1019e640` from the WebGPU-provider
/// instantiate flow, decoded by `decode_err`'s `_ =>` catch-all as
/// "host returned unknown error".
///
/// Backing the slot with a stack-inline `[u8; 16]` sidesteps the
/// problem entirely: the wasm stack frame is stable for the caller's
/// scope, doesn't move under `Vec::reserve`, and doesn't need a
/// paired `dispatch_free`.
///
/// # Layout
///
/// `u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag`.
/// `#[repr(C, align(4))]` guarantees the u32 alignment host writes
/// assume — belt-and-braces on wasm32 where linear memory has no
/// alignment penalty either way.
#[repr(C, align(4))]
struct ErrSlot {
    bytes: [u8; ERR_OUT_LEN],
}

impl ErrSlot {
    fn new() -> Self {
        // Zero so a host that never writes reads back as HOST_OK.
        Self {
            bytes: [0; ERR_OUT_LEN],
        }
    }

    fn ptr(&self) -> u32 {
        self.bytes.as_ptr() as u32
    }

    fn read_tag(&self) -> u32 {
        unsafe { core::ptr::read_unaligned(self.bytes.as_ptr().cast::<u32>()) }
    }

    fn read_trap_subtag(&self) -> u32 {
        unsafe { core::ptr::read_unaligned(self.bytes.as_ptr().add(12).cast::<u32>()) }
    }

    fn read_payload(&self) -> Option<String> {
        let payload_len =
            unsafe { core::ptr::read_unaligned(self.bytes.as_ptr().add(4).cast::<u32>()) };
        let payload_ptr =
            unsafe { core::ptr::read_unaligned(self.bytes.as_ptr().add(8).cast::<u32>()) };
        if payload_len == 0 || payload_ptr == 0 {
            return None;
        }
        // SAFETY: the host promised a UTF-8 buffer of `payload_len`
        // bytes at `payload_ptr` in guest memory. If the host lies,
        // `from_utf8_lossy` degrades to replacement chars — no UB.
        let bytes =
            unsafe { core::slice::from_raw_parts(payload_ptr as *const u8, payload_len as usize) };
        Some(String::from_utf8_lossy(bytes).into_owned())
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
        _ => Error::Io(alloc::format!(
            "host returned unknown error tag {tag} payload_msg={msg:?}"
        )),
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
    fn diag_probe(&self, op: u32, data0: u64, data1: u64) {
        // SAFETY: single-threaded wasm; leaf mutation of the diag ring.
        unsafe { crate::diag::record(op, data0, data1) }
    }

    fn engine_capabilities(&self) -> EngineCapabilities {
        // The host packs 13 booleans into the low 13 bits of a u64 in
        // the same order as the WIT record. Bit 11 (caller_mediated_call)
        // was added for ADR-015 INV-3, bit 12 (host_side_table_mutation)
        // for ADR-016; hosts that predate an addition set only the low N
        // bits, so higher bits read as `0` = `false` (the ADR-safe
        // default for each: no advertised surface until the host wires
        // one).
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
            caller_mediated_call: b(11),
            host_side_table_mutation: b(12),
        }
    }

    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error> {
        // Consult the pre-compiled-module registry first (see
        // `crate::precompiled_registry`). Any host that build-time-
        // bundled its core modules via `wasmcm-decompose` and pre-
        // registered them via `wasmcm_provide_precompiled_module` will
        // hit this short-circuit and never reach the (potentially
        // banned) `host-compile` primitive. On hosts that did not
        // pre-register anything, this is a single BTreeMap lookup on
        // an empty map — negligible overhead.
        if let Some(handle) = crate::precompiled_registry::lookup_bytes(bytes) {
            return Ok(ModuleHandle::from_raw(handle));
        }
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let raw = unsafe { h::host_compile(bytes.as_ptr() as u32, bytes.len() as u32, err.ptr()) };
        if err.read_tag() != h::HOST_OK {
            return Err(decode_err(&err));
        }
        Ok(ModuleHandle::from_raw(raw))
    }

    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        // Wall 9 — walk the module's import table via the
        // count + write-if-fits _at pair. Wire layout of a single
        // descriptor row is documented on `h::host_module_import_at`.
        // SAFETY: extern calls.
        let count = unsafe { h::host_module_imports_count(m.to_raw()) };
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Some(bytes) = read_module_descriptor(|ptr, cap| unsafe {
                h::host_module_import_at(m.to_raw(), i, ptr, cap)
            }) else {
                // A row that fails to encode gets skipped rather than
                // aborting — the trait is infallible.
                continue;
            };
            if let Some((key, ext)) = decode_import_descriptor(&bytes) {
                out.push((key, ext));
            }
        }
        out
    }

    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)> {
        // Wall 9 — mirror of `module_imports` for the export table.
        // SAFETY: extern calls.
        let count = unsafe { h::host_module_exports_count(m.to_raw()) };
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Some(bytes) = read_module_descriptor(|ptr, cap| unsafe {
                h::host_module_export_at(m.to_raw(), i, ptr, cap)
            }) else {
                continue;
            };
            if let Some((name, ext)) = decode_export_descriptor(&bytes) {
                out.push((name, ext));
            }
        }
        out
    }

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        release(m.to_raw(), |h_, e| unsafe { h::host_release_module(h_, e) })
    }
    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        release(i.to_raw(), |h_, e| unsafe {
            h::host_release_instance(h_, e)
        })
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

    #[allow(clippy::too_many_lines)]
    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        // Task-61A Bug 1 — dispatch decision.
        //
        // The fast (no-imports) path is only safe when BOTH the caller
        // hands us zero [`ExternImport`] rows AND the underlying module
        // declares zero imports. When the module DOES declare imports —
        // even if the runtime built an empty `imports` slice because
        // the caller's core-instance-instantiate `args` were empty —
        // we must route through `host_instantiate_with_imports`. A
        // module with declared imports fed into `host_instantiate`
        // either (a) trips a `LinkError` on strict WIT-native lanes
        // (Node's `WebAssembly.Instance`, wasmtime, JVM WIT-native) or
        // (b) mis-links against an ambient host registry on lax lanes
        // (raw-extern Endive). Consulting the module up front makes the
        // wire self-describing across every lane.
        //
        // SAFETY: extern call.
        let module_import_count = unsafe { h::host_module_imports_count(m.to_raw()) };
        if imports.is_empty() && module_import_count == 0 {
            let err = ErrSlot::new();
            let raw = unsafe { h::host_instantiate(m.to_raw(), 0, 0, err.ptr()) };
            if err.read_tag() != h::HOST_OK {
                return Err(decode_err(&err));
            }
            return Ok(InstanceHandle::from_raw(raw));
        }
        // Task-61A Bug 2 — frame wire encoding.
        //
        // Row size: 32 bytes, aligned to 8 for the tail u64 handle.
        // Row layout (unchanged): `u32 mod_ptr | u32 mod_len | u32
        // name_ptr | u32 name_len | u32 kind | u32 pad | u64 handle`.
        //
        // The module + name UTF-8 bytes are now inlined at the tail of
        // the frame instead of being separately allocated. `mod_ptr /
        // name_ptr` remain absolute guest-memory addresses — computed
        // as `frame_ptr + tail_offset` — so the raw-extern lane (which
        // reads the strings via `memory.readBytes(mod_ptr, mod_len)`)
        // keeps working unchanged. On the WIT-native lanes the whole
        // frame (including the inlined tail) is copied to the host via
        // the Canonical ABI as a self-contained `list<u8>`; those
        // decoders walk the tail via a running offset (starting at
        // `4 + count * 32`) and ignore the ptr fields, since the guest
        // pointers are meaningless in the host's address space. See
        // the sibling decoders in `WasmcmRuntimeGuestLoader.java`
        // (frozen, absolute-ptr), `JvmTransportPrimitives.java` and
        // `transport-impl.mjs` (WIT-native, tail-iterate) for the
        // three consumers.
        const ROW_LEN: usize = 32;
        let count = imports.len();
        let rows_end = 4 + ROW_LEN * count;
        // First pass: reject any [`ExternBinding::Func`] rows before
        // we compute the tail size — those cannot be encoded through
        // `host_instantiate_with_imports` today.
        for import in imports {
            if matches!(import.binding, ExternBinding::Func(_)) {
                return Err(Error::UnsupportedFeature(
                    "wasmcm-runtime-guest cannot forward FuncBinding \
                     (dispatcher-pattern) imports through host_instantiate_with_imports \
                     at this milestone — the runtime only produces handle-based bindings \
                     today"
                        .into(),
                ));
            }
        }
        // Second pass: sum inline-strings tail length.
        let mut tail_len: usize = 0;
        for import in imports {
            tail_len = tail_len
                .checked_add(import.key.module.len())
                .and_then(|v| v.checked_add(import.key.name.len()))
                .ok_or_else(|| Error::Io("imports frame tail size overflow".into()))?;
        }
        let frame_len = rows_end
            .checked_add(tail_len)
            .ok_or_else(|| Error::Io("imports frame size overflow".into()))?;
        // SAFETY: dispatch scratch; freed via `dispatch_free` below.
        let frame_ptr = unsafe { dispatch_alloc(frame_len, 8) };
        if frame_ptr.is_null() {
            return Err(Error::Io("dispatch scratch exhausted".into()));
        }
        // Zero the header + rows region so any padding is deterministic
        // (deterministic-blob posture — SHAs stay stable across runs).
        // SAFETY: buffer just allocated at exactly `frame_len` bytes.
        unsafe {
            core::ptr::write_bytes(frame_ptr, 0, frame_len);
        }
        // Encode count first.
        #[allow(clippy::cast_possible_truncation)]
        unsafe {
            core::ptr::write_unaligned(frame_ptr.cast::<u32>(), count as u32);
        }
        // Walk each row twice: once to write the row header (with
        // absolute guest ptrs into the inlined tail), and copy the
        // UTF-8 bytes into the tail region as we go.
        let mut tail_off = rows_end;
        for (i, import) in imports.iter().enumerate() {
            let (kind, handle_raw) = match &import.binding {
                ExternBinding::CoreFunc(f) => (h::HOST_EBK_CORE_FUNC, f.to_raw()),
                ExternBinding::Memory(m) => (h::HOST_EBK_MEMORY, m.to_raw()),
                ExternBinding::Table(t) => (h::HOST_EBK_TABLE, t.to_raw()),
                ExternBinding::Global(g) => (h::HOST_EBK_GLOBAL, g.to_raw()),
                // Func-binding is rejected in the first pass above.
                ExternBinding::Func(_) => unreachable!(),
            };
            let mod_bytes = import.key.module.as_bytes();
            let name_bytes = import.key.name.as_bytes();
            #[allow(clippy::cast_possible_truncation)]
            let mod_len = mod_bytes.len() as u32;
            #[allow(clippy::cast_possible_truncation)]
            let name_len = name_bytes.len() as u32;
            let mod_off = tail_off;
            // SAFETY: bounded write inside the pre-allocated tail region.
            if !mod_bytes.is_empty() {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        mod_bytes.as_ptr(),
                        frame_ptr.add(mod_off),
                        mod_bytes.len(),
                    );
                }
            }
            tail_off += mod_bytes.len();
            let name_off = tail_off;
            // SAFETY: bounded write inside the pre-allocated tail region.
            if !name_bytes.is_empty() {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        name_bytes.as_ptr(),
                        frame_ptr.add(name_off),
                        name_bytes.len(),
                    );
                }
            }
            tail_off += name_bytes.len();
            // Absolute guest addresses for the raw-extern lane. Empty
            // strings get a 0 ptr (matches the pre-Task-61A shape).
            #[allow(clippy::cast_possible_truncation)]
            let mod_ptr = if mod_bytes.is_empty() {
                0u32
            } else {
                frame_ptr as u32 + mod_off as u32
            };
            #[allow(clippy::cast_possible_truncation)]
            let name_ptr = if name_bytes.is_empty() {
                0u32
            } else {
                frame_ptr as u32 + name_off as u32
            };
            let row = unsafe { frame_ptr.add(4 + i * ROW_LEN) };
            // SAFETY: bounded write inside the frame's rows region.
            unsafe {
                core::ptr::write_unaligned(row.cast::<u32>(), mod_ptr);
                core::ptr::write_unaligned(row.add(4).cast::<u32>(), mod_len);
                core::ptr::write_unaligned(row.add(8).cast::<u32>(), name_ptr);
                core::ptr::write_unaligned(row.add(12).cast::<u32>(), name_len);
                core::ptr::write_unaligned(row.add(16).cast::<u32>(), kind);
                core::ptr::write_unaligned(row.add(20).cast::<u32>(), 0);
                core::ptr::write_unaligned(row.add(24).cast::<u64>(), handle_raw);
            }
        }
        debug_assert_eq!(tail_off, frame_len, "tail write overran frame size");
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let raw = unsafe {
            h::host_instantiate_with_imports(
                m.to_raw(),
                frame_ptr as u32,
                frame_len as u32,
                err.ptr(),
            )
        };
        let tag = err.read_tag();
        if tag != h::HOST_OK {
            let e = decode_err(&err);
            drop(err);
            // SAFETY: paired with the frame allocation.
            unsafe { dispatch_free(frame_ptr, frame_len) };
            return Err(e);
        }
        drop(err);
        // SAFETY: paired with the frame allocation.
        unsafe { dispatch_free(frame_ptr, frame_len) };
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

    fn create_host_func(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        // Sync mint — the callback body returns a concrete value
        // synchronously (canon-resource trampolines et al.). Wall-27b
        // two-tier dispatch: routes through the SYNC extern.
        Self::create_host_func_common(ty, callback, /* suspending: */ false)
    }

    /// Widened variant of [`Self::create_host_func`] used by the
    /// runtime's memory-mode trampoline
    /// (`mint_host_callback_handle_memfull`). The ext closure needs a
    /// `&dyn HostEngine` at dispatch time so it can drive
    /// `memory_read` / `memory_write` / `call` (for `cabi_realloc`)
    /// while lifting / lowering `string` / `list<T>` payloads against
    /// guest memory.
    ///
    /// [`HostEngineWasm`] is a zero-sized wire wrapper — every call
    /// proceeds through the same host-side extern set regardless of
    /// which instance the closure captures. We therefore bridge Ext →
    /// [`HostFuncCallback`] by minting a fresh `HostEngineWasm` inside
    /// the wrapping closure and passing `&HostEngineWasm` as
    /// `&dyn HostEngine`, then feeding the result into
    /// [`Self::create_host_func`]. This lets the host-side dispatch
    /// wire (raw-extern + WIT lanes both) stay uniform — the ext-vs-
    /// narrow distinction never crosses the sandbox boundary.
    fn create_host_func_ext(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        let bridged: HostFuncCallback =
            alloc::sync::Arc::new(move |args: &[Value]| -> Result<Vec<Value>, Error> {
                let engine = HostEngineWasm::new();
                (callback)(&engine, args)
            });
        self.create_host_func(ty, bridged)
    }

    /// Async-callback variant of [`Self::create_host_func`], used by
    /// the runtime's async trampoline
    /// (`mint_host_callback_handle_async`) when a `canon lower`
    /// declares `opts.callback = Some(F)`. Same bridging shape as
    /// [`Self::create_host_func_ext`] — the ext / async surface
    /// difference is entirely runtime-side; the guest engine sees one
    /// dispatch wire.
    fn create_host_func_async(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        // Suspending mint — the callback body may reach a host-call
        // that yields. Wall-27b two-tier dispatch: routes through the
        // SUSPENDING extern so the host installs a suspender-carrying
        // dispatch entry (e.g. WebAssembly.promising on JSPI hosts).
        let bridged: HostFuncCallback =
            alloc::sync::Arc::new(move |args: &[Value]| -> Result<Vec<Value>, Error> {
                let engine = HostEngineWasm::new();
                (callback)(&engine, args)
            });
        Self::create_host_func_common(ty, bridged, /* suspending: */ true)
    }

    /// Wall-27b two-tier dispatch entry — sync callback shape, but the
    /// host is asked to install a suspender-carrying dispatch entry
    /// so a wasm frame reaching the callback body can yield across a
    /// downstream `host-call`. Used by the runtime's canon-lower
    /// trampoline synthesisers (`mint_host_callback_handle_with_local`,
    /// `_memfull`) at sites whose bodies reach `host-call` /
    /// `future.read` / `stream.read`.
    fn create_host_func_suspending(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        Self::create_host_func_common(ty, callback, /* suspending: */ true)
    }

    /// Widened suspending mint — bridges the ext-shape callback to the
    /// narrow shape (identical to `create_host_func_ext`) then routes
    /// through the SUSPENDING extern.
    fn create_host_func_ext_suspending(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        let bridged: HostFuncCallback =
            alloc::sync::Arc::new(move |args: &[Value]| -> Result<Vec<Value>, Error> {
                let engine = HostEngineWasm::new();
                (callback)(&engine, args)
            });
        Self::create_host_func_common(ty, bridged, /* suspending: */ true)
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
    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let mut buf: Vec<u8> = alloc::vec![0u8; length as usize];
        let err = ErrSlot::new();
        #[allow(clippy::cast_possible_truncation)]
        let _ = unsafe {
            h::host_memory_read(
                m.to_raw(),
                offset,
                length,
                buf.as_mut_ptr() as u32,
                err.ptr(),
            )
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
        return Err(Error::Io(
            "host returned null result frame with non-zero length".into(),
        ));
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
            decode_value(tag, lo, hi).ok_or_else(|| {
                Error::Io(alloc::format!("host returned unknown value tag {tag}"))
            })?,
        );
    }
    Ok(out)
}

// ---- Wall 9: module-descriptor codec ---------------------------------------

/// Read a variable-length descriptor blob written by a
/// `host_module_{import,export}_at`-shaped extern using the
/// probe / write-if-fits contract.
///
/// The callback is invoked twice: once with `(0, 0)` to learn the
/// needed size, and — if that size is non-zero — a second time with a
/// freshly allocated scratch buffer that receives the descriptor
/// bytes. Returns `None` when the host reports zero bytes needed
/// (e.g. a bogus module handle or an out-of-range index), which the
/// callers interpret as "skip this row".
fn read_module_descriptor<F>(mut call: F) -> Option<alloc::vec::Vec<u8>>
where
    F: FnMut(u32, u32) -> u32,
{
    let needed = call(0, 0);
    if needed == 0 {
        return None;
    }
    // SAFETY: dispatch scratch — LIFO free before this function returns.
    let ptr = unsafe { dispatch_alloc(needed as usize, 4) };
    if ptr.is_null() {
        return None;
    }
    let written = call(ptr as u32, needed);
    if written != needed {
        // Host disagreed with itself between the two calls; treat as
        // an encoder bug and skip.
        unsafe { dispatch_free(ptr, needed as usize) };
        return None;
    }
    // SAFETY: the host wrote exactly `needed` bytes at `ptr`.
    let bytes = unsafe { core::slice::from_raw_parts(ptr, needed as usize) }.to_vec();
    unsafe { dispatch_free(ptr, needed as usize) };
    Some(bytes)
}

/// Decode an import-descriptor blob per the wire layout on
/// `host_module_import_at`. Returns `None` on any structural violation
/// (short buffer, unknown kind tag, non-UTF-8 name, etc.) — the trait
/// contract is infallible so the caller elides the row.
fn decode_import_descriptor(buf: &[u8]) -> Option<(ImportKey, ExternalType)> {
    if buf.len() < 16 {
        return None;
    }
    let mod_len = read_u32_le(buf, 0) as usize;
    let name_len = read_u32_le(buf, 4) as usize;
    let kind = read_u32_le(buf, 8);
    let payload_len = read_u32_le(buf, 12) as usize;
    let mut off = 16usize;
    let total = off
        .checked_add(mod_len)?
        .checked_add(name_len)?
        .checked_add(payload_len)?;
    if buf.len() < total {
        return None;
    }
    let module = core::str::from_utf8(&buf[off..off + mod_len])
        .ok()?
        .to_string();
    off += mod_len;
    let name = core::str::from_utf8(&buf[off..off + name_len])
        .ok()?
        .to_string();
    off += name_len;
    let payload = &buf[off..off + payload_len];
    let ext = decode_extern_type(kind, payload)?;
    Some((ImportKey { module, name }, ext))
}

/// Decode an export-descriptor blob per the wire layout on
/// `host_module_export_at`. Same rules as
/// [`decode_import_descriptor`] minus the `module` field.
fn decode_export_descriptor(buf: &[u8]) -> Option<(String, ExternalType)> {
    if buf.len() < 12 {
        return None;
    }
    let name_len = read_u32_le(buf, 0) as usize;
    let kind = read_u32_le(buf, 4);
    let payload_len = read_u32_le(buf, 8) as usize;
    let mut off = 12usize;
    let total = off.checked_add(name_len)?.checked_add(payload_len)?;
    if buf.len() < total {
        return None;
    }
    let name = core::str::from_utf8(&buf[off..off + name_len])
        .ok()?
        .to_string();
    off += name_len;
    let payload = &buf[off..off + payload_len];
    let ext = decode_extern_type(kind, payload)?;
    Some((name, ext))
}

/// Decode a kind-specific payload into an [`ExternalType`].
fn decode_extern_type(kind: u32, payload: &[u8]) -> Option<ExternalType> {
    match kind {
        h::HOST_ETK_FUNC => {
            if payload.len() < 8 {
                return None;
            }
            let params_len = read_u32_le(payload, 0) as usize;
            let results_len = read_u32_le(payload, 4) as usize;
            let head = 8usize;
            let tail = head.checked_add(params_len)?.checked_add(results_len)?;
            if payload.len() < tail {
                return None;
            }
            let mut params = Vec::with_capacity(params_len);
            for i in 0..params_len {
                params.push(decode_valtype(u32::from(payload[head + i]))?);
            }
            let mut results = Vec::with_capacity(results_len);
            for i in 0..results_len {
                results.push(decode_valtype(u32::from(payload[head + params_len + i]))?);
            }
            Some(ExternalType::Func(FuncType { params, results }))
        }
        h::HOST_ETK_MEMORY => {
            // u64 min | u64 max | u8 has_max | u8 shared | u8 is64 = 19 bytes
            if payload.len() < 19 {
                return None;
            }
            let min_pages = read_u64_le(payload, 0);
            let max_raw = read_u64_le(payload, 8);
            let has_max = payload[16] != 0;
            let shared = payload[17] != 0;
            let is64 = payload[18] != 0;
            Some(ExternalType::Memory(MemoryType {
                min_pages,
                max_pages: has_max.then_some(max_raw),
                shared,
                is64,
            }))
        }
        h::HOST_ETK_TABLE => {
            // u8 element | u8 has_max | u32 min | u32 max = 10 bytes
            if payload.len() < 10 {
                return None;
            }
            let element = decode_valtype(u32::from(payload[0]))?;
            let has_max = payload[1] != 0;
            let min = read_u32_le(payload, 2);
            let max = read_u32_le(payload, 6);
            Some(ExternalType::Table(TableType {
                element,
                min,
                max: has_max.then_some(max),
            }))
        }
        h::HOST_ETK_GLOBAL => {
            if payload.len() < 2 {
                return None;
            }
            let content = decode_valtype(u32::from(payload[0]))?;
            let mutable = payload[1] != 0;
            Some(ExternalType::Global(GlobalType { content, mutable }))
        }
        _ => None,
    }
}

/// Serialise an [`ExternalType`] into its kind-specific payload bytes
/// as the wire layout demands. Symmetric with [`decode_extern_type`];
/// exists solely so the unit tests can round-trip a fixture through
/// the decoder without a live host attached.
#[cfg(test)]
fn encode_extern_type(ext: &ExternalType) -> (u32, Vec<u8>) {
    let mut buf = Vec::new();
    match ext {
        ExternalType::Func(ft) => {
            #[allow(clippy::cast_possible_truncation)]
            {
                buf.extend_from_slice(&(ft.params.len() as u32).to_le_bytes());
                buf.extend_from_slice(&(ft.results.len() as u32).to_le_bytes());
            }
            for p in &ft.params {
                #[allow(clippy::cast_possible_truncation)]
                buf.push(encode_valtype(*p) as u8);
            }
            for r in &ft.results {
                #[allow(clippy::cast_possible_truncation)]
                buf.push(encode_valtype(*r) as u8);
            }
            (h::HOST_ETK_FUNC, buf)
        }
        ExternalType::Memory(mt) => {
            buf.extend_from_slice(&mt.min_pages.to_le_bytes());
            buf.extend_from_slice(&mt.max_pages.unwrap_or(0).to_le_bytes());
            buf.push(u8::from(mt.max_pages.is_some()));
            buf.push(u8::from(mt.shared));
            buf.push(u8::from(mt.is64));
            (h::HOST_ETK_MEMORY, buf)
        }
        ExternalType::Table(tt) => {
            #[allow(clippy::cast_possible_truncation)]
            buf.push(encode_valtype(tt.element) as u8);
            buf.push(u8::from(tt.max.is_some()));
            buf.extend_from_slice(&tt.min.to_le_bytes());
            buf.extend_from_slice(&tt.max.unwrap_or(0).to_le_bytes());
            (h::HOST_ETK_TABLE, buf)
        }
        ExternalType::Global(gt) => {
            #[allow(clippy::cast_possible_truncation)]
            buf.push(encode_valtype(gt.content) as u8);
            buf.push(u8::from(gt.mutable));
            (h::HOST_ETK_GLOBAL, buf)
        }
    }
}

/// Compose an import descriptor blob from its parts, matching the
/// layout `host_module_import_at` writes. Test-only companion to
/// [`decode_import_descriptor`].
#[cfg(test)]
fn encode_import_descriptor(key: &ImportKey, ext: &ExternalType) -> Vec<u8> {
    let (kind, payload) = encode_extern_type(ext);
    let mut buf = Vec::with_capacity(16 + key.module.len() + key.name.len() + payload.len());
    #[allow(clippy::cast_possible_truncation)]
    {
        buf.extend_from_slice(&(key.module.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(key.name.len() as u32).to_le_bytes());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    }
    buf.extend_from_slice(key.module.as_bytes());
    buf.extend_from_slice(key.name.as_bytes());
    buf.extend_from_slice(&payload);
    buf
}

/// Compose an export descriptor blob. Test-only companion to
/// [`decode_export_descriptor`].
#[cfg(test)]
fn encode_export_descriptor(name: &str, ext: &ExternalType) -> Vec<u8> {
    let (kind, payload) = encode_extern_type(ext);
    let mut buf = Vec::with_capacity(12 + name.len() + payload.len());
    #[allow(clippy::cast_possible_truncation)]
    {
        buf.extend_from_slice(&(name.len() as u32).to_le_bytes());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    }
    buf.extend_from_slice(name.as_bytes());
    buf.extend_from_slice(&payload);
    buf
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&buf[off..off + 4]);
    u32::from_le_bytes(b)
}

fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(b)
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

    /// Wall 9 — every ExternalType arm must round-trip through the
    /// import-descriptor codec.
    #[test]
    fn import_descriptor_roundtrip_covers_every_extern_type() {
        let fixtures: alloc::vec::Vec<(ImportKey, ExternalType)> = alloc::vec![
            (
                ImportKey {
                    module: alloc::string::String::from("wasip2:host/primitives@0.1.0"),
                    name: alloc::string::String::from("clock-monotonic-now-ns"),
                },
                ExternalType::Func(FuncType {
                    params: alloc::vec![ValType::I32, ValType::I64],
                    results: alloc::vec![ValType::F32],
                }),
            ),
            (
                ImportKey {
                    module: alloc::string::String::from("env"),
                    name: alloc::string::String::from("memory"),
                },
                ExternalType::Memory(MemoryType {
                    min_pages: 4,
                    max_pages: Some(64),
                    shared: true,
                    is64: false,
                }),
            ),
            (
                ImportKey {
                    module: alloc::string::String::from(""),
                    name: alloc::string::String::from("t"),
                },
                ExternalType::Table(TableType {
                    element: ValType::FuncRef,
                    min: 0,
                    max: None,
                }),
            ),
            (
                ImportKey {
                    module: alloc::string::String::from("m"),
                    name: alloc::string::String::from(""),
                },
                ExternalType::Global(GlobalType {
                    content: ValType::ExternRef,
                    mutable: true,
                }),
            ),
        ];
        for (key, ext) in &fixtures {
            let bytes = encode_import_descriptor(key, ext);
            let (back_key, back_ext) =
                decode_import_descriptor(&bytes).expect("import descriptor round-trip must decode");
            assert_eq!(&back_key, key, "key mismatch for {ext:?}");
            assert_eq!(&back_ext, ext, "extern-type mismatch for {key:?}");
        }
    }

    /// Wall 9 — the export codec must round-trip the same four arms
    /// (minus the module-name field).
    #[test]
    fn export_descriptor_roundtrip_covers_every_extern_type() {
        let fixtures: alloc::vec::Vec<(&str, ExternalType)> = alloc::vec![
            (
                "add",
                ExternalType::Func(FuncType {
                    params: alloc::vec![ValType::I32, ValType::I32],
                    results: alloc::vec![ValType::I32],
                }),
            ),
            (
                "memory",
                ExternalType::Memory(MemoryType {
                    min_pages: 1,
                    max_pages: None,
                    shared: false,
                    is64: true,
                }),
            ),
            (
                "tbl",
                ExternalType::Table(TableType {
                    element: ValType::FuncRef,
                    min: 3,
                    max: Some(9),
                }),
            ),
            (
                "g",
                ExternalType::Global(GlobalType {
                    content: ValType::I64,
                    mutable: false,
                }),
            ),
        ];
        for (name, ext) in &fixtures {
            let bytes = encode_export_descriptor(name, ext);
            let (back_name, back_ext) =
                decode_export_descriptor(&bytes).expect("export descriptor round-trip must decode");
            assert_eq!(back_name.as_str(), *name);
            assert_eq!(&back_ext, ext);
        }
    }

    /// A short blob at either the header or the tail is a clean
    /// "skip this row" signal, not a panic.
    #[test]
    fn descriptor_decode_short_buffers_return_none() {
        assert!(decode_import_descriptor(&[]).is_none());
        assert!(decode_import_descriptor(&[0u8; 15]).is_none());
        assert!(decode_export_descriptor(&[]).is_none());
        assert!(decode_export_descriptor(&[0u8; 11]).is_none());

        // Well-formed header claiming more payload than the buffer
        // carries must also be rejected.
        let bytes = encode_import_descriptor(
            &ImportKey {
                module: alloc::string::String::from("env"),
                name: alloc::string::String::from("f"),
            },
            &ExternalType::Global(GlobalType {
                content: ValType::I32,
                mutable: false,
            }),
        );
        let truncated = &bytes[..bytes.len() - 1];
        assert!(decode_import_descriptor(truncated).is_none());
    }

    /// Unknown kind tag surfaces as `None`, not a panic — the trait is
    /// infallible so the row gets elided.
    #[test]
    fn descriptor_decode_unknown_kind_returns_none() {
        let mut bytes = alloc::vec::Vec::new();
        bytes.extend_from_slice(&0u32.to_le_bytes()); // mod_len
        bytes.extend_from_slice(&1u32.to_le_bytes()); // name_len
        bytes.extend_from_slice(&99u32.to_le_bytes()); // kind (unknown)
        bytes.extend_from_slice(&0u32.to_le_bytes()); // payload_len
        bytes.push(b'x');
        assert!(decode_import_descriptor(&bytes).is_none());
    }
}
