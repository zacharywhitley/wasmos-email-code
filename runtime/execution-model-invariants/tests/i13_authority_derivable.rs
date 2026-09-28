//! Invariant I13 — a component's authority is derivable
//! entirely from its `ExecutionSpec` and the transitive
//! authority explicitly delegated by its bound services.
//!
//! Slice 1d of the 2026-09-27 execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`.
//!
//! ## What these tests DON'T cover yet
//!
//! Slice 1 only lands the invariant surface + graph. The
//! walk-live-instance path (querying the running adapter for
//! its actual held capabilities and asserting the graph
//! matches) is Slice 6 territory, once ServiceDescriptor +
//! service resolution have made "which capabilities are
//! held" a spec-side computation. Today's tests exercise the
//! checker against synthetic held-capability lists.

use std::borrow::Cow;

use wasmos_execution_model_invariants::{
    categorise_held, check_invariant_i13, HeldCapability, InvariantI13Verdict,
};
use wasmos_runtime_api::authority::AuthorityGraph;
use wasmos_runtime_api::context::{InstanceGrant, ServiceGrant};
use wasmos_runtime_api::spec::RuntimeExt;
use wasmos_runtime_api::{
    CompiledComponent, ExecutionContext, RuntimeResult,
};

// ---- Test doubles for spec-builder tests ----

mod stubs {
    use super::*;
    use std::any::Any;
    use std::sync::Arc;
    use wasmos_runtime_api::component::CompiledComponentImpl;
    use wasmos_runtime_api::runtime::{Instance, Runtime};

    pub struct StubComponent {
        pub name: String,
    }
    impl CompiledComponentImpl for StubComponent {
        fn name(&self) -> &str {
            &self.name
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn imported_instance_names(&self) -> Vec<String> {
            Vec::new()
        }
    }
    pub fn stub_component(name: &str) -> CompiledComponent {
        CompiledComponent::from_impl(Arc::new(StubComponent {
            name: name.to_string(),
        }))
    }

    pub struct StubRuntime;

    #[async_trait::async_trait]
    impl Runtime for StubRuntime {
        fn metadata(&self) -> &wasmos_runtime_api::metadata::RuntimeMetadata {
            unimplemented!("stub — spec-builder tests never call metadata()")
        }
        async fn compile_component(
            &self,
            _source: wasmos_runtime_api::component::ComponentSource,
            _options: wasmos_runtime_api::config::CompileOptions,
        ) -> RuntimeResult<wasmos_runtime_api::component::CompiledComponent> {
            unimplemented!("stub")
        }
        async fn compile_module(
            &self,
            _source: wasmos_runtime_api::component::ComponentSource,
            _options: wasmos_runtime_api::config::CompileOptions,
        ) -> RuntimeResult<wasmos_runtime_api::component::CompiledModule> {
            unimplemented!("stub")
        }
        async fn instantiate(
            &self,
            _component: &CompiledComponent,
            _context: ExecutionContext,
        ) -> RuntimeResult<Instance> {
            unimplemented!("stub")
        }
        async fn instantiate_module(
            &self,
            _module: &wasmos_runtime_api::component::CompiledModule,
            _context: ExecutionContext,
        ) -> RuntimeResult<wasmos_runtime_api::runtime::ModuleInstance> {
            unimplemented!("stub")
        }
    }
}

// ---- Test capability shapes ----

/// A "network" capability the consumer declares directly.
struct NetworkCapability {
    identity: String,
}
impl InstanceGrant for NetworkCapability {
    fn grant_on(self, _ctx: &mut ExecutionContext) -> RuntimeResult<()> {
        // Real impl would set `ctx.http_allowlist` etc.
        // For invariant tests we don't care about the
        // context side effect; the graph is what we probe.
        let _ = self.identity;
        Ok(())
    }
}

/// A bound service that delegates two sub-capabilities.
struct StorageService {
    root: String,
}
impl ServiceGrant for StorageService {
    fn service_identity(&self) -> Cow<'static, str> {
        Cow::Owned(format!("wasmos:storage/root:{}", self.root))
    }
    fn bind_on(
        self,
        _ctx: &mut ExecutionContext,
        delegator: &mut wasmos_runtime_api::Delegator<'_>,
    ) -> RuntimeResult<()> {
        delegator.delegate(format!("fs:preopen:{}", self.root));
        delegator.delegate("clock:monotonic");
        Ok(())
    }
}

// ---- Invariant tests ----

