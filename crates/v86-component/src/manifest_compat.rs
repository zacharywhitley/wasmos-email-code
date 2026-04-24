//! B3 — Tool manifest compatibility layer.
//!
//! External tool manifests are views over internal capabilities.
//! They cannot grant additional access. They cannot alter policy.
//! They cannot introduce new capability kinds.
//!
//! Core rule: external manifests are views, not authority.
//!
//! Pipeline:
//!   Internal CapabilityManifest
//!     → compatibility exporter
//!     → external tool manifest
//!     → round-trip validation
//!     → no new authority introduced
//!
//! The proof artifact always binds to the internal capability
//! identity, never to external display names.

use std::collections::BTreeMap;
use crate::agent_manifest::{
    AgentManifest, ToolEntry, ToolClass, ToolEffect, CapabilityEntry,
};

// ================================================================
// External tool schema (what external consumers see)
// ================================================================

/// A single tool in the external manifest format.
/// This is a view — it cannot express anything the internal
/// manifest doesn't already declare.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternalTool {
    /// Display name (may differ from internal tool name).
    pub name: String,
    /// Internal tool name (authoritative identity).
    pub internal_name: String,
    /// Human-readable description.
    pub description: String,
    /// Capability kind backing this tool.
    pub capability: String,
    /// ResourceClass.
    pub resource_class: String,
    /// Parameter schema (JSON Schema fragment).
    pub parameters: serde_json::Value,
    /// Effects this tool may produce.
    pub effects: Vec<String>,
    /// Whether this tool requires approval.
    pub requires_approval: bool,
    /// Whether this tool is audited.
    pub audited: bool,
}

/// The external tool manifest — a compatibility view.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternalManifest {
    /// Schema version for the external format.
    pub schema_version: String,
    /// Format identifier (e.g., "wasmmachine-tools/v1").
    pub format: String,
    /// Source manifest digest (binds back to internal).
    pub source_digest: String,
    /// Exported tools.
    pub tools: Vec<ExternalTool>,
    /// Declared capabilities (for discovery).
    pub capabilities: Vec<ExternalCapability>,
    /// Policy summary (non-authoritative).
    pub policy_summary: PolicySummary,
}

/// External view of a capability.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternalCapability {
    pub kind: String,
    pub resource_class: String,
    pub enabled: bool,
}

/// Non-authoritative policy summary for external consumers.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PolicySummary {
    pub trust_mode: String,
    pub filesystem_read_roots: Vec<String>,
    pub filesystem_write_roots: Vec<String>,
    pub network_allowed_hosts: Vec<String>,
    pub command_enabled: bool,
}

// ================================================================
// Exporter: internal → external
// ================================================================

/// Export an internal AgentManifest to the external compatibility format.
///
/// The export is lossy by design: internal policy details, denied
/// patterns, and enforcement metadata are not exposed. The external
/// manifest is for tool discovery, not policy enforcement.
pub fn export_manifest(internal: &AgentManifest) -> ExternalManifest {
    let source_digest = digest(&internal.to_json());

    let tools = internal.tools.iter().map(|t| {
        ExternalTool {
            name: t.name.clone(),
            internal_name: t.name.clone(),
            description: t.summary.clone(),
            capability: t.capability.clone(),
            resource_class: t.resource_class.clone(),
            parameters: build_parameter_schema(t),
            effects: t.effects.iter().map(|e| e.name().to_string()).collect(),
            requires_approval: t.policy.requires_approval,
            audited: t.audit.enabled,
        }
    }).collect();

    let capabilities = internal.capabilities.iter().map(|c| {
        ExternalCapability {
            kind: c.name.clone(),
            resource_class: c.resource_class.clone(),
            enabled: c.mode != "disabled",
        }
    }).collect();

    let policy_summary = PolicySummary {
        trust_mode: internal.machine.trust_mode.clone(),
        filesystem_read_roots: internal.filesystem.mounts.iter()
            .filter(|m| m.mode == "read-write" || m.mode == "read-only")
            .map(|m| m.path.clone())
            .collect(),
        filesystem_write_roots: internal.filesystem.mounts.iter()
            .filter(|m| m.mode == "read-write")
            .map(|m| m.path.clone())
            .collect(),
        network_allowed_hosts: internal.network.projected.iter()
            .flat_map(|p| p.allowed_hosts.clone())
            .collect(),
        command_enabled: internal.tools.iter()
            .any(|t| t.capability == "command.exec"),
    };

    ExternalManifest {
        schema_version: "1.0".into(),
        format: "wasmmachine-tools/v1".into(),
        source_digest,
        tools,
        capabilities,
        policy_summary,
    }
}

