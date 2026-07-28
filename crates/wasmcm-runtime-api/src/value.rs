//! Concrete component-value + import-bag types for the
//! [`crate::ComponentRuntime`] trait boundary.
//!
//! # Shape versus `wasmcm-canonical`
//!
//! [`ComponentValue`] mirrors `wasmcm_canonical::ComponentValue` arm-for-arm
//! so a provider that consumes canonical-ABI internally can round-trip
//! between the two shapes with a mechanical match. The two types are
//! deliberately kept independent so `wasmcm-runtime-api` stays a leaf
//! crate on the ADR-014 provider boundary — consumers never see the
//! runtime-internal representation, only this trait-facing peer.
//!
//! The peer WIT `wasmcm:host/component-runtime@0.2.0` at
//! `wit/component-runtime.wit` carries the same 23-arm variant tags
//! and same field order for records, so the two are byte-interchangeable.
//!
//! # `ImportBag`
//!
//! Two-tier — value-typed imports keyed by wire name, plus
//! instance-typed imports keyed by wire name whose satisfier is a
//! [`SatisfyingSource`]. Mirrors `wasmcm_runtime::RefImportSource`
//! (portable) and — feature-gated on `wasmtime-native` — a
//! wasmtime-native instance ref.

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

/// A Component Model value at the provider boundary.
///
/// Twenty-three arms, matching `wasmcm_canonical::ComponentValue` and the
/// `value` variant in `wit/component-runtime.wit@0.2.0`. Aggregate arms
/// hold owned `String` / `Vec<..>` data and box recursive payloads so
/// the enum's stack size stays constant.
///
/// `PartialEq` compares f32/f64 by bit pattern (NaN-preserving), per
/// the same policy as [`wasmcm_canonical::ComponentValue`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ComponentValue {
    /// `bool`, a validated 0/1 byte.
    Bool(bool),
    /// `s8`, two's-complement.
    S8(i8),
    /// `u8`, unsigned.
    U8(u8),
    /// `s16`, two's-complement.
    S16(i16),
    /// `u16`, unsigned.
    U16(u16),
    /// `s32`, two's-complement.
    S32(i32),
    /// `u32`, unsigned.
    U32(u32),
    /// `s64`, two's-complement.
    S64(i64),
    /// `u64`, unsigned.
    U64(u64),
    /// IEEE-754 binary32; NaN payload preserved.
    F32(f32),
    /// IEEE-754 binary64; NaN payload preserved.
    F64(f64),
    /// A Unicode scalar value.
    Char(char),
    /// UTF-8 `string`.
    String(String),
    /// Homogeneous `list<T>`.
    List(Vec<ComponentValue>),
    /// `record { name₁: T₁, .., nameₙ: Tₙ }` — field pairs in
    /// declaration order.
    Record(Vec<(String, ComponentValue)>),
    /// `tuple<T₁, .., Tₙ>` — element values in declaration order.
    Tuple(Vec<ComponentValue>),
    /// `variant { case₁(t₁)?, .., caseₙ(tₙ)? }` — selected case's label
    /// and discriminant plus the optional payload.
    Variant {
        /// The selected case's label.
        case: String,
        /// The selected case's zero-based index within the variant's
        /// case list.
        case_index: u32,
        /// The case's payload value, or `None` for a payload-less case.
        payload: Option<Box<ComponentValue>>,
    },
    /// `enum { case₁, .., caseₙ }` — the selected case's label plus its
    /// discriminant.
    Enum {
        /// The selected case's label.
        case: String,
        /// The selected case's zero-based index within the enum's case
        /// list.
        case_index: u32,
    },
    /// `option<T>` — despecializes to `variant { none, some(T) }` per
    /// `CanonicalABI.md` §Despecialization.
    Option(Option<Box<ComponentValue>>),
    /// `result<T, E>` — despecializes to `variant { ok(T)?, err(E)? }`.
    /// Either arm can be payload-less.
    Result(Result<Option<Box<ComponentValue>>, Option<Box<ComponentValue>>>),
    /// `flags { label₁, .., labelₙ }` — the labels that are SET.
    Flags(Vec<String>),
    /// `own<T>` — owning handle into the component instance's resource
    /// table. Carries the raw `u32` handle only — type identity is left
    /// to the runtime.
    Own(u32),
    /// `borrow<T>` — borrowed handle into the component instance's
    /// resource table. Same wire shape as [`Self::Own`]; the arm
    /// distinction lets the runtime enforce §Handles' borrow-scope
    /// rules.
    Borrow(u32),
}

