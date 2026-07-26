//! Configured [`wasmparser::WasmFeatures`] bitset for the decoder.
//!
//! Per [ADR-003](../../docs/decisions/ADR-003-component-ir.md) and the
//! Milestone 1 design, the decoder is deliberately more permissive than
//! the validator: wasmparser is asked to *structurally* decode every
//! Preview 3 CM tag so a v0.1 decoder can round-trip a Preview-3-ish
//! component. Execution rejection is the validator's job (see
//! `wasmcm-validator::v01_features` for the strict counterpart).
//!
//! Core-wasm proposals (THREADS, GC, SIMD, tail-calls, exceptions, …)
//! stay at their wasmparser defaults — Endive supports the full core
//! set per its README, and gating a core proposal at the WasmCM layer
//! rejects valid Endive-runnable components. The corpus sweep at
//! `docs/milestones/m1-corpus-sweep.md` caught the earlier `THREADS`
//! removal as a P0 bug against three fixtures using shared memory.

/// Build the decoder-side [`wasmparser::WasmFeatures`] bitset.
///
/// Starts from wasmparser's default and explicitly turns on every CM
/// Preview 3 sub-feature we want wasmparser to *structurally decode*
/// even though we do not execute them: nested names, error-context,
/// fixed-length lists, map, values, implements, canon names, more
/// async built-ins.
///
/// Core-wasm proposals are inherited from wasmparser's default —
/// notably including `THREADS`, which the validator's `v01_features`
/// also keeps enabled.
#[must_use]
pub(crate) fn wasm_features() -> wasmparser::WasmFeatures {
    let mut f = wasmparser::WasmFeatures::default();
    // Structural acceptance of the deferred component-model surface.
    f |= wasmparser::WasmFeatures::COMPONENT_MODEL;
    f |= wasmparser::WasmFeatures::CM_NESTED_NAMES;
    f |= wasmparser::WasmFeatures::CM_ERROR_CONTEXT;
    f |= wasmparser::WasmFeatures::CM_FIXED_LENGTH_LISTS;
    f |= wasmparser::WasmFeatures::CM_MAP;
    f |= wasmparser::WasmFeatures::CM_VALUES;
    f |= wasmparser::WasmFeatures::CM_MORE_ASYNC_BUILTINS;
    f |= wasmparser::WasmFeatures::CM_IMPLEMENTS;
    // Bisection compat: CM_CANON_NAMES only exists on wasmparser 0.253+.
    #[cfg(not(feature = "wp-le-252"))]
    {
        f |= wasmparser::WasmFeatures::CM_CANON_NAMES;
    }
    f
}

#[cfg(test)]
mod tests {
    use super::wasm_features;
    use wasmparser::WasmFeatures;

    /// Regression guard for the P0 fix from
    /// `docs/milestones/m1-corpus-sweep.md`.
    ///
    /// Core-wasm proposals must not be silently disabled by the
    /// decoder — Endive supports them and the validator keeps them on.
    #[test]
    fn decoder_features_include_core_threads() {
        assert!(
            wasm_features().contains(WasmFeatures::THREADS),
            "decoder must keep core WasmFeatures::THREADS enabled"
        );
    }
}
