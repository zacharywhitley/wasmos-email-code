//! The bridge traits between Rust custom types (enums, records,
//! variants…) and the [`crate::Value`] taxonomy (ADR-0029 Phase
//! 6.7.d.x).
//!
//! ## The [`WitBridge`] trait — the unified surface
//!
//! Any Rust type that can convert to/from [`Value`] implements
//! [`WitBridge`]. Two `Self: Sized`-returning associated fns:
//!
//!   * [`WitBridge::from_value`] — lift a `Value` into `Self`.
//!   * [`WitBridge::to_value`] — lower `Self` into a `Value`.
//!
//! [`WitEnum`] and [`WitRecord`] (Phase 6.7.d.2) are **marker
//! supertraits** above `WitBridge` — they carry no methods of
//! their own, they exist so a consumer can express "this is an
//! enum-shaped bridge" vs "this is a record-shaped bridge" as a
//! tag in trait-object bounds when needed. The `#[derive(WitEnum)]`
//! and `#[derive(WitRecord)]` proc-macros generate BOTH the
//! `impl WitBridge` (with the concrete conversion logic) AND the
//! corresponding marker impl.
//!
//! ## The `#[host_iface]` auto-integration story
//!
//! Once a type implements [`WitBridge`], it is a valid arg or
//! return type for `#[host_iface]`-annotated methods (Phase
//! 6.7.d.1 macro integration). The classifier falls back to the
//! WitBridge bridge for any type name it doesn't recognize as a
//! primitive or container — the failure mode for a non-WitBridge
//! type is a clean rustc "trait `WitBridge` is not implemented for
//! `Foo`" at the generated call site.
//!
//! ## Variant + field naming
//!
//! - Enum variants: Rust `PascalCase` → WIT `kebab-case`
//!   (`Loglevel::DebugInfo` → `"debug-info"`). Override per-variant
//!   with `#[wit_variant("...")]`.
//! - Record fields: Rust `snake_case` → WIT `kebab-case`
//!   (`default_value` → `"default-value"`). Override per-field
//!   with `#[wit_field("...")]`.

use crate::error::{RuntimeError, RuntimeResult};
use crate::host_imports::HostCallContext;
use crate::resource::{HostResourceType, Resource};
use crate::value::Value;

/// The ctx-aware sibling of [`WitBridge`] — the base of the
/// bridge hierarchy after the Phase 6.12 Session 3b restructure.
///
/// Every WitBridge type must ALSO implement `WitBridgeCtx`
/// (enforced by the [`WitBridge`] supertrait bound below).
/// Non-resource types typically emit a trivial forwarder that
/// ignores `ctx`; resource-carrying types route through
/// [`HostCallContext::new_typed_resource`] /
/// [`HostCallContext::typed_resource_rep`].
///
/// # History
///
/// * Phase 6.12 Session 1 introduced this trait as an additive
///   sibling with a blanket `impl<T: WitBridge> WitBridgeCtx for T`
///   forwarder — every WitBridge type got WitBridgeCtx for free.
/// * Session 3b removes that blanket because it coherence-
///   conflicted with any `impl<T: WitBridgeCtx> WitBridgeCtx for
///   Container<T>` (Option, Vec, tuples, …) — Rust would see two
///   impls for `Container<Foo>` where `Foo: WitBridge`.
/// * The migration replacement: every WitBridge impl (both
///   hand-written and derive-generated) now emits a companion
///   WitBridgeCtx forwarder explicitly. Container `WitBridgeCtx`
///   impls take `T: WitBridgeCtx` bounds and coexist cleanly.
///
/// # Return-type asymmetry
///
/// `to_value_ctx` returns `RuntimeResult<Value>` (unlike
/// `to_value` which returns `Value`) because ctx-mediated
/// resource-table allocation can fail. Non-resource paths never
/// surface that error at runtime (the forwarder always emits
/// `Ok(...)`).
pub trait WitBridgeCtx: Sized {
    /// Lift a `Value` into `Self`, using `ctx` for any
    /// resource-handle lookups the type needs. Returns a
    /// [`RuntimeError`] naming the expected shape when the
    /// passed `Value` doesn't match.
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self>;

    /// Lower `Self` into a `Value`, using `ctx` for any
    /// resource-handle registrations the type needs. Returns
    /// `Err` when the ctx-side allocation fails.
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value>;
}

/// The unified bridge trait between a Rust custom type and
/// [`crate::Value`]. Implemented via `#[derive(WitEnum)]` /
/// `#[derive(WitRecord)]` (Phase 6.7.d.x) or by hand for
/// unusual shapes.
///
/// # Supertrait
///
/// After Phase 6.12 Session 3b, every `WitBridge` type must also
/// implement [`WitBridgeCtx`] (supertrait bound). Derives emit
/// the WitBridgeCtx forwarder automatically; hand-written
/// WitBridge impls need a companion forwarder impl (typically
/// two lines calling `to_value()` / `from_value()`).
///
/// # Methods
///
/// Sync methods — value conversion is pure structural mapping,
/// never I/O.
pub trait WitBridge: WitBridgeCtx {
    /// Lift a `Value` into `Self`. Returns a [`RuntimeError`]
    /// naming the expected shape when the passed `Value` doesn't
    /// match.
    fn from_value(value: Value) -> RuntimeResult<Self>;

