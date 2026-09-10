//! Phase 5 integration tests for `system::SystemResolver`.
//!
//! Every test is scoped to ADR-0006 §11 (System Resolver) or §11.3
//! (Requirement class handling). The three flagship tests exercise
//! Component Model provider selection per §19-§20 — the resolver picks
//! runtime-native when available, falls back to the WasmCM synthesized
//! provider otherwise, and hard-fails with the design §26 InitError
//! shape when neither is viable.

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderRegistry, ProviderTrust,
    Requirement, RequirementClass, TrustProperty,
};
use wasmos_machine::{BootstrapCapabilities, MachineGraph, WasmFeature};
use wasmos_resolver::system::{
    machine_capability_set, provenance_rank, render_graph, PolicyDecision, PolicyHook,
    ResolveInitErrorCause, ResolvePhase, ResolvedGraph, SystemResolver,
};

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).unwrap()
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id).unwrap()
}

fn machine_with(runtime: &str, features: &[WasmFeature]) -> MachineGraph {
    let mut caps = BootstrapCapabilities::empty();
    caps.core_wasm_features.extend(features.iter().cloned());
    MachineGraph::from_capabilities(runtime, None, &caps)
}

fn cm_runtime_native_provider() -> Provider {
    Provider::new(
        pid("wasmtime-native-cm"),
        cap("component-model"),
        ProviderProvenance::RuntimeNative,
    )
    .with_requires(cap("wasm.native-component-model"))
    .with_trust(ProviderTrust::empty())
    .with_version("47.0.2")
}

fn cm_wasmcm_synthesized_provider() -> Provider {
    Provider::new(
        pid("wasmcm-runtime-guest"),
        cap("component-model"),
        ProviderProvenance::Synthesized,
    )
    .with_requires(cap("wasm.core"))
    .with_requires(cap("wasm.bulk-memory"))
    .with_requires(cap("wasm.multi-value"))
    .with_requires(cap("wasm.reference-types"))
    .with_trust(ProviderTrust::only(TrustProperty::SoftwareBacked))
    .with_version("0.0.1")
}

// ---------------------------------------------------------------------
// Case 1: native CM available → runtime-native wins
// ---------------------------------------------------------------------

#[test]
fn case1_native_cm_available_picks_runtime_native_provider() {
    let machine = machine_with(
        "wasmtime",
        &[
            WasmFeature::CoreWasm,
            WasmFeature::BulkMemory,
            WasmFeature::MultiValue,
            WasmFeature::ReferenceTypes,
            WasmFeature::NativeComponentModel,
        ],
    );
    assert!(machine.component_model_native);

    let mut registry = ProviderRegistry::new();
    // Deliberately register the synthesized provider first so we're
    // sure the pick came from ranking, not insertion order.
    registry.register(cm_wasmcm_synthesized_provider());
    registry.register(cm_runtime_native_provider());

    let resolver = SystemResolver::new(&machine, &registry);
    let graph = resolver
        .resolve(&[Requirement::required(cap("component-model"))])
        .expect("both providers viable; runtime-native must win");

    assert_eq!(graph.nodes.len(), 1);
    let node = &graph.nodes[0];
    assert_eq!(node.capability, cap("component-model"));
    assert_eq!(node.provider.id.as_str(), "wasmtime-native-cm");
    assert_eq!(node.provenance, ProviderProvenance::RuntimeNative);
    assert!(node.selection_reason.contains("runtime-native"));
    assert!(node.selection_reason.contains("provenance"));
    // Two viable candidates were considered.
    assert!(node.selection_reason.contains("2 viable"));
}

// ---------------------------------------------------------------------
// Case 2: native CM absent + WasmCM prerequisites satisfied → WasmCM
// ---------------------------------------------------------------------

#[test]
fn case2_no_native_cm_falls_back_to_synthesized_wasmcm() {
    let machine = machine_with(
        "browser-v8",
        &[
            WasmFeature::CoreWasm,
            WasmFeature::BulkMemory,
            WasmFeature::MultiValue,
            WasmFeature::ReferenceTypes,
        ],
    );
    assert!(!machine.component_model_native);

    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());
    registry.register(cm_wasmcm_synthesized_provider());

    let resolver = SystemResolver::new(&machine, &registry);
    let graph = resolver
        .resolve(&[Requirement::required(cap("component-model"))])
        .expect("wasmcm prereqs satisfied; must resolve to synthesized fallback");

    assert_eq!(graph.nodes.len(), 1);
    let node = &graph.nodes[0];
    assert_eq!(node.provider.id.as_str(), "wasmcm-runtime-guest");
    assert_eq!(node.provenance, ProviderProvenance::Synthesized);
    assert!(node
        .trust_properties
        .contains(TrustProperty::SoftwareBacked));

    // The reason mentions the runtime-native rejection so operator UX
    // can immediately explain the fallback.
    let reason = &node.selection_reason;
    assert!(
        reason.contains("wasmtime-native-cm"),
        "reason should name the rejected runtime-native provider: {reason}"
    );
    assert!(
        reason.contains("wasm.native-component-model"),
        "reason should name the unmet native-CM prerequisite: {reason}"
    );
}