#[test]
fn declared_only_grants_all_appear_on_the_graph() {
    let rt = stubs::StubRuntime;
    let component = stubs::stub_component("declared-only");
    let spec = rt
        .component(&component)
        .grant(NetworkCapability {
            identity: "api.example.com:443".to_string(),
        })
        .expect("grant succeeds");
    let (_, _ctx, graph) = spec.into_parts();

    // Every declared grant justifies itself.
    let held = vec![HeldCapability::new(
        // NetworkCapability's identity is recorded via type_name;
        // the actual identity is what type_name reports.
        std::any::type_name::<NetworkCapability>(),
    )];
    assert_eq!(check_invariant_i13(&graph, &held), InvariantI13Verdict::Held);
}

#[test]
fn bound_service_grants_justify_delegated_subcapabilities() {
    let rt = stubs::StubRuntime;
    let component = stubs::stub_component("bound-service");
    let spec = rt
        .component(&component)
        .bind(StorageService {
            root: "/data".to_string(),
        })
        .expect("bind succeeds");
    let (_, _ctx, graph) = spec.into_parts();

    let held = vec![
        HeldCapability::new("wasmos:storage/root:/data"),
        HeldCapability::new("fs:preopen:/data"),
        HeldCapability::new("clock:monotonic"),
    ];
    let verdict = check_invariant_i13(&graph, &held);
    assert_eq!(verdict, InvariantI13Verdict::Held);

    // Categorisation should identify the service as declared,
    // the sub-capabilities as delegated.
    let cats = categorise_held(&graph, &held);
    assert_eq!(cats.declared.len(), 1);
    assert_eq!(cats.delegated.len(), 2);
    assert!(cats.unjustified.is_empty());
    assert_eq!(
        cats.declared[0].identity,
        "wasmos:storage/root:/data"
    );
}

#[test]
fn ambient_capability_not_on_graph_violates_i13() {
    let rt = stubs::StubRuntime;
    let component = stubs::stub_component("ambient");
    // Consumer declares only network. Adapter reports the
    // instance ALSO holds filesystem — an ambient leak, the
    // exact case invariant I13 is designed to catch.
    let spec = rt
        .component(&component)
        .grant(NetworkCapability {
            identity: "example.com".to_string(),
        })
        .expect("grant succeeds");
    let (_, _ctx, graph) = spec.into_parts();

    let held = vec![
        HeldCapability::new(std::any::type_name::<NetworkCapability>()),
        HeldCapability::new("fs:ambient:/tmp"), // <-- not on graph
    ];
    let verdict = check_invariant_i13(&graph, &held);
    match verdict {
        InvariantI13Verdict::Violated { unjustified } => {
            assert_eq!(unjustified, vec!["fs:ambient:/tmp".to_string()]);
        }
        InvariantI13Verdict::Held => {
            panic!("I13 must reject ambient filesystem authority");
        }
    }
}

#[test]
fn service_delegating_beyond_declared_scope_shows_on_graph() {
    // Documents the current graph shape: a service delegates
    // WHATEVER sub-capabilities its bind pass declares.
    // Invariant I13 doesn't police that the service's
    // delegations are proportionate to its outer grant —
    // Slice 5's ServiceDescriptor-driven resolution adds
    // that check (declaring a service's `requires` and
    // asserting the delegator only records those).
    // This test just proves the graph faithfully records
    // whatever the service asked for, so the next-slice
    // check has data to run against.
    let rt = stubs::StubRuntime;
    let component = stubs::stub_component("over-delegating");
    let spec = rt
        .component(&component)
        .bind(StorageService {
            root: "/data".to_string(),
        })
        .expect("bind succeeds");
    let (_, _ctx, graph) = spec.into_parts();
    assert_eq!(graph.declared_count(), 1);
    assert_eq!(graph.delegated_count(), 2);
    // Chain shape: both sub-capabilities point at the parent.
    let under = graph.delegations_under("wasmos:storage/root:/data");
    assert_eq!(under.len(), 2);
}

#[test]
fn empty_spec_with_empty_held_holds_trivially() {
    let rt = stubs::StubRuntime;
    let component = stubs::stub_component("empty");
    let spec = rt.component(&component);
    let graph = spec.authority_graph().clone();
    assert_eq!(check_invariant_i13(&graph, &[]), InvariantI13Verdict::Held);
}

#[test]
fn empty_spec_with_any_held_capability_violates() {
    let graph = AuthorityGraph::new();
    let held = vec![HeldCapability::new("fs:whatever")];
    match check_invariant_i13(&graph, &held) {
        InvariantI13Verdict::Violated { unjustified } => {
            assert_eq!(unjustified.len(), 1);
        }
        _ => panic!("empty graph cannot justify any held capability"),
    }
}
