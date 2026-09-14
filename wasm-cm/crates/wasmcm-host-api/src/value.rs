//! Core-Wasm value types and values.
//!
//! Mirrors the `val-type` / `value` variants from
//! `wit/core-engine.wit`. Values on the host boundary are always
//! *core-Wasm* values — no Component Model types leak in (ADR-002).

use alloc::string::String;
use alloc::vec::Vec;

use crate::handle::FuncHandle;

/// Core-Wasm value type discriminator.
///
/// Matches the WIT `val-type` variant one-for-one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValType {
    /// 32-bit integer.
    I32,
    /// 64-bit integer.
    I64,
    /// IEEE-754 binary32.
    F32,
    /// IEEE-754 binary64.
    F64,
    /// 128-bit SIMD vector (16 raw bytes).
    V128,
    /// Reference to a function handle.
    FuncRef,
    /// Opaque host-slot reference (extern reference).
    ExternRef,
}

impl ValType {
    /// Size in bytes of this value type when serialised into a
    /// dispatcher frame (see [`crate::dispatcher`]).
    #[must_use]
    pub const fn wire_size(self) -> u32 {
        match self {
            Self::I32 | Self::F32 => 4,
            Self::I64 | Self::F64 | Self::FuncRef | Self::ExternRef => 8,
            Self::V128 => 16,
        }
    }

    /// Natural alignment in bytes of this value type on the dispatcher
    /// frame wire.
    #[must_use]
    pub const fn wire_align(self) -> u32 {
        // For every value type in core Wasm the wire alignment matches
        // the wire size — see docs/dispatcher-frame.md, per-type layout.
        self.wire_size()
    }
}

/// A concrete core-Wasm value that can cross the host boundary.
///
/// Floats are stored as native `f32` / `f64`; the wire format
/// (`dispatcher.rs`) preserves their bit pattern verbatim, matching
/// dispatcher-frame v1's NaN policy.
#[derive(Debug, Clone, Copy)]
pub enum Value {
    /// 32-bit integer (bit-pattern only; sign is a canon-ABI concern).
    I32(i32),
    /// 64-bit integer (bit-pattern only; sign is a canon-ABI concern).
    I64(i64),
    /// IEEE-754 binary32 (NaN bit-pattern preserved on the wire).
    F32(f32),
    /// IEEE-754 binary64 (NaN bit-pattern preserved on the wire).
    F64(f64),
    /// 128-bit vector. Lane packing is engine-defined; the transport
    /// treats the value as opaque 16 bytes.
    V128(u128),
    /// A borrowed function reference; `None` = null.
    FuncRef(Option<FuncHandle>),
    /// An opaque externref slot id; `None` = null. Non-null ids are
    /// only valid for the duration of a single dispatch call.
    ExternRef(Option<u64>),
}

impl Value {
    /// The [`ValType`] discriminator of this value.
    #[must_use]
    pub const fn ty(&self) -> ValType {
        match self {
            Self::I32(_) => ValType::I32,
            Self::I64(_) => ValType::I64,
            Self::F32(_) => ValType::F32,
            Self::F64(_) => ValType::F64,
            Self::V128(_) => ValType::V128,
            Self::FuncRef(_) => ValType::FuncRef,
            Self::ExternRef(_) => ValType::ExternRef,
        }
    }
}

// Bit-exact equality for values. Native `f32`/`f64` equality treats
// NaN as unequal to itself, which is wrong for a transport type; we
// compare bit-patterns so `Value::F32(NaN) == Value::F32(NaN)` when
// the bits match. Callers who want IEEE ordering should extract the
// float and compare it themselves.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::I32(a), Self::I32(b)) => a == b,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::V128(a), Self::V128(b)) => a == b,
            (Self::FuncRef(a), Self::FuncRef(b)) => a == b,
            (Self::ExternRef(a), Self::ExternRef(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

/// Core-Wasm function signature.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FuncType {
    /// Parameter types, positional.
    pub params: Vec<ValType>,
    /// Result types, positional. `multi-value` engines return more
    /// than one.
    pub results: Vec<ValType>,
}

/// Core-Wasm memory type descriptor. `is64` is `true` for the
/// `memory64` proposal; adapters without memory64 support must set it
/// to `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemoryType {
    /// Minimum size in Wasm pages (64 KiB each).
    pub min_pages: u64,
    /// Optional maximum size in pages.
    pub max_pages: Option<u64>,
    /// Whether this is a shared memory (threads proposal).
    pub shared: bool,
    /// Whether the memory uses 64-bit indices.
    pub is64: bool,
}

/// Core-Wasm table type descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableType {
    /// Element value type (must be a reference type in the core spec,
    /// but we keep the field permissive to mirror the WIT literally).
    pub element: ValType,
    /// Minimum size in elements.
    pub min: u32,
    /// Optional maximum size in elements.
    pub max: Option<u32>,
}

/// Core-Wasm global type descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlobalType {
    /// The value type of the global.
    pub content: ValType,
    /// Whether the global is mutable.
    pub mutable: bool,
}

/// Discriminator between the four kinds of extern that a core module
/// can import or export.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExternalType {
    /// A function import/export with the given signature.
    Func(FuncType),
    /// A memory import/export.
    Memory(MemoryType),
    /// A table import/export.
    Table(TableType),
    /// A global import/export.
    Global(GlobalType),
}

/// Module / name pair that names an import.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImportKey {
    /// Import module namespace (the first string in a Wasm `import`
    /// entry — `env`, a component adapter name, etc.).
    pub module: String,
    /// Import item name within the module namespace.
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A v128 value must occupy exactly 16 bytes on the wire. That is
    /// what the dispatcher-frame layout depends on; anything else is
    /// a wire-format bug.
    #[test]
    fn v128_wire_size_and_alignment() {
        assert_eq!(ValType::V128.wire_size(), 16);
        assert_eq!(ValType::V128.wire_align(), 16);
        assert_eq!(core::mem::size_of::<u128>(), 16);
    }

    #[test]
    fn value_type_reflection() {
        assert_eq!(Value::I32(-1).ty(), ValType::I32);
        assert_eq!(Value::I64(-1).ty(), ValType::I64);
        assert_eq!(Value::F32(0.0).ty(), ValType::F32);
        assert_eq!(Value::F64(0.0).ty(), ValType::F64);
        assert_eq!(Value::V128(0).ty(), ValType::V128);
        assert_eq!(Value::FuncRef(None).ty(), ValType::FuncRef);
        assert_eq!(Value::ExternRef(None).ty(), ValType::ExternRef);
    }

    /// NaN payload bits must survive round-trip through `Value`.
    #[test]
    fn value_partial_eq_preserves_nan_bits() {
        let a = f32::from_bits(0x7fc0_1234);
        let b = f32::from_bits(0x7fc0_1234);
        let c = f32::from_bits(0x7fc0_5678);
        assert!(a.is_nan() && b.is_nan() && c.is_nan());
        assert_eq!(Value::F32(a), Value::F32(b));
        assert_ne!(Value::F32(a), Value::F32(c));
    }
}