    /// Lower `Self` into a `Value`.
    fn to_value(&self) -> Value;
}

/// Marker supertrait for unit-variant Rust enums bridged via
/// `#[derive(WitEnum)]` (Phase 6.7.d.1). Carries no methods of
/// its own — the conversion logic lives on [`WitBridge`]. Use as
/// a bound (`T: WitEnum`) when you want to accept only enum-shaped
/// bridges, not records or variants.
pub trait WitEnum: WitBridge {}

/// Marker supertrait for named-field Rust structs bridged via
/// `#[derive(WitRecord)]` (Phase 6.7.d.2). Carries no methods of
/// its own — the conversion logic lives on [`WitBridge`]. Use as
/// a bound (`T: WitRecord`) when you want to accept only
/// record-shaped bridges, not enums or variants.
pub trait WitRecord: WitBridge {}

/// Marker supertrait for Rust enums with payloaded cases bridged
/// via `#[derive(WitVariant)]` (Phase 6.7.d.3). Carries no methods
/// of its own — the conversion logic lives on [`WitBridge`]. Use
/// as a bound (`T: WitVariant`) when you want to accept only
/// tagged-variant bridges. WIT `variant` type maps here; WIT `enum`
/// (unit-only variants) maps to [`WitEnum`] via `Value::Enum`
/// instead.
pub trait WitVariant: WitBridge {}

/// Marker supertrait for Rust structs with all-bool fields
/// bridged via `#[derive(WitFlags)]`. Carries no methods of its
/// own — the conversion logic lives on [`WitBridge`]. Use as a
/// bound (`T: WitFlags`) when you want to accept only flag-set
/// bridges. WIT `flags` type maps here — a named-set-of-booleans
/// where each true field emits its name in `Value::Flags`.
pub trait WitFlags: WitBridge {}

// ─── Direct impl: Resource<T> — the type that DEMANDS ctx ────────
//
// Resource<T> deliberately does NOT implement WitBridge (there's
// no way to marshal a resource handle without ctx access). It
// implements only WitBridgeCtx, routing through the same
// new_typed_resource / typed_resource_rep API that #[host_iface]'s
// top-level Resource<T> arg/return classifier already uses.

impl<T: HostResourceType> WitBridgeCtx for Resource<T> {
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        let rep = ctx.typed_resource_rep::<T>(&value)?;
        // owned: true matches the top-level Resource<T> arg
        // classifier's default in the #[host_iface] macro.
        Ok(Resource::<T>::from_raw(rep, true))
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        ctx.new_typed_resource::<T>(self.handle())
    }
}

/// Helper for derive-generated code to produce a clean
/// "value was not a Value::Enum" error naming the actual value's
/// variant. Not part of the public consumer surface; the derive
/// emits calls to this so its error taxonomy stays consistent.
#[doc(hidden)]
pub fn wit_enum_not_enum(type_name: &str, got: &Value) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitEnum::from_value for {type_name}: expected Value::Enum, got {got:?}"
    ))
}

/// Helper for derive-generated code to produce a clean
/// "enum variant does not exist on the Rust type" error. Not part
/// of the public consumer surface.
#[doc(hidden)]
pub fn wit_enum_unknown_variant(type_name: &str, got: &str, expected: &[&str]) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitEnum::from_value for {type_name}: unknown variant {got:?} — expected \
         one of {expected:?}"
    ))
}

/// Helper for derive-generated code — "the input Value was not a
/// Value::Record" error naming the type. Phase 6.7.d.2. Not part
/// of the public consumer surface.
#[doc(hidden)]
pub fn wit_record_not_record(type_name: &str, got: &Value) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitRecord::from_value for {type_name}: expected Value::Record, got {got:?}"
    ))
}

/// Helper for derive-generated code — "the record was missing a
/// required field" error naming the type + field. Phase 6.7.d.2.
#[doc(hidden)]
pub fn wit_record_missing_field(type_name: &str, field: &str) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitRecord::from_value for {type_name}: missing required field {field:?}"
    ))
}

/// Helper for derive-generated code — "the input Value was not a
/// Value::Variant" error naming the type. Phase 6.7.d.3.
#[doc(hidden)]
pub fn wit_variant_not_variant(type_name: &str, got: &Value) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitVariant::from_value for {type_name}: expected Value::Variant, got {got:?}"
    ))
}

