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
//! Phase 1c models scalar + collection variants (matching the WIT
//! canonical ABI). Resource values landed at Phase 5.2 as
//! [`Value::Resource { store_id, handle_id }`] — id-mediated
//! indirection, per the R2 design at
//! `docs/design/runtime-abstraction/phase-5-2-resource-value-and-fixture.md`.
//! [`crate::Resource<T>`] and [`crate::ResourceAny`] remain as
//! standalone types for typed handle work outside the call_export
//! marshal path. Flags-as-bitset optimisation (wasmtime uses
//! `Vec<String>` too) is intentional — the wire shape is stable
//! across adapters.
//!
//! ## Numeric widening
//!
//! The distinction between signed / unsigned integers of each width
//! matches the WIT canonical ABI — `u8`, `s8`, `u16`, `s16`, `u32`,
//! `s32`, `u64`, `s64`. Wasmtime's `Val` combines them differently
//! at the runtime level; the adapter translates.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// A core-Wasm value — narrower than [`Value`], which models the
/// component-model value space. Core-Wasm has just the four number
/// types + optional reference types; [`Value`] would over-model
/// (its Signed vs Unsigned integer distinction is a component-model
/// canonical-ABI concept core-Wasm doesn't have).
///
/// Landed at ADR-0029 Phase 6.5 for the core-module direct-call
/// primitive (`TypedFunc<(i64,i64), i64>`-style call shapes).
///
/// Reference types (`funcref`, `externref`), SIMD (`v128`), and
/// `nullref`/`nullfuncref` from GC-proposal aren't modelled yet —
/// consumers needing them can drive the API growth per Phase
/// 4-preflight discipline.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum CoreValue {
    /// Core-Wasm `i32`. Sign interpretation is caller-side.
    I32(i32),
    /// Core-Wasm `i64`. Sign interpretation is caller-side.
    I64(i64),
    /// Core-Wasm `f32`.
    F32(f32),
    /// Core-Wasm `f64`.
    F64(f64),
}