impl ComponentValue {
    /// A human-readable tag for the value's kind, for
    /// diagnostic use.
    #[must_use]
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::S8(_) => "s8",
            Self::U8(_) => "u8",
            Self::S16(_) => "s16",
            Self::U16(_) => "u16",
            Self::S32(_) => "s32",
            Self::U32(_) => "u32",
            Self::S64(_) => "s64",
            Self::U64(_) => "u64",
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
            Self::Char(_) => "char",
            Self::String(_) => "string",
            Self::List(_) => "list",
            Self::Record(_) => "record",
            Self::Tuple(_) => "tuple",
            Self::Variant { .. } => "variant",
            Self::Enum { .. } => "enum",
            Self::Option(_) => "option",
            Self::Result(_) => "result",
            Self::Flags(_) => "flags",
            Self::Own(_) => "own",
            Self::Borrow(_) => "borrow",
        }
    }
}

impl PartialEq for ComponentValue {
    #[allow(clippy::match_same_arms)]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::S8(a), Self::S8(b)) => a == b,
            (Self::U8(a), Self::U8(b)) => a == b,
            (Self::S16(a), Self::S16(b)) => a == b,
            (Self::U16(a), Self::U16(b)) => a == b,
            (Self::S32(a), Self::S32(b)) => a == b,
            (Self::U32(a), Self::U32(b)) => a == b,
            (Self::S64(a), Self::S64(b)) => a == b,
            (Self::U64(a), Self::U64(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::Char(a), Self::Char(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Record(a), Self::Record(b)) => a == b,
            (Self::Tuple(a), Self::Tuple(b)) => a == b,
            (
                Self::Variant {
                    case: ac,
                    case_index: ai,
                    payload: ap,
                },
                Self::Variant {
                    case: bc,
                    case_index: bi,
                    payload: bp,
                },
            ) => ac == bc && ai == bi && ap == bp,
            (
                Self::Enum {
                    case: ac,
                    case_index: ai,
                },
                Self::Enum {
                    case: bc,
                    case_index: bi,
                },
            ) => ac == bc && ai == bi,
            (Self::Option(a), Self::Option(b)) => a == b,
            (Self::Result(a), Self::Result(b)) => a == b,
            (Self::Flags(a), Self::Flags(b)) => a == b,
            (Self::Own(a), Self::Own(b)) => a == b,
            (Self::Borrow(a), Self::Borrow(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for ComponentValue {}

// -----------------------------------------------------------------------------
// ImportBag
// -----------------------------------------------------------------------------

/// Opaque, provider-scoped reference to an already-instantiated
/// component. Newtype over `u32` — the provider assigns handles from
/// its own storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct InstanceRef(pub u32);

/// Opaque provider ID for [`SatisfyingSource::HostCallback`]
/// correlations. Echoed verbatim through any downstream
/// import-satisfaction diary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct HostProviderId(pub u32);

/// String encoding a canon-opt-driven trampoline uses to lift/lower
/// `string` leaves. Mirrors `wasmcm_ir::StringEncoding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringEncoding {
    /// UTF-8.
    Utf8,
    /// UTF-16-LE.
    Utf16,
    /// Latin-1 or UTF-16 (canon-opt "compact-utf16").
    Latin1OrUtf16,
}

/// Late-bound memory + realloc handles a [`SatisfyingSource::HostCallback`]
/// can supply to unlock memory-mode aggregate signatures for its
/// canon-lower trampoline. Handles are opaque `u32` — the provider
/// interprets them.
#[derive(Debug, Clone, Copy)]
pub struct HostCallbackMemory {
    /// Provider-scoped memory handle the trampoline reads args from /
    /// writes results into.
    pub memory: u32,
    /// Provider-scoped `cabi_realloc` (or an equivalent allocator
    /// wrapper) the trampoline invokes to obtain destination pointers.
    pub realloc: u32,
    /// String encoding matching the `string-encoding` canon-opt on
    /// the interface.
    pub string_encoding: StringEncoding,
}

/// Error a [`HostCallbackDispatch`] closure can return.
#[derive(Debug, Clone)]
pub struct HostCallbackError(pub String);

impl fmt::Display for HostCallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Dispatcher closure for a [`SatisfyingSource::HostCallback`]-backed
/// import. Given a `func_idx` (0-based position within the interface's
/// function slots) and the args as [`ComponentValue`]s, produces the
/// results or an error. `Send + Sync` because a runtime may in
/// principle be shared across threads on non-wasm targets.
pub type HostCallbackDispatch = Arc<
    dyn Fn(u32, &[ComponentValue]) -> Result<Vec<ComponentValue>, HostCallbackError>
        + Send
        + Sync,
>;

/// Which flavour of satisfier resolves an instance-typed import.
///
/// Mirrors `wasmcm_runtime::RefImportSource` — the shapes are aligned
/// so the portable provider's `instantiate` can translate a
/// [`SatisfyingSource`] into a `RefImportSource` mechanically.
pub enum SatisfyingSource {
    /// Satisfy from an already-instantiated component inside the SAME
    /// provider. The [`InstanceRef`] is opaque; providers maintain
    /// their own instance storage keyed by it.
    RuntimeInstance(InstanceRef),
    /// Satisfy from a host-supplied dispatcher closure (Wall 2 in
    /// `wasmcm-runtime`'s vocabulary). Introduced for hosts whose
    /// satisfier is not representable as an in-provider instance
    /// (e.g. JVM-side dispatchers).
    HostCallback {
        /// Opaque provider id.
        provider_id: HostProviderId,
        /// Number of function slots the provider advertises. Bounds
        /// any func-idx a downstream canon-lower path hands to the
        /// closure.
        num_funcs: u32,
        /// The dispatcher itself. See [`HostCallbackDispatch`].
        dispatch: HostCallbackDispatch,
        /// Optional memory-mode context. `None` for scalar-only /
        /// memory-free-aggregate interfaces.
        memory: Option<HostCallbackMemory>,
    },
    /// Native-only escape hatch — wraps a wasmtime component instance
    /// for the `wasmtime-native` provider. Gated behind the
    /// `wasmtime-native` feature so the default portable crate stays
    /// lean.
    #[cfg(feature = "wasmtime-native")]
    WasmtimeInstance(InstanceRef),
}

impl fmt::Debug for SatisfyingSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RuntimeInstance(r) => f.debug_tuple("RuntimeInstance").field(r).finish(),
            Self::HostCallback {
                provider_id,
                num_funcs,
                memory,
                dispatch: _,
            } => f
                .debug_struct("HostCallback")
                .field("provider_id", provider_id)
                .field("num_funcs", num_funcs)
                .field("memory", memory)
                .finish_non_exhaustive(),
            #[cfg(feature = "wasmtime-native")]
            Self::WasmtimeInstance(r) => f.debug_tuple("WasmtimeInstance").field(r).finish(),
        }
    }
}

/// A bag of satisfying imports for [`crate::ComponentRuntime::instantiate`].
///
/// Two-tier — see the module-level doc. Populate via the `add_*`
/// builder methods and pass by reference at `instantiate` time.
#[derive(Debug, Default)]
pub struct ImportBag {
    /// Value-typed imports keyed by wire name (e.g. compile-time
    /// component-model values feeding an outer `import "foo": u32`).
    values: BTreeMap<String, ComponentValue>,
    /// Instance-typed imports keyed by wire name.
    instances: BTreeMap<String, SatisfyingSource>,
}

impl ImportBag {
    /// Construct an empty bag.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True when neither the value nor the instance tier has any
    /// entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.instances.is_empty()
    }