/// Helper for derive-generated code — "the variant discriminant
/// isn't one this enum recognises" error naming the type + case
/// + expected set. Phase 6.7.d.3.
#[doc(hidden)]
pub fn wit_variant_unknown_case(type_name: &str, got: &str, expected: &[&str]) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitVariant::from_value for {type_name}: unknown case {got:?} — expected \
         one of {expected:?}"
    ))
}

/// Helper for derive-generated code — "case expected a payload but
/// the Value::Variant didn't carry one" error. Phase 6.7.d.3.
#[doc(hidden)]
pub fn wit_variant_missing_payload(type_name: &str, case: &str) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitVariant::from_value for {type_name}: case {case:?} expected a payload but \
         Value::Variant.payload was None"
    ))
}

/// Helper for derive-generated code — "case is unit-shaped but the
/// Value::Variant carried an unexpected payload" error.
/// Phase 6.7.d.3.
#[doc(hidden)]
pub fn wit_variant_unexpected_payload(type_name: &str, case: &str, got: &Value) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitVariant::from_value for {type_name}: case {case:?} is a unit case but \
         Value::Variant.payload = Some({got:?}) — expected None"
    ))
}

/// Helper for derive-generated code — "the input Value was not a
/// Value::Flags" error naming the type. Phase (post-6.7.e).
#[doc(hidden)]
pub fn wit_flags_not_flags(type_name: &str, got: &Value) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitFlags::from_value for {type_name}: expected Value::Flags, got {got:?}"
    ))
}

/// Helper for derive-generated code — "the wire named a flag this
/// Rust type doesn't have" error naming the type + offending flag +
/// expected set. Phase (post-6.7.e).
#[doc(hidden)]
pub fn wit_flags_unknown_flag(type_name: &str, got: &str, expected: &[&str]) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitFlags::from_value for {type_name}: unknown flag {got:?} — expected \
         one of {expected:?}"
    ))
}

// ─── Blanket WitBridge impls for the built-in value taxonomy ───
// Phase 6.7.d.2. These are what make struct fields typed under
// `#[derive(WitRecord)]` — a struct field of type `String` /
// `u32` / `Value` works without the consumer writing its own
// WitBridge impl.
//
// Rationale: the primitive lift/lower shape is EXACTLY what the
// #[host_iface] classifier's Primitive/Value cases emit for
// method args/returns. Exposing the same conversion via WitBridge
// lets #[derive(WitRecord)] recurse over field types uniformly.

macro_rules! impl_wit_bridge_primitive {
    ($rust:ty, $variant:ident, $rust_ty_name:literal) => {
        // Phase 6.12 Session 3b — companion WitBridgeCtx forwarder
        // (supertrait requirement). Consumers can call
        // `.to_value_ctx(ctx)?` on any primitive; the ctx is
        // ignored.
        impl WitBridgeCtx for $rust {
            fn from_value_ctx(value: Value, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
                <Self as WitBridge>::from_value(value)
            }
            fn to_value_ctx(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
                Ok(<Self as WitBridge>::to_value(self))
            }
        }
        impl WitBridge for $rust {
            fn from_value(value: Value) -> RuntimeResult<Self> {
                match value {
                    Value::$variant(v) => Ok(v),
                    other => Err(RuntimeError::msg(format!(
                        "WitBridge<{}>::from_value: expected Value::{}, got {other:?}",
                        $rust_ty_name,
                        stringify!($variant),
                    ))),
                }
            }
            fn to_value(&self) -> Value {
                Value::$variant((*self).clone())
            }
        }
    };
}

impl_wit_bridge_primitive!(bool, Bool, "bool");
impl_wit_bridge_primitive!(i8, S8, "i8");
impl_wit_bridge_primitive!(i16, S16, "i16");
impl_wit_bridge_primitive!(i32, S32, "i32");
impl_wit_bridge_primitive!(i64, S64, "i64");
impl_wit_bridge_primitive!(u8, U8, "u8");
impl_wit_bridge_primitive!(u16, U16, "u16");
impl_wit_bridge_primitive!(u32, U32, "u32");
impl_wit_bridge_primitive!(u64, U64, "u64");
impl_wit_bridge_primitive!(f32, F32, "f32");
impl_wit_bridge_primitive!(f64, F64, "f64");
impl_wit_bridge_primitive!(char, Char, "char");
impl_wit_bridge_primitive!(String, String, "String");

// `Value` itself — the identity bridge. Lets a struct field of
// type `Value` (raw pass-through) participate in WitRecord.
impl WitBridgeCtx for Value {
    fn from_value_ctx(value: Value, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        Ok(value)
    }
    fn to_value_ctx(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        Ok(self.clone())
    }
}
impl WitBridge for Value {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        Ok(value)
    }
    fn to_value(&self) -> Value {
        self.clone()
    }
}

