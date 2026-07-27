//! Placeholder component-value types.
//!
//! Phase-1 shape only — full definition lands in Phase 2 once the
//! trait method set stabilizes.

/// A Component Model value at the provider boundary.
///
/// Phase-1 placeholder — the full variant set (bool/u*/s*/f*/string/
/// list/record/variant/tuple/enum/option/result/flags/own/borrow) is
/// deferred to Phase 2 so the trait shape can be reviewed without
/// churn on the value ABI. Runtimes that already carry a full
/// component-value representation (wasmtime's `Val`,
/// `wasmcm-runtime`'s internal representation) provide their own
/// conversions when they implement the trait.
#[derive(Debug, Clone)]
pub enum ComponentValue {
    /// Escape hatch for Phase-1 wiring — every real variant will
    /// grow in Phase 2. Consumers should not pattern-match on this
    /// variant outside of temporary Phase-2 scaffolding.
    Placeholder,
}

/// A bag of satisfying imports for `ComponentRuntime::instantiate`.
///
/// Phase-1 placeholder — Phase 2 defines the concrete shape (either
/// mirroring `wasmcm-runtime::ImportedInstance` or the WIT
/// `wasmcm:host/component-runtime.import-bag` shape from
/// `docs/component-runtime-interface.md`).
#[derive(Debug, Default)]
pub struct ImportBag {
    _phase1_placeholder: (),
}

impl ImportBag {
    /// Construct an empty import bag (Phase-1 shape).
    pub fn new() -> Self {
        Self::default()
    }
}
