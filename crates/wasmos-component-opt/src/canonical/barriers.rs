//! Machine-readable barrier catalog. Design §43.
//!
//! Every rejection carries one or more of these; the CLI, JSON
//! output, and statistics roll up against this enum so downstream
//! tooling (Metabolix, telemetry) has a stable surface.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElisionBarrier {
    /// Lower's source component function and lift's result
    /// component function have non-equivalent types (§12).
    TypeMismatch,
    /// The core path between lower and lift crosses a construct
    /// that isn't pure structural forwarding (§17).
    CoreComputation,
    /// Function type transitively contains `own<T>`, `borrow<T>`,
    /// or a resource ref (§15). CBE-7 lifts this.
    ResourceSemantics,
    /// Lift declares `post-return` (§14). CBE-8 lifts this.
    PostReturn,
    /// Async-ABI mismatch across the boundary (§16). CBE-9
    /// narrowed the scope: post-slice this fires only when one
    /// side is async and the other sync. Symmetric-async
    /// boundaries with no lift-side callback now pass.
    Async,
    /// Lift declares a callback (§16). Applies whether the
    /// boundary is sync or async — the callback receives the
    /// return value on the caller side, so elision would bypass
    /// it and change observable behavior.
    Callback,
    /// Source and destination live in different effective component
    /// semantic domains (§18). CBE-6 lifts this.
    ComponentDomainMismatch,
    /// Reentrancy guard remains observable across the boundary (§18).
    ReentrancyRisk,
    /// Canonical memory used on one side of the boundary differs in
    /// a way that participates in the type's canonical representation
    /// (§13).
    CanonicalMemoryMismatch,
    /// Realloc mismatch under the Version-1 compatibility rules
    /// (§21). Only fires when the type actually requires realloc.
    ReallocMismatch,
    /// String encoding mismatch when strings participate in the
    /// type (§21).
    StringEncodingMismatch,
    /// Rewrite would directly remove an entity with observable
    /// instantiation or start behavior (§19). Elision is
    /// architecturally decoupled from DCE so this is a defensive
    /// barrier.
    StartEffect,
    /// A canonical option outside CBE-0's supported set participates
    /// (Gc, an untyped core-type ref, …). Behaves like `Unsupported`
    /// in the verdict but keeps the specific reason enumerable.
    UnsupportedFeature,
    /// The analyzer traced the candidate but could not classify one
    /// of its endpoints. Defensive; a `Rejected` verdict lands with
    /// this rather than a silent `Elidable`.
    UnknownSemantics,
}

impl fmt::Display for ElisionBarrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ElisionBarrier::TypeMismatch => "type mismatch",
            ElisionBarrier::CoreComputation => "core-path executes",
            ElisionBarrier::ResourceSemantics => "resource semantics",
            ElisionBarrier::PostReturn => "lift uses post-return",
            ElisionBarrier::Async => "async ABI",
            ElisionBarrier::Callback => "callback",
            ElisionBarrier::ComponentDomainMismatch => "component-domain mismatch",
            ElisionBarrier::ReentrancyRisk => "reentrancy risk",
            ElisionBarrier::CanonicalMemoryMismatch => "canonical memory mismatch",
            ElisionBarrier::ReallocMismatch => "realloc mismatch",
            ElisionBarrier::StringEncodingMismatch => "string-encoding mismatch",
            ElisionBarrier::StartEffect => "observable start effect",
            ElisionBarrier::UnsupportedFeature => "unsupported canonical feature",
            ElisionBarrier::UnknownSemantics => "unknown semantics",
        })
    }
}