// ─── Container blanket impls ─────────────────────────────────
// Phase 6.7.d.2.b. Every `T: WitBridge` composes as `Option<T>` or
// `Vec<T>` via delegation — no per-type impl needed. `Bytes` gets
// its own impl so consumers who want `Value::Bytes` semantics
// (single-payload byte blob) have a distinct field type from
// `Vec<u8>` (list-of-U8 elements).
//
// NOTE ON WIRE FORMAT DIVERGENCE — a struct field of type
// `Vec<u8>` uses `Value::List(Value::U8*)` here, whereas the
// `#[host_iface]` classifier's Vec<u8> arg/return path emits
// `Value::Bytes`. Adapters treat both as wire-interchangeable,
// but consumer code that distinguishes should use `Bytes` for
// blob semantics in WitRecord fields.

use bytes::Bytes;

// Option<T>: WitBridgeCtx — the generic ctx impl. Takes
// `T: WitBridgeCtx` so it composes with Resource<T> and
// #[wit_ctx]-derived types AS WELL AS with plain WitBridge
// types (which satisfy WitBridgeCtx via the supertrait
// requirement + their derive's forwarder). Phase 6.12 Session 3b.
impl<T: WitBridgeCtx> WitBridgeCtx for Option<T> {
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        match value {
            Value::Option(inner) => match inner {
                None => Ok(None),
                Some(boxed) => Ok(Some(T::from_value_ctx(*boxed, ctx)?)),
            },
            other => Err(RuntimeError::msg(format!(
                "WitBridgeCtx<Option<T>>::from_value_ctx: expected Value::Option, got {other:?}"
            ))),
        }
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        Ok(Value::Option(match self.as_ref() {
            None => None,
            Some(v) => Some(Box::new(v.to_value_ctx(ctx)?)),
        }))
    }
}

impl<T: WitBridge> WitBridge for Option<T> {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::Option(inner) => match inner {
                None => Ok(None),
                Some(boxed) => Ok(Some(T::from_value(*boxed)?)),
            },
            other => Err(RuntimeError::msg(format!(
                "WitBridge<Option<T>>::from_value: expected Value::Option, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        Value::Option(self.as_ref().map(|inner| Box::new(inner.to_value())))
    }
}

// Vec<T>: WitBridgeCtx — sibling to the Option impl above.
impl<T: WitBridgeCtx> WitBridgeCtx for Vec<T> {
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        match value {
            Value::List(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    out.push(T::from_value_ctx(e, ctx)?);
                }
                Ok(out)
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridgeCtx<Vec<T>>::from_value_ctx: expected Value::List, got {other:?}"
            ))),
        }
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        let mut out = Vec::with_capacity(self.len());
        for e in self {
            out.push(e.to_value_ctx(ctx)?);
        }
        Ok(Value::List(out))
    }
}

impl<T: WitBridge> WitBridge for Vec<T> {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::List(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    out.push(T::from_value(e)?);
                }
                Ok(out)
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridge<Vec<T>>::from_value: expected Value::List, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        Value::List(self.iter().map(WitBridge::to_value).collect())
    }
}

// [T; N]: WitBridgeCtx / WitBridge — the fixed-length-list shape
// (WIT `list<T, N>` grammar, distinct from `list<T>` above).
// Lifts / lowers against [`Value::FixedLengthList`]. Arity is
// checked at lift time; mismatch surfaces as a clean
// `RuntimeError::msg` naming both the expected N and the observed
// element count.
//
// Landed as part of the D2 polish pass (2026-09-02). The Value
// variant existed prior to this impl — this is the WitBridge
// coverage the "Optional WitBridge shapes" polish item flagged.
impl<T: WitBridgeCtx, const N: usize> WitBridgeCtx for [T; N] {
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        match value {
            Value::FixedLengthList(elems) => {
                if elems.len() != N {
                    return Err(RuntimeError::msg(format!(
                        "WitBridgeCtx<[T; {N}]>::from_value_ctx: expected {N} elements, got {}",
                        elems.len()
                    )));
                }
                let mut out: Vec<T> = Vec::with_capacity(N);
                for e in elems {
                    out.push(T::from_value_ctx(e, ctx)?);
                }
                out.try_into().map_err(|_| {
                    RuntimeError::msg(
                        "WitBridgeCtx<[T; N]>::from_value_ctx: internal Vec->array collection failed",
                    )
                })
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridgeCtx<[T; {N}]>::from_value_ctx: expected Value::FixedLengthList, got {other:?}"
            ))),
        }
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        let mut out = Vec::with_capacity(N);
        for e in self {
            out.push(e.to_value_ctx(ctx)?);
        }
        Ok(Value::FixedLengthList(out))
    }
}

impl<T: WitBridge, const N: usize> WitBridge for [T; N] {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::FixedLengthList(elems) => {
                if elems.len() != N {
                    return Err(RuntimeError::msg(format!(
                        "WitBridge<[T; {N}]>::from_value: expected {N} elements, got {}",
                        elems.len()
                    )));
                }
                let mut out: Vec<T> = Vec::with_capacity(N);
                for e in elems {
                    out.push(T::from_value(e)?);
                }
                out.try_into().map_err(|_| {
                    RuntimeError::msg(
                        "WitBridge<[T; N]>::from_value: internal Vec->array collection failed",
                    )
                })
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridge<[T; {N}]>::from_value: expected Value::FixedLengthList, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        Value::FixedLengthList(self.iter().map(WitBridge::to_value).collect())
    }
}

