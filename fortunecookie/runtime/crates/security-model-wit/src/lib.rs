//! FC-0031 Phase 2 — WIT extraction.
//!
//! Parses WIT sources through `wit-parser` and lifts every
//! interface function into a canonical [`ExtractedOperation`] the
//! [`security_model_core`] compiler can consume as a
//! [`CapabilityDef`]. This is the concrete extractor referenced in
//! FC-0031 §43.2.
//!
//! # Wire form
//!
//! For a WIT interface like:
//! ```text
//! package tegmentum:git@1.0.0;
//! interface repository {
//!     read: func(repository: repository-id) -> result<data, error>;
//!     write: func(repository: repository-id, data: data)
//!         -> result<_, error>;
//! }
//! ```
//!
//! extraction yields:
//! ```text
//! [
//!     ExtractedOperation {
//!         operation: "tegmentum:git/repository.read@1.0.0",
//!         parameters: ["repository"],
//!     },
//!     ExtractedOperation {
//!         operation: "tegmentum:git/repository.write@1.0.0",
//!         parameters: ["repository", "data"],
//!     },
//! ]
//! ```
//!
//! The compiler decides which of `parameters` name the protected
//! resource (via the model's [`CapabilityAnnotation`] table); this
//! crate stays purely structural.
//!
//! # Non-goals
//!
//! * No policy inference. This crate does not decide which operations
//!   are resource-scoped or what constraints apply.
//! * No world-graph resolution beyond what `wit-parser` performs;
//!   deps.toml resolution belongs to the caller.

#![deny(missing_docs)]

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use wit_parser::{Resolve, WorldItem};

use security_model_core::CapabilityDef;

/// A single WIT interface function lifted into
/// `interface.method@version` form plus its ordered parameter
/// list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedOperation {
    /// Canonical `namespace:package/interface.method@version` name.
    pub operation: String,
    /// Parameter names in the order they appear on the WIT signature.
    /// Preserves order so a downstream annotation can name the
    /// resource-carrying parameter by index or name.
    pub parameters: Vec<String>,
}

impl ExtractedOperation {
    /// Convert into a [`CapabilityDef`] with no resource parameter
    /// bound. Callers who know which parameter carries the protected
    /// resource should build the `CapabilityDef` themselves rather
    /// than use this — the extractor is intentionally
    /// annotation-agnostic.
    pub fn as_capability_def(&self) -> CapabilityDef {
        CapabilityDef {
            operation: self.operation.clone(),
            resource_parameter: None,
        }
    }
}

/// Errors surfaced by extraction.
#[derive(Debug, Error)]
pub enum ExtractionError {
    /// `wit-parser` failed to parse a source file.
    #[error("wit-parser: {0}")]
    WitParser(String),
    /// The caller-supplied world identifier could not be resolved.
    #[error("no such world: {0}")]
    UnknownWorld(String),
    /// The caller-supplied package path could not be resolved.
    #[error("no such package: {0}")]
    UnknownPackage(String),
}

/// Extract every function declared on every interface used by
/// `world_name` in the WIT tree rooted at `path`. Both `import` and
/// `export` interfaces contribute — from the compiler's perspective,
/// capability vocabulary is symmetric.
///
/// # Errors
///
/// Returns [`ExtractionError::WitParser`] if the WIT does not parse,
/// or [`ExtractionError::UnknownWorld`] if `world_name` is not a
/// world in the resolved package.
pub fn extract_from_world(
    path: impl AsRef<Path>,
    world_name: &str,
) -> Result<Vec<ExtractedOperation>, ExtractionError> {
    let mut resolve = Resolve::default();
    let (pkg_id, _pkg_paths) = resolve
        .push_path(path.as_ref())
        .map_err(|e| ExtractionError::WitParser(format!("{e:#}")))?;
    let world_id = resolve
        .select_world(&[pkg_id], Some(world_name))
        .map_err(|e| ExtractionError::UnknownWorld(format!("{world_name}: {e:#}")))?;

    let world = &resolve.worlds[world_id];
    let mut out = Vec::new();
    // Both imports and exports contribute interfaces.
    for (_key, item) in world.imports.iter().chain(world.exports.iter()) {
        if let WorldItem::Interface { id, .. } = item {
            let (base, version) = interface_canonical(&resolve, *id);
            let iface = &resolve.interfaces[*id];
            for (fn_name, func) in &iface.functions {
                out.push(ExtractedOperation {
                    operation: assemble(&base, fn_name, &version),
                    parameters: func.params.iter().map(|p| p.name.clone()).collect(),
                });
            }
        }
    }
    // Stable order — the compiler canonicalises anyway, but a
    // deterministic extractor keeps snapshots reproducible.
    out.sort_by(|a, b| a.operation.cmp(&b.operation));
    Ok(out)
}