// ---------------------------------------------------------------------
// Case 3: native CM absent + WasmCM prerequisites unsatisfied → error
// ---------------------------------------------------------------------

#[test]
fn case3_no_cm_at_all_returns_init_error() {
    // Missing multi-value and reference-types — the WasmCM guest
    // cannot instantiate here, and native CM is absent too.
    let machine = machine_with(
        "constrained-runtime",
        &[WasmFeature::CoreWasm, WasmFeature::BulkMemory],
    );
    assert!(!machine.component_model_native);

    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());
    registry.register(cm_wasmcm_synthesized_provider());

    let resolver = SystemResolver::new(&machine, &registry);
    let err = resolver
        .resolve(&[Requirement::required(cap("component-model"))])
        .expect_err("no viable CM provider; must surface InitError shape");

    // Design §26 shape.
    assert_eq!(err.phase, ResolvePhase::Planning);
    assert_eq!(err.cause, ResolveInitErrorCause::UnsatisfiedRequirement);
    assert_eq!(err.subsystem.as_deref(), Some("component-model"));
    assert_eq!(err.requirement.as_deref(), Some("component-model"));
    // Provider tag attaches to the first rejected candidate so operator
    // UX can walk the rejection chain.
    assert!(err.provider.is_some());
    // Explanation names both providers' unmet prerequisites.
    assert!(err.explanation.contains("wasmtime-native-cm"));
    assert!(err.explanation.contains("wasmcm-runtime-guest"));
    assert!(err.explanation.contains("wasm.native-component-model"));
    assert!(err.explanation.contains("wasm.multi-value"));
}

// ---------------------------------------------------------------------
// Requirement class handling (design §11.3)
// ---------------------------------------------------------------------

#[test]
fn required_capability_missing_returns_error() {
    let machine = machine_with("wasmtime", &[WasmFeature::CoreWasm]);
    let registry = ProviderRegistry::new();

    let err = SystemResolver::new(&machine, &registry)
        .resolve(&[Requirement::required(cap("audit-log"))])
        .expect_err("no providers registered — Required must fail");

    assert_eq!(err.cause, ResolveInitErrorCause::UnsatisfiedRequirement);
    assert_eq!(err.requirement.as_deref(), Some("audit-log"));
}

#[test]
fn preferred_capability_missing_warns_but_resolves() {
    let machine = machine_with("wasmtime", &[WasmFeature::CoreWasm]);
    let registry = ProviderRegistry::new();

    let graph = SystemResolver::new(&machine, &registry)
        .resolve(&[Requirement::preferred(cap("telemetry"))])
        .expect("Preferred must never fail resolution");

    assert!(graph.nodes.is_empty());
    assert_eq!(graph.warnings.len(), 1);
    assert_eq!(graph.warnings[0].capability, cap("telemetry"));
    assert_eq!(graph.warnings[0].class, RequirementClass::Preferred);
    assert!(graph.warnings[0].message.contains("telemetry"));
}

#[test]
fn optional_capability_missing_is_silent() {
    let machine = machine_with("wasmtime", &[WasmFeature::CoreWasm]);
    let registry = ProviderRegistry::new();

    let graph = SystemResolver::new(&machine, &registry)
        .resolve(&[Requirement::optional(cap("compose"))])
        .expect("Optional must never fail resolution");

    assert!(graph.nodes.is_empty());
    assert!(graph.warnings.is_empty(), "Optional must not warn");
    assert_eq!(graph.skipped.len(), 1);
    assert_eq!(graph.skipped[0].capability, cap("compose"));
    assert_eq!(graph.skipped[0].class, RequirementClass::Optional);
}

#[test]
fn forbidden_capability_is_rejected_even_when_provider_exists() {
    let machine = machine_with(
        "wasmtime",
        &[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel],
    );
    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());

    let graph = SystemResolver::new(&machine, &registry)
        .resolve(&[Requirement::forbidden(cap("component-model"))])
        .expect("forbidden by itself resolves cleanly");

    assert!(graph.nodes.is_empty());
    assert_eq!(graph.skipped.len(), 1);
    assert!(graph.skipped[0].reason.contains("wasmtime-native-cm"));
}

