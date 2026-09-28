//! WasmOS Execution Model — `ExecutionSpec` builder.
//!
//! Slice 1a (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`.
//!
//! An [`ExecutionSpec`] pairs a compiled component with the
//! [`ExecutionContext`] that will govern its instantiation.
//! It's a fluent builder alongside — not a replacement for —
//! [`Runtime::instantiate`]. Consumers who prefer the low-level
//! shape keep constructing `ExecutionContext` directly and
//! passing it to `Runtime::instantiate`; consumers who want the
//! execution-model surface write:
//!
//! ```ignore
//! use wasmos_runtime_api::spec::RuntimeExt;
//!
//! let instance = runtime
//!     .component(&compiled)
//!     .grant(storage_for("patients"))?
//!     .limits(limits)
//!     .instantiate()
//!     .await?;
//! ```
//!
//! The spec is deliberately additive in Slice 1a — every method
//! delegates to the existing [`ExecutionContext`] machinery,
//! including `.grant(...)` which lands on the same
//! [`InstanceGrant`] trait the engine-independence arc
//! introduced. Slice 1b threads an [`AuthorityGraph`] alongside,
//! Slice 1c wires transitive delegation, Slice 1d mechanises
//! invariant I13. No behaviour change today.
//!
//! [`AuthorityGraph`]: crate::authority::AuthorityGraph

use crate::authority::AuthorityGraph;
use crate::component::CompiledComponent;
use crate::config::ExecutionLimits;
use crate::context::{ExecutionContext, InstanceGrant, ServiceGrant};
use crate::error::RuntimeResult;
use crate::resolution::{self, ResolutionPlan};
use crate::runtime::{Instance, Runtime};
use crate::wasi::WasiEnvironment;

/// The unit of composition for the WasmOS execution model —
/// pairs a compiled component with the [`ExecutionContext`] it
/// will be instantiated under, plus an inspectable
/// [`AuthorityGraph`] recording every grant.
///
/// Constructed via [`RuntimeExt::component`] (fluent) or
/// [`ExecutionSpec::new`] (explicit runtime handle).
///
/// The spec borrows the runtime and the compiled component; it
/// carries no `'static` lifetime bound. Callers that need to
/// hand a spec across an `await` boundary must ensure both
/// borrows outlive the awaited work — usually trivial because
/// the runtime lives in an `Arc` and the compiled component
/// lives beside it.
pub struct ExecutionSpec<'a> {
    runtime: &'a dyn Runtime,
    component: &'a CompiledComponent,
    context: ExecutionContext,
    authority: AuthorityGraph,
}

impl<'a> ExecutionSpec<'a> {
    /// Build a spec against the given runtime + compiled
    /// component. The internal [`ExecutionContext`] starts at
    /// [`ExecutionContext::new`] — the same defaults consumers
    /// see when constructing one directly.
    pub fn new(runtime: &'a dyn Runtime, component: &'a CompiledComponent) -> Self {
        Self {
            runtime,
            component,
            context: ExecutionContext::new(),
            authority: AuthorityGraph::new(),
        }
    }

    /// Apply a capability [`InstanceGrant`], returning the spec
    /// for chaining. Mirrors [`ExecutionContext::grant`] — same
    /// trait, same semantics.
    ///
    /// Slice 1b (this file's follow-on) attaches an
    /// [`AuthorityGraph`] record for each grant. The current
    /// implementation records the grant's type name only; Slice
    /// 1c adds transitive-delegation edges.
    pub fn grant<G: InstanceGrant>(mut self, cap: G) -> RuntimeResult<Self> {
        // Slice 1b: record grant on the authority graph. The
        // type name is a stable-enough identifier for the
        // Slice 1 invariant test; Slice 5's ServiceDescriptor
        // work replaces it with the descriptor's declared
        // identity.
        let type_name = core::any::type_name::<G>();
        cap.grant_on(&mut self.context)?;
        self.authority.record_declared(type_name);
        Ok(self)
    }

    /// Slice 1c (2026-09-27) — bind a service that may
    /// delegate sub-capabilities. Runs the service's
    /// [`ServiceGrant::bind_on`] pass with a
    /// [`Delegator`][crate::authority::Delegator] scoped to
    /// the service's declared identity; delegations recorded
    /// during the pass appear under the service's parent slot
    /// on the [`AuthorityGraph`].
    ///
    /// Distinguishes from [`Self::grant`]: `.grant(cap)`
    /// records ONE declared grant tagged by type name;
    /// `.bind(service)` records ONE declared grant tagged by
    /// the service's own stable identity, plus zero-or-more
    /// delegated grants recorded by the service inside its
    /// bind pass.
    pub fn bind<S: ServiceGrant>(mut self, service: S) -> RuntimeResult<Self> {
        let identity = service.service_identity().into_owned();
        // Record the declared grant BEFORE the service's bind
        // pass so any delegator lookups the pass performs see
        // the parent already present. (Not strictly required
        // by the graph shape, but matches how a debugger would
        // want to read the sequence.)
        self.authority.record_declared(identity.clone());
        let mut delegator = self.authority.delegator_for(identity);
        service.bind_on(&mut self.context, &mut delegator)?;
        Ok(self)
    }

