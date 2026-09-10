//! Value / type conversions between the `host:wasmtime` WIT surface and
//! the native `wasmtime::*` types.
//!
//! Pure helpers used by every Host trait impl on `HostState` /
//! `GuestStoreState` that lifts, lowers, or classifies a value across
//! the WIT ↔ wasmtime boundary:
//!
//! - `wasmtime_val_type_to_wit` / `wit_val_type_to_wasmtime` —
//!   `wasmtime::ValType` ↔ WIT `val-type`.
//! - `wit_val_to_wasmtime` / `wasmtime_val_to_wit` — value lift /
//!   lower with resource-handle promotion via the two `ResourceTable`s.
//! - `wit_val_to_wasmtime_ref` / `wasmtime_ref_to_wit` — same, for
//!   the core-wasm reference subset (funcref / externref / anyref).
//! - `err` / `map_trap` / `map_frame` — wrap a `wasmtime::Error` into
//!   the WIT `error` record, downcasting for trap classification and
//!   backtrace when attached.
//! - `wt_err` — reverse direction: any `std::error::Error` up into a
//!   `wasmtime::Error`.
//! - `default_val_for` — zero-value for a wasmtime `ValType`, used by
//!   `HostWasmTable::grow` to fill fresh slots.
//! - `wit_field_storage_to_wasmtime` / `wit_field_desc_to_wasmtime_field`
//!   — GC-heap field descriptor conversions used by the struct /
//!   array type resources.
//!
//! Every helper is `pub(crate)` — sibling modules in this crate
//! import them by name. The `use crate::conversions::*` in `lib.rs`
//! keeps every legacy bare-name call site (before this split) working
//! without further edits.

use wasmtime::component::ResourceTable;

use crate::host::wasmtime as w;
use crate::GuestStoreState;
use w::refs::Val;
use w::trap::{BacktraceFrame, TrapCode};
use w::types::{Error, Mutability, ValType};

pub(crate) fn wt_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> wasmtime::Error {
    wasmtime::Error::from(e)
}

pub(crate) fn wasmtime_val_type_to_wit(t: &wasmtime::ValType) -> ValType {
    use wasmtime::HeapType;
    match t {
        wasmtime::ValType::I32 => ValType::I32,
        wasmtime::ValType::I64 => ValType::I64,
        wasmtime::ValType::F32 => ValType::F32,
        wasmtime::ValType::F64 => ValType::F64,
        wasmtime::ValType::V128 => ValType::V128,
        wasmtime::ValType::Ref(rt) => {
            // Report the closest abstract supertype. Order matters: check
            // the most-specific ones first so a struct/array reports
            // structref/arrayref rather than the anyref supertype.
            let h = rt.heap_type();
            if h.matches(&HeapType::Struct) {
                ValType::Structref
            } else if h.matches(&HeapType::Array) {
                ValType::Arrayref
            } else if h.matches(&HeapType::I31) {
                ValType::I31ref
            } else if h.matches(&HeapType::Eq) {
                ValType::Eqref
            } else if h.matches(&HeapType::Any) {
                ValType::Anyref
            } else if h.matches(&HeapType::Exn) {
                ValType::Exnref
            } else if h.matches(&HeapType::Cont) {
                ValType::Contref
            } else if h.matches(&HeapType::Func) {
                ValType::Funcref
            } else {
                ValType::Externref
            }
        }
    }
}

