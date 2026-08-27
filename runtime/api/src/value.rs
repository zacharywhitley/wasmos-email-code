//! Portable representation of component-model values.
//!
//! Mirrors `wasmtime::component::Val` semantically — the same
//! variants named the same way — but with wasmos-owned types so the
//! runtime API stays wasmtime-independent. Adapters translate this
//! [`Value`] into their native representation on the way in and back
//! out on the way out.
//!
//! ## Scope
//!
//! Phase 1c models the scalar + collection variants that appear in
//! Phase 0 inventory sites. Resource values ([`crate::Resource`],
//! [`crate::ResourceAny`]) are represented as their own separate
//! types; a resource-carrying [`Value`] variant is deferred until a
//! workload actually needs it end-to-end through
//! [`crate::Instance::call_export`]. Flags-as-bitset optimisation
//! (wasmtime uses `Vec<String>` too) is intentional — the wire
//! shape is stable across adapters.
//!
//! ## Numeric widening
//!
//! The distinction between signed / unsigned integers of each width
//! matches the WIT canonical ABI — `u8`, `s8`, `u16`, `s16`, `u32`,
//! `s32`, `u64`, `s64`. Wasmtime's `Val` combines them differently
//! at the runtime level; the adapter translates.

use serde::{Deserialize, Serialize};

/// A component-model value.
///
/// Matches the WIT type system's shape at a value level. Every WIT
/// type has exactly one corresponding [`Value`] variant (aside from
/// resource which is deferred — see module docs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    /// The unit value — WIT's empty tuple. Distinct from
    /// `Option(None)`; used at the value level for `-> ()` return
    /// types.
    Unit,
    /// WIT `bool`.
    Bool(bool),

    // Signed integers — WIT `s8`, `s16`, `s32`, `s64`.
    /// WIT `s8`.
    S8(i8),
    /// WIT `s16`.
    S16(i16),
    /// WIT `s32`.
    S32(i32),
    /// WIT `s64`.
    S64(i64),

    // Unsigned integers — WIT `u8`, `u16`, `u32`, `u64`.
    /// WIT `u8`.
    U8(u8),
    /// WIT `u16`.
    U16(u16),
    /// WIT `u32`.
    U32(u32),
    /// WIT `u64`.
    U64(u64),

    /// WIT `f32` (floating-point 32-bit).
    F32(f32),
    /// WIT `f64` (floating-point 64-bit).
    F64(f64),

    /// WIT `char` — Unicode scalar value.
    Char(char),
    /// WIT `string`.
    String(String),

    /// WIT `list<T>`. Elements MUST all be the same variant of
    /// [`Value`]; adapters are permitted to reject heterogeneous
    /// lists as a compilation error (though the type itself does
    /// not enforce homogeneity — enforcement happens at the WIT
    /// type-checking layer, not here).
    List(Vec<Value>),

    /// WIT `record`. Field order matches the WIT type declaration.
    /// Adapters preserve order on serialise/deserialise.
    Record(Vec<(String, Value)>),

    /// WIT `tuple`. Ordered anonymous fields.
    Tuple(Vec<Value>),

    /// WIT `variant`. `discriminant` is the case name; `payload` is
    /// the case's associated value (`None` for a payloadless case).
    Variant {
        /// Which case is active.
        discriminant: String,
        /// The case payload, if any.
        payload: Option<Box<Value>>,
    },

    /// WIT `enum` — a variant with no payloads. Carried separately
    /// from [`Value::Variant`] so a downstream match can be exhaustive
    /// on the payloadless case without box-unwrapping.
    Enum(String),

    /// WIT `option<T>`.
    Option(Option<Box<Value>>),

    /// WIT `result<T, E>`. `Ok` variant carries `Option<Box<Value>>`
    /// because `result<_, E>` (no ok payload) is legal WIT.
    Result(Result<Option<Box<Value>>, Option<Box<Value>>>),

    /// WIT `flags` — a set of named flags. Order is not semantically
    /// significant, but adapters preserve list order on round-trip
    /// for diff stability.
    Flags(Vec<String>),
}

impl Value {
    /// A short, non-recursive category name — useful for diagnostics
    /// and error messages that shouldn't hexdump a full record.
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Unit => "unit",
            Value::Bool(_) => "bool",
            Value::S8(_) => "s8",
            Value::S16(_) => "s16",
            Value::S32(_) => "s32",
            Value::S64(_) => "s64",
            Value::U8(_) => "u8",
            Value::U16(_) => "u16",
            Value::U32(_) => "u32",
            Value::U64(_) => "u64",
            Value::F32(_) => "f32",
            Value::F64(_) => "f64",
            Value::Char(_) => "char",
            Value::String(_) => "string",
            Value::List(_) => "list",
            Value::Record(_) => "record",
            Value::Tuple(_) => "tuple",
            Value::Variant { .. } => "variant",
            Value::Enum(_) => "enum",
            Value::Option(_) => "option",
            Value::Result(_) => "result",
            Value::Flags(_) => "flags",
        }
    }
}