/// Extract from all interfaces in every world in `path`.
/// Convenience for callers that want the full capability
/// vocabulary of a package regardless of world binding.
///
/// # Errors
///
/// See [`extract_from_world`].
pub fn extract_all(path: impl AsRef<Path>) -> Result<Vec<ExtractedOperation>, ExtractionError> {
    let mut resolve = Resolve::default();
    let (_pkg_id, _pkg_paths) = resolve
        .push_path(path.as_ref())
        .map_err(|e| ExtractionError::WitParser(format!("{e:#}")))?;

    let mut out = Vec::new();
    for (id, iface) in &resolve.interfaces {
        let (base, version) = interface_canonical(&resolve, id);
        for (fn_name, func) in &iface.functions {
            out.push(ExtractedOperation {
                operation: assemble(&base, fn_name, &version),
                parameters: func.params.iter().map(|p| p.name.clone()).collect(),
            });
        }
    }
    out.sort_by(|a, b| a.operation.cmp(&b.operation));
    Ok(out)
}

/// Returns `(base, opt_version)` — the interface name up to
/// `.method` (`namespace:package/interface`) and its optional
/// version. Callers assemble `{base}.{method}@{version}` for the
/// canonical operation string, matching the FC-0031 §4 shape.
fn interface_canonical(
    resolve: &Resolve,
    id: wit_parser::InterfaceId,
) -> (String, Option<String>) {
    let iface = &resolve.interfaces[id];
    let iface_name = iface.name.clone().unwrap_or_else(|| "_".into());
    let pkg = iface
        .package
        .and_then(|pkg_id| resolve.packages.get(pkg_id));
    if let Some(pkg) = pkg {
        let base = format!("{}:{}/{}", pkg.name.namespace, pkg.name.name, iface_name);
        let ver = pkg.name.version.as_ref().map(|v| v.to_string());
        (base, ver)
    } else {
        (iface_name, None)
    }
}

fn assemble(base: &str, method: &str, version: &Option<String>) -> String {
    match version {
        Some(v) => format!("{base}.{method}@{v}"),
        None => format!("{base}.{method}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_wit(dir: &Path, name: &str, contents: &str) {
        let path = dir.join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(contents.as_bytes()).unwrap();
    }

    #[test]
    fn extract_from_world_yields_kebab_ops_with_params() {
        let tmp = tempfile::tempdir().unwrap();
        write_wit(
            tmp.path(),
            "world.wit",
            r#"
package tegmentum:git@1.0.0;

interface repository {
    read: func(repository: string) -> u32;
    write: func(repository: string, data: list<u8>);
}

world root {
    import repository;
}
"#,
        );

        let ops = extract_from_world(tmp.path(), "root").expect("extract");
        assert_eq!(ops.len(), 2, "two functions on repository");
        assert_eq!(ops[0].operation, "tegmentum:git/repository.read@1.0.0");
        assert_eq!(ops[0].parameters, vec!["repository"]);
        assert_eq!(ops[1].operation, "tegmentum:git/repository.write@1.0.0");
        assert_eq!(ops[1].parameters, vec!["repository", "data"]);
    }

    #[test]
    fn extract_from_world_handles_exports() {
        let tmp = tempfile::tempdir().unwrap();
        write_wit(
            tmp.path(),
            "world.wit",
            r#"
package tegmentum:git@1.0.0;

interface admin {
    reset: func();
}

world root {
    export admin;
}
"#,
        );
        let ops = extract_from_world(tmp.path(), "root").expect("extract");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].operation, "tegmentum:git/admin.reset@1.0.0");
        assert!(ops[0].parameters.is_empty());
    }

    #[test]
    fn extract_from_world_rejects_unknown_world() {
        let tmp = tempfile::tempdir().unwrap();
        write_wit(
            tmp.path(),
            "world.wit",
            r#"
package tegmentum:git@1.0.0;
interface repository { read: func(); }
world root { import repository; }
"#,
        );
        let err = extract_from_world(tmp.path(), "nope").unwrap_err();
        match err {
            ExtractionError::UnknownWorld(_) => {}
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn extract_all_walks_every_interface() {
        let tmp = tempfile::tempdir().unwrap();
        write_wit(
            tmp.path(),
            "world.wit",
            r#"
package tegmentum:multi@0.1.0;
interface a { one: func(x: string); }
interface b { two: func(y: u32); }
world root { import a; import b; }
"#,
        );
        let ops = extract_all(tmp.path()).expect("extract");
        assert_eq!(ops.len(), 2);
        assert!(ops
            .iter()
            .any(|o| o.operation == "tegmentum:multi/a.one@0.1.0"));
        assert!(ops
            .iter()
            .any(|o| o.operation == "tegmentum:multi/b.two@0.1.0"));
    }

    #[test]
    fn extracted_op_converts_to_capability_def() {
        let op = ExtractedOperation {
            operation: "tegmentum:git/repository.write@1.0.0".into(),
            parameters: vec!["repository".into(), "data".into()],
        };
        let cap = op.as_capability_def();
        assert_eq!(cap.operation, "tegmentum:git/repository.write@1.0.0");
        assert!(cap.resource_parameter.is_none());
    }
}
