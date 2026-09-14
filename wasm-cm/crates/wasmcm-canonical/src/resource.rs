//! Resource-handle scalar for the Canonical ABI.
//!
//! Resources are the last remaining §7 value shape the canonical crate
//! learns about. Handles are 32-bit indices into a per-instance resource
//! table (implemented in `wasmcm-resources`); on the wire they lift and
//! lower as a single `i32` slot per `CanonicalABI.md` §Flattening and
//! §Element Size (`size(own | borrow) = 4`, `alignment = 4`,
//! `flatten(own | borrow) = ['i32']`).
//!
//! This module deliberately only holds the *scalar* — the newtype's
//! payload is a raw table index, indistinguishable from any other
//! opaque `u32` on the flat wire. The `own` vs `borrow` distinction
//! lives one layer up in [`crate::ComponentValue`]. Runtime table
//! semantics (generational safety, drop, lookup) live in
//! `wasmcm-resources`.
//!
//! # Wire representation
//!
//! - `size_of(own | borrow) = 4`
//! - `alignment(own | borrow) = 4`
//! - `flatten(own | borrow) = [I32]`
//!
//! Endianness matches the rest of the ABI: little-endian for memory,
//! bit-preserving reinterpret for flat.

/// A 32-bit resource-table index.
///
/// Wrapped in a newtype so callers cannot accidentally alias with an
/// arbitrary `u32` (a raw address, a slot count, an unrelated handle).
/// The inner value is the index into the enclosing component instance's
/// resource table — dereferencing that index into the underlying
/// `rep_value` is the responsibility of `wasmcm-resources`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ResourceHandle(pub u32);

impl ResourceHandle {
    /// Construct a `ResourceHandle` from its raw index.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The raw table index. Guaranteed to fit in an `i32` on the flat
    /// wire — the resource-table implementation caps live handles well
    /// below `i32::MAX`.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

impl From<u32> for ResourceHandle {
    fn from(index: u32) -> Self {
        Self(index)
    }
}

impl From<ResourceHandle> for u32 {
    fn from(handle: ResourceHandle) -> Self {
        handle.0
    }
}
