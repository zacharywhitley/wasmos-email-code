#![cfg(test)]

    use super::render;
    use super::*;
    use alloc::vec;
    use wasmos_capability::{
        Provider, ProviderId, ProviderProvenance, ProviderRegistry, ProviderTrust,
        Requirement, TrustProperty,
    };
    use wasmos_graph::{
        DesiredGraph, GraphSet, ResolutionExplanation, ResolvedGraph, ResolvedNode,
        RunningGraph, RunningNode,
    };
    use wasmos_machine::{BootstrapCapabilities, MachineGraph, WasmFeature};

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn pid(id: &str) -> ProviderId {
        ProviderId::new(id).unwrap()
    }

    fn wasmcm_provider() -> Provider {
        Provider::new(
            pid("wasmos:wasmcm@0.4.0"),
            cap("component-model"),
            ProviderProvenance::Synthesized,
        )
        .with_trust(ProviderTrust::only(TrustProperty::SoftwareBacked))
        .with_version("0.4.0")
    }

    fn wasmtime_native_cm() -> Provider {
        Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        )
    }

    fn audit_provider() -> Provider {
        Provider::new(
            pid("wasmos-audit-log"),
            cap("audit-log"),
            ProviderProvenance::WasmosService,
        )
        .with_configuration("sink", "stdout")
    }

    fn seed_registry_with_wasmcm() -> ProviderRegistry {
        let mut reg = ProviderRegistry::new();
        // Insertion order: wasmcm first, then a fallback second.
        reg.register(wasmcm_provider());
        reg.register(audit_provider());
        reg
    }

    fn machine_without_native_cm() -> MachineGraph {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        caps.core_wasm_features.push(WasmFeature::Simd);
        MachineGraph::from_capabilities("wasmtime", Some(String::from("47.0.2")), &caps)
    }

    fn resolved_with_wasmcm_and_audit() -> ResolvedGraph {
        let mut g = ResolvedGraph::new();
        // component-model — resolver picks wasmcm because native CM
        // wasn't in the machine graph.
        let cm_ex = ResolutionExplanation::new(
            cap("component-model"),
            RequirementClass::Required,
            Some(pid("wasmos:wasmcm@0.4.0")),
            "requirements satisfied, fallback permitted by policy",
            vec![(
                pid("wasmtime-native-cm"),
                String::from("machine graph missing [native-component-model]"),
            )],
        );
        let cm = wasmcm_provider();
        g.nodes.push(ResolvedNode {
            capability: cap("component-model"),
            provider: cm.clone(),
            selection_reason: cm_ex.reason.clone(),
            provenance: cm.provenance,
            trust_properties: cm.trust,
            explanation: cm_ex,
        });
        // audit-log — trivially picks wasmos-audit-log.
        let audit_ex = ResolutionExplanation::new(
            cap("audit-log"),
            RequirementClass::Preferred,
            Some(pid("wasmos-audit-log")),
            "only registered provider",
            Vec::new(),
        );
        let audit = audit_provider();
        g.nodes.push(ResolvedNode {
            capability: cap("audit-log"),
            provider: audit.clone(),
            selection_reason: audit_ex.reason.clone(),
            provenance: audit.provenance,
            trust_properties: audit.trust,
            explanation: audit_ex,
        });
        g
    }

    fn make_graph_set() -> GraphSet {
        let resolved = resolved_with_wasmcm_and_audit();
        let mut running = RunningGraph::from_resolved_stub(&resolved);
        for n in &mut running.nodes {
            n.state = NodeState::Healthy;
        }
        let desired = DesiredGraph::from_init(
            vec![
                Requirement::required(cap("component-model")),
                Requirement::preferred(cap("audit-log")),
            ],
            &[(String::from("audit"), String::from("strict"))],
        );
        GraphSet::new(desired, machine_without_native_cm(), resolved, running)
    }

    // -----------------------------------------------------------------
    // WIT-shape conversion round-trips
    // -----------------------------------------------------------------

    #[test]
    fn machine_graph_mirror_carries_features_and_native_cm_flag() {
        let m = machine_without_native_cm();
        let w: WitMachineGraph = (&m).into();
        assert_eq!(w.runtime_name, "wasmtime");
        assert_eq!(w.runtime_version.as_deref(), Some("47.0.2"));
        assert!(w.features_present.contains(&WitWasmFeature::CoreWasm));
        assert!(w.features_present.contains(&WitWasmFeature::Simd));
        assert!(!w.component_model_native);
    }

    #[test]
    fn trust_properties_mirror_lifts_every_bit() {
        let t = ProviderTrust::only(TrustProperty::HardwareBacked)
            .with(TrustProperty::NonExtractableKey)
            .with(TrustProperty::Attestable);
        let w: WitTrustProperties = t.into();
        assert!(w.hardware_backed);
        assert!(w.non_extractable_key);
        assert!(w.attestable);
        assert!(!w.software_backed);
        assert!(!w.ephemeral);
        assert!(!w.is_empty());
        let described = w.describe();
        assert!(described.contains("hardware-backed"));
        assert!(described.contains("non-extractable-key"));
        assert!(described.contains("attestable"));
    }

    #[test]
    fn provider_mirror_sorts_configuration_deterministically() {
        let p = Provider::new(
            pid("citadel-tpm"),
            cap("crypto.sign"),
            ProviderProvenance::HardwareBacked,
        )
        .with_configuration("z-last", "1")
        .with_configuration("a-first", "2")
        .with_configuration("m-middle", "3");
        let w: WitProvider = (&p).into();
        let keys: Vec<&str> = w.configuration.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["a-first", "m-middle", "z-last"]);
    }

    // -----------------------------------------------------------------
    // Inspect surface — every WIT function returns a well-formed value.
    // -----------------------------------------------------------------

    #[test]
    fn inspect_machine_graph_mirrors_underlying() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let m = insp.machine_graph();
        assert_eq!(m.runtime_name, "wasmtime");
        assert!(!m.component_model_native);
    }

    #[test]
    fn inspect_desired_graph_lists_every_requirement_with_absent_state() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let d = insp.desired_graph();
        assert_eq!(d.nodes.len(), 2);
        assert!(d.nodes.iter().all(|n| n.state == WitNodeState::Absent));
        assert!(d.nodes.iter().all(|n| n.explanation.is_none()));
        assert!(d.divergence.is_empty());
    }

    #[test]
    fn inspect_resolved_graph_carries_explanations() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let r = insp.resolved_graph();
        assert_eq!(r.nodes.len(), 2);
        let cm = r
            .nodes
            .iter()
            .find(|n| n.capability == "component-model")
            .unwrap();
        assert_eq!(cm.provider.as_deref(), Some("wasmos:wasmcm@0.4.0"));
        assert_eq!(
            cm.provenance,
            Some(WitProviderProvenance::Synthesized)
        );
        let ex = cm.explanation.as_ref().unwrap();
        assert_eq!(ex.rejected_candidates.len(), 1);
        assert_eq!(ex.rejected_candidates[0].provider, "wasmtime-native-cm");
        assert!(r.divergence.is_empty());
    }

    #[test]
    fn inspect_running_graph_populates_state_and_divergence_list() {
        // Build a running graph with one healthy node and one divergent
        // (provider-mismatch) node.
        let resolved = resolved_with_wasmcm_and_audit();
        let running = RunningGraph {
            nodes: vec![
                RunningNode {
                    id: NodeId::new("component-model").unwrap(),
                    capability: cap("component-model"),
                    provider: pid("wasmos:wasmcm@0.4.0"),
                    state: NodeState::Healthy,
                    selection_reason: String::from("test"),
                    provenance: ProviderProvenance::Synthesized,
                    trust: ProviderTrust::only(TrustProperty::SoftwareBacked),
                    configuration: BTreeMap::new(),
                },
                RunningNode {
                    id: NodeId::new("audit-log").unwrap(),
                    capability: cap("audit-log"),
                    // Provider mismatch — resolver picked wasmos-audit-log.
                    provider: pid("out-of-band-audit"),
                    state: NodeState::Healthy,
                    selection_reason: String::from("test"),
                    provenance: ProviderProvenance::HostNative,
                    trust: ProviderTrust::empty(),
                    configuration: BTreeMap::new(),
                },
            ],
            started_at_seq: 100,
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        };
        let set = GraphSet::new(
            DesiredGraph::new(),
            machine_without_native_cm(),
            resolved,
            running,
        );
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let r = insp.running_graph();
        assert_eq!(r.nodes.len(), 2);
        assert!(r
            .nodes
            .iter()
            .all(|n| n.state == WitNodeState::Healthy));
        // Divergence surfaces provider-mismatch on audit-log.
        assert!(r
            .divergence
            .iter()
            .any(|d| d.kind == WitDivergenceKind::ProviderMismatch
                && d.capability == "audit-log"));
    }

    // -----------------------------------------------------------------
    // Registry-side surfaces
    // -----------------------------------------------------------------

    #[test]
    fn inspect_providers_reflects_registry_insertion_order() {
        // Registry insertion order is:
        //   component-model -> wasmos:wasmcm@0.4.0
        //   component-model -> wasmtime-native-cm  (added second)
        //   audit-log       -> wasmos-audit-log
        //
        // The public providers() surface groups by capability
        // (BTreeMap-ordered lexicographically) then insertion order
        // *within* a capability. Test both: audit-log comes before
        // component-model lexicographically, and wasmcm comes before
        // wasmtime-native-cm within component-model.
        let mut reg = ProviderRegistry::new();
        reg.register(wasmcm_provider());
        reg.register(wasmtime_native_cm());
        reg.register(audit_provider());
        let set = make_graph_set();
        let insp = Inspect::new(&set, &reg);
        let ps = insp.providers();
        let ids: Vec<&str> = ps.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "wasmos-audit-log",
                "wasmos:wasmcm@0.4.0",
                "wasmtime-native-cm",
            ]
        );
    }

    #[test]
    fn inspect_provider_for_returns_first_registered_or_none() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let p = insp.provider_for("component-model").unwrap();
        assert_eq!(p.id, "wasmos:wasmcm@0.4.0");
        assert!(insp.provider_for("nonexistent").is_none());
        // Reject invalid capability ids the same way the underlying
        // CapabilityId::new does — via `None`, not a panic.
        assert!(insp.provider_for("").is_none());
        assert!(insp.provider_for("has space").is_none());
    }

    #[test]
    fn inspect_capabilities_lists_registered_capabilities() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let caps: Vec<String> = insp.capabilities().into_iter().map(|c| c.id).collect();
        assert!(caps.iter().any(|c| c == "component-model"));
        assert!(caps.iter().any(|c| c == "audit-log"));
    }

    // -----------------------------------------------------------------
    // explain — success + failure paths
    // -----------------------------------------------------------------

    #[test]
    fn explain_returns_some_for_resolved_running_node() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let ex = insp.explain("component-model").expect("explanation");
        assert_eq!(ex.capability, "component-model");
        assert_eq!(
            ex.selected_provider.as_deref(),
            Some("wasmos:wasmcm@0.4.0")
        );
        assert_eq!(ex.requested_class, WitRequirementClass::Required);
        assert_eq!(ex.rejected_candidates.len(), 1);
    }

    #[test]
    fn explain_returns_none_for_unknown_id() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        assert!(insp.explain("no-such-node").is_none());
        // Empty / whitespace ids get rejected at construction; the
        // WIT-side caller sees `None` rather than a panic.
        assert!(insp.explain("").is_none());
    }

    // -----------------------------------------------------------------
    // render_* helpers matching design §24
    // -----------------------------------------------------------------

    #[test]
    fn render_explain_matches_design_section_24_shape() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let provider = insp.provider_for("component-model").unwrap();
        let explanation = insp.explain("component-model").unwrap();
        let rendered = render::render_explain(
            &provider,
            &explanation,
            "native provider unavailable",
        );
        // Match design §24 line-by-line:
        //
        //   Capability: component-model
        //   Requirement: required
        //   Underlying runtime: native provider unavailable
        //   Selected provider: wasmos:wasmcm@0.4.0
        //   Provenance: synthesized
        //   Reason: requirements satisfied, fallback permitted by policy
        assert!(rendered.contains("Capability: component-model"));
        assert!(rendered.contains("Requirement: required"));
        assert!(rendered.contains("Underlying runtime: native provider unavailable"));
        assert!(rendered.contains("Selected provider: wasmos:wasmcm@0.4.0"));
        assert!(rendered.contains("Provenance: synthesized"));
        assert!(rendered
            .contains("Reason: requirements satisfied, fallback permitted by policy"));
        // Trust shows up because wasmcm-provider claims software-backed.
        assert!(rendered.contains("Trust: software-backed"));
        // Rejected candidates render with their reason.
        assert!(rendered.contains("wasmtime-native-cm"));
        assert!(rendered.contains("native-component-model"));
    }

    #[test]
    fn render_explain_omits_underlying_runtime_line_when_note_empty() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let provider = insp.provider_for("component-model").unwrap();
        let explanation = insp.explain("component-model").unwrap();
        let rendered = render::render_explain(&provider, &explanation, "");
        assert!(!rendered.contains("Underlying runtime"));
    }

    #[test]
    fn render_capabilities_lists_bindings() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let out = render::render_capabilities(&insp.capabilities(), &insp.providers());
        assert!(out.starts_with("capabilities\n"));
        assert!(out.contains("component-model -> wasmos:wasmcm@0.4.0 [synthesized]"));
        assert!(out.contains("audit-log -> wasmos-audit-log [wasmos-service]"));
    }

    #[test]
    fn render_system_graph_matches_running_shape() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let running = insp.running_graph();
        let out = render::render_system_graph("running-graph", &running);
        assert!(out.contains("running-graph"));
        assert!(out.contains("component-model : component-model -> wasmos:wasmcm@0.4.0"));
        assert!(out.contains("[synthesized]"));
        assert!(out.contains("(healthy)"));
    }

    #[test]
    fn render_system_graph_flags_divergence() {
        // Reuse the divergent-audit-log scenario.
        let resolved = resolved_with_wasmcm_and_audit();
        let running = RunningGraph {
            nodes: vec![RunningNode {
                id: NodeId::new("audit-log").unwrap(),
                capability: cap("audit-log"),
                provider: pid("out-of-band-audit"),
                state: NodeState::Healthy,
                selection_reason: String::from("test"),
                provenance: ProviderProvenance::HostNative,
                trust: ProviderTrust::empty(),
                configuration: BTreeMap::new(),
            }],
            started_at_seq: 1,
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        };
        let set = GraphSet::new(
            DesiredGraph::new(),
            machine_without_native_cm(),
            resolved,
            running,
        );
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        let out = render::render_system_graph("running-graph", &insp.running_graph());
        assert!(out.contains("divergence"));
        assert!(out.contains("audit-log (provider-mismatch)"));
    }

    #[test]
    fn render_capabilities_handles_empty_registry() {
        let set = make_graph_set();
        let empty_reg = ProviderRegistry::new();
        let insp = Inspect::new(&set, &empty_reg);
        let out = render::render_capabilities(&insp.capabilities(), &insp.providers());
        assert!(out.contains("(none registered)"));
    }

    // -------------------------------------------------------------
    // ADR-014 Phase-8 (WasmOS integration): Component-Model
    // selection introspection
    // -------------------------------------------------------------

    fn cm_info_native() -> CmProviderInfo {
        CmProviderInfo {
            name: "wasmtime-native",
            kind: CmProviderKind::Native,
            core_runtime: None,
            wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn cm_info_portable() -> CmProviderInfo {
        CmProviderInfo {
            name: "wasmtime-core",
            kind: CmProviderKind::Portable,
            core_runtime: Some("wasmtime"),
            wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    #[test]
    fn component_model_selection_defaults_to_none() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg);
        assert!(insp.component_model_selection().is_none());
    }

    #[test]
    fn component_model_selection_mirrors_provider_info_native() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg)
            .with_component_model_selection(Some(cm_info_native()));
        let sel = insp.component_model_selection().expect("selection populated");
        assert_eq!(sel.name, "wasmtime-native");
        assert_eq!(sel.kind, WitCmProviderKind::Native);
        assert!(sel.core_runtime.is_none());
        assert_eq!(
            sel.wit_version,
            wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION
        );
    }

    #[test]
    fn component_model_selection_mirrors_provider_info_portable() {
        let set = make_graph_set();
        let reg = seed_registry_with_wasmcm();
        let insp = Inspect::new(&set, &reg)
            .with_component_model_selection(Some(cm_info_portable()));
        let sel = insp.component_model_selection().expect("selection populated");
        assert_eq!(sel.name, "wasmtime-core");
        assert_eq!(sel.kind, WitCmProviderKind::Portable);
        assert_eq!(sel.core_runtime.as_deref(), Some("wasmtime"));
    }

    #[test]
    fn render_component_model_selection_unbound_shape() {
        let out = render::render_component_model_selection(None);
        assert!(out.contains("component-model:"));
        assert!(out.contains("provider: (unbound)"));
    }

    #[test]
    fn render_component_model_selection_native_shape() {
        let sel: WitComponentModelSelection = (&cm_info_native()).into();
        let out = render::render_component_model_selection(Some(&sel));
        assert!(out.starts_with("component-model:\n"));
        assert!(out.contains("provider: wasmtime-native"));
        assert!(
            !out.contains("core-runtime"),
            "Native provider must not render a core-runtime line: {out}"
        );
    }

    #[test]
    fn render_component_model_selection_portable_shape() {
        let sel: WitComponentModelSelection = (&cm_info_portable()).into();
        let out = render::render_component_model_selection(Some(&sel));
        assert!(out.contains("provider: wasmtime-core"));
        assert!(out.contains("core-runtime: wasmtime"));
    }