    /// Set the per-instance execution limits.
    pub fn limits(mut self, limits: ExecutionLimits) -> Self {
        self.context.limits = limits;
        self
    }

    /// Wire a WASI environment into the spec. `None` (the
    /// default) means the guest runs without WASI imports.
    pub fn wasi(mut self, env: WasiEnvironment) -> Self {
        self.context.wasi = Some(env);
        self
    }

    /// Escape hatch — mutate the underlying
    /// [`ExecutionContext`] directly. Useful for setting slots
    /// the fluent surface doesn't cover yet (e.g., core-module
    /// imports, epoch callbacks, preemption slot). Prefer the
    /// dedicated builder verbs; reach for this only when the
    /// spec surface hasn't grown to cover your slot yet.
    pub fn context_mut(&mut self) -> &mut ExecutionContext {
        &mut self.context
    }

    /// Snapshot of the authority graph as it stands right now.
    /// Useful for tests + diagnostics; a running instance's
    /// authority is a superset (Slice 3+ adds transitive edges
    /// from bound services).
    pub fn authority_graph(&self) -> &AuthorityGraph {
        &self.authority
    }

    /// Drop the spec back into a raw [`ExecutionContext`] +
    /// borrow of the [`CompiledComponent`]. For consumers who
    /// wired half the spec through the fluent surface then need
    /// the low-level shape for the final step (e.g., a custom
    /// instantiate path).
    pub fn into_parts(self) -> (&'a CompiledComponent, ExecutionContext, AuthorityGraph) {
        (self.component, self.context, self.authority)
    }

    /// The compiled component the spec is against.
    pub fn component(&self) -> &'a CompiledComponent {
        self.component
    }

    /// Instantiate the component under this spec. Delegates to
    /// [`Runtime::instantiate`] — zero behaviour change from
    /// the low-level path.
    ///
    /// The returned [`Instance`] carries no reference to the
    /// spec's [`AuthorityGraph`] in Slice 1a; Slice 1c threads
    /// it through so `instance.authority_graph()` is
    /// inspectable at runtime. Consumers that want the graph
    /// today read it off the spec before calling
    /// `instantiate()` and drop it into their own storage.
    pub async fn instantiate(self) -> RuntimeResult<Instance> {
        let ExecutionSpec {
            runtime,
            component,
            context,
            authority: _authority,
        } = self;
        runtime.instantiate(component, context).await
    }

    /// Slice 2 (2026-09-27) — separate the resolution phase
    /// from instantiation. Walks the component's imports and
    /// matches each against the current spec state, returning
    /// an inspectable [`ResolutionPlan`].
    ///
    /// Consumers who want to know what will happen before
    /// committing to instantiate call `resolve()`, inspect the
    /// plan (`plan.bindings()`, `plan.unsatisfied()`), and
    /// then call `plan.instantiate()` when satisfied.
    /// Consumers who don't need the inspection layer call
    /// `spec.instantiate()` directly.
    ///
    /// The `Result` return is future-proofing for Slice 5's
    /// descriptor-driven resolver, which can fail with
    /// service-descriptor lookup errors. The Slice 2 resolver
    /// is total (walks imports, records satisfied/unsatisfied,
    /// returns `Ok`) — the `Result` is a promise-preserving
    /// shape for downstream consumers.
    pub fn resolve(self) -> RuntimeResult<ResolutionPlan<'a>> {
        let ExecutionSpec {
            runtime,
            component,
            context,
            authority,
        } = self;
        Ok(resolution::resolve(runtime, component, context, authority))
    }
}

/// Extension trait adding [`RuntimeExt::component`] to any
/// [`Runtime`]. Kept out of the [`Runtime`] trait itself to
/// preserve object-safety (the returned [`ExecutionSpec`]
/// borrows a `&dyn Runtime`, which would tangle the trait
/// definition with its own dyn-view).
pub trait RuntimeExt: Runtime {
    /// Start an [`ExecutionSpec`] against `component`. See the
    /// module docs for the fluent-builder pattern.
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

// Also cover `dyn Runtime` — a common consumer shape (Arc<dyn Runtime>).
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

    /// Minimal `CompiledComponentImpl` for spec-builder tests.
    /// Provides the name + as_any bookkeeping without needing
    /// an adapter build.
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

    /// Minimal Runtime stub — instantiate() panics because
    /// these tests only exercise the spec builder, not the
    /// dispatch path.
    struct StubRuntime;

    #[async_trait::async_trait]
    impl Runtime for StubRuntime {
        fn metadata(&self) -> &crate::metadata::RuntimeMetadata {
            unimplemented!("stub — spec builder tests never call metadata()")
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
        // limits() runs after grant() — later wins.
        assert_eq!(ctx.limits.fuel, Some(999));
        // Exactly one grant recorded so far.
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

    // ---- Slice 1c: bind() + transitive delegation ----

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
            // Service delegates two sub-capabilities.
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
        // One declared (the service) + two delegated
        // (its sub-capabilities).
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
        // 2 declared (FuelBump + FakeSqlite),
        // 2 delegated (blob + clock).
        assert_eq!(authority.declared_count(), 2);
        assert_eq!(authority.delegated_count(), 2);
    }
}
