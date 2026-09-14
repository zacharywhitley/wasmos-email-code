//! Type-resolution trait and default implementations.
//!
//! Extracted from `lib.rs` as part of the M10 R4 file-split refactor
//! — no behavioural change.

use wasmcm_ir::{DefValType, TypeIdx};

/// Resolve a component-level [`TypeIdx`] into its underlying
/// [`DefValType`] body.
///
/// The generator uses this to walk `ValType::Ref` references while
/// computing the flat form of an aggregate parameter or result. The
/// runtime supplies an implementation that indexes into
/// `Component::types`; tests over hand-crafted func-types typically
/// pass a small array-backed table.
pub trait TypeResolver {
    /// Look up the [`DefValType`] behind `idx`, or return `None` if
    /// the index is out of range or does not name a `defvaltype`.
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType>;
}

/// A resolver that always returns `None`. Useful when the caller
/// knows every value in the func type is a scalar primitive and any
/// `Ref` would be a bug.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoTypeRefs;

impl TypeResolver for NoTypeRefs {
    fn resolve(&self, _idx: TypeIdx) -> Option<&DefValType> {
        None
    }
}

/// Slice-backed resolver: `resolve(TypeIdx(i))` returns `defs.get(i)`.
///
/// Callers holding an owned `Vec<DefValType>` or a `[DefValType; N]`
/// can just pass a slice. The lifetime parameter is elided by the
/// trait impl — a `&&[DefValType]` implicitly borrows for `'a`.
impl TypeResolver for [DefValType] {
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType> {
        self.get(idx.0 as usize)
    }
}