impl WitBridgeCtx for Bytes {
    fn from_value_ctx(value: Value, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        <Self as WitBridge>::from_value(value)
    }
    fn to_value_ctx(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        Ok(<Self as WitBridge>::to_value(self))
    }
}
impl WitBridge for Bytes {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::Bytes(b) => Ok(b),
            // Empty `list<u8>` from the wasmtime lift path lands
            // as `Value::List(vec![])` (the `list<u8>`→`Value::Bytes`
            // fast path in `runtime/wasmtime/v48/src/value.rs` fires
            // only for NON-empty lists — else empty `list<record>`
            // would incorrectly canonicalise to `Value::Bytes(b"")`
            // too, and Vec-typed fields would reject it). Accepting
            // an empty Value::List here keeps Bytes-typed fields
            // symmetric across the empty/non-empty split.
            Value::List(elems) if elems.is_empty() => Ok(Bytes::new()),
            other => Err(RuntimeError::msg(format!(
                "WitBridge<Bytes>::from_value: expected Value::Bytes, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        Value::Bytes(self.clone())
    }
}

// ─── Tuple blanket impls ─────────────────────────────────────
// Phase (post-6.7.e) — Rust tuple types `(A, B, ..., N)` where
// every element is `WitBridge` compose as `WitBridge` themselves,
// lifting/lowering against `Value::Tuple(Vec<Value>)`. Positional
// heterogeneous — element I's Rust type is the I-th argument.
//
// WIT `tuple<A, B, C>` maps here; the shape is distinct from
// `Vec<T>` (which is homogeneous — `Value::List`). Arities 2-6
// cover the common cases in the WIT type system; extend the
// macro invocation below if a workload asks for higher arities.
//
// Arity mismatch (guest sent fewer / more elements than the Rust
// tuple declares) and per-position type mismatch (element I isn't
// the right Value variant) surface as clean `RuntimeError::msg`
// naming the tuple arity + position + inner error.

macro_rules! impl_wit_bridge_tuple {
    // ARITY is the tuple's arity (compile-time int literal used
    // only in error messages); NAMES is the space-separated list
    // of TypeParam,binding identifiers per position.
    ($ARITY:literal, $($T:ident $idx:tt),+ $(,)?) => {
        // Phase 6.12 Session 3b — WitBridgeCtx generic over
        // T: WitBridgeCtx per position, so tuples of Resource<T>
        // (or any WitBridgeCtx-only type) work.
        impl<$($T: WitBridgeCtx),+> WitBridgeCtx for ($($T,)+) {
            fn from_value_ctx(
                value: Value,
                ctx: &mut HostCallContext<'_>,
            ) -> RuntimeResult<Self> {
                let Value::Tuple(elems) = value else {
                    return Err(RuntimeError::msg(format!(
                        "WitBridgeCtx<{}-tuple>::from_value_ctx: expected Value::Tuple, got {value:?}",
                        $ARITY,
                    )));
                };
                if elems.len() != $ARITY {
                    return Err(RuntimeError::msg(format!(
                        "WitBridgeCtx<{}-tuple>::from_value_ctx: expected {} elements, got {}",
                        $ARITY, $ARITY, elems.len(),
                    )));
                }
                let mut __iter = elems.into_iter();
                Ok((
                    $(
                        <$T as WitBridgeCtx>::from_value_ctx(__iter.next().unwrap(), ctx)
                            .map_err(|e| RuntimeError::msg(format!(
                                "WitBridgeCtx<{}-tuple>::from_value_ctx: element {}: {}",
                                $ARITY, $idx, e,
                            )))?,
                    )+
                ))
            }
            fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
                Ok(Value::Tuple(::std::vec![
                    $(
                        self.$idx.to_value_ctx(ctx)?,
                    )+
                ]))
            }
        }
        impl<$($T: WitBridge),+> WitBridge for ($($T,)+) {
            fn from_value(value: Value) -> RuntimeResult<Self> {
                let Value::Tuple(elems) = value else {
                    return Err(RuntimeError::msg(format!(
                        "WitBridge<{}-tuple>::from_value: expected Value::Tuple, got {value:?}",
                        $ARITY,
                    )));
                };
                if elems.len() != $ARITY {
                    return Err(RuntimeError::msg(format!(
                        "WitBridge<{}-tuple>::from_value: expected {} elements, got {}",
                        $ARITY, $ARITY, elems.len(),
                    )));
                }
                let mut __iter = elems.into_iter();
                Ok((
                    $(
                        <$T as WitBridge>::from_value(__iter.next().unwrap())
                            .map_err(|e| RuntimeError::msg(format!(
                                "WitBridge<{}-tuple>::from_value: element {}: {}",
                                $ARITY, $idx, e,
                            )))?,
                    )+
                ))
            }
            fn to_value(&self) -> Value {
                Value::Tuple(::std::vec![
                    $(
                        self.$idx.to_value(),
                    )+
                ])
            }
        }
    };
}

impl_wit_bridge_tuple!(2, A 0, B 1);
impl_wit_bridge_tuple!(3, A 0, B 1, C 2);
impl_wit_bridge_tuple!(4, A 0, B 1, C 2, D 3);
impl_wit_bridge_tuple!(5, A 0, B 1, C 2, D 3, E 4);
impl_wit_bridge_tuple!(6, A 0, B 1, C 2, D 3, E 4, F 5);

// ─── Map blanket impls (HashMap + BTreeMap) ──────────────────
// Both container types map to `Value::Map(Vec<(Value, Value)>)`.
// HashMap for common use (hash-based, faster access); BTreeMap
// for consumers wanting diff-stable wire order (iteration is
// key-sorted).
//
// WIT `map<K, V>` says key uniqueness is a WIT-type-check
// concern, not enforced at the value level — a wire Value::Map
// carrying duplicate keys lifts into the map's last-key-wins
// semantics (both HashMap::insert and BTreeMap::insert
// overwrite prior entries). Adapters may reject duplicate keys
// higher up if the WIT type-check does.
//
// K bounds:
//   * HashMap requires `K: Hash + Eq` — the standard bound.
//   * BTreeMap requires `K: Ord`.
// Both further require `K: WitBridge` for the per-key lift/
// lower. Common K types (String, primitives) satisfy both.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

impl<K, V> WitBridgeCtx for HashMap<K, V>
where
    K: WitBridgeCtx + Hash + Eq,
    V: WitBridgeCtx,
{
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        match value {
            Value::Map(pairs) => {
                let mut out = HashMap::with_capacity(pairs.len());
                for (kv, vv) in pairs {
                    let k = K::from_value_ctx(kv, ctx).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridgeCtx<HashMap<K, V>>::from_value_ctx: key: {e}"
                        ))
                    })?;
                    let v = V::from_value_ctx(vv, ctx).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridgeCtx<HashMap<K, V>>::from_value_ctx: value: {e}"
                        ))
                    })?;
                    out.insert(k, v);
                }
                Ok(out)
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridgeCtx<HashMap<K, V>>::from_value_ctx: expected Value::Map, got {other:?}"
            ))),
        }
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        let mut pairs = Vec::with_capacity(self.len());
        for (k, v) in self.iter() {
            pairs.push((k.to_value_ctx(ctx)?, v.to_value_ctx(ctx)?));
        }
        Ok(Value::Map(pairs))
    }
}

