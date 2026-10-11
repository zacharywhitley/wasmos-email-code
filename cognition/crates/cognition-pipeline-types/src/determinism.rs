//! §65 determinism declarations.
//!
//! A component (and a whole pipeline) declares its determinism
//! tier so downstream consumers can make principled decisions
//! about caching, reproducibility, and reproducible-build
//! guarantees:
//!
//! - [`Determinism::Strict`] — bit-for-bit identical output on
//!   identical input across runs, machines, and implementations.
//!   Pure arithmetic, deterministic reductions, seeded RNGs
//!   with a pinned seed all qualify.  A Strict pipeline can be
//!   safely re-executed to verify its lockfile.
//! - [`Determinism::Audit`] — deterministic modulo well-defined
//!   tolerances (numeric epsilon, ULP-bounded floating-point
//!   drift).  Two runs produce outputs within a caller-agreed
//!   tolerance envelope.  Suitable for CI regression suites
//!   using a numeric-tolerance oracle.
//! - [`Determinism::Relaxed`] — non-deterministic (uses
//!   wall-clock time, a device-varying kernel implementation, a
//!   thread-scheduling race).  Downstream consumers MUST NOT
//!   assume reproducibility.
//!
//! Pipeline-level determinism is the LEAST-determinism of every
//! node in the graph.  Validator rules reject a mismatch: a
//! pipeline declared Strict can't contain a Relaxed node.

use core::fmt;

/// Determinism tier — §65.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum Determinism {
    /// Bit-for-bit identical output on identical input.
    Strict,
    /// Deterministic modulo a caller-agreed tolerance.
    Audit,
    /// Non-deterministic — reproducibility not guaranteed.
    Relaxed,
}

impl Default for Determinism {
    /// [`Determinism::Audit`] — the safe middle default.  A
    /// component that hasn't been audited defaults to declaring
    /// "deterministic within tolerance" rather than making the
    /// stronger Strict claim.
    fn default() -> Self {
        Determinism::Audit
    }
}

impl fmt::Display for Determinism {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Determinism::Strict => "strict",
            Determinism::Audit => "audit",
            Determinism::Relaxed => "relaxed",
        })
    }
}

impl Determinism {
    /// Is this tier at least as strong as `other`?  Uses the
    /// `Strict < Audit < Relaxed` ordering — Strict is the
    /// STRONGEST claim (smaller ordinal).  A Strict node
    /// satisfies an Audit pipeline; an Audit node does NOT
    /// satisfy a Strict pipeline.
    pub fn is_at_least(&self, other: Determinism) -> bool {
        // Enum discriminants order as: Strict=0, Audit=1,
        // Relaxed=2.  `self` is at least as strong as `other`
        // when self <= other.
        (*self as u8) <= (other as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_audit() {
        assert_eq!(Determinism::default(), Determinism::Audit);
    }

    #[test]
    fn display_matches_kebab() {
        assert_eq!(format!("{}", Determinism::Strict), "strict");
        assert_eq!(format!("{}", Determinism::Audit), "audit");
        assert_eq!(format!("{}", Determinism::Relaxed), "relaxed");
    }

    #[test]
    fn strict_is_at_least_everything() {
        assert!(Determinism::Strict.is_at_least(Determinism::Strict));
        assert!(Determinism::Strict.is_at_least(Determinism::Audit));
        assert!(Determinism::Strict.is_at_least(Determinism::Relaxed));
    }

    #[test]
    fn audit_is_at_least_audit_and_relaxed() {
        assert!(!Determinism::Audit.is_at_least(Determinism::Strict));
        assert!(Determinism::Audit.is_at_least(Determinism::Audit));
        assert!(Determinism::Audit.is_at_least(Determinism::Relaxed));
    }

    #[test]
    fn relaxed_satisfies_only_relaxed() {
        assert!(!Determinism::Relaxed.is_at_least(Determinism::Strict));
        assert!(!Determinism::Relaxed.is_at_least(Determinism::Audit));
        assert!(Determinism::Relaxed.is_at_least(Determinism::Relaxed));
    }

    #[test]
    fn ordering_is_strict_lt_audit_lt_relaxed() {
        assert!(Determinism::Strict < Determinism::Audit);
        assert!(Determinism::Audit < Determinism::Relaxed);
    }
}
