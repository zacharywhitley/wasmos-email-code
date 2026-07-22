//! Engine capability record.
//!
//! Mirrors the WIT `engine-capabilities` record. Adapters return this
//! from `HostEngine::engine_capabilities`; the guest CM runtime uses
//! it to reject components whose required core-Wasm proposals are not
//! provided by the underlying engine (surfaces as
//! [`crate::error::Error::UnsupportedFeature`] rather than a runtime
//! trap).

/// Which core-Wasm proposals the underlying engine implements.
///
/// The `Default` impl reports **no** features enabled. Adapters MUST
/// opt in to each capability explicitly rather than inherit a
/// convenient default, so a new field added in a future revision
/// causes a visible compile-time gap in each adapter (or a
/// deliberately-conservative "false" if a field is added via `..`).
// One `bool` per core-Wasm proposal is what the WIT record shape
// requires; enums or bitsets would obscure the WIT mapping and give
// nothing back — every field is orthogonal.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineCapabilities {
    /// Multi-value returns / block signatures.
    pub multi_value: bool,
    /// `funcref` / `externref` reference types.
    pub reference_types: bool,
    /// Bulk memory instructions and passive segments.
    pub bulk_memory: bool,
    /// More than one linear memory per module.
    pub multi_memory: bool,
    /// 64-bit-addressed linear memory.
    pub memory64: bool,
    /// Typed function references.
    pub function_references: bool,
    /// Garbage-collection value types.
    pub gc: bool,
    /// Exception-handling proposal.
    pub exceptions: bool,
    /// Threads and atomics.
    pub threads: bool,
    /// Fixed-width SIMD.
    pub simd: bool,
    /// Tail-call proposal.
    pub tail_call: bool,
}

impl EngineCapabilities {
    /// Explicit "everything false" constructor. Prefer this over
    /// `Default::default()` at adapter call sites so the intent is
    /// visible in `git grep`.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            multi_value: false,
            reference_types: false,
            bulk_memory: false,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: false,
            simd: false,
            tail_call: false,
        }
    }
}

impl Default for EngineCapabilities {
    fn default() -> Self {
        Self::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adapters that forget to set fields must inherit `false` — the
    /// runtime treats missing capability as "engine cannot do this".
    #[test]
    fn default_is_none() {
        let caps = EngineCapabilities::default();
        assert!(!caps.multi_value);
        assert!(!caps.reference_types);
        assert!(!caps.bulk_memory);
        assert!(!caps.multi_memory);
        assert!(!caps.memory64);
        assert!(!caps.function_references);
        assert!(!caps.gc);
        assert!(!caps.exceptions);
        assert!(!caps.threads);
        assert!(!caps.simd);
        assert!(!caps.tail_call);
        assert_eq!(caps, EngineCapabilities::none());
    }
}
