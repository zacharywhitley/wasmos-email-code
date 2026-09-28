//! WasmOS Execution Model — `ExecutionSpec` builder.
//!
//! Slice 1a (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`.

use crate::authority::AuthorityGraph;
use crate::component::CompiledComponent;
use crate::config::ExecutionLimits;
use crate::context::{ExecutionContext, InstanceGrant, ServiceGrant};
use crate::error::RuntimeResult;
use crate::resolution::{self, ResolutionPlan};
use crate::runtime::{Instance, Runtime};
use crate::service_descriptor::{DescriptorRegistry, ServiceDescriptor};
use crate::wasi::WasiEnvironment;

/// Unit of composition for the WasmOS execution model.
pub struct ExecutionSpec<'a> {
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
    /// Slice 5 — descriptor registry consulted by resolve().
    registry: DescriptorRegistry,
}

impl<'a> ExecutionSpec<'a> {
    /// Build a spec against the given runtime + compiled
    /// component.
    pub fn new(runtime: &'a dyn Runtime, component: &'a CompiledComponent) -> Self {
        Self {
            runtime,
            component,
            context: ExecutionContext::new(),
            authority: AuthorityGraph::new(),
            registry: DescriptorRegistry::new(),
        }
    }

    /// Apply a capability [`InstanceGrant`].
    pub fn grant<G: InstanceGrant>(mut self, cap: G) -> RuntimeResult<Self> {
        let type_name = core::any::type_name::<G>();
        cap.grant_on(&mut self.context)?;
        self.authority.record_declared(type_name);
        Ok(self)
    }

    /// Slice 1c — bind a service that may delegate
    /// sub-capabilities.
    pub fn bind<S: ServiceGrant>(mut self, service: S) -> RuntimeResult<Self> {
        let identity = service.service_identity().into_owned();
        self.authority.record_declared(identity.clone());
        let mut delegator = self.authority.delegator_for(identity);
        service.bind_on(&mut self.context, &mut delegator)?;
        Ok(self)
    }

    /// Slice 5 — register a [`ServiceDescriptor`] the resolver
    /// may consult. Descriptive-only: does NOT install imports.
    pub fn register(mut self, descriptor: ServiceDescriptor) -> RuntimeResult<Self> {
        self.registry.register(descriptor).map_err(|e| {
            crate::error::RuntimeError::msg(format!("register: {e}"))
        })?;
        Ok(self)
    }

    /// Read-only view of the descriptor registry.
    pub fn registry(&self) -> &DescriptorRegistry {
        &self.registry
    }

    /// Set the per-instance execution limits.
    pub fn limits(mut self, limits: ExecutionLimits) -> Self {
        self.context.limits = limits;
        self
    }

    /// Wire a WASI environment into the spec.
    pub fn wasi(mut self, env: WasiEnvironment) -> Self {
        self.context.wasi = Some(env);
        self
    }

    /// Escape hatch — mutate the underlying [`ExecutionContext`].
    pub fn context_mut(&mut self) -> &mut ExecutionContext {
        &mut self.context
    }

    /// Snapshot of the authority graph.
    pub fn authority_graph(&self) -> &AuthorityGraph {
        &self.authority
    }

    /// Drop the spec back into a raw [`ExecutionContext`] +
    /// borrow of the [`CompiledComponent`].
    pub fn into_parts(self) -> (&'a CompiledComponent, ExecutionContext, AuthorityGraph) {
        (self.component, self.context, self.authority)
    }

    /// The compiled component the spec is against.
    pub fn component(&self) -> &'a CompiledComponent {
        self.component
    }

    /// Instantiate the component under this spec. Delegates to
    /// [`Runtime::instantiate`].
    pub async fn instantiate(self) -> RuntimeResult<Instance> {
        let ExecutionSpec {
            runtime,
            component,
            context,
            authority: _authority,
            registry: _registry,
        } = self;
        runtime.instantiate(component, context).await
    }

    /// Slice 2 — separate the resolution phase from
    /// instantiation. Returns an inspectable [`ResolutionPlan`].
    pub fn resolve(self) -> RuntimeResult<ResolutionPlan<'a>> {
        let ExecutionSpec {
            runtime,
            component,
            context,
            authority,
            registry,
        } = self;
        Ok(resolution::resolve_with_registry(
            runtime, component, context, authority, registry,
        ))
    }
}

/// Extension trait adding [`RuntimeExt::component`] to any
/// [`Runtime`]. Kept out of the [`Runtime`] trait itself to
/// preserve object-safety.
pub trait RuntimeExt: Runtime {
    /// Start an [`ExecutionSpec`] against `component`.
    fn component<'a>(&'a self, component: &'a CompiledComponent) -> ExecutionSpec<'a>;
}

impl<R> RuntimeExt for R
where
    R: Runtime,
{
    fn component<'a>(&'a self, component: &'a CompiledComponent) -> ExecutionSpec<'a> {
        ExecutionSpec::new(self, component)
    }
}

