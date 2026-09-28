//! WasmOS identity substrate.
//!
//! Re-exports the host-side mirrors from `iam-types` (matching the
//! `wasmos:identity/types` WIT contract at `../wit/types.wit`) and
//! surfaces the execution-scoped `identity()` accessor design §8 of
//! the WasmOS Identity & Authorization Substrate design requires.
//!
//! Slice B (2026-09-28) ships the API shape; the storage backing is
//! placeholder until later slices thread it through
//! `wasmos-runtime-api`'s `HostCallContext` seam (see
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`).
//! Ambient mutable global identity state is deliberately avoided per
//! the design's §8 invariant: propagation must be explicit in the
//! runtime even where the caller-facing API is ergonomic.

// iam-types is intentionally empty in Slice B (see its lib.rs); the
// re-export line lands here to mark intent — later slices concretise
// the Rust mirrors of the WIT records and this glob will start
// pulling names through.
#[allow(unused_imports)]
pub use iam_types::*;

/// Return the authenticated identity attached to the current execution
/// context, if any.
///
/// Slice B placeholder — always returns `None`. Later slices wire this
/// to the runtime's `HostCallContext` so a caller reaching this from
/// inside a host-imported function receives the propagated principal
/// for the request currently being served.
///
/// Guest-side callers reach the same information through the
/// `wasmos:identity/directory` WIT surface (not this accessor).
pub fn identity() -> Option<AuthenticatedPrincipal> {
    None
}

/// Placeholder shim standing in for the concrete `AuthenticatedPrincipal`
/// type. `iam-types` re-exports this once Slice B's follow-on lands the
/// concrete Rust mirrors of the `wasmos:identity/types` WIT records;
/// until then the accessor above hands back `None` and the placeholder
/// keeps the crate compiling.
pub struct AuthenticatedPrincipal;
