//! WasmOS Execution Model — [`ResolutionPlan`].
//!
//! Slice 2 (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`
//! for the eight-stage lifecycle this plan participates in
//! (Inspect → Resolve → Authorize → Instantiate → …).
//!
//! Resolution separates "which service satisfies each import"
//! from "instantiate the component". A [`ResolutionPlan`] can
//! be inspected before commit:
//!
//! ```ignore
//! use wasmos_runtime_api::spec::RuntimeExt;
//!
//! let plan = runtime
//!     .component(&compiled)
//!     .grant(storage_for("patients"))?
//!     .resolve()?;
//!
//! // Inspect before committing.
//! if !plan.unsatisfied().is_empty() {
//!     bail!("component wants {:?} but nothing is bound", plan.unsatisfied());
//! }
//! for binding in plan.bindings() {
//!     eprintln!("{} → {}", binding.import, binding.provider);
//! }
//!
//! let instance = plan.instantiate().await?;
//! ```
//!
//! Slice 2 wires the surface + the trivial resolver: an import
//! is satisfied iff the [`crate::HostImports`] slot on the
//! spec's [`ExecutionContext`] registers a handler for that
//! interface name. Slice 5's `ServiceDescriptor` work replaces
//! the trivial matcher with recursive descriptor-driven
//! resolution.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

extern crate alloc;

use crate::authority::AuthorityGraph;
use crate::component::CompiledComponent;
use crate::context::ExecutionContext;
use crate::error::{RuntimeError, RuntimeResult};
use crate::runtime::{Instance, Runtime};

/// A single import→provider binding in the resolution graph.
///
/// The `provider` field carries a stable identifier for whatever
/// satisfies this import — in Slice 2 that's the string
/// "host-imports:<iface>" when a `HostImports` handler covers
/// it, or one of the reserved provider identities below. Slice 5
/// switches it to the `ServiceDescriptor.identity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionBinding {
    /// The WIT-canonical import name from the component
    /// (`wasmos:sqlite/database@1`, `wasi:http/outgoing-handler@0.2`,
    /// …). Comes verbatim from
    /// [`CompiledComponent::imported_instance_names`].
    pub import: String,

    /// Identity of the provider that will satisfy this import
    /// at instantiate time.
    pub provider: String,
}

/// Reserved provider identity strings used by the Slice 2
/// resolver. Slice 5's `ServiceDescriptor` replaces these with
/// real descriptor identities.
pub mod providers {
    /// Provider identity used when a
    /// [`crate::HostImports`]-registered handler covers the
    /// import. The full identity is
    /// `format!("host-imports:{iface}")`.
    pub const HOST_IMPORTS_PREFIX: &str = "host-imports:";

    /// Provider identity used when the adapter is expected to
    /// auto-wire the import from its own capability catalog
    /// (typically `wasi:*` interfaces). Slice 2 assumes the
    /// adapter handles `wasi:*` imports by default; consumers
    /// can opt into strict host registration to disable this.
    pub const ADAPTER_AUTO_PREFIX: &str = "adapter-auto:";
}

/// An inspectable plan for how a component will be
/// instantiated. Produced by
/// [`crate::spec::ExecutionSpec::resolve`]; consumed by
/// [`Self::instantiate`].
///
/// The plan is a snapshot: it captures the compiled
/// component's imports at resolve time and the spec's bindings
/// at resolve time. Mutating the underlying spec after resolve
/// (impossible today — resolve consumes the spec) has no
/// effect on the plan.
pub struct ResolutionPlan<'a> {
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
    bindings: Vec<ResolutionBinding>,
    unsatisfied: Vec<String>,
}

impl<'a> ResolutionPlan<'a> {
    /// Every satisfied import→provider binding, in the order
    /// the component declares its imports.
    pub fn bindings(&self) -> &[ResolutionBinding] {
        &self.bindings
    }

    /// Every import the component declared that resolution
    /// could not satisfy. Non-empty here means calling
    /// [`Self::instantiate`] will Err with
    /// [`RuntimeError::MissingImport`]-style shape (adapters
    /// still surface their own guest-link error today; that
    /// harmonises in Slice 5).
    pub fn unsatisfied(&self) -> &[String] {
        &self.unsatisfied
    }

    /// Every import the component declared, satisfied or not.
    /// Equivalent to
    /// [`CompiledComponent::imported_instance_names`] but
    /// via the plan.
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
    /// time. Slice 3 threads this through into the running
    /// instance; Slice 6 walks it against the instance's
    /// held-capability list to check invariant I13.
    pub fn authority_graph(&self) -> &AuthorityGraph {
        &self.authority
    }

    /// Consume the plan and instantiate the component.
    /// Delegates to [`Runtime::instantiate`] — same behaviour
    /// as calling `spec.instantiate()` directly. Errors as
    /// [`RuntimeError::CapabilityUnavailable`] when the plan
    /// has unsatisfied imports (before reaching the adapter),
    /// so consumers get a wasmos-level diagnostic rather than
    /// an adapter-specific link error.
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
        } = self;
        runtime.instantiate(component, context).await
    }
}

/// Slice 2 resolver: walks the component's imports and matches
/// each against the current spec state.
///
/// **Matcher today.** An import is satisfied when either:
/// 1. A [`crate::HostImports`] handler is registered for the
///    exact interface name (→ `"host-imports:<iface>"`
///    provider identity).
/// 2. The interface name starts with `wasi:` AND
///    [`ExecutionContext::strict_host_registration`] is
///    false (→ `"adapter-auto:<iface>"` provider identity;
///    adapters wire `wasi:*` from their own catalog).
///
/// Every other import lands on the unsatisfied list. Slice 5
/// widens the matcher via `ServiceDescriptor`-driven lookup.
pub(crate) fn resolve<'a>(
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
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
            unimplemented!("stub — resolution tests never reach instantiate()")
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
        let spec = rt.component(&component);
        let plan = spec.resolve().expect("resolve succeeds");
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
        let plan = rt
            .component(&component)
            .resolve()
            .expect("resolve succeeds");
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
        let plan = spec.resolve().expect("resolve succeeds");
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
        let plan = spec.resolve().expect("resolve succeeds");
        assert_eq!(plan.bindings().len(), 2);
        assert!(plan.unsatisfied().is_empty());
        // First binding is the custom one — host-imports provider.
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
        let plan = rt
            .component(&component)
            .resolve()
            .expect("resolve succeeds");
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
            .expect("bind succeeds")
            .resolve()
            .expect("resolve succeeds");
        assert_eq!(plan.authority_graph().declared_count(), 1);
        assert_eq!(plan.authority_graph().delegated_count(), 1);
    }

    #[tokio::test]
    async fn plan_with_unsatisfied_imports_errors_before_adapter() {
        let rt = StubRuntime;
        let component = stub_component("gap", &["unknown:iface/x@1.0.0"]);
        let plan = rt
            .component(&component)
            .resolve()
            .expect("resolve succeeds");
        let err = plan
            .instantiate()
            .await
            .expect_err("instantiate must reject an unsatisfied plan");
        let msg = format!("{err}");
        assert!(
            msg.contains("unsatisfied import"),
            "expected diagnostic; got: {msg}",
        );
    }
}
