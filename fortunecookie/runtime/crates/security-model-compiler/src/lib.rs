//! FC-0031 §43.3 — source-loading + semantic analysis for
//! security-model packages.
//!
//! Consumes a TOML or JSON source description of a security model
//! and produces a [`security_model_core::ModelSource`], which the
//! caller then hands to
//! [`security_model_core::compile`] to canonicalise + hash + derive
//! entity ids.
//!
//! The source shape is the exact serde derives on
//! [`security_model_core::SecurityModel`] — this crate does not
//! introduce a bespoke schema. Authors who prefer TOML use TOML;
//! authors who prefer JSON use JSON; both round-trip through the
//! same serde types.
//!
//! # Non-goals
//!
//! - No WIT extraction. That lives in `security-model-wit` and
//!   would layer on top of this crate by producing a
//!   `Vec<CapabilityDef>` the source-loader concatenates into
//!   `SecurityModel::capabilities`.
//! - No predicate loading from disk. That lives in a follow-on
//!   crate that layers `PredicateSpec` on top of a fetched
//!   component-bytes store and hashes them into the spec's
//!   `content_hash`.

#![deny(missing_docs)]

use std::path::Path;

use security_model_core::{compile, CompileError, CompiledModel, ModelSource, SecurityModel};
use thiserror::Error;

/// Source format for a security-model description on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFormat {
    /// TOML source. Parses with the `toml` crate's zero-config
    /// deserializer.
    Toml,
    /// JSON source. Parses with `serde_json`.
    Json,
}

impl SourceFormat {
    /// Infer the format from a path extension. `.toml` / `.tml`
    /// resolve to [`SourceFormat::Toml`]; `.json` resolves to
    /// [`SourceFormat::Json`]; anything else is an error.
    ///
    /// # Errors
    ///
    /// - [`LoadError::UnknownFormat`] when the extension is
    ///   neither `.toml` / `.tml` nor `.json`.
    pub fn infer_from_path(path: &Path) -> Result<Self, LoadError> {
        match path.extension().and_then(|s| s.to_str()) {
            Some("toml" | "tml") => Ok(SourceFormat::Toml),
            Some("json") => Ok(SourceFormat::Json),
            _ => Err(LoadError::UnknownFormat(
                path.display().to_string(),
            )),
        }
    }
}

/// Parse a security-model description from `bytes` in the given
/// `format`, wrap it in a [`ModelSource`], and return it.
///
/// # Errors
///
/// - [`LoadError::Deserialize`] for a syntactic / schema failure.
pub fn parse_source(bytes: &[u8], format: SourceFormat) -> Result<ModelSource, LoadError> {
    let model: SecurityModel = match format {
        SourceFormat::Toml => {
            let text = std::str::from_utf8(bytes).map_err(|e| {
                LoadError::Deserialize(format!("TOML source is not UTF-8: {e}"))
            })?;
            toml::from_str(text).map_err(|e| LoadError::Deserialize(e.to_string()))?
        }
        SourceFormat::Json => serde_json::from_slice(bytes)
            .map_err(|e| LoadError::Deserialize(e.to_string()))?,
    };
    Ok(ModelSource { model })
}

/// Read `path` from disk and parse it into a [`ModelSource`],
/// inferring the format from the file extension.
///
/// # Errors
///
/// - [`LoadError::Io`] when the file cannot be read.
/// - Every error [`parse_source`] surfaces.
pub fn load_source(path: &Path) -> Result<ModelSource, LoadError> {
    let bytes = std::fs::read(path).map_err(|e| LoadError::Io {
        path: path.display().to_string(),
        error: e.to_string(),
    })?;
    let format = SourceFormat::infer_from_path(path)?;
    parse_source(&bytes, format)
}

/// Load, parse, and compile a security-model source file in one
/// shot. Returns a fully-canonicalised [`CompiledModel`].
///
/// # Errors
///
/// - Every error [`load_source`] surfaces.
/// - [`LoadError::Compile`] when the semantic checks
///   `security_model_core::compile` runs fail.
pub fn compile_from_path(path: &Path) -> Result<CompiledModel, LoadError> {
    let source = load_source(path)?;
    compile(&source).map_err(LoadError::Compile)
}

// ─── Package layout (FC-0031 §5) ────────────────────────────────────

/// Layout keys the FC-0031 §5 package format uses. The package
/// root MUST contain a model source under one of these names; a
/// `wit/` subdirectory MAY exist to auto-populate the model's
/// capability vocabulary from WIT.
const PACKAGE_MODEL_TOML: &str = "model.toml";
const PACKAGE_MODEL_JSON: &str = "model.json";
const PACKAGE_WIT_DIR: &str = "wit";

