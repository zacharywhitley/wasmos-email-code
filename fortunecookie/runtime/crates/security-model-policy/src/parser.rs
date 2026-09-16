//! Authoring-format parser. Accepts JSON and TOML (YAML deferred
//! until a real caller demands it — every extra format widens
//! the schema surface).

use std::path::Path;

use crate::ast::PolicyAst;

/// Which authoring format `bytes` are in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseFormat {
    /// TOML source.
    Toml,
    /// JSON source.
    Json,
}

impl ParseFormat {
    /// Infer the format from a path extension.
    pub fn from_path(path: &Path) -> Result<Self, ParseError> {
        match path.extension().and_then(|s| s.to_str()) {
            Some("toml" | "tml") => Ok(Self::Toml),
            Some("json") => Ok(Self::Json),
            _ => Err(ParseError::UnknownFormat(path.display().to_string())),
        }
    }
}

/// Parse a TOML policy authoring source.
pub fn parse_toml(source: &str) -> Result<PolicyAst, ParseError> {
    let ast: PolicyAst = toml::from_str(source).map_err(|e| ParseError::Toml(e.to_string()))?;
    check_version(&ast)?;
    Ok(ast)
}

/// Parse a JSON policy authoring source.
pub fn parse_json(bytes: &[u8]) -> Result<PolicyAst, ParseError> {
    let ast: PolicyAst = serde_json::from_slice(bytes).map_err(|e| ParseError::Json(e.to_string()))?;
    check_version(&ast)?;
    Ok(ast)
}

fn check_version(ast: &PolicyAst) -> Result<(), ParseError> {
    if ast.version != PolicyAst::CURRENT_VERSION {
        return Err(ParseError::UnsupportedVersion {
            found: ast.version,
            expected: PolicyAst::CURRENT_VERSION,
        });
    }
    Ok(())
}

/// Errors produced by [`parse_toml`] / [`parse_json`].
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    /// TOML parse failed.
    #[error("toml: {0}")]
    Toml(String),
    /// JSON parse failed.
    #[error("json: {0}")]
    Json(String),
    /// The `version` field named an unsupported schema version.
    #[error("unsupported policy version {found} (expected {expected})")]
    UnsupportedVersion {
        /// The declared version.
        found: u32,
        /// The version this crate implements.
        expected: u32,
    },
    /// A path's extension isn't recognised.
    #[error("unknown policy format for `{0}`; expected .toml / .tml / .json")]
    UnknownFormat(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_json_accepts_minimal_v1() {
        let ast = parse_json(br#"{ "version": 1 }"#).unwrap();
        assert_eq!(ast.version, 1);
        assert!(ast.grants.is_empty());
        assert!(ast.rules.is_empty());
    }

    #[test]
    fn parse_toml_accepts_minimal_v1() {
        let ast = parse_toml("version = 1\n").unwrap();
        assert_eq!(ast.version, 1);
    }

    #[test]
    fn parse_rejects_unsupported_version() {
        let err = parse_json(br#"{ "version": 2 }"#).unwrap_err();
        assert!(matches!(
            err,
            ParseError::UnsupportedVersion { found: 2, expected: 1 }
        ));
    }

    #[test]
    fn parse_toml_with_full_grant_shape() {
        // Note: ResourceSelector is #[serde(transparent)] over
        // its `patterns` Vec, so the TOML value at `resources` is
        // an array directly rather than a table with `patterns`.
        let src = r#"
version = 1
name = "example"

[[grants]]
subject = "agent"
capability = "github.repository.read"
actions = ["read"]
resources = [ { kind = "exact", value = "github://x/y" } ]
"#;
        let ast = parse_toml(src).unwrap();
        assert_eq!(ast.grants.len(), 1);
        assert_eq!(ast.grants[0].capability, "github.repository.read");
    }

    #[test]
    fn format_infer_from_extension() {
        use std::path::Path;
        assert_eq!(ParseFormat::from_path(Path::new("p.toml")).unwrap(), ParseFormat::Toml);
        assert_eq!(ParseFormat::from_path(Path::new("p.json")).unwrap(), ParseFormat::Json);
        assert!(matches!(ParseFormat::from_path(Path::new("p.yaml")), Err(ParseError::UnknownFormat(_))));
    }
}