impl CoreValue {
    /// Short, non-recursive category name — mirrors [`Value::kind`].
    pub fn kind(&self) -> &'static str {
        match self {
            Self::I32(_) => "i32",
            Self::I64(_) => "i64",
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
        }
    }
}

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

    /// WIT `list<u8>` — byte-payload specialisation. Structurally
    /// equivalent to [`Value::List`] carrying only [`Value::U8`]
    /// elements; carried separately so adapters can round-trip
    /// binary payloads (arbitrary-sized: compressed data, provider
    /// bytes, serialised messages) without a per-byte allocation.
    ///
    /// **Marshal convention.** On the *lower* side (host → guest),
    /// adapters translate `Value::Bytes(b)` to
    /// `wasmtime::component::Val::List(b.iter().map(Val::U8).collect())`
    /// — i.e. the wasmtime representation stays plain `list<u8>`;
    /// `Value::List(vec![Value::U8(_), ...])` lowers identically.
    /// On the *lift* side (guest → host), adapters detect a
    /// `Val::List` whose elements are all `Val::U8` and gather to
    /// `Value::Bytes` in preference to `Value::List(Vec<Value::U8>)`.
    ///
    /// **Round-trip caveat.** `list<u8>` always lifts to
    /// `Value::Bytes` — the abstraction canonicalises the byte-string
    /// representation on lift. A host that returns
    /// `Value::List(vec![Value::U8(1)])` and immediately re-consumes
    /// the same shape (via a guest that passes it back) will see
    /// `Value::Bytes(vec![1])` on the second observation. Consumers
    /// treating `list<u8>` semantically should match on `Value::Bytes`
    /// as the canonical shape; the `Value::List(Vec<Value::U8>)` form
    /// is legal at the type level but not produced by lift.
    ///
    /// Landed at ADR-0029 Phase 6.2.b for interfaces that shuttle
    /// arbitrarily-large `payload: list<u8>` values (dynamic-linker
    /// invoke calls, buffered I/O, etc.) — the per-byte `Value::U8`
    /// allocation of the plain list route is unacceptable for
    /// those paths.
    Bytes(Bytes),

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

    /// WIT `map<K, V>`. Ordered list of `(key, value)` pairs;
    /// key uniqueness is a WIT-type-check concern, not enforced
    /// at the value level. Wasmtime's `wasmtime::component::Val::Map`
    /// shape is `Vec<(Val, Val)>`; this variant mirrors it. (Rendered
    /// as inline code, not an intra-doc link — the api crate has zero
    /// wasmtime dep so rustdoc can't resolve the `wasmtime::` path.)
    Map(Vec<(Value, Value)>),

    /// WIT `list<T, N>` — a compile-time-fixed-length list. The
    /// arity check happens at the WIT type layer; here we only
    /// carry the elements. Distinct from [`Value::List`] because
    /// the wasmtime marshal is a different Val variant.
    FixedLengthList(Vec<Value>),

    /// WIT `error-context`. Opaque handle over an
    /// `wasmtime::component::ErrorContextAny`. Same id-mediated
    /// indirection as [`Value::Resource`] — see the
    /// module-header doc for the R2 rationale.
    ErrorContext {
        /// Which adapter+store owns this handle.
        store_id: u64,
        /// The adapter-side table entry id.
        handle_id: u64,
    },

    /// WIT `future<T>`. Opaque handle over a
    /// `wasmtime::component::FutureAny`. Same id-mediated
    /// indirection as [`Value::Resource`].
    Future {
        /// Which adapter+store owns this handle.
        store_id: u64,
        /// The adapter-side table entry id.
        handle_id: u64,
    },

    /// WIT `stream<T>`. Opaque handle over a
    /// `wasmtime::component::StreamAny`. Same id-mediated
    /// indirection as [`Value::Resource`].
    Stream {
        /// Which adapter+store owns this handle.
        store_id: u64,
        /// The adapter-side table entry id.
        handle_id: u64,
    },

    /// WIT `resource`. Opaque handle that pairs an adapter-owned
    /// per-store `store_id` (from a per-adapter atomic counter) with
    /// a `handle_id` looked up in the adapter's per-store
    /// `resource_table: HashMap<u64, ResourceAny>`.
    ///
    /// ## Semantics
    ///
    /// - **Single-consume.** A `Value::Resource` marshalled INTO a
    ///   guest call becomes the guest's handle; the adapter removes
    ///   it from the table. Subsequent uses on the host side see the
    ///   `handle_id` no longer registered and return
    ///   `RuntimeError::Internal` naming the double-consume — no
    ///   use-after-free.
    /// - **Cross-store rejection.** Handles carry the `store_id` of
    ///   the adapter that produced them. If a `Value::Resource` is
    ///   passed to a different adapter (or the same adapter's
    ///   different instantiation), the store-id check fails cleanly
    ///   at marshal-back time with a `RuntimeError::Internal`.
    /// - **Clone-safety.** The variant carries only `u64` fields
    ///   so `Value` stays `Clone`. Cloning the `Value::Resource`
    ///   does NOT clone the underlying handle — the store-owned
    ///   entry stays singular. Two clones can co-exist as long as
    ///   only one is consumed; the other becomes a stale handle
    ///   that trips the double-consume rejection on next use.
    ///
    /// See ADR-0029 Phase 5.2 design note for the R2 (id-mediated
    /// indirection) rationale: adapter marshalling stays wasmtime-
    /// specific inside the adapter, the abstraction's contract is
    /// primitive-typed, and cross-store misuse is a clean error
    /// rather than UAF.
    Resource {
        /// Which adapter+store owns this handle. Sourced from a
        /// per-adapter atomic counter incremented at adapter
        /// construction; cross-process reuse is fine (each process
        /// starts from a fresh counter).
        store_id: u64,
        /// The adapter-side table entry id. Meaningless outside the
        /// originating adapter's per-store table.
        handle_id: u64,
    },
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
            Value::Bytes(_) => "bytes",
            Value::Record(_) => "record",
            Value::Tuple(_) => "tuple",
            Value::Variant { .. } => "variant",
            Value::Enum(_) => "enum",
            Value::Option(_) => "option",
            Value::Result(_) => "result",
            Value::Flags(_) => "flags",
            Value::Map(_) => "map",
            Value::FixedLengthList(_) => "fixed-length-list",
            Value::ErrorContext { .. } => "error-context",
            Value::Future { .. } => "future",
            Value::Stream { .. } => "stream",
            Value::Resource { .. } => "resource",
        }
    }
}

// ---- Primitive From / TryFrom impls (2026-09-28) ----
//
// Wasmos-bindgen arc — Slice 6/proc-macro landing. The
// generated code uses `<Value>::from(x)` / `T::try_from(v)?`
// for typed marshaling; these impls make the common
// primitives roundtrip without hand-rolled match arms in
// generated code.