#[test]
fn forbidden_wins_over_required_in_same_list() {
    let machine = machine_with(
        "wasmtime",
        &[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel],
    );
    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());

    let err = SystemResolver::new(&machine, &registry)
        .resolve(&[
            Requirement::required(cap("component-model")),
            Requirement::forbidden(cap("component-model")),
        ])
        .expect_err("contradictory Required + Forbidden is a hard fail");

    assert_eq!(err.phase, ResolvePhase::Validating);
    assert_eq!(err.cause, ResolveInitErrorCause::PolicyForbidden);
    assert_eq!(err.subsystem.as_deref(), Some("component-model"));
}

// ---------------------------------------------------------------------
// Policy hook wiring
// ---------------------------------------------------------------------

struct DenyByProviderId(&'static str);
impl PolicyHook for DenyByProviderId {
    fn evaluate(&self, _req: &Requirement, provider: &Provider) -> PolicyDecision {
        if provider.id.as_str() == self.0 {
            PolicyDecision::Deny(String::from("blocked by test policy"))
        } else {
            PolicyDecision::Allow
        }
    }
}

#[test]
fn policy_hook_can_veto_a_candidate() {
    let machine = machine_with(
        "wasmtime",
        &[
            WasmFeature::CoreWasm,
            WasmFeature::BulkMemory,
            WasmFeature::MultiValue,
            WasmFeature::ReferenceTypes,
            WasmFeature::NativeComponentModel,
        ],
    );
    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());
    registry.register(cm_wasmcm_synthesized_provider());

    let resolver = SystemResolver::new(&machine, &registry)
        .with_policy_hook(Box::new(DenyByProviderId("wasmtime-native-cm")));
    let graph = resolver
        .resolve(&[Requirement::required(cap("component-model"))])
        .expect("policy vetoes native; wasmcm remains viable");

    assert_eq!(graph.nodes[0].provider.id.as_str(), "wasmcm-runtime-guest");
    assert!(graph.nodes[0]
        .selection_reason
        .contains("rejected by policy"));
}

struct DenyAll;
impl PolicyHook for DenyAll {
    fn evaluate(&self, _req: &Requirement, _provider: &Provider) -> PolicyDecision {
        PolicyDecision::Deny(String::from("chaos"))
    }
}

#[test]
fn policy_hook_denying_all_returns_policy_forbidden_error() {
    let machine = machine_with(
        "wasmtime",
        &[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel],
    );
    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());

    let err = SystemResolver::new(&machine, &registry)
        .with_policy_hook(Box::new(DenyAll))
        .resolve(&[Requirement::required(cap("component-model"))])
        .expect_err("every candidate policy-denied");

    assert_eq!(err.cause, ResolveInitErrorCause::PolicyForbidden);
    assert_eq!(err.phase, ResolvePhase::Validating);
    assert!(err.explanation.contains("chaos"));
}

// ---------------------------------------------------------------------
// Odds and ends
// ---------------------------------------------------------------------

#[test]
fn machine_capability_set_translates_features() {
    let m = machine_with(
        "wasmtime",
        &[
            WasmFeature::CoreWasm,
            WasmFeature::BulkMemory,
            WasmFeature::NativeComponentModel,
        ],
    );
    let set = machine_capability_set(&m);
    assert!(set.contains(&cap("wasm.core")));
    assert!(set.contains(&cap("wasm.bulk-memory")));
    assert!(set.contains(&cap("wasm.native-component-model")));
    assert!(!set.contains(&cap("wasm.simd")));
}

#[test]
fn provenance_rank_matches_design_priority() {
    assert!(
        provenance_rank(ProviderProvenance::RuntimeNative)
            < provenance_rank(ProviderProvenance::Synthesized)
    );
    assert!(
        provenance_rank(ProviderProvenance::HardwareBacked)
            < provenance_rank(ProviderProvenance::SoftwareFallback)
    );
}

#[test]
fn render_graph_produces_stable_output() {
    let machine = machine_with(
        "wasmtime",
        &[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel],
    );
    let mut registry = ProviderRegistry::new();
    registry.register(cm_runtime_native_provider());

    let graph = SystemResolver::new(&machine, &registry)
        .resolve(&[Requirement::required(cap("component-model"))])
        .unwrap();
    let out = render_graph(&graph);
    assert!(out.contains("resolved-graph"));
    assert!(out.contains("component-model"));
    assert!(out.contains("wasmtime-native-cm"));
    assert!(out.contains("runtime-native"));
}

#[test]
fn empty_graph_new_is_default_shape() {
    let g = ResolvedGraph::new();
    assert!(g.nodes.is_empty());
    assert!(g.warnings.is_empty());
    assert!(g.skipped.is_empty());
}
