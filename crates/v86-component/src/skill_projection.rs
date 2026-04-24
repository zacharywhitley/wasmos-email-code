//! B4-lite — Skill-facing projection.
//!
//! Generates agent-framework-facing skill descriptors from
//! WasmMachine manifests. Descriptors are discoverability-only.
//! Execution still resolves through the internal capability model.
//!
//! Core rule: descriptors cannot grant authority.
//!
//! Pipeline:
//!   Internal AgentManifest
//!     → skill_projection::project()
//!     → SkillManifest (discovery-only)
//!     → validate_binding() (rejects descriptor-as-authority)

use crate::agent_manifest::{AgentManifest, ToolEntry, ToolClass, ToolEffect};

// ================================================================
// Skill descriptor schema
// ================================================================

/// A single skill descriptor for external agent frameworks.
///
/// Contains everything an agent framework needs for tool discovery
/// and prompt construction, but NOT execution authority.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillDescriptor {
    /// Skill name (display name for the framework).
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Input parameter schema (JSON Schema).
    pub input_schema: serde_json::Value,
    /// Capability kind (e.g., "filesystem.read").
    /// Visible for routing/categorization but not authoritative.
    pub capability_hint: String,
    /// Internal binding metadata — the authoritative link.
    /// Frameworks should pass this opaquely to execution.
    pub binding: SkillBinding,
    /// Effect hints for risk assessment.
    pub effects: Vec<String>,
    /// Whether the skill requires explicit approval.
    pub requires_approval: bool,
}

/// Internal binding metadata embedded in skill descriptors.
///
/// This is the piece that connects a skill descriptor back to the
/// internal capability model. Execution resolves through this
/// binding, not through the skill name or description.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillBinding {
    /// Internal tool name (authoritative identity).
    pub internal_tool: String,
    /// Internal capability kind (authoritative).
    pub internal_capability: String,
    /// Internal resource class (authoritative).
    pub internal_resource_class: String,
    /// Source manifest digest (for staleness detection).
    pub manifest_digest: String,
}

/// The skill manifest — a collection of discoverable skills.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillManifest {
    /// Format identifier.
    pub format: String,
    /// Schema version.
    pub schema_version: String,
    /// Source manifest digest.
    pub source_digest: String,
    /// Projected skills.
    pub skills: Vec<SkillDescriptor>,
}

// ================================================================
// Projection: internal manifest → skill manifest
// ================================================================

/// Project an internal manifest into skill descriptors.
///
/// This is a one-way, lossy projection. Policy details, denied
/// patterns, adapter identities, and enforcement metadata are
/// not exposed. The output is for agent framework consumption.
pub fn project(manifest: &AgentManifest) -> SkillManifest {
    let source_digest = digest(&manifest.to_json());

    let skills = manifest.tools.iter().map(|tool| {
        SkillDescriptor {
            name: skill_name(tool),
            description: tool.summary.clone(),
            input_schema: build_schema(tool),
            capability_hint: tool.capability.clone(),
            binding: SkillBinding {
                internal_tool: tool.name.clone(),
                internal_capability: tool.capability.clone(),
                internal_resource_class: tool.resource_class.clone(),
                manifest_digest: source_digest.clone(),
            },
            effects: tool.effects.iter().map(|e| e.name().to_string()).collect(),
            requires_approval: tool.policy.requires_approval,
        }
    }).collect();

    SkillManifest {
        format: "wasmmachine-skills/v1".into(),
        schema_version: "1.0".into(),
        source_digest,
        skills,
    }
}

/// Generate a framework-friendly skill name from a tool entry.
fn skill_name(tool: &ToolEntry) -> String {
    match tool.class {
        ToolClass::Local => tool.name.clone(),
        ToolClass::Projected | ToolClass::Brokered => {
            if tool.name.starts_with("wm-") {
                tool.name.clone()
            } else {
                format!("wm-{}", tool.name)
            }
        }
    }
}

fn build_schema(tool: &ToolEntry) -> serde_json::Value {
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
        _ => serde_json::json!({ "type": "object", "properties": {} }),
    }
}

// ================================================================
// Binding validation
// ================================================================

/// Validation result for a skill binding.
#[derive(Debug, Clone)]
pub struct BindingValidation {
    pub valid: bool,
    pub reason: String,
}

/// Validate a skill binding against the internal manifest.
///
/// This is the authority fence. A skill descriptor's binding must
/// resolve to an actual internal tool with matching capability.
/// If it doesn't, execution fails closed.
pub fn validate_binding(
    binding: &SkillBinding,
    manifest: &AgentManifest,
) -> BindingValidation {
    // Find internal tool
    let tool = manifest.find_tool(&binding.internal_tool);
    match tool {
        None => BindingValidation {
            valid: false,
            reason: format!("internal tool '{}' not found", binding.internal_tool),
        },
        Some(tool) => {
            // Capability must match
            if tool.capability != binding.internal_capability {
                return BindingValidation {
                    valid: false,
                    reason: format!(
                        "capability mismatch: binding={}, internal={}",
                        binding.internal_capability, tool.capability,
                    ),
                };
            }
            // Resource class must match
            if tool.resource_class != binding.internal_resource_class {
                return BindingValidation {
                    valid: false,
                    reason: format!(
                        "resource_class mismatch: binding={}, internal={}",
                        binding.internal_resource_class, tool.resource_class,
                    ),
                };
            }
            // Manifest digest should match (staleness check)
            let current = digest(&manifest.to_json());
            if binding.manifest_digest != current {
                return BindingValidation {
                    valid: false,
                    reason: format!(
                        "manifest_digest stale: binding={}, current={}",
                        binding.manifest_digest, current,
                    ),
                };
            }
            BindingValidation {
                valid: true,
                reason: format!(
                    "binding valid: {} → {} [{}]",
                    binding.internal_tool,
                    binding.internal_capability,
                    binding.internal_resource_class,
                ),
            }
        }
    }
}

