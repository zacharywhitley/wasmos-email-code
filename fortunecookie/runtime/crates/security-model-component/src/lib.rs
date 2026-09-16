//! FC-0032 Phase 9 — component-import pre-instantiation
//! analysis.
//!
//! Given a component's WIT world imports + a compiled security
//! model, produces a [`RequestedCapabilitySet`] the envelope
//! verifier can check *before* instantiation. This provides the
//! static-authority baseline FC-0032 §42 wants.
//!
//! The runtime layer (`wasmos-runtime-api::Runtime`) has a
//! separate `compile_component` path; this crate deliberately
//! takes only the WIT-world *description* (either as a
//! filesystem tree or as pre-extracted operations). The actual
//! `Component::imports()` introspection lives in a downstream
//! adapter — same pattern as the predicate executor split.

#![deny(missing_docs)]

use std::path::Path;

use serde::{Deserialize, Serialize};

use security_model_core::{CapabilityId, CompiledModel};
use security_model_wit::ExtractedOperation;

/// One capability the component's imports would exercise.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RequestedCapability {
    /// The operation string the WIT extractor produced.
    pub operation: String,
    /// The CapabilityId that operation resolves to in the
    /// compiled model.
    pub capability: CapabilityId,
    /// Parameter names on the WIT function; the caller can use
    /// them to decide which parameter carries the protected
    /// resource for a resource-scoped capability.
    pub parameters: Vec<String>,
}

/// The complete set of capabilities a component's imports
/// declare. Sorted by CapabilityId ascending.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RequestedCapabilitySet {
    /// The capabilities.
    pub capabilities: Vec<RequestedCapability>,
    /// Import operations the compiled model does NOT know about.
    /// Preserved so an audit report can name them; FC-0032 §9
    /// requires this as a distinct output from "capability
    /// present but envelope refuses".
    pub unknown: Vec<String>,
}

impl RequestedCapabilitySet {
    /// True iff every extracted operation resolved to a
    /// CapabilityId in the model (no unknowns).
    pub fn fully_grounded(&self) -> bool {
        self.unknown.is_empty()
    }

    /// Number of grounded capabilities.
    pub fn len(&self) -> usize {
        self.capabilities.len()
    }

    /// True iff no capabilities were requested at all.
    pub fn is_empty(&self) -> bool {
        self.capabilities.is_empty()
    }
}

/// Errors surfaced by [`analyze_wit_dir`].
#[derive(Debug, thiserror::Error)]
pub enum AnalyzeError {
    /// WIT extraction failed.
    #[error("wit extraction: {0}")]
    Extraction(String),
}

/// Analyse the WIT tree at `wit_dir` against `model`, returning
/// the set of requested capabilities. Uses
/// [`security_model_wit::extract_all`] to walk every interface
/// function in every world under the tree.
pub fn analyze_wit_dir(
    wit_dir: &Path,
    model: &CompiledModel,
) -> Result<RequestedCapabilitySet, AnalyzeError> {
    let ops = security_model_wit::extract_all(wit_dir)
        .map_err(|e| AnalyzeError::Extraction(e.to_string()))?;
    Ok(analyze_extracted(ops, model))
}

/// Same as [`analyze_wit_dir`] but takes the already-extracted
/// operations directly. Handy for callers who already have the
/// extractor output cached and don't want to re-read the wit
/// tree.
pub fn analyze_extracted(
    ops: Vec<ExtractedOperation>,
    model: &CompiledModel,
) -> RequestedCapabilitySet {
    let mut capabilities: Vec<RequestedCapability> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    for op in ops {
        match model.capability_id(&op.operation) {
            Some(id) => capabilities.push(RequestedCapability {
                operation: op.operation.clone(),
                capability: *id,
                parameters: op.parameters,
            }),
            None => unknown.push(op.operation),
        }
    }
    capabilities.sort_by_key(|c| c.capability);
    capabilities.dedup_by_key(|c| c.capability);
    unknown.sort();
    unknown.dedup();
    RequestedCapabilitySet {
        capabilities,
        unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, CapabilityDef, ModelSource, PrincipalType, SecurityModel,
    };

    fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "t".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType { name: "u".into() }],
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: Vec::new(),
                capabilities: vec![
                    CapabilityDef {
                        operation: "tegmentum:git/repository.read@1.0.0".into(),
                        resource_parameter: None,
                    },
                    CapabilityDef {
                        operation: "tegmentum:git/repository.write@1.0.0".into(),
                        resource_parameter: None,
                    },
                ],
            },
        })
        .unwrap()
    }

    fn write_wit(dir: &std::path::Path, name: &str, body: &str) {
        std::fs::write(dir.join(name), body).unwrap();
    }

    fn tempdir(name: &str) -> std::path::PathBuf {
        let mut base = std::env::temp_dir();
        base.push(format!(
            "security-model-component-{}-{}",
            name,
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    const WIT: &str = r#"
package tegmentum:git@1.0.0;

interface repository {
    read: func(id: string) -> u32;
    write: func(id: string, data: list<u8>);
}

world root {
    import repository;
}
"#;

    #[test]
    fn analyze_wit_dir_grounds_known_operations() {
        let dir = tempdir("known");
        write_wit(&dir, "world.wit", WIT);
        let m = build_model();
        let set = analyze_wit_dir(&dir, &m).unwrap();
        assert_eq!(set.capabilities.len(), 2);
        assert!(set.fully_grounded());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyze_reports_unknown_operations_separately() {
        let dir = tempdir("unknown");
        write_wit(
            &dir,
            "world.wit",
            r#"
package tegmentum:git@1.0.0;

interface repository {
    read: func(id: string) -> u32;
    format: func(id: string);  // not in the model
}

world root {
    import repository;
}
"#,
        );
        let m = build_model();
        let set = analyze_wit_dir(&dir, &m).unwrap();
        assert_eq!(set.capabilities.len(), 1);
        assert_eq!(set.unknown.len(), 1);
        assert!(!set.fully_grounded());
        assert!(set.unknown[0].contains("format"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyze_extracted_dedups_repeat_capabilities() {
        // If the extractor produces the same operation twice
        // (unlikely but structurally possible if a caller
        // concatenates outputs), the analyzer collapses to one
        // entry.
        let m = build_model();
        let ops = vec![
            ExtractedOperation {
                operation: "tegmentum:git/repository.read@1.0.0".into(),
                parameters: vec!["id".into()],
            },
            ExtractedOperation {
                operation: "tegmentum:git/repository.read@1.0.0".into(),
                parameters: vec!["id".into()],
            },
        ];
        let set = analyze_extracted(ops, &m);
        assert_eq!(set.capabilities.len(), 1);
    }

    #[test]
    fn empty_wit_dir_surfaces_extraction_error() {
        // wit-parser rejects a directory with no package header
        // outright — the analyzer bubbles that as an
        // AnalyzeError::Extraction rather than silently producing
        // an empty set (which would let a caller assume "no
        // capabilities requested" when actually they never asked
        // the extractor a well-formed question).
        let dir = tempdir("empty");
        let m = build_model();
        let err = analyze_wit_dir(&dir, &m).unwrap_err();
        assert!(matches!(err, AnalyzeError::Extraction(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyze_extracted_from_empty_input_produces_empty_set() {
        // The extraction failure is only in the fs-walking
        // path; a caller who hands in an empty Vec directly
        // gets an empty grounded set.
        let m = build_model();
        let set = analyze_extracted(Vec::new(), &m);
        assert!(set.is_empty());
        assert!(set.fully_grounded());
    }
}