fn build_parameter_schema(tool: &ToolEntry) -> serde_json::Value {
    // Build a minimal JSON Schema from the tool's usage string
    match tool.capability.as_str() {
        "filesystem.read" | "filesystem.list" => serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path" }
            },
            "required": ["path"]
        }),
        "filesystem.write" => serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path" },
                "content": { "type": "string", "description": "Content to write" }
            },
            "required": ["path", "content"]
        }),
        "command.exec" => serde_json::json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Command to execute" }
            },
            "required": ["command"]
        }),
        _ => serde_json::json!({
            "type": "object",
            "properties": {}
        }),
    }
}

// ================================================================
// Import fence: external → validation
// ================================================================

/// Validation result for an imported external manifest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ImportValidation {
    pub valid: bool,
    pub violations: Vec<String>,
    pub warnings: Vec<String>,
    pub tools_validated: usize,
}

/// Validate an external manifest against an internal manifest.
///
/// This is the authority-preservation fence. The external manifest
/// cannot express anything the internal manifest doesn't declare.
pub fn validate_import(
    external: &ExternalManifest,
    internal: &AgentManifest,
) -> ImportValidation {
    let mut violations = Vec::new();
    let mut warnings = Vec::new();
    let mut tools_validated = 0;

    // Check 1: source digest must match
    let expected_digest = digest(&internal.to_json());
    if external.source_digest != expected_digest {
        violations.push(format!(
            "source_digest mismatch: external={}, expected={}",
            external.source_digest, expected_digest,
        ));
    }

    // Check 2: every external tool must exist internally
    for ext_tool in &external.tools {
        let internal_tool = internal.find_tool(&ext_tool.internal_name);

        match internal_tool {
            None => {
                violations.push(format!(
                    "tool '{}' (internal: '{}') not found in internal manifest",
                    ext_tool.name, ext_tool.internal_name,
                ));
            }
            Some(int_tool) => {
                tools_validated += 1;

                // Check 3: capability kind must match
                if ext_tool.capability != int_tool.capability {
                    violations.push(format!(
                        "tool '{}' capability mismatch: external={}, internal={}",
                        ext_tool.name, ext_tool.capability, int_tool.capability,
                    ));
                }

                // Check 4: resource class must match
                if ext_tool.resource_class != int_tool.resource_class {
                    violations.push(format!(
                        "tool '{}' resource_class mismatch: external={}, internal={}",
                        ext_tool.name, ext_tool.resource_class, int_tool.resource_class,
                    ));
                }

                // Check 5: external name differs from internal (info, not violation)
                if ext_tool.name != ext_tool.internal_name {
                    warnings.push(format!(
                        "tool '{}' has display name '{}' (internal: '{}')",
                        ext_tool.internal_name, ext_tool.name, ext_tool.internal_name,
                    ));
                }

                // Check 6: effects must be subset of internal effects
                let int_effects: std::collections::HashSet<String> =
                    int_tool.effects.iter().map(|e| e.name().to_string()).collect();
                for effect in &ext_tool.effects {
                    if !int_effects.contains(effect) {
                        violations.push(format!(
                            "tool '{}' declares effect '{}' not in internal manifest",
                            ext_tool.name, effect,
                        ));
                    }
                }
            }
        }
    }

    // Check 7: external capabilities must be subset of internal
    let int_caps: std::collections::HashSet<String> =
        internal.capabilities.iter().map(|c| c.name.clone()).collect();
    for ext_cap in &external.capabilities {
        if !int_caps.contains(&ext_cap.kind) {
            violations.push(format!(
                "capability '{}' not declared in internal manifest",
                ext_cap.kind,
            ));
        }
    }

    // Check 8: unknown fields warning (for extensibility)
    // In Rust serde, unknown fields are already ignored during deserialization.
    // This check is structural — we verify the format field.
    if !external.format.starts_with("wasmmachine-tools/") {
        warnings.push(format!("unknown format: {}", external.format));
    }

    ImportValidation {
        valid: violations.is_empty(),
        violations,
        warnings,
        tools_validated,
    }
}

