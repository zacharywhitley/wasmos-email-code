//! In-crate Component-Model value representation.
//!
//! Grew from scalar-only in M3 to include the fixed-shape aggregate
//! arms — `Record`, `Tuple`, `Flags`, `Enum` — plus the parallel
//! string / list additions in M4. `#[non_exhaustive]` so M5 can add
//! the remaining aggregate variants (`Variant`, `Option`, `Result`)
//! without forcing a semver bump on every downstream match — external
//! code MUST use a wildcard arm or upgrade in lockstep.
//!
//! Float variants use native `f32` / `f64` and their `PartialEq`
//! compares bit patterns, per the NaN-preservation policy from
//! `docs/dispatcher-frame.md` and matched by
//! [`crate::CoreValue`].
//!
//! # Ownership
//!
//! Aggregate arms hold owned `String` / `Vec<..>` data. `ComponentValue`
//! is `Clone` but no longer `Copy` — the aggregate arms allocate. The
//! runtime treats a `&ComponentValue` as the canonical input handle so
//! callers rarely need to clone.

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::resource::ResourceHandle;

/// A lifted Component-Model value.
///
/// The twelve scalar arms mirror [`wasmcm_ir::PrimValType`]. M4 added
/// the fixed-shape aggregate arms (`Record`, `Tuple`, `Flags`, `Enum`)
/// plus the parallel string / list additions (`Str`, `List`). Variant,
/// option, and result land in M5.
#[derive(Clone, Debug)]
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
    /// A Unicode scalar value (validated at construction time).
    Char(char),
    /// `record { name₁: T₁, .. nameₙ: Tₙ }` — the field pairs are
    /// stored in declaration order. Field names are owned `String`
    /// (the canonical layer stays independent of `wasmcm_ir::StringId`
    /// at the value layer).
    Record(Vec<(String, ComponentValue)>),
    /// `tuple<T₁, .., Tₙ>` — element values in declaration order.
    Tuple(Vec<ComponentValue>),
    /// `flags { label₁, .., labelₙ }` — the labels that are SET.
    /// Order is significant only for equality; callers writing flags
    /// through [`crate::mem::store_flags`] MUST provide a set that is
    /// a subset of the flag type's labels.
    Flags(Vec<String>),
    /// `enum { case₁, .., caseₙ }` — the selected case's label plus
    /// its discriminant index. Both fields are carried so canon
    /// lift/lower round-trips do not have to consult the type to
    /// recover the label, and so the wire discriminant survives
    /// unambiguously through the flat / memory paths.
    Enum {
        /// The selected case's label.
        case: String,
        /// The selected case's zero-based index within the enum's
        /// case list.
        case_index: u32,
    },
    /// A `string`. UTF-8-native inside wasmcm; the wire encoding is a
    /// canon-opt concern (see [`crate::canon::StringEncoding`] and
    /// [`crate::mem::load_string`] / [`crate::mem::store_string`]).
    Str(String),
    /// A homogeneous `list<T>`. Arm uniformity is a caller obligation;
    /// [`crate::mem::store_list`] does not re-check every element
    /// against the declared element type — the validator layer is
    /// expected to guarantee it before invoking the canonical helpers.
    List(Vec<ComponentValue>),
    /// A `list<u8>` stored as a flat `Vec<u8>`, bypassing the
    /// per-element [`Self::U8`] boxing that [`Self::List`] would
    /// require. Semantically identical to
    /// `List(Vec<ComponentValue::U8>)` — the marshal + codec fast
    /// paths accept both forms and produce byte-identical wire output.
    /// (ADR-018 Option B, follow-on to ADR-018 Option A's bulk memcpy.)
    ///
    /// Introduced to eliminate ~55% of the ORT-adopt session.run wall
    /// attribution — see
    /// `cognition/docs/ort-session-run-1.94s-investigation.md`
    /// §Symbolicated attribution. `load_list_dyn`,
    /// `store_value_at_dyn`, `encode_value`, `decode_value` and the
    /// implicit `drop_glue<ComponentValue>` all shed their per-byte
    /// dispatch cost when the payload lives in a `Vec<u8>` instead of
    /// a `Vec<ComponentValue::U8>`.
    ///
    /// Wire compat: on the codec fast path this arm serialises to the
    /// same `TAG_LIST_U8_VIEW` frame `List(Vec<U8>)` produces today —
    /// external consumers cannot tell the two forms apart on the wire.
    ///
    /// Storage is `Arc<[u8]>` so decoders that see the same payload
    /// repeatedly (bench-19 invokeWithBytes loop: same 5.6 MB VTI per
    /// iter) can return a cheap `Arc::clone` instead of a fresh
    /// heap allocation. See docs/BENCH_19_UPSTREAM_FIX_ATTEMPT.md
    /// (in vtk-wasm) + the codec.rs cache at the TAG_LIST_U8_VIEW
    /// decode site.
    Bytes(Arc<[u8]>),
    /// `variant { case₁(t₁)?, .., caseₙ(tₙ)? }` — the selected case
    /// label plus its discriminant index, plus the payload value if the
    /// case has one. Payload is boxed so `ComponentValue`'s stack size
    /// does not balloon (variants can recurse through option / result).
    ///
    /// Both `case` and `case_index` are carried so canon lift/lower
    /// round-trips do not have to consult the type to recover the
    /// label. The label is authoritative on lowering; a caller-supplied
    /// `case_index` that disagrees is ignored (matching the enum-arm
    /// contract).
    Variant {
        /// The selected case's label.
        case: String,
        /// The selected case's zero-based index within the variant's
        /// case list.
        case_index: u32,
        /// The case's payload value, or `None` for a payload-less case.
        payload: Option<Box<ComponentValue>>,
    },
    /// `option<T>` — despecializes to `variant { none, some(T) }` per
    /// `CanonicalABI.md` §Despecialization. Stays a distinct arm for
    /// ergonomics; the layout / flat / memory paths reduce it through
    /// the variant helpers.
    Option(Option<Box<ComponentValue>>),
    /// `result<T, E>` — despecializes to `variant { ok(T)?, err(E)? }`
    /// per §Despecialization. Same ergonomics rationale as `Option`.
    /// Either arm can be payload-less.
    Result(Result<Option<Box<ComponentValue>>, Option<Box<ComponentValue>>>),
    /// `own<T>` — an owning handle into the component instance's
    /// resource table. Lifting produces this arm; lowering transfers
    /// ownership across the boundary. On the wire the payload is a
    /// single `i32` slot per [`crate::size_of`] / [`crate::flatten`].
    ///
    /// The `T` type identity is *not* carried inside the arm — the
    /// canonical layer works against a type-erased `ResourceHandle` and
    /// leaves type checking to the runtime, which pairs each handle
    /// with the [`wasmcm_ir::ResourceId`] of its declared owner.
    Own(ResourceHandle),
    /// `borrow<T>` — a borrowed handle into the component instance's
    /// resource table. Same wire shape as [`Self::Own`]; the arm-level
    /// distinction lets the runtime enforce §Handles' borrow-scope
    /// rules (a `borrow` MUST NOT outlive its owner).
    Borrow(ResourceHandle),
    /// `stream<T?>` — a handle into the runtime's stream table. The
    /// wire is a single-slot i32 handle (per `CanonicalABI.md`
    /// §Flattening waitable-shaped types). Element type `T` is NOT
    /// carried in this arm — the runtime tracks it via the
    /// `StreamTable` metadata; JS/other consumers looking at a lifted
    /// stream see just the handle and drive `canon stream.read` /
    /// `canon stream.write` against it out-of-band.
    ///
    /// Path B (M12d follow-up): this arm carries the handle so a WIT
    /// method returning `stream<T>` can lift/lower cleanly through the
    /// value-frame codec. The generic Path A (element-typed streams
    /// with in-band lifting) is a later generalization; see
    /// docs/decisions.md#d-003.
    Stream(u32),
    /// `future<T?>` — a handle into the runtime's future table. Same
    /// wire and rationale as [`Self::Stream`].
    Future(u32),
}