/// Load a security-model package from `dir` and return the merged
/// [`ModelSource`].
///
/// Reads the base model from `dir/model.toml` or `dir/model.json`
/// (whichever exists — an error if both, so a caller cannot silently
/// mask one with the other). When `dir/wit/` exists, runs
/// [`security_model_wit::extract_all`] against it and merges every
/// extracted operation into the base model's `capabilities` list
/// under the following policy:
///
/// - If the base model already declares an operation with the same
///   canonical name, the base wins — the caller keeps their
///   annotations (`resource_parameter` bindings, for instance).
/// - Otherwise the WIT-extracted `CapabilityDef` is appended with
///   `resource_parameter: None`. A follow-on can grow the source
///   schema to attach annotations to WIT-derived caps declaratively
///   without needing to enumerate every operation.
///
/// The FC-0031 §5 `identity/` and `policy/` subdirs are noted here
/// for the package layout's shape but not yet consumed — a follow-on
/// slice layers those in on demand.
///
/// # Errors
///
/// - [`LoadError::Io`] when the package dir cannot be read or when
///   both `model.toml` and `model.json` exist (ambiguous).
/// - [`LoadError::MissingModel`] when neither exists.
/// - Every error [`parse_source`] surfaces (base model parse).
/// - Every error [`security_model_wit::ExtractionError`] surfaces
///   (WIT extraction), wrapped as [`LoadError::WitExtraction`].
pub fn load_package(dir: &Path) -> Result<ModelSource, LoadError> {
    if !dir.exists() {
        return Err(LoadError::Io {
            path: dir.display().to_string(),
            error: "package directory does not exist".into(),
        });
    }
    if !dir.is_dir() {
        return Err(LoadError::Io {
            path: dir.display().to_string(),
            error: "package path is not a directory".into(),
        });
    }

    // Locate the base model source. Both present is an ambiguous
    // package layout — bail rather than pick.
    let toml_path = dir.join(PACKAGE_MODEL_TOML);
    let json_path = dir.join(PACKAGE_MODEL_JSON);
    let (base_path, base_format) = match (toml_path.exists(), json_path.exists()) {
        (true, true) => {
            return Err(LoadError::Io {
                path: dir.display().to_string(),
                error: format!(
                    "ambiguous package: both `{PACKAGE_MODEL_TOML}` and `{PACKAGE_MODEL_JSON}` present",
                ),
            })
        }
        (true, false) => (toml_path, SourceFormat::Toml),
        (false, true) => (json_path, SourceFormat::Json),
        (false, false) => return Err(LoadError::MissingModel(dir.display().to_string())),
    };
    let bytes = std::fs::read(&base_path).map_err(|e| LoadError::Io {
        path: base_path.display().to_string(),
        error: e.to_string(),
    })?;
    let mut source = parse_source(&bytes, base_format)?;

    // Optional WIT dir. Absent → nothing to do.
    let wit_dir = dir.join(PACKAGE_WIT_DIR);
    if wit_dir.exists() {
        if !wit_dir.is_dir() {
            return Err(LoadError::Io {
                path: wit_dir.display().to_string(),
                error: "package's `wit` path exists but is not a directory".into(),
            });
        }
        let ops = security_model_wit::extract_all(&wit_dir)
            .map_err(|e| LoadError::WitExtraction(e.to_string()))?;
        merge_wit_capabilities(&mut source, ops);
    }

    Ok(source)
}

/// Sibling of [`load_package`] that also runs
/// `security_model_core::compile` on the merged source.
///
/// # Errors
///
/// - Every error [`load_package`] surfaces.
/// - [`LoadError::Compile`] when the semantic checks fail.
pub fn compile_package(dir: &Path) -> Result<CompiledModel, LoadError> {
    let source = load_package(dir)?;
    compile(&source).map_err(LoadError::Compile)
}

/// Merge WIT-extracted operations into an existing model source.
/// Base declarations win on conflict (see [`load_package`] docs
/// for rationale).
fn merge_wit_capabilities(
    source: &mut ModelSource,
    ops: Vec<security_model_wit::ExtractedOperation>,
) {
    let existing: std::collections::BTreeSet<String> = source
        .model
        .capabilities
        .iter()
        .map(|c| c.operation.clone())
        .collect();
    for op in ops {
        if existing.contains(&op.operation) {
            continue;
        }
        source.model.capabilities.push(op.as_capability_def());
    }
}