/// Lower a WIT `val` into a `wasmtime::Val`, resolving any resource handles
/// (funcref / externref / anyref) through the resource tables.
///
/// Takes the two ResourceTables and the guest store split from HostState so
/// callers can bring the borrows into scope structurally.
pub(crate) fn wit_val_to_wasmtime(
    v: Val,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<wasmtime::Val, Error> {
    Ok(match v {
        Val::VI32(x) => wasmtime::Val::I32(x),
        Val::VI64(x) => wasmtime::Val::I64(x),
        Val::VF32(x) => wasmtime::Val::F32(x.to_bits()),
        Val::VF64(x) => wasmtime::Val::F64(x.to_bits()),
        Val::VV128(bytes) => {
            let mut arr = [0u8; 16];
            let n = bytes.len().min(16);
            arr[..n].copy_from_slice(&bytes[..n]);
            wasmtime::Val::V128(u128::from_le_bytes(arr).into())
        }
        Val::VFuncrefNull => wasmtime::Val::FuncRef(None),
        Val::VExternrefNull => wasmtime::Val::ExternRef(None),
        Val::VAnyrefNull => wasmtime::Val::AnyRef(None),

        Val::VFuncref(h) => {
            let f = *table.get(&h).map_err(err)?;
            wasmtime::Val::FuncRef(Some(f))
        }
        Val::VExternref(h) => {
            let owned = gc_table.get(&h).map_err(err)?;
            wasmtime::Val::ExternRef(Some(owned.to_rooted(&mut *store)))
        }
        Val::VAnyref(h) => {
            let owned = gc_table.get(&h).map_err(err)?;
            wasmtime::Val::AnyRef(Some(owned.to_rooted(&mut *store)))
        }
    })
}

/// Lift a `wasmtime::Val` into a WIT `val`, promoting funcref / externref /
/// anyref values into fresh resource handles.
pub(crate) fn wasmtime_val_to_wit(
    v: &wasmtime::Val,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<Val, Error> {
    Ok(match v {
        wasmtime::Val::I32(x) => Val::VI32(*x),
        wasmtime::Val::I64(x) => Val::VI64(*x),
        wasmtime::Val::F32(bits) => Val::VF32(f32::from_bits(*bits)),
        wasmtime::Val::F64(bits) => Val::VF64(f64::from_bits(*bits)),
        wasmtime::Val::V128(x) => {
            let bytes: [u8; 16] = u128::from(*x).to_le_bytes();
            Val::VV128(bytes.to_vec())
        }
        wasmtime::Val::FuncRef(None) => Val::VFuncrefNull,
        wasmtime::Val::FuncRef(Some(f)) => {
            let h = table.push(*f).map_err(err)?;
            Val::VFuncref(h)
        }
        wasmtime::Val::ExternRef(None) => Val::VExternrefNull,
        wasmtime::Val::ExternRef(Some(rooted)) => {
            let owned = rooted.to_owned_rooted(&mut *store).map_err(err)?;
            let h = gc_table.push(owned).map_err(err)?;
            Val::VExternref(h)
        }
        wasmtime::Val::AnyRef(None) => Val::VAnyrefNull,
        wasmtime::Val::AnyRef(Some(rooted)) => {
            let owned = rooted.to_owned_rooted(&mut *store).map_err(err)?;
            let h = gc_table.push(owned).map_err(err)?;
            Val::VAnyref(h)
        }
        // Exception + continuation refs don't yet have host-side resource
        // types in refs.wit — we surface a real error rather than silently
        // degrading to anyref-null. If a guest ever needs them we'll add
        // HostExnRef / HostContRef mirrors of HostAnyRef.
        wasmtime::Val::ExnRef(_) => {
            return Err(err(wasmtime::Error::msg(
                "exnref values are not yet supported through val",
            )))
        }
        wasmtime::Val::ContRef(_) => {
            return Err(err(wasmtime::Error::msg(
                "contref values are not yet supported through val",
            )))
        }
    })
}

/// Extract a `wasmtime::Ref` from a WIT `val`, resolving any resource handles.
/// Errors on non-reference val cases (integer / float / v128).
///
/// Used by `HostWasmTable::grow/set` for the reference `init` / `value` arg —
/// core-wasm table slots hold references, so passing a non-reference val is
/// a static-type-checked error.
pub(crate) fn wit_val_to_wasmtime_ref(
    v: Val,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<wasmtime::Ref, Error> {
    let wt_val = wit_val_to_wasmtime(v, table, gc_table, store)?;
    match wt_val {
        wasmtime::Val::FuncRef(f) => Ok(wasmtime::Ref::Func(f)),
        wasmtime::Val::ExternRef(e) => Ok(wasmtime::Ref::Extern(e)),
        wasmtime::Val::AnyRef(a) => Ok(wasmtime::Ref::Any(a)),
        _ => Err(err(wasmtime::Error::msg(
            "table op expected a reference val (funcref / externref / anyref)",
        ))),
    }
}

/// Lift a `wasmtime::Ref` returned from a core-wasm table into a WIT `val`,
/// promoting reference handles through the resource tables.
pub(crate) fn wasmtime_ref_to_wit(
    r: wasmtime::Ref,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<Val, Error> {
    let wt_val = match r {
        wasmtime::Ref::Func(f) => wasmtime::Val::FuncRef(f),
        wasmtime::Ref::Extern(e) => wasmtime::Val::ExternRef(e),
        wasmtime::Ref::Any(a) => wasmtime::Val::AnyRef(a),
        wasmtime::Ref::Exn(_) => {
            return Err(err(wasmtime::Error::msg(
                "exnref values are not yet supported through val",
            )))
        }
    };
    wasmtime_val_to_wit(&wt_val, table, gc_table, store)
}

/// Convert any error convertible to `wasmtime::Error` into the WIT `error`,
/// downcasting for a wasm trap classification and backtrace when attached.
pub(crate) fn err<E: Into<wasmtime::Error>>(e: E) -> Error {
    let we: wasmtime::Error = e.into();
    let trap_code = we.downcast_ref::<wasmtime::Trap>().map(map_trap);
    let wasm_backtrace = we
        .downcast_ref::<wasmtime::WasmBacktrace>()
        .map(|bt| bt.frames().iter().map(map_frame).collect::<Vec<_>>());
    Error {
        message: format!("{we:#}"),
        trap_code,
        wasm_backtrace,
    }
}

pub(crate) fn map_trap(t: &wasmtime::Trap) -> TrapCode {
    use wasmtime::Trap as T;
    match t {
        T::StackOverflow => TrapCode::StackOverflow,
        T::MemoryOutOfBounds => TrapCode::MemoryOutOfBounds,
        T::HeapMisaligned => TrapCode::HeapMisaligned,
        T::TableOutOfBounds => TrapCode::TableOutOfBounds,
        T::IndirectCallToNull => TrapCode::IndirectCallToNull,
        T::BadSignature => TrapCode::BadSignature,
        T::IntegerOverflow => TrapCode::IntegerOverflow,
        T::IntegerDivisionByZero => TrapCode::IntegerDivideByZero,
        T::BadConversionToInteger => TrapCode::BadConversionToInteger,
        T::UnreachableCodeReached => TrapCode::UnreachableCodeReached,
        T::Interrupt => TrapCode::Interrupt,
        T::OutOfFuel => TrapCode::OutOfFuel,
        T::AtomicWaitNonSharedMemory => TrapCode::AtomicWaitNonSharedMemory,
        _ => TrapCode::Other,
    }
}

pub(crate) fn map_frame(f: &wasmtime::FrameInfo) -> BacktraceFrame {
    BacktraceFrame {
        module_name: f.module().name().map(|s| s.to_string()),
        func_index: f.func_index(),
        func_name: f.func_name().map(|s| s.to_string()),
        func_offset: f.func_offset().map(|o| o as u32),
    }
}

/// Zero-value for a wasmtime `ValType`. Used by `HostWasmTable::grow`
/// to fill fresh slots when the caller didn't pass an explicit init
/// value.
pub(crate) fn default_val_for(t: &wasmtime::ValType) -> wasmtime::Val {
    match t {
        wasmtime::ValType::I32 => wasmtime::Val::I32(0),
        wasmtime::ValType::I64 => wasmtime::Val::I64(0),
        wasmtime::ValType::F32 => wasmtime::Val::F32(0),
        wasmtime::ValType::F64 => wasmtime::Val::F64(0),
        wasmtime::ValType::V128 => wasmtime::Val::V128(0u128.into()),
        wasmtime::ValType::Ref(_) => wasmtime::Val::FuncRef(None),
    }
}

/// Convert a WIT gc-heap field-storage descriptor into the wasmtime
/// `StorageType` a `wasmtime::FieldType` accepts.
pub(crate) fn wit_field_storage_to_wasmtime(
    fs: &w::gc_heap::FieldStorage,
) -> wasmtime::StorageType {
    match fs {
        w::gc_heap::FieldStorage::StI8 => wasmtime::StorageType::I8,
        w::gc_heap::FieldStorage::StI16 => wasmtime::StorageType::I16,
        w::gc_heap::FieldStorage::StValType(vt) => {
            wasmtime::StorageType::ValType(wit_val_type_to_wasmtime(*vt))
        }
    }
}

/// Lift a WIT `val-type` back into `wasmtime::ValType`. Inverse of
/// [`wasmtime_val_type_to_wit`]; used by the gc-heap resources when
/// building a wasmtime `StructType` / `ArrayType` from a caller-
/// supplied descriptor.
pub(crate) fn wit_val_type_to_wasmtime(t: ValType) -> wasmtime::ValType {
    use wasmtime::{HeapType, RefType, ValType as VT};
    match t {
        ValType::I32 => VT::I32,
        ValType::I64 => VT::I64,
        ValType::F32 => VT::F32,
        ValType::F64 => VT::F64,
        ValType::V128 => VT::V128,
        ValType::Funcref => VT::FUNCREF,
        ValType::Externref => VT::EXTERNREF,
        ValType::Anyref => VT::ANYREF,
        ValType::Eqref => VT::EQREF,
        // No pub ValType constant for these — build via RefType::new.
        ValType::I31ref => VT::Ref(RefType::new(true, HeapType::I31)),
        ValType::Structref => VT::Ref(RefType::new(true, HeapType::Struct)),
        ValType::Arrayref => VT::Ref(RefType::new(true, HeapType::Array)),
        ValType::Exnref => VT::Ref(RefType::new(true, HeapType::Exn)),
        ValType::Contref => VT::Ref(RefType::new(true, HeapType::Cont)),
    }
}

/// Convert a WIT gc-heap field descriptor into a `wasmtime::FieldType`.
/// Used by [`crate::HostState`]'s `w::gc_heap::HostStructType` /
/// `HostArrayType` impls when materialising a struct or array type
/// from the caller-supplied field descriptor list.
pub(crate) fn wit_field_desc_to_wasmtime_field(
    f: &w::gc_heap::FieldTypeDescriptor,
) -> wasmtime::FieldType {
    let mutability = match f.mutability {
        Mutability::Immutable => wasmtime::Mutability::Const,
        Mutability::Mutable => wasmtime::Mutability::Var,
    };
    wasmtime::FieldType::new(mutability, wit_field_storage_to_wasmtime(&f.storage))
}
