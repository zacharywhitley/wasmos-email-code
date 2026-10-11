//! [`edge_diagnostic`] — the primary entry point.
//!
//! Given a producer port + consumer port + adapter registry,
//! runs the compatibility engine (via
//! [`TypeTag::accepts_with_adapters`]) and returns a
//! [`Diagnostic`] IFF the edge isn't
//! [`Compatibility::Direct`].
//!
//! Signature is generic over any [`AdapterLookup`] so callers can
//! pass a [`cognition_adapter_registry::AdapterRegistry`], a
//! stub, or a custom registry.
//!
//! [`TypeTag::accepts_with_adapters`]: cognition_pipeline_types::TypeTag::accepts_with_adapters
//! [`Compatibility::Direct`]: cognition_pipeline_types::Compatibility::Direct
//! [`AdapterLookup`]: cognition_pipeline_types::AdapterLookup

use crate::codes::{E_EDGE_ADAPTABLE, E_EDGE_INCOMPATIBLE};
use crate::diagnostic::{Diagnostic, PortRef, Severity};
use cognition_pipeline_types::{AdapterLookup, Compatibility};

/// The primary edge check.
///
/// - Returns `None` when the edge is compatible directly.
/// - Returns `Some(Diagnostic { severity: Warning, code:
///   N1033 })` when the compat engine escalated to
///   [`Compatibility::Adaptable`]: an adapter chain exists and
///   the user must accept it explicitly (§12).
/// - Returns `Some(Diagnostic { severity: Error, code: E1032 })`
///   when no direct match AND no adapter chain — the edge can't
///   be connected as authored.
///
/// [`Compatibility::Adaptable`]: cognition_pipeline_types::Compatibility::Adaptable
pub fn edge_diagnostic<L: AdapterLookup>(
    source: &PortRef,
    target: &PortRef,
    adapters: &L,
) -> Option<Diagnostic> {
    match source.tag.accepts_with_adapters(&target.tag, adapters) {
        Compatibility::Direct => None,
        Compatibility::Adaptable { candidates } => Some(Diagnostic {
            severity: Severity::Warning,
            code: E_EDGE_ADAPTABLE.to_string(),
            message: format!(
                "edge `{}` → `{}` requires an adapter chain — accept one before proceeding",
                source.qualified(),
                target.qualified(),
            ),
            source: source.clone(),
            target: target.clone(),
            reasons: Vec::new(),
            suggestions: candidates,
        }),
        Compatibility::Incompatible { reasons } => Some(Diagnostic {
            severity: Severity::Error,
            code: E_EDGE_INCOMPATIBLE.to_string(),
            message: format!(
                "incompatible edge `{}` → `{}`: no direct assignment and no adapter path",
                source.qualified(),
                target.qualified(),
            ),
            source: source.clone(),
            target: target.clone(),
            reasons,
            suggestions: Vec::new(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_adapter_registry::{AdapterCost, AdapterEntry, AdapterRegistry};
    use cognition_pipeline_types::TypeTag;

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", name)
    }

    #[test]
    fn direct_match_returns_none() {
        let src = PortRef::new("a", "out", tag("image"));
        let dst = PortRef::new("b", "in", tag("image"));
        let empty = AdapterRegistry::new();
        assert!(edge_diagnostic(&src, &dst, &empty).is_none());
    }

    #[test]
    fn incompatible_edge_produces_error_with_reasons() {
        let src = PortRef::new("a", "out", tag("image"));
        let dst = PortRef::new("b", "in", tag("tensor"));
        let empty = AdapterRegistry::new();
        let d = edge_diagnostic(&src, &dst, &empty).expect("must diagnose");
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.code, E_EDGE_INCOMPATIBLE);
        assert!(!d.reasons.is_empty(), "reasons list must enumerate at least one mismatch");
        assert!(d.suggestions.is_empty(), "no bridging chain — no suggestions");
    }

    #[test]
    fn adaptable_edge_produces_warning_with_suggestions() {
        let src = PortRef::new("a", "out", tag("image"));
        let dst = PortRef::new("b", "in", tag("tensor"));
        let mut reg = AdapterRegistry::new();
        reg.insert(AdapterEntry {
            component: "cognition:image-to-tensor".into(),
            from: tag("image"),
            to: tag("tensor"),
            cost: AdapterCost::default(),
        });
        let d = edge_diagnostic(&src, &dst, &reg).expect("must diagnose");
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(d.code, E_EDGE_ADAPTABLE);
        assert_eq!(d.suggestions.len(), 1);
        assert!(d.reasons.is_empty(), "adaptable path shouldn't carry raw incompatibility reasons");
    }
}
