//! Canon-opt runtime carrier for lift / lower.
//!
//! The Component Model's `canon lift` and `canon lower` opcodes each
//! carry a bag of optional immediates — `(memory M)`, `(realloc R)`,
//! `(post-return P)`, and `string-encoding` — that together control
//! how string / list / aggregate values are marshalled between the
//! guest core module and the lifted component ABI. The wasmcm-ir
//! layer surfaces these opts symbolically ([`wasmcm_ir::CanonOpts`]);
//! this crate's [`CanonOpts`] is the *resolved* runtime form the
//! canonical-ABI helpers actually work against — a mutable slice for
//! the target memory, closure trait objects for `realloc` /
//! `post-return`, and a copy of the [`StringEncoding`] discriminant.
//!
//! Splitting the ir-side (symbolic) shape from the runtime-side
//! (resolved) shape keeps the ir crate `no_std`, dependency-light,
//! and safely persistable — the runtime crate resolves the symbolic
//! indices against the just-instantiated core-module handles right
//! before calling into these helpers.
//!
//! # References
//!
//! - `CanonicalABI.md` §Canonical Definitions (the opt bag).
//! - `CanonicalABI.md` §Storing / §Loading (uses of `memory`,
//!   `realloc`, `string-encoding`).
//! - `CanonicalABI.md` §Canonical Post-Return (uses of `post-return`).

use crate::error::CanonError;

// Re-export the ir-layer `StringEncoding` so the canonical-ABI helpers
// and the ir surface stay in lock-step. There is exactly one wire-
// format encoding vocabulary and exactly one runtime-side vocabulary
// — they are the same three-arm enum.
pub use wasmcm_ir::StringEncoding;

/// A resolved `realloc` closure.
///
/// Signature matches the core-Wasm realloc convention:
/// `realloc(orig_ptr, orig_size, align, new_size) -> new_ptr`. On
/// success the returned `u32` is the address in linear memory of a
/// newly-allocated region of at least `new_size` bytes, aligned to
/// `align`, and the region `[orig_ptr, orig_ptr + orig_size)` (if
/// `orig_ptr != 0`) has been freed / moved. Errors are surfaced as
/// [`CanonError`] so the canonical-ABI helpers propagate them
/// uniformly.
///
/// A `&'a mut dyn FnMut(..)` — rather than a bare `fn` pointer or a
/// generic — because the closure will often need to bump a
/// bump-allocator or call through a wasmtime `Func::call`, both of
/// which need `FnMut`.
pub type ReallocFn<'a> =
    &'a mut dyn FnMut(u32, u32, u32, u32) -> Result<u32, CanonError>;

/// A resolved `post-return` closure.
///
/// Called after a lift's caller has consumed the lifted results
/// (§Canonical Post-Return). Takes no args; returns
/// `Result<(), CanonError>` so a trapping post-return propagates
/// through the canonical-ABI helpers.
pub type PostReturnFn<'a> = &'a mut dyn FnMut() -> Result<(), CanonError>;

/// The runtime-side canon-opt bag.
///
/// Each field mirrors one of the four opts on `canon lift` /
/// `canon lower`. The struct is `#[non_exhaustive]` so async /
/// callback / always-task-return opts (currently deferred) can be
/// added later without a semver bump.
///
/// # Lifetime
///
/// The `'a` lifetime ties the borrowed memory slice and the two
/// closure trait objects together so the borrow checker enforces
/// call-scope-only use. `CanonOpts` is intended to be constructed
/// on the stack immediately before a lift / lower call and dropped
/// immediately after — never stored in a longer-lived struct.
#[non_exhaustive]
#[derive(Default)]
pub struct CanonOpts<'a> {
    /// `(memory M)` — the target core memory slice. Loads and stores
    /// index into this slice; a slice of length `0` is legal and
    /// simply causes every non-trivial memory operation to fail with
    /// [`CanonError::OutOfBounds`].
    pub memory: Option<&'a mut [u8]>,

    /// `(realloc R)` — allocator used to grow the outbound side of
    /// the canonical wire. Required by every store operation that
    /// needs to place a variable-length payload (strings, lists);
    /// callers omit it (`None`) only for lift-only paths.
    pub realloc: Option<ReallocFn<'a>>,

    /// String encoding for `string` and `list<char>` lift/lower.
    /// Defaults to [`StringEncoding::Utf8`] per the CM Explainer.
    pub string_encoding: StringEncoding,

    /// `(post-return P)` — invoked once the caller has finished
    /// reading the lifted results. `None` on canon-lower and on
    /// canon-lift paths without a post-return declared.
    pub post_return: Option<PostReturnFn<'a>>,
}

impl core::fmt::Debug for CanonOpts<'_> {
    /// Manual `Debug` — the closure trait objects are not `Debug`.
    /// Prints only the discriminant-ish shape (encoding + presence
    /// of each opt), never the closures or memory contents.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CanonOpts")
            .field("memory_present", &self.memory.is_some())
            .field("realloc_present", &self.realloc.is_some())
            .field("string_encoding", &self.string_encoding)
            .field("post_return_present", &self.post_return.is_some())
            .finish()
    }
}