impl RuntimeExt for dyn Runtime + '_ {
    fn component<'a>(&'a self, component: &'a CompiledComponent) -> ExecutionSpec<'a> {
        ExecutionSpec::new(self, component)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::CompiledComponentImpl;
    use crate::error::RuntimeResult;
    use crate::runtime::Instance;
    use std::any::Any;
    use std::sync::Arc;

    struct StubComponent {
        name: String,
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
    fn stub_component(name: &str) -> CompiledComponent {
        CompiledComponent::from_impl(Arc::new(StubComponent {
            name: name.to_string(),
        }))
    }

    struct StubRuntime;

    #[async_trait::async_trait]
    impl Runtime for StubRuntime {
        fn metadata(&self) -> &crate::metadata::RuntimeMetadata {
            unimplemented!("stub")
        }
        async fn compile_component(
            &self,
            _source: crate::component::ComponentSource,
            _options: crate::config::CompileOptions,
        ) -> RuntimeResult<crate::component::CompiledComponent> {
            unimplemented!("stub")
        }
        async fn compile_module(
            &self,
            _source: crate::component::ComponentSource,
            _options: crate::config::CompileOptions,
        ) -> RuntimeResult<crate::component::CompiledModule> {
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
            _module: &crate::component::CompiledModule,
            _context: ExecutionContext,
        ) -> RuntimeResult<crate::runtime::ModuleInstance> {
            unimplemented!("stub")
        }
    }

    struct FuelBump {
        fuel: u64,
    }
    impl InstanceGrant for FuelBump {
        fn grant_on(self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
            ctx.limits.fuel = Some(self.fuel);
            Ok(())
        }
    }

    #[test]
    fn spec_builder_composes_context_and_records_authority() {
        let rt = StubRuntime;
        let component = stub_component("test");
        let spec = rt
            .component(&component)
            .grant(FuelBump { fuel: 12345 })
            .expect("grant succeeds")
            .limits(ExecutionLimits {
                fuel: Some(999),
                ..Default::default()
            });
        let (_, ctx, authority) = spec.into_parts();
        assert_eq!(ctx.limits.fuel, Some(999));
        assert_eq!(authority.declared_count(), 1);
        assert!(authority
            .declared_names()
            .iter()
            .any(|name| name.contains("FuelBump")));
    }

    #[test]
    fn spec_starts_empty_authority_graph() {
        let rt = StubRuntime;
        let component = stub_component("empty");
        let spec = rt.component(&component);
        assert_eq!(spec.authority_graph().declared_count(), 0);
    }

    #[test]
    fn spec_wasi_slot_flows_into_context() {
        let rt = StubRuntime;
        let component = stub_component("wasi");
        let spec = rt
            .component(&component)
            .wasi(WasiEnvironment::sandboxed());
        let (_, ctx, _) = spec.into_parts();
        assert!(ctx.wasi.is_some());
    }

    struct FakeSqlite {
        database: String,
    }
    impl ServiceGrant for FakeSqlite {
        fn service_identity(&self) -> std::borrow::Cow<'static, str> {
            std::borrow::Cow::Owned(format!(
                "wasmos:sqlite/database:{}",
                self.database
            ))
        }
        fn bind_on(
            self,
            _ctx: &mut ExecutionContext,
            delegator: &mut crate::authority::Delegator<'_>,
        ) -> RuntimeResult<()> {
            delegator.delegate(format!("storage:blob:{}", self.database));
            delegator.delegate("clock:monotonic");
            Ok(())
        }
    }

    #[test]
    fn bind_records_service_plus_delegated_subcapabilities() {
        let rt = StubRuntime;
        let component = stub_component("sqlite-bind");
        let spec = rt
            .component(&component)
            .bind(FakeSqlite {
                database: "patients".to_string(),
            })
            .expect("bind succeeds");
        let (_, _ctx, authority) = spec.into_parts();
        assert_eq!(authority.declared_count(), 1);
        assert_eq!(authority.delegated_count(), 2);
        let declared = authority.declared_names();
        assert!(declared
            .iter()
            .any(|n| n.contains("wasmos:sqlite/database:patients")));
        assert!(authority.contains("storage:blob:patients"));
        assert!(authority.contains("clock:monotonic"));
    }

    #[test]
    fn bind_delegator_uses_service_identity_as_parent() {
        let rt = StubRuntime;
        let component = stub_component("delegator-parent");
        let spec = rt
            .component(&component)
            .bind(FakeSqlite {
                database: "records".to_string(),
            })
            .expect("bind succeeds");
        let (_, _ctx, authority) = spec.into_parts();
        let under =
            authority.delegations_under("wasmos:sqlite/database:records");
        assert_eq!(under.len(), 2);
        let identities: Vec<&str> =
            under.iter().map(|r| r.identity.as_str()).collect();
        assert!(identities.contains(&"storage:blob:records"));
        assert!(identities.contains(&"clock:monotonic"));
    }

    #[test]
    fn grant_and_bind_compose_on_same_spec() {
        let rt = StubRuntime;
        let component = stub_component("grant+bind");
        let spec = rt
            .component(&component)
            .grant(FuelBump { fuel: 500 })
            .expect("grant succeeds")
            .bind(FakeSqlite {
                database: "audit".to_string(),
            })
            .expect("bind succeeds");
        let (_, ctx, authority) = spec.into_parts();
        assert_eq!(ctx.limits.fuel, Some(500));
        assert_eq!(authority.declared_count(), 2);
        assert_eq!(authority.delegated_count(), 2);
    }

    #[test]
    fn spec_registers_descriptor() {
        let rt = StubRuntime;
        let component = stub_component("descriptor-test");
        let spec = rt
            .component(&component)
            .register(ServiceDescriptor::leaf(
                "wasmos-test-svc",
                "0.1.0",
                ["wasmos:test/iface@1"],
            ))
            .expect("register succeeds");
        assert_eq!(spec.registry().len(), 1);
        assert!(spec
            .registry()
            .find_provider("wasmos:test/iface@1")
            .is_some());
    }
}