macro_rules! impl_value_prim {
    ($rust_ty:ty, $variant:ident) => {
        impl ::core::convert::From<$rust_ty> for Value {
            fn from(v: $rust_ty) -> Self {
                Value::$variant(v)
            }
        }
        impl ::core::convert::TryFrom<Value> for $rust_ty {
            type Error = $crate::RuntimeError;
            fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
                match v {
                    Value::$variant(x) => Ok(x),
                    other => Err($crate::RuntimeError::msg(format!(
                        "expected Value::{}, got {other:?}",
                        stringify!($variant),
                    ))),
                }
            }
        }
    };
}

impl_value_prim!(bool, Bool);
impl_value_prim!(i8, S8);
impl_value_prim!(i16, S16);
impl_value_prim!(i32, S32);
impl_value_prim!(i64, S64);
impl_value_prim!(u8, U8);
impl_value_prim!(u16, U16);
impl_value_prim!(u32, U32);
impl_value_prim!(u64, U64);
impl_value_prim!(f32, F32);
impl_value_prim!(f64, F64);
impl_value_prim!(char, Char);
impl_value_prim!(String, String);

impl From<()> for Value {
    fn from(_: ()) -> Self {
        Value::Unit
    }
}

impl ::core::convert::TryFrom<Value> for () {
    type Error = crate::RuntimeError;
    fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
        match v {
            Value::Unit => Ok(()),
            other => Err(crate::RuntimeError::msg(format!(
                "expected Value::Unit, got {other:?}"
            ))),
        }
    }
}

// ---- Resource<T> <-> Value::Resource (2026-09-28) ----
//
// Bindgen arc Slice 3c — resource-method dispatch needs
// typed `Resource<T>` to lower/lift through `Value` at
// call_export boundaries. The store_id side is stubbed as 0
// here; the adapter's own dispatcher lifts to the real
// store id at the dispatch boundary. Consumer code never
// sees store_id.

impl<T> ::core::convert::From<crate::Resource<T>> for Value {
    fn from(r: crate::Resource<T>) -> Self {
        Value::Resource {
            store_id: 0,
            handle_id: u64::from(r.handle()),
        }
    }
}

impl<T> ::core::convert::TryFrom<Value> for crate::Resource<T> {
    type Error = crate::RuntimeError;
    fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
        match v {
            Value::Resource {
                handle_id, ..
            } => Ok(crate::Resource::<T>::from_raw(handle_id as u32, true)),
            other => Err(crate::RuntimeError::msg(format!(
                "expected Value::Resource, got {other:?}"
            ))),
        }
    }
}

// ---- Result<T, E> <-> Value::Result (2026-09-28) ----
//
// Bindgen arc Slice 7 pilot — WIT `result<T, E>` (and its
// no-payload variants `result<_, E>` / `result<T, _>` /
// `result<_, _>`) lowers to `Result<T, E>` in Rust. The
// underlying `Value::Result(Result<Option<Box<Value>>, Option<Box<Value>>>)`
// carries `None` payload for the no-payload legs. `()`'s
// `From`/`TryFrom` impls above handle the unit-typed leg
// on the Rust side.

impl<T, E> ::core::convert::From<::core::result::Result<T, E>> for Value
where
    T: Into<Value>,
    E: Into<Value>,
{
    fn from(r: ::core::result::Result<T, E>) -> Self {
        match r {
            Ok(v) => Value::Result(Ok(Some(Box::new(v.into())))),
            Err(e) => Value::Result(Err(Some(Box::new(e.into())))),
        }
    }
}

impl<T, E> ::core::convert::TryFrom<Value> for ::core::result::Result<T, E>
where
    T: ::core::convert::TryFrom<Value, Error = crate::RuntimeError>,
    E: ::core::convert::TryFrom<Value, Error = crate::RuntimeError>,
{
    type Error = crate::RuntimeError;
    fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
        match v {
            Value::Result(Ok(payload)) => {
                let inner = payload
                    .map(|b| *b)
                    .unwrap_or(Value::Unit);
                let t = T::try_from(inner)?;
                Ok(Ok(t))
            }
            Value::Result(Err(payload)) => {
                let inner = payload
                    .map(|b| *b)
                    .unwrap_or(Value::Unit);
                let e = E::try_from(inner)?;
                Ok(Err(e))
            }
            other => Err(crate::RuntimeError::msg(format!(
                "expected Value::Result, got {other:?}"
            ))),
        }
    }
}

// ---- Option<T> <-> Value::Option (2026-09-28) ----