impl<K, V> WitBridge for HashMap<K, V>
where
    K: WitBridge + Hash + Eq,
    V: WitBridge,
{
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::Map(pairs) => {
                let mut out = HashMap::with_capacity(pairs.len());
                for (kv, vv) in pairs {
                    let k = K::from_value(kv).map_err(|e| {
                        RuntimeError::msg(format!("WitBridge<HashMap<K, V>>::from_value: key: {e}"))
                    })?;
                    let v = V::from_value(vv).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridge<HashMap<K, V>>::from_value: value: {e}"
                        ))
                    })?;
                    out.insert(k, v);
                }
                Ok(out)
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridge<HashMap<K, V>>::from_value: expected Value::Map, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        Value::Map(
            self.iter()
                .map(|(k, v)| (k.to_value(), v.to_value()))
                .collect(),
        )
    }
}

impl<K, V> WitBridgeCtx for BTreeMap<K, V>
where
    K: WitBridgeCtx + Ord,
    V: WitBridgeCtx,
{
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        match value {
            Value::Map(pairs) => {
                let mut out = BTreeMap::new();
                for (kv, vv) in pairs {
                    let k = K::from_value_ctx(kv, ctx).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridgeCtx<BTreeMap<K, V>>::from_value_ctx: key: {e}"
                        ))
                    })?;
                    let v = V::from_value_ctx(vv, ctx).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridgeCtx<BTreeMap<K, V>>::from_value_ctx: value: {e}"
                        ))
                    })?;
                    out.insert(k, v);
                }
                Ok(out)
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridgeCtx<BTreeMap<K, V>>::from_value_ctx: expected Value::Map, got {other:?}"
            ))),
        }
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        // BTreeMap iteration is key-sorted — diff-stable wire.
        let mut pairs = Vec::with_capacity(self.len());
        for (k, v) in self.iter() {
            pairs.push((k.to_value_ctx(ctx)?, v.to_value_ctx(ctx)?));
        }
        Ok(Value::Map(pairs))
    }
}

