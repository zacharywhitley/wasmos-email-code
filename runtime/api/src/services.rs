//! WasmOS service registration — Phase 2 of the database-API design
//! (see `docs/design/database-api/phase-1-inventory.md` "What Phase 2
//! actually has to build").
//!
//! # The problem this solves
//!
//! Pre-Phase-2, a consumer that wanted a component to have access to
//! (say) the `wasmos:hello/greeter@0.1.0` interface had to build a
//! [`crate::HostImports`] composite by hand, register the interface's
//! handler with `HostImports::register(iface, Arc<dyn HostCall>)`, and
//! pass the composite to [`crate::ExecutionContext::with_host_imports`]
//! at every instantiate. Every consumer reinvented the composition
//! plumbing (see e.g. girder's `build_actor_host_imports_composite`).
//!
//! That works, but it violates design invariant §2.4 ("host and guest
//! APIs should express WasmOS concepts, not Wasmtime-specific
//! plumbing"): the caller has to know about the internal shape of the
//! host-import registry rather than declaring "give this instance the
//! SQLite service".
//!
//! # The Phase 2 shape
//!
//! A [`Service`] is a small trait implementations wear to declare:
//!
//!   1. Which WIT interfaces they provide (`interfaces()`).
//!   2. How to bind themselves into an [`crate::ExecutionContext`]
//!      when the runtime instantiates a component (`bind(ctx)`).
//!
//! A [`ServiceRegistry`] is a collection of services. Consumers build
//! one, hand it to
//! [`crate::ExecutionContext::with_services`], and the registry
//! calls each service's `bind(&mut ctx)` — which typically appends
//! host-call handlers to `ctx.host_imports` under the interface names
//! from `interfaces()`.
//!
//! ```ignore
//! use wasmos_runtime_api::{Service, ServiceRegistry, ExecutionContext, HostCall, RuntimeResult};
//! use std::sync::Arc;
//!
//! struct HelloService;
//! impl Service for HelloService {
//!     fn interfaces(&self) -> Vec<String> {
//!         vec!["wasmos:hello/greeter@0.1.0".to_string()]
//!     }
//!     fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
//!         // Every consumer's bind() moves handlers into ctx.host_imports.
//!         // Detailed shape is service-specific.
//!         Ok(())
//!     }
//! }
//!
//! let registry = ServiceRegistry::new()
//!     .register(HelloService)
//!     .register(HelloService); // multiple services stack
//!
//! let ctx = ExecutionContext::new()
//!     .with_services(&registry)
//!     .expect("bind all services")
//!     .with_consumer_state(());
//! ```
//!
//! # What this deliberately doesn't do (yet)
//!
//! - No `Runtime::register_service` — services are per-ExecutionContext
//!   for now. A runtime-level registry can be added when a real
//!   consumer needs one; today's shape is enough for the Phase 3+
//!   `wasmos:data` / `wasmos:sqlite` / `wasmos:duckdb` work.
//! - No import inspection — `bind()` runs unconditionally for every
//!   registered service. Since the underlying async/sync bridges
//!   already no-op when a component doesn't import a registered
//!   interface (see `install_stateless_host_call` semantics), an
//!   unused service is harmless.
//! - No capability negotiation. Capabilities remain per-runtime
//!   metadata (`Runtime::metadata().capabilities()`); services that
//!   require a specific capability check it themselves inside
//!   `bind()`.

use std::sync::Arc;

use crate::{ExecutionContext, RuntimeResult};

/// A WasmOS service — a named provider of one or more WIT interfaces.
///
/// Services are the Phase-2 replacement for hand-composed
/// [`crate::HostImports`] blocks. A consumer that wants a component to
/// have access to (say) `wasmos:hello/greeter@0.1.0` implements
/// [`Service`] on a type that carries the necessary state, declares
/// the interface name via [`Self::interfaces`], and installs the
/// handler into `ctx.host_imports` inside [`Self::bind`].
///
/// See the module-level docs for the full shape and the deliberate
/// non-goals of this initial delivery.
pub trait Service: Send + Sync + 'static {
    /// The WIT interface names this service provides. Used for
    /// diagnostics + future import-inspection dispatch; today's
    /// runtime binds every registered service unconditionally, so
    /// this list is purely informational.
    ///
    /// Each string is a fully-qualified WIT interface name in the
    /// form `namespace:package/interface@version`, e.g.
    /// `wasmos:sqlite/session@1.0.0`.
    fn interfaces(&self) -> Vec<String>;

    /// Install this service's host-call handlers into `ctx`. Typical
    /// implementations rebuild `ctx.host_imports` by appending a
    /// registration for each interface in [`Self::interfaces`]:
    ///
    /// ```ignore
    /// fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
    ///     ctx.host_imports = std::mem::take(&mut ctx.host_imports)
    ///         .register(
    ///             "wasmos:hello/greeter@0.1.0",
    ///             Arc::new(HelloHost::new()) as Arc<dyn crate::HostCall>,
    ///         );
    ///     Ok(())
    /// }
    /// ```
    ///
    /// May consult `ctx` fields (e.g. `consumer_state`) if the service
    /// needs per-instance parameters, but must not touch adapter-
    /// specific plumbing (there isn't any to touch — `ExecutionContext`
    /// is the wasmos-native shape).
    fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()>;
}

/// A collection of [`Service`]s applied together to an
/// [`ExecutionContext`].
///
/// Build via [`Self::new`] + chained [`Self::register`] calls; hand to
/// [`ExecutionContext::with_services`] at instantiate time. The
/// registry is cheap to clone (each service is `Arc`-shared) so a
/// consumer can hold one at process scope and reuse it across every
/// instance.
#[derive(Clone, Default)]
pub struct ServiceRegistry {
    services: Vec<Arc<dyn Service>>,
}

