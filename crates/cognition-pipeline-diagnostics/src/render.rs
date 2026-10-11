//! Plain-text renderer for [`Diagnostic`] — the CLI + CI
//! surface.  Matches the §32 spec example layout as closely as
//! it can while carrying every structured field.
//!
//! ```text
//! E1032 incompatible edge
//!
//! source:
//!   palm-detector.boxes
//!   tegmentum:cognition-vision@1.0.0/types#bounding-box
//!
//! target:
//!   landmark-model.input
//!   tegmentum:cognition-vision@1.0.0/types#tensor
//!
//! No direct assignment exists.  Reasons:
//!   - name mismatch: producer=bounding-box, consumer=tensor
//!
//! Known adapter paths:
//!   1. cognition:image-to-tensor
//! ```

use crate::diagnostic::{Diagnostic, Severity};
use core::fmt::Write;

/// Render one diagnostic as plain text.  Never allocates
/// non-UTF-8.  Always ends with a trailing newline.
pub fn render_plaintext(d: &Diagnostic) -> String {
    let mut out = String::with_capacity(256);

    // Header line: E1032 <headline>
    let severity_marker = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
        Severity::Help => "help",
    };
    let _ = writeln!(out, "{code} {marker}: {msg}",
        code = d.code,
        marker = severity_marker,
        msg = d.message);

    // Source port block.
    let _ = writeln!(out);
    let _ = writeln!(out, "source:");
    let _ = writeln!(out, "  {}", d.source.qualified());
    let _ = writeln!(out, "  {}", d.source.tag);

    // Target port block.
    let _ = writeln!(out);
    let _ = writeln!(out, "target:");
    let _ = writeln!(out, "  {}", d.target.qualified());
    let _ = writeln!(out, "  {}", d.target.tag);

    // Reasons list (incompatible edges only).
    if !d.reasons.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "reasons:");
        for r in &d.reasons {
            let _ = writeln!(out, "  - {r}");
        }
    }

    // Adapter chain suggestions (adaptable edges only).
    if !d.suggestions.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "known adapter paths:");
        for (i, path) in d.suggestions.iter().enumerate() {
            let chain = path
                .steps
                .iter()
                .map(|s| s.component.as_str())
                .collect::<Vec<_>>()
                .join(" → ");
            let _ = writeln!(out, "  {}. {chain}", i + 1);
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::PortRef;
    use crate::edge::edge_diagnostic;
    use cognition_adapter_registry::{AdapterCost, AdapterEntry, AdapterRegistry};
    use cognition_pipeline_types::TypeTag;

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", name)
    }

    #[test]
    fn incompatible_rendering_has_e_code_and_reasons_block() {
        let src = PortRef::new("palm-detector", "boxes", tag("bounding-box"));
        let dst = PortRef::new("landmark-model", "input", tag("tensor"));
        let empty = AdapterRegistry::new();
        let d = edge_diagnostic(&src, &dst, &empty).unwrap();
        let text = render_plaintext(&d);
        assert!(text.contains("E1032"));
        assert!(text.contains("error"));
        assert!(text.contains("palm-detector.boxes"));
        assert!(text.contains("landmark-model.input"));
        assert!(text.contains("reasons:"));
        assert!(text.contains("type-name mismatch"));
        assert!(!text.contains("known adapter paths:"), "no chain → no suggestions block");
    }

    #[test]
    fn adaptable_rendering_has_n_code_and_paths_block() {
        let src = PortRef::new("palm-detector", "roi", tag("image"));
        let dst = PortRef::new("landmark-model", "input", tag("tensor"));
        let mut reg = AdapterRegistry::new();
        reg.insert(AdapterEntry {
            component: "cognition:resize".into(),
            from: tag("image"),
            to: tag("image"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "cognition:image-to-tensor".into(),
            from: tag("image"),
            to: tag("tensor"),
            cost: AdapterCost::default(),
        });
        let d = edge_diagnostic(&src, &dst, &reg).unwrap();
        let text = render_plaintext(&d);
        assert!(text.contains("N1033"));
        assert!(text.contains("warning"));
        assert!(text.contains("known adapter paths:"));
        assert!(text.contains("cognition:image-to-tensor"));
        assert!(!text.contains("reasons:"), "adaptable → no raw reasons block");
    }
}