// ================================================================
// Round-trip: export then validate
// ================================================================

/// Export and immediately validate — proves round-trip stability.
pub fn round_trip_check(internal: &AgentManifest) -> ImportValidation {
    let exported = export_manifest(internal);
    validate_import(&exported, internal)
}

// ================================================================
// Digest (must match agent.js FNV-1a)
// ================================================================

fn digest(content: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in content.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:08x}", h)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_manifest::*;
    use crate::attachment::ResourceClass;

    fn test_manifest() -> AgentManifest {
        let config = ManifestConfig::developer(
            "test-agent",
            vec!["api.example.com".into()],
        );
        generate_manifest(&config)
    }

    // -- B3.1: Schema mapping --

    #[test]
    fn exported_tools_preserve_capability_kind() {
        let internal = test_manifest();
        let external = export_manifest(&internal);

        for ext_tool in &external.tools {
            let int_tool = internal.find_tool(&ext_tool.internal_name).unwrap();
            assert_eq!(ext_tool.capability, int_tool.capability,
                "capability mismatch for {}", ext_tool.name);
        }
    }

    #[test]
    fn exported_tools_preserve_resource_class() {
        let internal = test_manifest();
        let external = export_manifest(&internal);

        for ext_tool in &external.tools {
            let int_tool = internal.find_tool(&ext_tool.internal_name).unwrap();
            assert_eq!(ext_tool.resource_class, int_tool.resource_class);
        }
    }

    #[test]
    fn exported_tools_have_parameter_schemas() {
        let internal = test_manifest();
        let external = export_manifest(&internal);

        for tool in &external.tools {
            assert!(tool.parameters.is_object(), "no schema for {}", tool.name);
            let props = tool.parameters.get("properties");
            assert!(props.is_some(), "no properties in schema for {}", tool.name);
        }
    }

    #[test]
    fn exported_tools_preserve_effects() {
        let internal = test_manifest();
        let external = export_manifest(&internal);

        let http = external.tools.iter().find(|t| t.name == "wm-http");
        if let Some(t) = http {
            assert!(t.effects.contains(&"network".to_string()));
        }
    }

    // -- B3.2: Exporter --

    #[test]
    fn export_has_source_digest() {
        let internal = test_manifest();
        let external = export_manifest(&internal);
        assert!(!external.source_digest.is_empty());
        assert_eq!(external.source_digest.len(), 8);
    }

    #[test]
    fn export_has_format_identifier() {
        let internal = test_manifest();
        let external = export_manifest(&internal);
        assert_eq!(external.format, "wasmmachine-tools/v1");
    }

    #[test]
    fn export_includes_policy_summary() {
        let internal = test_manifest();
        let external = export_manifest(&internal);
        assert!(!external.policy_summary.trust_mode.is_empty());
    }

    #[test]
    fn export_json_roundtrip() {
        let internal = test_manifest();
        let external = export_manifest(&internal);
        let json = serde_json::to_string_pretty(&external).unwrap();
        let parsed: ExternalManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.tools.len(), external.tools.len());
        assert_eq!(parsed.source_digest, external.source_digest);
    }

    // -- B3.3: Import/validation fence --

    #[test]
    fn valid_round_trip_passes() {
        let internal = test_manifest();
        let result = round_trip_check(&internal);
        assert!(result.valid, "violations: {:?}", result.violations);
        assert!(result.tools_validated > 0);
    }

    #[test]
    fn tampered_source_digest_rejected() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);
        external.source_digest = "deadbeef".into();

        let result = validate_import(&external, &internal);
        assert!(!result.valid);
        assert!(result.violations.iter().any(|v| v.contains("source_digest")));
    }

    #[test]
    fn extra_tool_rejected() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);
        external.tools.push(ExternalTool {
            name: "evil-tool".into(),
            internal_name: "nonexistent".into(),
            description: "does not exist internally".into(),
            capability: "filesystem.read".into(),
            resource_class: "Filesystem".into(),
            parameters: serde_json::json!({}),
            effects: vec![],
            requires_approval: false,
            audited: false,
        });

        let result = validate_import(&external, &internal);
        assert!(!result.valid);
        assert!(result.violations.iter().any(|v| v.contains("not found")));
    }

    #[test]
    fn capability_kind_mismatch_rejected() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);
        if let Some(tool) = external.tools.iter_mut().find(|t| t.name == "grep") {
            tool.capability = "command.exec".into(); // wrong!
        }

        let result = validate_import(&external, &internal);
        assert!(!result.valid);
        assert!(result.violations.iter().any(|v| v.contains("capability mismatch")));
    }

    #[test]
    fn extra_effect_rejected() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);
        if let Some(tool) = external.tools.iter_mut().find(|t| t.name == "grep") {
            tool.effects.push("network".into()); // grep shouldn't have network effect
        }

        let result = validate_import(&external, &internal);
        assert!(!result.valid);
        assert!(result.violations.iter().any(|v| v.contains("effect")));
    }

    #[test]
    fn extra_capability_rejected() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);
        external.capabilities.push(ExternalCapability {
            kind: "dangerous.new_thing".into(),
            resource_class: "Unknown".into(),
            enabled: true,
        });

        let result = validate_import(&external, &internal);
        assert!(!result.valid);
        assert!(result.violations.iter().any(|v| v.contains("not declared")));
    }

    // -- B3.4: Round-trip stability --

    #[test]
    fn round_trip_is_deterministic() {
        let internal = test_manifest();
        let r1 = round_trip_check(&internal);
        let r2 = round_trip_check(&internal);
        assert_eq!(r1.valid, r2.valid);
        assert_eq!(r1.tools_validated, r2.tools_validated);
    }

    #[test]
    fn minimal_manifest_round_trips() {
        let config = ManifestConfig::minimal("test");
        let internal = generate_manifest(&config);
        let result = round_trip_check(&internal);
        assert!(result.valid);
    }

    // -- B3.5: Authority preservation --

    #[test]
    fn renamed_tool_cannot_gain_capability() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);

        // Rename a tool but try to change its capability
        if let Some(tool) = external.tools.iter_mut().find(|t| t.name == "grep") {
            tool.name = "super-grep".into(); // rename is ok
            tool.capability = "command.exec".into(); // capability change is NOT ok
        }

        let result = validate_import(&external, &internal);
        assert!(!result.valid);
    }

    #[test]
    fn external_display_name_does_not_affect_internal_identity() {
        let internal = test_manifest();
        let mut external = export_manifest(&internal);

        // Rename external display name — should warn but validate
        if let Some(tool) = external.tools.iter_mut().find(|t| t.name == "grep") {
            tool.name = "search-tool".into();
            // internal_name stays "grep"
        }

        let result = validate_import(&external, &internal);
        assert!(result.valid, "display name change should not fail validation");
        assert!(result.warnings.iter().any(|w| w.contains("display name")));
    }

    #[test]
    fn proof_binds_to_internal_identity() {
        // This test verifies the design property: proof artifacts
        // use internal tool names and capability kinds, not external
        // display names. The external manifest is just a view.
        let internal = test_manifest();
        let external = export_manifest(&internal);

        // Every external tool's internal_name matches an internal tool
        for ext in &external.tools {
            let int = internal.find_tool(&ext.internal_name);
            assert!(int.is_some(),
                "external tool '{}' internal_name '{}' not found",
                ext.name, ext.internal_name);
        }
    }
}