// ================================================================
// Digest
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

    fn test_manifest() -> AgentManifest {
        let config = ManifestConfig::developer(
            "test-agent",
            vec!["api.example.com".into()],
        );
        generate_manifest(&config)
    }

    // -- B4.1: Skill descriptor schema --

    #[test]
    fn skills_have_name_description_schema() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        for skill in &skills.skills {
            assert!(!skill.name.is_empty());
            assert!(!skill.description.is_empty());
            assert!(skill.input_schema.is_object());
        }
    }

    #[test]
    fn skills_have_capability_hints() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        for skill in &skills.skills {
            assert!(!skill.capability_hint.is_empty());
        }
    }

    // -- B4.2: Export preserves mapping --

    #[test]
    fn binding_maps_to_internal_tool() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        for skill in &skills.skills {
            let internal = manifest.find_tool(&skill.binding.internal_tool);
            assert!(internal.is_some(),
                "skill '{}' binding '{}' not found internally",
                skill.name, skill.binding.internal_tool);
        }
    }

    #[test]
    fn binding_capability_matches_internal() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        for skill in &skills.skills {
            let internal = manifest.find_tool(&skill.binding.internal_tool).unwrap();
            assert_eq!(skill.binding.internal_capability, internal.capability);
        }
    }

    // -- B4.3: Internal binding metadata --

    #[test]
    fn binding_includes_manifest_digest() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        for skill in &skills.skills {
            assert_eq!(skill.binding.manifest_digest.len(), 8);
            assert_eq!(skill.binding.manifest_digest, skills.source_digest);
        }
    }

    // -- B4.4: Descriptor cannot be used as authority --

    #[test]
    fn forged_binding_fails_closed() {
        let manifest = test_manifest();

        let forged = SkillBinding {
            internal_tool: "nonexistent-tool".into(),
            internal_capability: "filesystem.read".into(),
            internal_resource_class: "Filesystem".into(),
            manifest_digest: "deadbeef".into(),
        };

        let result = validate_binding(&forged, &manifest);
        assert!(!result.valid);
        assert!(result.reason.contains("not found"));
    }

    #[test]
    fn capability_mismatch_fails_closed() {
        let manifest = test_manifest();

        let binding = SkillBinding {
            internal_tool: "grep".into(),
            internal_capability: "command.exec".into(), // wrong!
            internal_resource_class: "Filesystem".into(),
            manifest_digest: digest(&manifest.to_json()),
        };

        let result = validate_binding(&binding, &manifest);
        assert!(!result.valid);
        assert!(result.reason.contains("capability mismatch"));
    }

    #[test]
    fn stale_digest_fails_closed() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        let mut binding = skills.skills[0].binding.clone();
        binding.manifest_digest = "00000000".into(); // stale

        let result = validate_binding(&binding, &manifest);
        assert!(!result.valid);
        assert!(result.reason.contains("stale"));
    }

    #[test]
    fn valid_binding_passes() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        for skill in &skills.skills {
            let result = validate_binding(&skill.binding, &manifest);
            assert!(result.valid, "binding for '{}' failed: {}", skill.name, result.reason);
        }
    }

    // -- B4.5: Proof binds to internal, not skill name --

    #[test]
    fn skill_name_can_differ_from_internal() {
        let manifest = test_manifest();
        let skills = project(&manifest);

        // Projected tools get wm- prefix
        let http = skills.skills.iter().find(|s| s.binding.internal_tool == "wm-http");
        if let Some(s) = http {
            // Name may or may not have prefix — either is fine
            // The important thing: binding.internal_tool is authoritative
            assert_eq!(s.binding.internal_tool, "wm-http");
        }
    }

    #[test]
    fn renamed_skill_still_binds_to_internal() {
        let manifest = test_manifest();
        let skills = project(&manifest);
        let mut skill = skills.skills[0].clone();

        // Rename the display name
        skill.name = "totally-different-name".into();

        // Binding still resolves because internal_tool is unchanged
        let result = validate_binding(&skill.binding, &manifest);
        assert!(result.valid);
    }

    #[test]
    fn edited_binding_internal_tool_fails() {
        let manifest = test_manifest();
        let skills = project(&manifest);
        let mut binding = skills.skills[0].binding.clone();

        // Edit internal_tool to something else
        binding.internal_tool = "evil-tool".into();

        let result = validate_binding(&binding, &manifest);
        assert!(!result.valid);
    }

    // -- Round-trip --

    #[test]
    fn projection_is_deterministic() {
        let manifest = test_manifest();
        let s1 = serde_json::to_string(&project(&manifest)).unwrap();
        let s2 = serde_json::to_string(&project(&manifest)).unwrap();
        assert_eq!(s1, s2);
    }

    #[test]
    fn json_roundtrip() {
        let manifest = test_manifest();
        let skills = project(&manifest);
        let json = serde_json::to_string_pretty(&skills).unwrap();
        let parsed: SkillManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.skills.len(), skills.skills.len());
        assert_eq!(parsed.source_digest, skills.source_digest);
    }

    #[test]
    fn minimal_manifest_projects() {
        let config = ManifestConfig::minimal("test");
        let manifest = generate_manifest(&config);
        let skills = project(&manifest);
        assert!(!skills.skills.is_empty());
        for s in &skills.skills {
            let r = validate_binding(&s.binding, &manifest);
            assert!(r.valid);
        }
    }
}