    /// Total number of entries across both tiers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len() + self.instances.len()
    }

    /// Add a value-typed satisfier.
    pub fn add_value_import(
        &mut self,
        name: impl Into<String>,
        value: ComponentValue,
    ) -> &mut Self {
        self.values.insert(name.into(), value);
        self
    }

    /// Add a same-provider instance-typed satisfier (mirrors
    /// `wasmcm_runtime::RefImportSource::Instance`).
    pub fn add_instance_import(
        &mut self,
        name: impl Into<String>,
        source: InstanceRef,
    ) -> &mut Self {
        self.instances
            .insert(name.into(), SatisfyingSource::RuntimeInstance(source));
        self
    }

    /// Add a host-callback satisfier without memory-mode context —
    /// suitable for scalar-only / memory-free-aggregate interfaces.
    pub fn add_host_callback(
        &mut self,
        name: impl Into<String>,
        provider_id: HostProviderId,
        num_funcs: u32,
        dispatch: HostCallbackDispatch,
    ) -> &mut Self {
        self.instances.insert(
            name.into(),
            SatisfyingSource::HostCallback {
                provider_id,
                num_funcs,
                dispatch,
                memory: None,
            },
        );
        self
    }

    /// Add a host-callback satisfier with memory-mode context — needed
    /// when the interface transitively contains `string` / `list<T>`.
    pub fn add_host_callback_with_memory(
        &mut self,
        name: impl Into<String>,
        provider_id: HostProviderId,
        num_funcs: u32,
        dispatch: HostCallbackDispatch,
        memory: HostCallbackMemory,
    ) -> &mut Self {
        self.instances.insert(
            name.into(),
            SatisfyingSource::HostCallback {
                provider_id,
                num_funcs,
                dispatch,
                memory: Some(memory),
            },
        );
        self
    }

    /// Add a wasmtime-native instance satisfier. Native-only.
    #[cfg(feature = "wasmtime-native")]
    pub fn add_wasmtime_instance(
        &mut self,
        name: impl Into<String>,
        source: InstanceRef,
    ) -> &mut Self {
        self.instances
            .insert(name.into(), SatisfyingSource::WasmtimeInstance(source));
        self
    }

    /// Iterate every value-typed satisfier.
    pub fn values(&self) -> impl Iterator<Item = (&str, &ComponentValue)> {
        self.values.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Iterate every instance-typed satisfier.
    pub fn instances(&self) -> impl Iterator<Item = (&str, &SatisfyingSource)> {
        self.instances.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Look up a value-typed satisfier by wire name.
    #[must_use]
    pub fn get_value(&self, name: &str) -> Option<&ComponentValue> {
        self.values.get(name)
    }

    /// Look up an instance-typed satisfier by wire name.
    #[must_use]
    pub fn get_instance(&self, name: &str) -> Option<&SatisfyingSource> {
        self.instances.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_str_is_stable() {
        let cases: &[(ComponentValue, &str)] = &[
            (ComponentValue::Bool(true), "bool"),
            (ComponentValue::U32(0), "u32"),
            (ComponentValue::String(String::from("x")), "string"),
            (ComponentValue::List(Vec::new()), "list"),
            (ComponentValue::Own(0), "own"),
            (ComponentValue::Borrow(0), "borrow"),
        ];
        for (v, expected) in cases {
            assert_eq!(v.kind_str(), *expected);
        }
    }

    #[test]
    fn equality_round_trips_scalars_and_aggregates() {
        assert_eq!(ComponentValue::S32(-1), ComponentValue::S32(-1));
        assert_ne!(ComponentValue::S32(-1), ComponentValue::S32(1));
        assert_eq!(
            ComponentValue::String("hello".into()),
            ComponentValue::String("hello".into()),
        );
        assert_eq!(
            ComponentValue::List(alloc::vec![
                ComponentValue::U8(1),
                ComponentValue::U8(2)
            ]),
            ComponentValue::List(alloc::vec![
                ComponentValue::U8(1),
                ComponentValue::U8(2)
            ]),
        );
        // f32 NaN-preserving equality: same bits → equal.
        let nan = f32::NAN;
        assert_eq!(ComponentValue::F32(nan), ComponentValue::F32(nan));
    }

    #[test]
    fn variant_option_result_equality() {
        let payload = Some(Box::new(ComponentValue::U8(42)));
        let a = ComponentValue::Variant {
            case: "some".into(),
            case_index: 1,
            payload: payload.clone(),
        };
        let b = ComponentValue::Variant {
            case: "some".into(),
            case_index: 1,
            payload,
        };
        assert_eq!(a, b);

        assert_eq!(
            ComponentValue::Option(Some(Box::new(ComponentValue::Bool(true)))),
            ComponentValue::Option(Some(Box::new(ComponentValue::Bool(true)))),
        );
        assert_eq!(
            ComponentValue::Result(Ok(None)),
            ComponentValue::Result(Ok(None)),
        );
        assert_ne!(
            ComponentValue::Result(Ok(None)),
            ComponentValue::Result(Err(None)),
        );
    }

    #[test]
    fn import_bag_builders_populate_expected_tiers() {
        let mut bag = ImportBag::new();
        assert!(bag.is_empty());
        assert_eq!(bag.len(), 0);

        bag.add_value_import("v", ComponentValue::U32(1));
        bag.add_instance_import("i", InstanceRef(7));

        assert_eq!(bag.len(), 2);
        assert!(!bag.is_empty());

        match bag.get_value("v") {
            Some(ComponentValue::U32(1)) => {}
            other => panic!("value tier lookup: {other:?}"),
        }
        match bag.get_instance("i") {
            Some(SatisfyingSource::RuntimeInstance(InstanceRef(7))) => {}
            other => panic!("instance tier lookup: {other:?}"),
        }
    }

    #[test]
    fn host_callback_records_provider_id_and_dispatch() {
        let dispatch: HostCallbackDispatch = Arc::new(|_idx, _args| Ok(Vec::new()));
        let mut bag = ImportBag::new();
        bag.add_host_callback("cb", HostProviderId(9), 3, dispatch.clone());
        match bag.get_instance("cb") {
            Some(SatisfyingSource::HostCallback {
                provider_id,
                num_funcs,
                memory,
                ..
            }) => {
                assert_eq!(*provider_id, HostProviderId(9));
                assert_eq!(*num_funcs, 3);
                assert!(memory.is_none());
            }
            other => panic!("host-callback tier lookup: {other:?}"),
        }
    }
}
