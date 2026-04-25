//! T2.0 — Tool manifest schema.
//!
//! Describes a tool package: what it is, what it needs, where it
//! projects, and what policy governs it.
//!
//! The manifest says what the tool claims it needs. WasmMachine
//! still enforces the actual runtime boundary.

use std::collections::BTreeMap;

// ================================================================
// Tool manifest
// ================================================================

/// Complete tool package manifest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolManifest {
    /// Package name (e.g., "jq").
    pub name: String,
    /// Semantic version (e.g., "1.7.1").
    pub version: String,
    /// Package kind.
    pub kind: ToolKind,
    /// Content digest of the package (sha256).
    pub digest: String,

    /// Entrypoint configuration.
    pub entrypoint: ToolEntrypoint,
    /// Declared capability requirements.
    pub capabilities: ToolCapabilities,
    /// How the tool projects into the machine.
    pub projection: ToolProjection,
    /// Install-time and runtime policy.
    pub policy: ToolPolicy,

    /// Documentation.
    #[serde(default)]
    pub docs: ToolDocs,
}

/// What kind of package this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolKind {
    /// Standalone CLI tool.
    CliTool,
    /// Collection of CLI tools (e.g., coreutils).
    CliBundle,
    /// Library/plugin (not directly invocable).
    Library,
}

/// Entrypoint for execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolEntrypoint {
    /// Content digest of the wasm component.
    pub component: String,
    /// Default command name.
    pub command: String,
    /// argv[0] override (if different from command).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv0: Option<String>,
    /// Additional commands provided (for bundles).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_commands: Vec<String>,
}

/// Declared capability requirements.
///
/// The tool declares what it needs. WasmMachine decides what it gets.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ToolCapabilities {
    #[serde(default)]
    pub filesystem_read: bool,
    #[serde(default)]
    pub filesystem_write: bool,
    #[serde(default)]
    pub network_fetch: bool,
    #[serde(default)]
    pub command_exec: bool,
    #[serde(default)]
    pub stdout_write: bool,
    #[serde(default)]
    pub stderr_write: bool,
}

impl ToolCapabilities {
    /// List capability kinds that are requested.
    pub fn requested(&self) -> Vec<&'static str> {
        let mut caps = Vec::new();
        if self.filesystem_read { caps.push("filesystem.read"); }
        if self.filesystem_write { caps.push("filesystem.write"); }
        if self.network_fetch { caps.push("network.fetch"); }
        if self.command_exec { caps.push("command.exec"); }
        if self.stdout_write { caps.push("stdout.write"); }
        if self.stderr_write { caps.push("stderr.write"); }
        caps
    }
}

/// How the tool projects into the machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolProjection {
    /// Path in machine filesystem (e.g., "/bin/jq").
    pub path: String,
    /// Whether agents can discover and invoke this tool.
    #[serde(default = "default_true")]
    pub agent_visible: bool,
    /// Whether shell sessions can invoke this tool.
    #[serde(default = "default_true")]
    pub shell_visible: bool,
}

fn default_true() -> bool { true }

/// Policy configuration.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolPolicy {
    /// Default execution mode.
    pub default: PolicyMode,
    /// Capabilities that require explicit grant at install time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_grant: Vec<String>,
}

/// Execution policy mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PolicyMode {
    Sandboxed,
    Granted,
    Restricted,
}

/// Tool documentation.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ToolDocs {
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
}

// ================================================================
// Manifest validation
// ================================================================

/// Validation result.
#[derive(Debug, Clone)]
pub struct ManifestValidation {
    pub valid: bool,
    pub errors: Vec<String>,
}

impl ToolManifest {
    /// Validate the manifest for completeness and consistency.
    pub fn validate(&self) -> ManifestValidation {
        let mut errors = Vec::new();

        if self.name.is_empty() {
            errors.push("name is required".into());
        }
        if self.name.contains('/') || self.name.contains(' ') {
            errors.push("name must not contain '/' or spaces".into());
        }
        if self.version.is_empty() {
            errors.push("version is required".into());
        }
        if !self.digest.starts_with("sha256:") {
            errors.push("digest must start with 'sha256:'".into());
        }
        if self.digest.len() != 71 { // "sha256:" + 64 hex chars
            errors.push("digest must be sha256: followed by 64 hex characters".into());
        }
        if self.entrypoint.component.is_empty() {
            errors.push("entrypoint.component is required".into());
        }
        if self.entrypoint.command.is_empty() {
            errors.push("entrypoint.command is required".into());
        }
        if self.projection.path.is_empty() {
            errors.push("projection.path is required".into());
        }
        if !self.projection.path.starts_with('/') {
            errors.push("projection.path must be absolute".into());
        }

        // Policy requires_grant must reference valid capabilities
        for cap in &self.policy.requires_grant {
            let valid = matches!(cap.as_str(),
                "filesystem.read" | "filesystem.write" | "network.fetch" |
                "command.exec" | "stdout.write" | "stderr.write"
            );
            if !valid {
                errors.push(format!("unknown capability in requires_grant: {}", cap));
            }
        }

        ManifestValidation {
            valid: errors.is_empty(),
            errors,
        }
    }

    /// Canonical JSON serialization (deterministic).
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Parse from JSON.
    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("parse manifest: {}", e))
    }
}

