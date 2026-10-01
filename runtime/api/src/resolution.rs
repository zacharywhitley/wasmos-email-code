//! WasmOS Execution Model — [`ResolutionPlan`].
//!
//! Slice 2 (2026-09-27) of the execution-model arc.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

extern crate alloc;

use crate::authority::AuthorityGraph;
use crate::component::CompiledComponent;
use crate::context::ExecutionContext;
use crate::error::{RuntimeError, RuntimeResult};
use crate::runtime::{Instance, Runtime};
use crate::service_descriptor::DescriptorRegistry;

/// A single import→provider binding in the resolution graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionBinding {
    /// The WIT-canonical import name from the component.
    pub import: String,
    /// Identity of the provider that will satisfy this import
    /// at instantiate time.
    pub provider: String,
}

/// Reserved provider identity strings used by the resolver.
pub mod providers {
    /// Provider identity used when a `HostImports`-registered
    /// handler covers the import.
    pub const HOST_IMPORTS_PREFIX: &str = "host-imports:";

    /// Provider identity used when the adapter is expected to
    /// auto-wire the import from its own capability catalog.
    pub const ADAPTER_AUTO_PREFIX: &str = "adapter-auto:";

    /// Slice 5 — the import was satisfied by a
    /// [`crate::ServiceDescriptor`] registered on the spec.
    pub const SERVICE_DESCRIPTOR_PREFIX: &str = "service-descriptor:";
}

/// An inspectable plan for how a component will be
/// instantiated. Produced by
/// [`crate::spec::ExecutionSpec::resolve`].
pub struct ResolutionPlan<'a> {
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
    bindings: Vec<ResolutionBinding>,
    unsatisfied: Vec<String>,
    /// Slice 5 — descriptor registry consulted during
    /// resolution.
    registry: DescriptorRegistry,
}

impl<'a> ResolutionPlan<'a> {
    /// Every satisfied import→provider binding, in the order
    /// the component declares its imports.
    pub fn bindings(&self) -> &[ResolutionBinding] {
        &self.bindings
    }

    /// Every import the component declared that resolution
    /// could not satisfy.
    pub fn unsatisfied(&self) -> &[String] {
        &self.unsatisfied
    }

    /// Every import the component declared, satisfied or not.
    pub fn imports(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.bindings.len() + self.unsatisfied.len());
        for b in &self.bindings {
            out.push(b.import.clone());
        }
        out.extend(self.unsatisfied.iter().cloned());
        out
    }

    /// The compiled component this plan is for.
    pub fn component(&self) -> &CompiledComponent {
        self.component
    }

    /// The authority graph attached to the spec at resolve
    /// time.
    pub fn authority_graph(&self) -> &AuthorityGraph {
        &self.authority
    }

    /// Slice 5 — the descriptor registry consulted during
    /// resolution.
    pub fn registry(&self) -> &DescriptorRegistry {
        &self.registry
    }

    /// Consume the plan and instantiate the component.
    pub async fn instantiate(self) -> RuntimeResult<Instance> {
        if !self.unsatisfied.is_empty() {
            return Err(RuntimeError::msg(format!(
                "resolution plan has {} unsatisfied import(s): {:?} — \
                 bind or grant a provider for each before instantiate",
                self.unsatisfied.len(),
                self.unsatisfied
            )));
        }
        let ResolutionPlan {
            runtime,
            component,
            context,
            authority: _,
            bindings: _,
            unsatisfied: _,
            registry: _,
        } = self;
        runtime.instantiate(component, context).await
    }
}

/// Slice 2 resolver.
pub(crate) fn resolve<'a>(
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
) -> ResolutionPlan<'a> {
    resolve_with_registry(
        runtime,
        component,
        context,
        authority,
        DescriptorRegistry::new(),
    )
}