impl ServiceRegistry {
    /// An empty registry. Chain [`Self::register`] calls to add services.
    pub fn new() -> Self {
        Self {
            services: Vec::new(),
        }
    }

    /// Register `service`. Returns the registry so calls chain.
    pub fn register<S: Service>(mut self, service: S) -> Self {
        self.services.push(Arc::new(service));
        self
    }

    /// Register a pre-`Arc`-wrapped service. Use when the caller
    /// wants to share the same service instance across multiple
    /// registries.
    pub fn register_arc(mut self, service: Arc<dyn Service>) -> Self {
        self.services.push(service);
        self
    }

    /// Number of registered services.
    pub fn len(&self) -> usize {
        self.services.len()
    }

    /// True iff no services are registered.
    pub fn is_empty(&self) -> bool {
        self.services.is_empty()
    }

    /// Iterate the registered services in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Service>> {
        self.services.iter()
    }

    /// Apply every registered service's [`Service::bind`] to `ctx`.
    /// Called by [`ExecutionContext::with_services`]; consumers
    /// generally reach it through that method rather than directly.
    ///
    /// Services bind in registration order; a later service's `bind()`
    /// sees the changes an earlier one made to `ctx`, so registration
    /// order determines the silent-override precedence when two
    /// services claim the same interface (per
    /// [`crate::HostImports::register`] semantics).
    pub fn bind_all(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
        for service in &self.services {
            service.bind(ctx)?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for ServiceRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<Vec<String>> =
            self.services.iter().map(|s| s.interfaces()).collect();
        f.debug_struct("ServiceRegistry")
            .field("count", &self.services.len())
            .field("interfaces_per_service", &names)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct CountingService {
        counter: Arc<AtomicU32>,
        iface: String,
    }

    impl Service for CountingService {
        fn interfaces(&self) -> Vec<String> {
            vec![self.iface.clone()]
        }
        fn bind(&self, _ctx: &mut ExecutionContext) -> RuntimeResult<()> {
            self.counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn registry_starts_empty() {
        let r = ServiceRegistry::new();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
    }

    #[test]
    fn register_adds_service() {
        let counter = Arc::new(AtomicU32::new(0));
        let r = ServiceRegistry::new().register(CountingService {
            counter: counter.clone(),
            iface: "wasmos:test/one@0.1.0".into(),
        });
        assert_eq!(r.len(), 1);
        let names: Vec<_> = r.iter().flat_map(|s| s.interfaces()).collect();
        assert_eq!(names, vec!["wasmos:test/one@0.1.0"]);
    }

    #[test]
    fn bind_all_fires_every_service_in_registration_order() {
        let counter = Arc::new(AtomicU32::new(0));
        let r = ServiceRegistry::new()
            .register(CountingService {
                counter: counter.clone(),
                iface: "wasmos:test/one@0.1.0".into(),
            })
            .register(CountingService {
                counter: counter.clone(),
                iface: "wasmos:test/two@0.1.0".into(),
            })
            .register(CountingService {
                counter: counter.clone(),
                iface: "wasmos:test/three@0.1.0".into(),
            });
        let mut ctx = ExecutionContext::new();
        r.bind_all(&mut ctx).expect("bind_all");
        assert_eq!(counter.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn bind_error_short_circuits() {
        struct Failing;
        impl Service for Failing {
            fn interfaces(&self) -> Vec<String> {
                vec!["wasmos:test/failing@0.1.0".into()]
            }
            fn bind(&self, _ctx: &mut ExecutionContext) -> RuntimeResult<()> {
                Err(crate::RuntimeError::msg("simulated bind failure"))
            }
        }

        let counter = Arc::new(AtomicU32::new(0));
        let r = ServiceRegistry::new()
            .register(CountingService {
                counter: counter.clone(),
                iface: "wasmos:test/one@0.1.0".into(),
            })
            .register(Failing)
            .register(CountingService {
                counter: counter.clone(),
                iface: "wasmos:test/three@0.1.0".into(),
            });
        let mut ctx = ExecutionContext::new();
        let err = r.bind_all(&mut ctx).expect_err("second service errs");
        assert!(err.to_string().contains("simulated bind failure"));
        // Third service should NOT have run.
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn service_installs_handler_into_host_imports() {
        use crate::{HostCall, HostCallContext, HostImports, Value};
        use async_trait::async_trait;

        struct StubHost;
        #[async_trait]
        impl HostCall for StubHost {
            async fn call(
                &self,
                _ctx: &mut HostCallContext<'_>,
                _method: &str,
                _args: Vec<Value>,
            ) -> RuntimeResult<Vec<Value>> {
                Ok(vec![])
            }
        }

        struct InstallingService;
        impl Service for InstallingService {
            fn interfaces(&self) -> Vec<String> {
                vec!["wasmos:test/stub@0.1.0".into()]
            }
            fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
                let existing = std::mem::replace(&mut ctx.host_imports, HostImports::new());
                ctx.host_imports = existing.register(
                    "wasmos:test/stub@0.1.0",
                    Arc::new(StubHost) as Arc<dyn HostCall>,
                );
                Ok(())
            }
        }

        let r = ServiceRegistry::new().register(InstallingService);
        let mut ctx = ExecutionContext::new();
        assert!(ctx.host_imports.is_empty());
        r.bind_all(&mut ctx).expect("bind_all");
        assert_eq!(ctx.host_imports.len(), 1);
        assert!(ctx.host_imports.get("wasmos:test/stub@0.1.0").is_some());
    }
}