// ================================================================
// Well-known manifests (for testing and bootstrapping)
// ================================================================

/// Build a jq manifest for testing.
pub fn jq_manifest() -> ToolManifest {
    ToolManifest {
        name: "jq".into(),
        version: "1.7.1".into(),
        kind: ToolKind::CliTool,
        digest: "sha256:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
        entrypoint: ToolEntrypoint {
            component: "sha256:ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000".into(),
            command: "jq".into(),
            argv0: Some("jq".into()),
            additional_commands: Vec::new(),
        },
        capabilities: ToolCapabilities {
            filesystem_read: true,
            filesystem_write: false,
            network_fetch: false,
            command_exec: false,
            stdout_write: true,
            stderr_write: true,
        },
        projection: ToolProjection {
            path: "/bin/jq".into(),
            agent_visible: true,
            shell_visible: true,
        },
        policy: ToolPolicy {
            default: PolicyMode::Sandboxed,
            requires_grant: vec!["filesystem.read".into()],
        },
        docs: ToolDocs {
            summary: "Command-line JSON processor".into(),
            examples: vec![
                "jq '.items[] | .name' file.json".into(),
                "echo '{\"a\":1}' | jq '.a'".into(),
            ],
        },
    }
}

/// Build a coreutils manifest for testing.
pub fn coreutils_manifest() -> ToolManifest {
    ToolManifest {
        name: "coreutils".into(),
        version: "9.5.0".into(),
        kind: ToolKind::CliBundle,
        digest: "sha256:0000111122223333444455556666777788889999aaaabbbbccccddddeeeeffff".into(),
        entrypoint: ToolEntrypoint {
            component: "sha256:aaaa0000bbbb1111cccc2222dddd3333eeee4444ffff5555aaaa6666bbbb7777".into(),
            command: "coreutils".into(),
            argv0: None,
            additional_commands: vec![
                "cat".into(), "echo".into(), "wc".into(), "head".into(),
                "tail".into(), "sort".into(), "uniq".into(), "tr".into(),
            ],
        },
        capabilities: ToolCapabilities {
            filesystem_read: true,
            filesystem_write: true,
            network_fetch: false,
            command_exec: false,
            stdout_write: true,
            stderr_write: true,
        },
        projection: ToolProjection {
            path: "/bin/coreutils".into(),
            agent_visible: true,
            shell_visible: true,
        },
        policy: ToolPolicy {
            default: PolicyMode::Sandboxed,
            requires_grant: vec!["filesystem.read".into(), "filesystem.write".into()],
        },
        docs: ToolDocs {
            summary: "POSIX core utilities".into(),
            examples: vec![
                "cat file.txt".into(),
                "echo hello | wc -c".into(),
            ],
        },
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jq_manifest_valid() {
        let m = jq_manifest();
        let v = m.validate();
        assert!(v.valid, "errors: {:?}", v.errors);
    }

    #[test]
    fn coreutils_manifest_valid() {
        let m = coreutils_manifest();
        let v = m.validate();
        assert!(v.valid, "errors: {:?}", v.errors);
    }

    #[test]
    fn empty_name_rejected() {
        let mut m = jq_manifest();
        m.name = String::new();
        assert!(!m.validate().valid);
    }

    #[test]
    fn slash_in_name_rejected() {
        let mut m = jq_manifest();
        m.name = "bad/name".into();
        assert!(!m.validate().valid);
    }

    #[test]
    fn bad_digest_rejected() {
        let mut m = jq_manifest();
        m.digest = "md5:abc".into();
        assert!(!m.validate().valid);
    }

    #[test]
    fn relative_path_rejected() {
        let mut m = jq_manifest();
        m.projection.path = "bin/jq".into();
        assert!(!m.validate().valid);
    }

    #[test]
    fn unknown_capability_in_grant_rejected() {
        let mut m = jq_manifest();
        m.policy.requires_grant.push("evil.capability".into());
        assert!(!m.validate().valid);
    }

    #[test]
    fn capabilities_requested_lists_only_true() {
        let m = jq_manifest();
        let caps = m.capabilities.requested();
        assert!(caps.contains(&"filesystem.read"));
        assert!(caps.contains(&"stdout.write"));
        assert!(!caps.contains(&"filesystem.write"));
        assert!(!caps.contains(&"network.fetch"));
    }

    #[test]
    fn json_roundtrip() {
        let m = jq_manifest();
        let json = m.to_json();
        let parsed = ToolManifest::from_json(&json).unwrap();
        assert_eq!(parsed.name, "jq");
        assert_eq!(parsed.version, "1.7.1");
        assert_eq!(parsed.digest, m.digest);
        assert_eq!(parsed.entrypoint.command, "jq");
        assert_eq!(parsed.projection.path, "/bin/jq");
    }

    #[test]
    fn json_deterministic() {
        let j1 = jq_manifest().to_json();
        let j2 = jq_manifest().to_json();
        assert_eq!(j1, j2);
    }

    #[test]
    fn bundle_has_additional_commands() {
        let m = coreutils_manifest();
        assert_eq!(m.kind, ToolKind::CliBundle);
        assert!(m.entrypoint.additional_commands.contains(&"cat".to_string()));
        assert!(m.entrypoint.additional_commands.contains(&"wc".to_string()));
    }
}