impl<K, V> WitBridge for BTreeMap<K, V>
where
    K: WitBridge + Ord,
    V: WitBridge,
{
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::Map(pairs) => {
                let mut out = BTreeMap::new();
                for (kv, vv) in pairs {
                    let k = K::from_value(kv).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridge<BTreeMap<K, V>>::from_value: key: {e}"
                        ))
                    })?;
                    let v = V::from_value(vv).map_err(|e| {
                        RuntimeError::msg(format!(
                            "WitBridge<BTreeMap<K, V>>::from_value: value: {e}"
                        ))
                    })?;
                    out.insert(k, v);
                }
                Ok(out)
            }
            other => Err(RuntimeError::msg(format!(
                "WitBridge<BTreeMap<K, V>>::from_value: expected Value::Map, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        // BTreeMap iteration is key-sorted — diff-stable wire.
        Value::Map(
            self.iter()
                .map(|(k, v)| (k.to_value(), v.to_value()))
                .collect(),
        )
    }
}

// ─── Unit + Result blanket impls ─────────────────────────────
// Follow-on to the tuple landing — closes the `()` and
// `Result<T, E>` shapes in the marshalling surface.
//
// `()` is the empty-tuple / unit shape (Value::Unit). Distinct
// from the Phase 6.7.a `ReturnShape::Unit` classifier case
// (which handles `RuntimeResult<()>` methods by emitting
// `Ok(vec![])`); this impl is for `()` as a struct field / arg
// / return payload where the wire IS `Value::Unit`.
//
// `Result<T, E>` maps 1:1 to `Value::Result(Result<Option<Box<Value>>,
// Option<Box<Value>>>)`. Design decisions:
//   * to_value always emits `Some(Box::new(v.to_value()))` on
//     both arms — a Rust `Ok(t)` always has a payload, even if
//     `t == ()` (which lowers to Some(Value::Unit)).
//   * from_value on `Ok(None)` / `Err(None)` tries
//     `T::from_value(Value::Unit)` — succeeds for T = () (which
//     is exactly the `impl WitBridge for ()` above), errors
//     with T's own diagnostic otherwise. Adapters may
//     normalise `Some(Value::Unit)` ↔ `None` at the wire layer
//     if their WIT shape uses the no-payload variants.

impl WitBridgeCtx for () {
    fn from_value_ctx(value: Value, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        <Self as WitBridge>::from_value(value)
    }
    fn to_value_ctx(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        Ok(<Self as WitBridge>::to_value(self))
    }
}
impl WitBridge for () {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        match value {
            Value::Unit => Ok(()),
            other => Err(RuntimeError::msg(format!(
                "WitBridge<()>::from_value: expected Value::Unit, got {other:?}"
            ))),
        }
    }
    fn to_value(&self) -> Value {
        Value::Unit
    }
}

// Result<T, E>: WitBridgeCtx — Phase 6.12 Session 3b. Takes
// WitBridgeCtx bounds so a Result whose Ok or Err arm holds a
// Resource<T> (or a #[wit_ctx]-derived type) marshals through
// the ctx-mediated path.
impl<T: WitBridgeCtx, E: WitBridgeCtx> WitBridgeCtx for Result<T, E> {
    fn from_value_ctx(value: Value, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
        let Value::Result(inner) = value else {
            return Err(RuntimeError::msg(format!(
                "WitBridgeCtx<Result<T, E>>::from_value_ctx: expected Value::Result, got {value:?}"
            )));
        };
        match inner {
            Ok(payload) => {
                let t = match payload {
                    Some(boxed) => T::from_value_ctx(*boxed, ctx),
                    None => T::from_value_ctx(Value::Unit, ctx),
                }
                .map_err(|e| {
                    RuntimeError::msg(format!(
                        "WitBridgeCtx<Result<T, E>>::from_value_ctx: Ok payload: {e}"
                    ))
                })?;
                Ok(Ok(t))
            }
            Err(payload) => {
                let e = match payload {
                    Some(boxed) => E::from_value_ctx(*boxed, ctx),
                    None => E::from_value_ctx(Value::Unit, ctx),
                }
                .map_err(|inner_err| {
                    RuntimeError::msg(format!(
                        "WitBridgeCtx<Result<T, E>>::from_value_ctx: Err payload: {inner_err}"
                    ))
                })?;
                Ok(Err(e))
            }
        }
    }
    fn to_value_ctx(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
        // Session 14: same Value::Unit → None collapse as the
        // non-ctx WitBridge impl below (see rationale there).
        Ok(Value::Result(match self {
            Ok(t) => {
                let v = t.to_value_ctx(ctx)?;
                if matches!(v, Value::Unit) {
                    Ok(None)
                } else {
                    Ok(Some(Box::new(v)))
                }
            }
            Err(e) => {
                let v = e.to_value_ctx(ctx)?;
                if matches!(v, Value::Unit) {
                    Err(None)
                } else {
                    Err(Some(Box::new(v)))
                }
            }
        }))
    }
}