impl ComponentValue {
    /// A human-readable tag for the value's kind, for
    /// [`crate::CanonError::TypeMismatch`] diagnostics.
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
            Self::Record(_) => "record",
            Self::Tuple(_) => "tuple",
            Self::Flags(_) => "flags",
            Self::Enum { .. } => "enum",
            Self::Str(_) => "string",
            Self::List(_) => "list",
            Self::Bytes(_) => "list<u8>",
            Self::Variant { .. } => "variant",
            Self::Option(_) => "option",
            Self::Result(_) => "result",
            Self::Own(_) => "own",
            Self::Borrow(_) => "borrow",
            Self::Stream(_) => "stream",
            Self::Future(_) => "future",
        }
    }
}

impl PartialEq for ComponentValue {
    // Aggregate arms whose underlying Vec / String comparisons are
    // structurally identical still occupy distinct arms for clarity;
    // merging Tuple/List (or Record/Enum branches) would obscure the
    // intent when Variant/Option/Result arms grow in M5.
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
            (Self::Record(a), Self::Record(b)) => a == b,
            (Self::Tuple(a), Self::Tuple(b)) => a == b,
            (Self::Flags(a), Self::Flags(b)) => a == b,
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
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            // Cross-arm equality between the fast-path `Bytes` and the
            // canonical `List(Vec<U8>)` — preserves the invariant that
            // two values with identical semantic content compare equal
            // regardless of which representation the producer chose.
            // Transitivity holds because `List(Vec<non-U8>)` cannot
            // reach either arm above.
            (Self::Bytes(a), Self::List(b)) | (Self::List(b), Self::Bytes(a)) => {
                b.len() == a.len()
                    && b.iter()
                        .zip(a.iter())
                        .all(|(item, byte)| matches!(item, Self::U8(v) if v == byte))
            }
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
            (Self::Option(a), Self::Option(b)) => a == b,
            (Self::Result(a), Self::Result(b)) => a == b,
            (Self::Own(a), Self::Own(b)) => a == b,
            (Self::Borrow(a), Self::Borrow(b)) => a == b,
            (Self::Stream(a), Self::Stream(b)) => a == b,
            (Self::Future(a), Self::Future(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for ComponentValue {}
