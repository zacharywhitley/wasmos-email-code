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
