//! Tier classification for the 118 OpenCL symbols LiteRT's
//! `cl/` delegate touches.  Sourced from
//! `rg 'cl[A-Z][a-zA-Z_]*' ~/git/LiteRT/tflite/delegates/gpu/cl/`
//! (2026-09-09).
//!
//! The tiers guide implementation priority — see the crate
//! docs for the semantics.

/// One symbol's implementation tier.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Tier {
    /// Real WebGPU-backed implementation on the MobileNetV2
    /// critical path.  See the corresponding tier-1 op set in
    /// `docs/litert-cl-kernel-inventory.md`.
    One,
    /// Traps with [`crate::OpenClShimError::Untranslated`];
    /// implementation to land as broader op coverage grows.
    Two,
    /// Out of scope — trap with
    /// [`crate::OpenClShimError::NotPlanned`].  Callers hitting
    /// this either need to avoid the code path or pick a
    /// different port strategy (Path E).
    Three,
}

// The three tier tables live in symbols_data.rs so both this
// file and build.rs can `include!` them from a single source
// of truth.  The included file declares `const TIER_N_SYMBOLS`
// as file-private; we re-declare them with `pub` here to widen
// visibility for callers.
mod _data {
    include!("symbols_data.rs");
    pub const TIER_1: &[&str] = TIER_1_SYMBOLS;
    pub const TIER_2: &[&str] = TIER_2_SYMBOLS;
    pub const TIER_3: &[&str] = TIER_3_SYMBOLS;
}

/// Tier-1 symbols — every OpenCL verb the MobileNetV2 tier-1
/// op set actually calls.  Real WebGPU translations live in
/// [`crate::api`].
pub const TIER_1_SYMBOLS: &[&str] = _data::TIER_1;

/// Tier-2 symbols — LiteRT paths that AREN'T on the
/// MobileNetV2 tier-1 critical path but ARE called by other
/// ops or by the delegate's introspection helpers.
pub const TIER_2_SYMBOLS: &[&str] = _data::TIER_2;

/// Tier-3 symbols — out of scope for this shim.  Callers who
/// hit these need to either avoid the code path OR pick Path
/// E (`litert-wgsl-codegen`).
pub const TIER_3_SYMBOLS: &[&str] = _data::TIER_3;

/// Classify one symbol by name.  Falls back to
/// [`Tier::Three`] for symbols not appearing in any tier
/// list — those are trap-stubs by default so a link doesn't
/// silently accept an unknown OpenCL verb.
pub fn tier_of(sym: &str) -> Tier {
    if TIER_1_SYMBOLS.iter().any(|s| *s == sym) {
        Tier::One
    } else if TIER_2_SYMBOLS.iter().any(|s| *s == sym) {
        Tier::Two
    } else {
        Tier::Three
    }
}

/// Total unique symbol count across all three tiers.  Used
/// by tests + docs for a stable "did we drift from the
/// enumerated 118?" check.
pub const TOTAL_ENUMERATED: usize = {
    TIER_1_SYMBOLS.len() + TIER_2_SYMBOLS.len() + TIER_3_SYMBOLS.len()
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn total_matches_the_118_litert_uses() {
        // Regression guard: LiteRT uses 118 unique OpenCL
        // symbols across cl/*.cc (rg count 2026-09-09).  If
        // this test fires, LiteRT's surface has drifted; add
        // the new symbols to the right tier.
        assert_eq!(
            TOTAL_ENUMERATED, 118,
            "expected exactly 118 enumerated symbols across tiers 1-3 to match LiteRT's cl/ surface"
        );
    }

    #[test]
    fn tiers_are_disjoint() {
        // No symbol appears in more than one tier list.
        let mut seen = HashSet::new();
        for s in TIER_1_SYMBOLS.iter().chain(TIER_2_SYMBOLS).chain(TIER_3_SYMBOLS) {
            assert!(
                seen.insert(*s),
                "symbol {s} appears in more than one tier"
            );
        }
    }

    #[test]
    fn tier_of_reports_expected_class() {
        assert_eq!(tier_of("clCreateBuffer"), Tier::One);
        assert_eq!(tier_of("clEnqueueNDRangeKernel"), Tier::One);
        assert_eq!(tier_of("clCreateSampler"), Tier::Two);
        assert_eq!(tier_of("clSVMAlloc"), Tier::Three);
        // Unknown → conservative Tier::Three.
        assert_eq!(tier_of("clNotAReal_Verb"), Tier::Three);
    }

    #[test]
    fn tier_1_covers_mobilenet_critical_verbs() {
        // Concrete guard on the verbs a tier-1 MobileNetV2
        // dispatch would actually call.  If any goes missing,
        // the tier-1 op set can't dispatch and this test
        // fires with a clear message.
        for critical in &[
            "clCreateContext",
            "clCreateCommandQueue",
            "clCreateBuffer",
            "clCreateProgramWithSource",
            "clBuildProgram",
            "clCreateKernel",
            "clSetKernelArg",
            "clEnqueueNDRangeKernel",
            "clEnqueueReadBuffer",
            "clFinish",
        ] {
            assert!(
                TIER_1_SYMBOLS.contains(critical),
                "tier-1 critical verb {critical} not enumerated"
            );
        }
    }

    #[test]
    fn no_symbol_is_the_empty_string() {
        for s in TIER_1_SYMBOLS.iter().chain(TIER_2_SYMBOLS).chain(TIER_3_SYMBOLS) {
            assert!(!s.is_empty());
            assert!(s.starts_with("cl"), "symbol {s} must start with 'cl'");
        }
    }
}