impl<T: WitBridge, E: WitBridge> WitBridge for Result<T, E> {
    fn from_value(value: Value) -> RuntimeResult<Self> {
        let Value::Result(inner) = value else {
            return Err(RuntimeError::msg(format!(
                "WitBridge<Result<T, E>>::from_value: expected Value::Result, got {value:?}"
            )));
        };
        match inner {
            Ok(payload) => {
                let t = match payload {
                    Some(boxed) => T::from_value(*boxed),
                    None => T::from_value(Value::Unit),
                }
                .map_err(|e| {
                    RuntimeError::msg(format!(
                        "WitBridge<Result<T, E>>::from_value: Ok payload: {e}"
                    ))
                })?;
                Ok(Ok(t))
            }
            Err(payload) => {
                let e = match payload {
                    Some(boxed) => E::from_value(*boxed),
                    None => E::from_value(Value::Unit),
                }
                .map_err(|inner_err| {
                    RuntimeError::msg(format!(
                        "WitBridge<Result<T, E>>::from_value: Err payload: {inner_err}"
                    ))
                })?;
                Ok(Err(e))
            }
        }
    }
    fn to_value(&self) -> Value {
        // ADR-0029 D2 Session 14 (2026-09-01): a WIT `result<_, E>`
        // (no ok payload — unit) MUST wire as `Value::Result(Ok(None))`,
        // not `Value::Result(Ok(Some(Value::Unit)))`. Wasmtime's
        // component-model async_bridge rejects the latter with
        // "payload provided to `ok` but not expected" when lifting
        // back to a WIT `result<_, E>`. Same collapse applied to the
        // Err arm for symmetry (a WIT `result<T, _>` never comes up
        // in practice but the wire-shape rule is the same).
        //
        // The `from_value` direction above already handles the
        // symmetric None→Unit fallback so round-tripping through
        // Value::Result(Ok(None)) reconstructs `Ok(())` cleanly.
        Value::Result(match self {
            Ok(t) => {
                let v = t.to_value();
                if matches!(v, Value::Unit) {
                    Ok(None)
                } else {
                    Ok(Some(Box::new(v)))
                }
            }
            Err(e) => {
                let v = e.to_value();
                if matches!(v, Value::Unit) {
                    Err(None)
                } else {
                    Err(Some(Box::new(v)))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hand-written impl to prove the trait shape works. Real
    // consumers derive it.
    #[derive(Debug, PartialEq)]
    enum Loglevel {
        Debug,
        Info,
        Warn,
        Error,
    }

    // A hand-written impl: WitBridge provides the methods,
    // WitEnum is the marker supertrait. Real consumers derive
    // both via `#[derive(WitEnum)]`.
    //
    // Phase 6.12 Session 3b — companion WitBridgeCtx forwarder
    // (supertrait requirement).
    impl WitBridgeCtx for Loglevel {
        fn from_value_ctx(value: Value, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Self> {
            <Self as WitBridge>::from_value(value)
        }
        fn to_value_ctx(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Value> {
            Ok(<Self as WitBridge>::to_value(self))
        }
    }
    impl WitBridge for Loglevel {
        fn from_value(value: Value) -> RuntimeResult<Self> {
            let Value::Enum(name) = value else {
                return Err(wit_enum_not_enum("Loglevel", &value));
            };
            match name.as_str() {
                "debug" => Ok(Loglevel::Debug),
                "info" => Ok(Loglevel::Info),
                "warn" => Ok(Loglevel::Warn),
                "error" => Ok(Loglevel::Error),
                other => Err(wit_enum_unknown_variant(
                    "Loglevel",
                    other,
                    &["debug", "info", "warn", "error"],
                )),
            }
        }
        fn to_value(&self) -> Value {
            Value::Enum(
                match self {
                    Loglevel::Debug => "debug",
                    Loglevel::Info => "info",
                    Loglevel::Warn => "warn",
                    Loglevel::Error => "error",
                }
                .to_string(),
            )
        }
    }
    impl WitEnum for Loglevel {}

    #[test]
    fn to_value_produces_kebab_case_enum() {
        assert_eq!(Loglevel::Info.to_value(), Value::Enum("info".to_string()));
    }

    #[test]
    fn from_value_lifts_known_variant() {
        assert_eq!(
            Loglevel::from_value(Value::Enum("warn".into())).unwrap(),
            Loglevel::Warn
        );
    }

    #[test]
    fn from_value_rejects_wrong_value_variant() {
        let err = Loglevel::from_value(Value::U32(1)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Loglevel"), "err: {msg}");
        assert!(msg.contains("Value::Enum"), "err: {msg}");
    }

    #[test]
    fn from_value_rejects_unknown_variant_naming_the_expected_set() {
        let err = Loglevel::from_value(Value::Enum("panic".into())).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("panic"), "err: {msg}");
        assert!(
            msg.contains("debug") && msg.contains("error"),
            "err missing expected set: {msg}"
        );
    }
}