/// Slice 5 (2026-09-27) — descriptor-aware resolve. Extends
/// the Slice 2 matcher with a third pass: after HostImports
/// handlers and adapter-auto wasi:* binding, an unmatched
/// import is checked against the descriptor registry.
pub(crate) fn resolve_with_registry<'a>(
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
    registry: DescriptorRegistry,
) -> ResolutionPlan<'a> {
    let imports = component.imported_instance_names();
    let mut bindings = Vec::with_capacity(imports.len());
    let mut unsatisfied = Vec::new();

    for import in imports {
        if context.host_imports.get(&import).is_some() {
            bindings.push(ResolutionBinding {
                import: import.clone(),
                provider: format!("{}{}", providers::HOST_IMPORTS_PREFIX, import),
            });
        } else if import.starts_with("wasi:") && !context.strict_host_registration {
            bindings.push(ResolutionBinding {
                import: import.clone(),
                provider: format!("{}{}", providers::ADAPTER_AUTO_PREFIX, import),
            });
        } else if let Some(descriptor) = registry.find_provider(&import) {
            bindings.push(ResolutionBinding {
                import: import.clone(),
                provider: format!(
                    "{}{}",
                    providers::SERVICE_DESCRIPTOR_PREFIX,
                    descriptor.identity
                ),
            });
        } else {
            unsatisfied.push(import.to_string());
        }
    }

    ResolutionPlan {
        runtime,
        component,
        context,
        authority,
        bindings,
        unsatisfied,
        registry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::sync::Arc;
    use std::any::Any;
    use std::borrow::Cow;

    use crate::authority::AuthorityGraph;
    use crate::component::CompiledComponentImpl;
    use crate::context::{ExecutionContext, ServiceGrant};
    use crate::service_descriptor::ServiceDescriptor;
    use crate::spec::RuntimeExt;

    struct StubComponent {
        name: String,
        imports: Vec<String>,
    }
    impl CompiledComponentImpl for StubComponent {
        fn name(&self) -> &str {
            &self.name
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn imported_instance_names(&self) -> Vec<String> {
            self.imports.clone()
        }
    }
    fn stub_component(name: &str, imports: &[&str]) -> CompiledComponent {
        CompiledComponent::from_impl(Arc::new(StubComponent {
            name: name.to_string(),
            imports: imports.iter().map(|s| s.to_string()).collect(),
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
        ) -> RuntimeResult<CompiledComponent> {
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

    #[test]
    fn import_free_component_has_no_unsatisfied() {
        let rt = StubRuntime;
        let component = stub_component("bare", &[]);
        let plan = rt.component(&component).resolve().expect("resolve ok");
        assert!(plan.bindings().is_empty());
        assert!(plan.unsatisfied().is_empty());
        assert!(plan.imports().is_empty());
    }

    #[test]
    fn wasi_imports_auto_bind_by_default() {
        let rt = StubRuntime;
        let component = stub_component(
            "wasi-only",
            &["wasi:cli/environment@0.2.0", "wasi:io/streams@0.2.0"],
        );
        let plan = rt.component(&component).resolve().expect("resolve ok");
        assert_eq!(plan.bindings().len(), 2);
        assert!(plan.unsatisfied().is_empty());
        assert!(
            plan.bindings()[0]
                .provider
                .starts_with(providers::ADAPTER_AUTO_PREFIX)
        );
    }

    #[test]
    fn strict_host_registration_denies_wasi_auto_bind() {
        let rt = StubRuntime;
        let component = stub_component("strict", &["wasi:cli/environment@0.2.0"]);
        let mut spec = rt.component(&component);
        spec.context_mut().strict_host_registration = true;
        let plan = spec.resolve().expect("resolve ok");
        assert_eq!(plan.unsatisfied(), &["wasi:cli/environment@0.2.0"]);
    }

    #[test]
    fn host_imports_registration_satisfies_matching_import() {
        use crate::host_imports::{HostCall, HostCallContext, HostImports};
        use crate::value::Value;

        #[derive(Debug)]
        struct NoopHost;
        #[async_trait::async_trait]
        impl HostCall for NoopHost {
            async fn call(
                &self,
                _ctx: &mut HostCallContext<'_>,
                _method: &str,
                _args: Vec<Value>,
            ) -> RuntimeResult<Vec<Value>> {
                Ok(Vec::new())
            }
        }

        let rt = StubRuntime;
        let component = stub_component(
            "custom-import",
            &["my:custom/iface@1.0.0", "wasi:cli/environment@0.2.0"],
        );
        let mut spec = rt.component(&component);
        spec.context_mut().host_imports =
            HostImports::new().register("my:custom/iface@1.0.0", Arc::new(NoopHost));
        let plan = spec.resolve().expect("resolve ok");
        assert_eq!(plan.bindings().len(), 2);
        assert!(plan.unsatisfied().is_empty());
        let custom = plan
            .bindings()
            .iter()
            .find(|b| b.import == "my:custom/iface@1.0.0")
            .expect("custom import present");
        assert!(custom.provider.starts_with(providers::HOST_IMPORTS_PREFIX));
    }

    #[test]
    fn unknown_non_wasi_import_lands_on_unsatisfied() {
        let rt = StubRuntime;
        let component = stub_component("gap", &["unknown:iface/nothing@1.0.0"]);
        let plan = rt.component(&component).resolve().expect("resolve ok");
        assert!(plan.bindings().is_empty());
        assert_eq!(plan.unsatisfied(), &["unknown:iface/nothing@1.0.0"]);
    }

    #[test]
    fn plan_carries_authority_graph_from_spec() {
        struct FakeService;
        impl ServiceGrant for FakeService {
            fn service_identity(&self) -> Cow<'static, str> {
                Cow::Borrowed("wasmos:fake/thing")
            }
            fn bind_on(
                self,
                _ctx: &mut ExecutionContext,
                delegator: &mut crate::Delegator<'_>,
            ) -> RuntimeResult<()> {
                delegator.delegate("clock:monotonic");
                Ok(())
            }
        }
        let rt = StubRuntime;
        let component = stub_component("with-authority", &[]);
        let plan = rt
            .component(&component)
            .bind(FakeService)
            .expect("bind ok")
            .resolve()
            .expect("resolve ok");
        assert_eq!(plan.authority_graph().declared_count(), 1);
        assert_eq!(plan.authority_graph().delegated_count(), 1);
    }

    #[tokio::test]
    async fn plan_with_unsatisfied_imports_errors_before_adapter() {
        let rt = StubRuntime;
        let component = stub_component("gap", &["unknown:iface/x@1.0.0"]);
        let plan = rt.component(&component).resolve().expect("resolve ok");
        let err = plan
            .instantiate()
            .await
            .expect_err("must Err on unsatisfied plan");
        let msg = format!("{err}");
        assert!(msg.contains("unsatisfied import"), "got: {msg}");
    }

    #[test]
    fn registered_descriptor_satisfies_matching_import() {
        let rt = StubRuntime;
        let component = stub_component("descriptor", &["wasmos:sqlite/database@1"]);
        let plan = rt
            .component(&component)
            .register(ServiceDescriptor::leaf(
                "wasmos-sqlite",
                "1.3.0",
                ["wasmos:sqlite/database@1"],
            ))
            .expect("register ok")
            .resolve()
            .expect("resolve ok");
        assert_eq!(plan.bindings().len(), 1);
        assert!(plan.unsatisfied().is_empty());
        assert!(
            plan.bindings()[0]
                .provider
                .starts_with(providers::SERVICE_DESCRIPTOR_PREFIX)
        );
        assert!(plan.bindings()[0].provider.contains("wasmos-sqlite"));
    }

    #[test]
    fn host_imports_take_precedence_over_descriptor() {
        use crate::host_imports::{HostCall, HostCallContext, HostImports};
        use crate::value::Value;

        #[derive(Debug)]
        struct NoopHost;
        #[async_trait::async_trait]
        impl HostCall for NoopHost {
            async fn call(
                &self,
                _ctx: &mut HostCallContext<'_>,
                _method: &str,
                _args: Vec<Value>,
            ) -> RuntimeResult<Vec<Value>> {
                Ok(Vec::new())
            }
        }

        let rt = StubRuntime;
        let component = stub_component("precedence", &["wasmos:sqlite/database@1"]);
        let mut spec = rt
            .component(&component)
            .register(ServiceDescriptor::leaf(
                "wasmos-sqlite",
                "1.3.0",
                ["wasmos:sqlite/database@1"],
            ))
            .expect("register ok");
        spec.context_mut().host_imports =
            HostImports::new().register("wasmos:sqlite/database@1", Arc::new(NoopHost));
        let plan = spec.resolve().expect("resolve ok");
        assert!(
            plan.bindings()[0]
                .provider
                .starts_with(providers::HOST_IMPORTS_PREFIX)
        );
    }
}
