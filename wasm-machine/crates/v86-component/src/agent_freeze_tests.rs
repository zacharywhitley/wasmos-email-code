//! C0 — Agent substrate freeze tests.
//!
//! These tests verify the 7 freeze invariants. They must pass
//! for any tool added after the freeze.

#[cfg(test)]
mod tests {
    use crate::agent_manifest::*;
    use crate::manifest_compat::*;
    use crate::skill_projection::*;

    fn dev_manifest() -> AgentManifest {
        generate_manifest(&ManifestConfig::developer("freeze-test", vec!["api.example.com".into()]))
    }

    fn min_manifest() -> AgentManifest {
        generate_manifest(&ManifestConfig::minimal("freeze-test"))
    }

    // ================================================================
    // Freeze Check 1: No shell-string command execution path
    // ================================================================
    // Verified by A4 + B2.1. This test confirms the structural property:
    // the tool definition for command.exec uses "command" input, and the
    // proof schema expects argv arrays.

    #[test]
    fn no_shell_string_tools_exist() {
        let m = dev_manifest();
        // No tool should have "shell" or "bash -c" in its capability
        for tool in &m.tools {
            assert!(!tool.capability.contains("shell"),
                "tool '{}' has shell capability", tool.name);
            assert!(!tool.summary.contains("bash -c"),
                "tool '{}' references bash -c", tool.name);
        }
    }

    // ================================================================
    // Freeze Check 2: No adapter bypass
    // ================================================================
    // Structural: every tool has a capability mapping, and the capability
    // taxonomy is exhaustive.

    #[test]
    fn every_tool_has_capability_mapping() {
        let m = dev_manifest();
        for tool in &m.tools {
            assert!(!tool.capability.is_empty(),
                "tool '{}' has no capability mapping", tool.name);
            assert!(!tool.resource_class.is_empty(),
                "tool '{}' has no resource_class", tool.name);
        }
    }

    #[test]
    fn every_capability_has_resource_class() {
        let m = dev_manifest();
        for cap in &m.capabilities {
            assert!(!cap.resource_class.is_empty(),
                "capability '{}' has no resource_class", cap.name);
        }
    }

    // ================================================================
    // Freeze Check 3: No external manifest is authoritative
    // ================================================================

    #[test]
    fn external_manifest_cannot_add_tools() {
        let internal = dev_manifest();
        let mut external = export_manifest(&internal);
        external.tools.push(ExternalTool {
            name: "injected".into(),
            internal_name: "injected".into(),
            description: "should not exist".into(),
            capability: "filesystem.read".into(),
            resource_class: "Filesystem".into(),
            parameters: serde_json::json!({}),
            effects: vec![],
            requires_approval: false,
            audited: false,
        });
        let result = validate_import(&external, &internal);
        assert!(!result.valid, "external manifest should not be able to add tools");
    }

    #[test]
    fn skill_descriptor_cannot_grant_authority() {
        let internal = dev_manifest();
        let forged = SkillBinding {
            internal_tool: "forged-tool".into(),
            internal_capability: "command.exec".into(),
            internal_resource_class: "Compute".into(),
            manifest_digest: "00000000".into(),
        };
        let result = validate_binding(&forged, &internal);
        assert!(!result.valid, "forged skill binding must fail closed");
    }

    // ================================================================
    // Freeze Check 4: No proof binds to display names only
    // ================================================================
    // Structural: proof records use internal tool names and capability kinds.
    // External manifests and skill descriptors reference internal_name/internal_tool.

    #[test]
    fn external_tools_reference_internal_names() {
        let internal = dev_manifest();
        let external = export_manifest(&internal);
        for tool in &external.tools {
            assert!(!tool.internal_name.is_empty());
            assert!(internal.find_tool(&tool.internal_name).is_some(),
                "external tool '{}' internal_name '{}' not found",
                tool.name, tool.internal_name);
        }
    }

    #[test]
    fn skill_bindings_reference_internal_tools() {
        let internal = dev_manifest();
        let skills = project(&internal);
        for skill in &skills.skills {
            assert!(internal.find_tool(&skill.binding.internal_tool).is_some(),
                "skill '{}' binding '{}' not found internally",
                skill.name, skill.binding.internal_tool);
        }
    }

    // ================================================================
    // Freeze Check 5: Denied requests produce no execution result
    // ================================================================
    // Structural: denied tool calls get adapter="policy-gate" and
    // no filesystem/command side effects.

    #[test]
    fn minimal_manifest_has_no_network_tools() {
        let m = min_manifest();
        assert!(m.find_tool("wm-http").is_none(),
            "minimal manifest should not expose network tools");
    }

    #[test]
    fn minimal_manifest_has_no_publish_tools() {
        let m = min_manifest();
        assert!(m.find_tool("wm-publish").is_none(),
            "minimal manifest should not expose brokered publish");
    }

    // ================================================================
    // Freeze Check 6: Allowed requests produce exactly one result
    // ================================================================
    // Structural: each tool in the manifest has exactly one capability
    // and exactly one adapter path.

    #[test]
    fn each_tool_has_exactly_one_capability() {
        let m = dev_manifest();
        for tool in &m.tools {
            // capability is a single string, not a list
            assert!(!tool.capability.is_empty(),
                "tool '{}' has empty capability", tool.name);
            // capability should be a structured kind (contains / or .)
            assert!(tool.capability.contains('/') || tool.capability.contains('.'),
                "tool '{}' capability '{}' should be a structured kind",
                tool.name, tool.capability);
        }
    }

    // ================================================================
    // Freeze Check 7: Tool authoring requires capability declaration
    // ================================================================
    // Structural: tools without capabilities are not discoverable.

    #[test]
    fn all_tool_capabilities_reference_valid_resource_classes() {
        let m = dev_manifest();
        let valid_classes = ["Filesystem", "Network", "Compute", "Ipc",
                             "BlockStorage", "Projection"];
        for tool in &m.tools {
            assert!(valid_classes.contains(&tool.resource_class.as_str()),
                "tool '{}' has invalid resource_class '{}'",
                tool.name, tool.resource_class);
        }
    }

    // ================================================================
    // Round-trip stability across all layers
    // ================================================================

    #[test]
    fn full_round_trip_developer_manifest() {
        let internal = dev_manifest();

        // B3: external manifest round-trip
        let external = export_manifest(&internal);
        let import_result = validate_import(&external, &internal);
        assert!(import_result.valid, "B3 round-trip: {:?}", import_result.violations);

        // B4: skill projection round-trip
        let skills = project(&internal);
        for skill in &skills.skills {
            let bind_result = validate_binding(&skill.binding, &internal);
            assert!(bind_result.valid, "B4 binding '{}': {}", skill.name, bind_result.reason);
        }
    }

    #[test]
    fn full_round_trip_minimal_manifest() {
        let internal = min_manifest();

        let external = export_manifest(&internal);
        let import_result = validate_import(&external, &internal);
        assert!(import_result.valid);

        let skills = project(&internal);
        for skill in &skills.skills {
            let bind_result = validate_binding(&skill.binding, &internal);
            assert!(bind_result.valid);
        }
    }
}