impl<T> ::core::convert::From<::core::option::Option<T>> for Value
where
    T: Into<Value>,
{
    fn from(o: ::core::option::Option<T>) -> Self {
        Value::Option(o.map(|v| Box::new(v.into())))
    }
}

impl<T> ::core::convert::TryFrom<Value> for ::core::option::Option<T>
where
    T: ::core::convert::TryFrom<Value, Error = crate::RuntimeError>,
{
    type Error = crate::RuntimeError;
    fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
        match v {
            Value::Option(None) => Ok(None),
            Value::Option(Some(inner)) => Ok(Some(T::try_from(*inner)?)),
            other => Err(crate::RuntimeError::msg(format!(
                "expected Value::Option, got {other:?}"
            ))),
        }
    }
}

// ---- Tuple <-> Value::Tuple (2026-09-28) ----
//
// Cover arities up to 4 — matches the bindgen emitter's
// `emit_type_def_body` tuple shape.

macro_rules! impl_value_tuple {
    ( $( ($($T:ident $idx:tt),+) ),+ $(,)? ) => {
        $(
            impl<$($T),+> ::core::convert::From<($($T,)+)> for Value
            where
                $($T: Into<Value>,)+
            {
                fn from(t: ($($T,)+)) -> Self {
                    Value::Tuple(vec![ $( t.$idx.into() ),+ ])
                }
            }

            impl<$($T),+> ::core::convert::TryFrom<Value> for ($($T,)+)
            where
                $($T: ::core::convert::TryFrom<Value, Error = crate::RuntimeError>,)+
            {
                type Error = crate::RuntimeError;
                fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
                    match v {
                        Value::Tuple(items) => {
                            let arity = 0 $( + { let _ = stringify!($idx); 1 } )+;
                            if items.len() != arity {
                                return Err(crate::RuntimeError::msg(format!(
                                    "expected Value::Tuple of arity {}, got {}",
                                    arity, items.len()
                                )));
                            }
                            let mut it = items.into_iter();
                            Ok(( $( { let _ = stringify!($idx); $T::try_from(it.next().unwrap())? }, )+ ))
                        }
                        other => Err(crate::RuntimeError::msg(format!(
                            "expected Value::Tuple, got {other:?}"
                        ))),
                    }
                }
            }
        )+
    };
}

impl_value_tuple! {
    (A 0, B 1),
    (A 0, B 1, C 2),
    (A 0, B 1, C 2, D 3),
}

// ---- Vec<T> <-> Value::List / Value::Bytes (2026-09-28) ----
//
// Bindgen arc Slice 3g — WIT `list<T>` lowers to `Vec<T>` in
// Rust for every element type. On lower we produce
// `Value::List`; the adapter re-canonicalises `list<u8>` to
// `Value::Bytes` internally to keep the zero-copy path hot.
// On lift we accept either variant — `Value::Bytes` is
// unpacked byte-by-byte through `T::try_from(Value::U8(_))`,
// which succeeds for T = u8 and fails cleanly for any
// other T (WIT would never hand `list<T>` back as Bytes
// unless T = u8, so a mismatched-type error there IS the
// right diagnostic).
//
// A previous specialisation lowered `Vec<u8>` directly to
// `Value::Bytes` — dropped in favour of this uniform path
// because a specific `From<Vec<u8>>` alongside a generic
// `From<Vec<T>>` overlaps (Rust rejects without
// specialisation). Semantic equivalence holds since
// adapters lift Bytes ↔ List transparently.

impl<T> ::core::convert::From<::std::vec::Vec<T>> for Value
where
    T: Into<Value>,
{
    fn from(v: ::std::vec::Vec<T>) -> Self {
        Value::List(v.into_iter().map(Into::into).collect())
    }
}

impl<T> ::core::convert::TryFrom<Value> for ::std::vec::Vec<T>
where
    T: ::core::convert::TryFrom<Value, Error = crate::RuntimeError>,
{
    type Error = crate::RuntimeError;
    fn try_from(v: Value) -> ::core::result::Result<Self, Self::Error> {
        match v {
            Value::List(items) => items.into_iter().map(T::try_from).collect(),
            Value::Bytes(bytes) => bytes
                .iter()
                .map(|b| T::try_from(Value::U8(*b)))
                .collect(),
            other => Err(crate::RuntimeError::msg(format!(
                "expected Value::List or Value::Bytes for Vec<T>, got {other:?}"
            ))),
        }
    }
}