/// Errors surfaced by the loader.
#[derive(Debug, Error)]
pub enum LoadError {
    /// File I/O failure — missing file, permissions, …
    #[error("reading {path}: {error}")]
    Io {
        /// Displayed path of the file we tried to read.
        path: String,
        /// Underlying error message.
        error: String,
    },
    /// The path extension is neither `.toml` / `.tml` nor `.json`.
    #[error("unknown source format for {0} (expected .toml / .tml / .json)")]
    UnknownFormat(String),
    /// The bytes failed to deserialise as a
    /// [`security_model_core::SecurityModel`].
    #[error("deserializing model source: {0}")]
    Deserialize(String),
    /// The parsed model failed semantic canonicalisation.
    #[error("compile: {0}")]
    Compile(#[from] CompileError),
    /// A package directory contained neither `model.toml` nor
    /// `model.json`.
    #[error(
        "package {0}: missing `model.toml` / `model.json` at package root"
    )]
    MissingModel(String),
    /// `security-model-wit`'s extractor rejected the package's
    /// `wit/` subdirectory. Wraps the extractor's diagnostic
    /// verbatim.
    #[error("wit extraction: {0}")]
    WitExtraction(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tempdir() -> std::path::PathBuf {
        let mut base = std::env::temp_dir();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        base.push(format!(
            "security-model-compiler-{}-{now}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn write_file(dir: &std::path::Path, name: &str, contents: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(contents.as_bytes()).unwrap();
        p
    }

    // The field names below match `security_model_core`'s serde
    // derives exactly — `ty` (not `type`) for AttributeDef; snake
    // case for wit_type / resource_parameter. Choosing to expose
    // the raw derives means the caller does not need to translate.
    const TOML_MODEL: &str = r#"
namespace = "ai.tegmentum.git"
version = "1.0.0"

[[principals]]
name = "user"

[[attributes]]
principal = "user"
name = "verified"
ty = "bool"

[[relationships]]
name = "member-of"
from = "user"
to = "user"

[[resources]]
name = "repository"
wit_type = "tegmentum:git/types.repository-id"

[[capabilities]]
operation = "tegmentum:git/repository.read@1.0.0"
resource_parameter = "repository"
"#;

    const JSON_MODEL: &str = r#"{
        "namespace": "ai.tegmentum.git",
        "version": "1.0.0",
        "principals": [ { "name": "user" } ],
        "attributes": [
            { "principal": "user", "name": "verified", "ty": "bool" }
        ],
        "relationships": [
            { "name": "member-of", "from": "user", "to": "user" }
        ],
        "resources": [
            { "name": "repository", "wit_type": "tegmentum:git/types.repository-id" }
        ],
        "capabilities": [
            {
                "operation": "tegmentum:git/repository.read@1.0.0",
                "resource_parameter": "repository"
            }
        ]
    }"#;

    #[test]
    fn parse_toml_source_produces_model_source() {
        let src = parse_source(TOML_MODEL.as_bytes(), SourceFormat::Toml).unwrap();
        assert_eq!(src.model.namespace, "ai.tegmentum.git");
        assert_eq!(src.model.capabilities.len(), 1);
    }

    #[test]
    fn parse_json_source_produces_model_source() {
        let src = parse_source(JSON_MODEL.as_bytes(), SourceFormat::Json).unwrap();
        assert_eq!(src.model.namespace, "ai.tegmentum.git");
        assert_eq!(src.model.principals.len(), 1);
    }

    #[test]
    fn toml_and_json_produce_the_same_compiled_model_id() {
        // Bytes-equal ModelId across the two source formats is the
        // FC-0031 §6 content-addressed identity guarantee reaching
        // all the way from source syntax through compilation.
        let a = compile(&parse_source(TOML_MODEL.as_bytes(), SourceFormat::Toml).unwrap())
            .unwrap();
        let b = compile(&parse_source(JSON_MODEL.as_bytes(), SourceFormat::Json).unwrap())
            .unwrap();
        assert_eq!(a.id, b.id);
    }

    #[test]
    fn infer_format_from_extension() {
        assert_eq!(
            SourceFormat::infer_from_path(std::path::Path::new("m.toml")).unwrap(),
            SourceFormat::Toml
        );
        assert_eq!(
            SourceFormat::infer_from_path(std::path::Path::new("m.tml")).unwrap(),
            SourceFormat::Toml
        );
        assert_eq!(
            SourceFormat::infer_from_path(std::path::Path::new("m.json")).unwrap(),
            SourceFormat::Json
        );
        assert!(matches!(
            SourceFormat::infer_from_path(std::path::Path::new("m.yaml")),
            Err(LoadError::UnknownFormat(_))
        ));
    }

    #[test]
    fn load_source_reads_from_disk() {
        let dir = tempdir();
        let path = write_file(&dir, "m.toml", TOML_MODEL);
        let src = load_source(&path).unwrap();
        assert_eq!(src.model.namespace, "ai.tegmentum.git");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn compile_from_path_runs_semantics() {
        let dir = tempdir();
        let path = write_file(&dir, "m.json", JSON_MODEL);
        let m = compile_from_path(&path).unwrap();
        assert_eq!(m.source.capabilities.len(), 1);
        assert!(m.capability_id("tegmentum:git/repository.read@1.0.0").is_some());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn missing_file_is_io_error() {
        let missing = std::env::temp_dir().join("security-model-compiler-missing.toml");
        let _ = std::fs::remove_file(&missing);
        let err = load_source(&missing).unwrap_err();
        assert!(matches!(err, LoadError::Io { .. }), "got {err:?}");
    }

    #[test]
    fn malformed_source_is_deserialize_error() {
        // Missing required fields — the deserialize should surface
        // as LoadError::Deserialize, not silently accept.
        let err = parse_source(b"namespace = 'x'", SourceFormat::Toml).unwrap_err();
        assert!(matches!(err, LoadError::Deserialize(_)), "got {err:?}");
    }

    // ── Package layout (FC-0031 §5) ─────────────────────────────

    const PACKAGE_MODEL_MIN: &str = r#"
namespace = "ai.tegmentum.git"
version = "1.0.0"
attributes = []
relationships = []
resources = []
capabilities = []

[[principals]]
name = "user"
"#;

    const PACKAGE_MODEL_WITH_ANNOTATED_CAP: &str = r#"
namespace = "ai.tegmentum.git"
version = "1.0.0"
attributes = []
relationships = []

[[principals]]
name = "user"

[[resources]]
name = "repository"
wit_type = "tegmentum:git/types.repository"

# Base declares this cap with a resource_parameter annotation the
# WIT extraction can't infer — the merge policy MUST keep it.
[[capabilities]]
operation = "tegmentum:git/repository.write@1.0.0"
resource_parameter = "repository"
"#;

    const PACKAGE_WIT: &str = r#"
package tegmentum:git@1.0.0;

interface repository {
    read: func(repository: string) -> u32;
    write: func(repository: string, data: list<u8>);
}

world root {
    import repository;
}
"#;

    fn write_package(dir_prefix: &str, contents: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = tempdir();
        let sub = dir.join(dir_prefix);
        std::fs::create_dir_all(&sub).unwrap();
        for (rel, body) in contents {
            let full = sub.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&full, body).unwrap();
        }
        sub
    }

    #[test]
    fn load_package_reads_model_toml_only() {
        // No WIT dir — behaviour should match a plain TOML source
        // load: just the base model, no auto-populated capabilities.
        let pkg = write_package(
            "minimal-toml",
            &[("model.toml", PACKAGE_MODEL_MIN)],
        );
        let src = load_package(&pkg).expect("load minimal package");
        assert_eq!(src.model.namespace, "ai.tegmentum.git");
        assert!(src.model.capabilities.is_empty());
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_reads_model_json_when_toml_absent() {
        let json = r#"{
            "namespace": "ai.tegmentum.git",
            "version": "1.0.0",
            "principals": [ { "name": "user" } ],
            "attributes": [],
            "relationships": [],
            "resources": [],
            "capabilities": []
        }"#;
        let pkg = write_package("json-pkg", &[("model.json", json)]);
        let src = load_package(&pkg).expect("load JSON package");
        assert_eq!(src.model.namespace, "ai.tegmentum.git");
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_rejects_ambiguous_when_both_present() {
        // Both model.toml AND model.json — refuse rather than pick.
        let json = r#"{
            "namespace": "n", "version": "1.0.0",
            "principals": [], "attributes": [], "relationships": [],
            "resources": [], "capabilities": []
        }"#;
        let pkg = write_package(
            "ambiguous",
            &[
                ("model.toml", PACKAGE_MODEL_MIN),
                ("model.json", json),
            ],
        );
        let err = load_package(&pkg).unwrap_err();
        match err {
            LoadError::Io { error, .. } => {
                assert!(error.contains("ambiguous"), "{error}");
            }
            other => panic!("expected Io/ambiguous, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_missing_model_source_is_reported_specifically() {
        let pkg = write_package("no-model", &[]);
        let err = load_package(&pkg).unwrap_err();
        assert!(matches!(err, LoadError::MissingModel(_)), "got {err:?}");
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_missing_dir_is_io_error() {
        let missing = tempdir().join("does-not-exist");
        let err = load_package(&missing).unwrap_err();
        assert!(matches!(err, LoadError::Io { .. }), "got {err:?}");
    }

    #[test]
    fn load_package_extracts_wit_capabilities_and_appends_them() {
        // Minimal base + wit/root.wit → two extracted operations
        // (read, write) land as CapabilityDefs on the merged model.
        // Since neither is in the base, both get resource_parameter: None.
        let pkg = write_package(
            "with-wit",
            &[
                ("model.toml", PACKAGE_MODEL_MIN),
                ("wit/root.wit", PACKAGE_WIT),
            ],
        );
        let src = load_package(&pkg).expect("load package");
        let ops: std::collections::BTreeSet<&str> = src
            .model
            .capabilities
            .iter()
            .map(|c| c.operation.as_str())
            .collect();
        assert!(ops.contains("tegmentum:git/repository.read@1.0.0"));
        assert!(ops.contains("tegmentum:git/repository.write@1.0.0"));
        // Neither annotation-bearing — the base didn't declare
        // either, so the merge fell through to resource_parameter: None.
        for cap in &src.model.capabilities {
            assert!(cap.resource_parameter.is_none());
        }
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_base_declarations_win_on_conflict() {
        // The base declares `tegmentum:git/repository.write@1.0.0`
        // with `resource_parameter = "repository"`. WIT extraction
        // would produce the SAME operation with no annotation.
        // The merge policy MUST keep the base version.
        let pkg = write_package(
            "annotated",
            &[
                ("model.toml", PACKAGE_MODEL_WITH_ANNOTATED_CAP),
                ("wit/root.wit", PACKAGE_WIT),
            ],
        );
        let src = load_package(&pkg).expect("load annotated package");
        let write_cap = src
            .model
            .capabilities
            .iter()
            .find(|c| c.operation == "tegmentum:git/repository.write@1.0.0")
            .expect("write cap present");
        assert_eq!(
            write_cap.resource_parameter.as_deref(),
            Some("repository"),
            "base annotation must survive the WIT merge"
        );
        // The other operation from WIT (read) still lands with no
        // annotation.
        let read_cap = src
            .model
            .capabilities
            .iter()
            .find(|c| c.operation == "tegmentum:git/repository.read@1.0.0")
            .expect("read cap merged from WIT");
        assert!(read_cap.resource_parameter.is_none());
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_no_wit_dir_leaves_base_capabilities_untouched() {
        let pkg = write_package(
            "annotated-no-wit",
            &[("model.toml", PACKAGE_MODEL_WITH_ANNOTATED_CAP)],
        );
        let src = load_package(&pkg).expect("load package");
        assert_eq!(src.model.capabilities.len(), 1);
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn load_package_malformed_wit_surfaces_extraction_error() {
        let pkg = write_package(
            "bad-wit",
            &[
                ("model.toml", PACKAGE_MODEL_MIN),
                ("wit/broken.wit", "this is not WIT"),
            ],
        );
        let err = load_package(&pkg).unwrap_err();
        assert!(matches!(err, LoadError::WitExtraction(_)), "got {err:?}");
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn compile_package_composes_load_plus_compile() {
        let pkg = write_package(
            "compile-package",
            &[
                ("model.toml", PACKAGE_MODEL_MIN),
                ("wit/root.wit", PACKAGE_WIT),
            ],
        );
        let m = compile_package(&pkg).expect("compile package");
        // The compiled model carries stable ids for BOTH
        // WIT-extracted operations.
        assert!(m.capability_id("tegmentum:git/repository.read@1.0.0").is_some());
        assert!(m.capability_id("tegmentum:git/repository.write@1.0.0").is_some());
        let _ = std::fs::remove_dir_all(&pkg);
    }

    #[test]
    fn semantic_error_surfaces_via_compile_from_path() {
        // A capability naming an undeclared resource → the
        // security-model-core compile step surfaces
        // CompileError::UnknownResource, which we wrap as
        // LoadError::Compile.
        let bad_json = r#"{
            "namespace": "test",
            "version": "1.0.0",
            "principals": [ { "name": "user" } ],
            "attributes": [],
            "relationships": [],
            "resources": [],
            "capabilities": [
                {
                    "operation": "x:y/z.q@1.0.0",
                    "resource_parameter": "ghost"
                }
            ]
        }"#;
        let dir = tempdir();
        let path = write_file(&dir, "bad.json", bad_json);
        let err = compile_from_path(&path).unwrap_err();
        assert!(matches!(err, LoadError::Compile(_)), "got {err:?}");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
