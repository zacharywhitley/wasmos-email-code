//! Per-instantiation execution context (ADR §8, §9, §19).
//!
//! [`ExecutionContext`] carries the per-instantiation state a
//! `wasmtime::Store<T>`'s `T` typically holds: WASI declaration,
//! per-instance execution limits, host-import registrations, and
//! a consumer-supplied `Any`-typed host state slot.

use crate::config::ExecutionLimits;
use crate::core_imports::CoreImports;
use crate::host_imports::HostImports;
use crate::preemption::PreemptionSlot;
use crate::shared_memory::SharedMemory;
use crate::shared_memory_imports::SharedMemoryImports;
use crate::wasi::WasiEnvironment;

/// The per-instantiation execution context passed to
/// [`crate::Runtime::instantiate`]. Carries per-instance limits + a
/// WASI environment description.
///
/// **Growing shape.** Phase 2b added the [`WasiEnvironment`] slot;
/// ADR-0029 Phase 6.5.e Session 5 (2026-09-02) added the
/// `consumer_state` slot for `Any`-typed per-instance host state —
/// see the field docs.
#[derive(Default)]
pub struct ExecutionContext {
    /// Per-instance limits. Override the runtime-level
    /// [`crate::RuntimeConfig::default_limits`].
    ///
    /// Every field of [`ExecutionLimits`] that is `Some(_)` here
    /// overrides the runtime default; `None` fields inherit.
    pub limits: ExecutionLimits,

    /// WASI environment declaration. `None` means the instance runs
    /// without WASI wired at all — appropriate for pure-computation
    /// components. `Some(WasiEnvironment::sandboxed())` runs with an
    /// empty (but present) WASI environment.
    pub wasi: Option<WasiEnvironment>,

    /// Host-interface registrations. Each entry maps a WIT interface
    /// name to a [`crate::HostCall`] callback that satisfies every
    /// method the guest calls on that interface (ADR §9).
    ///
    /// Default is empty — the guest gets whatever the adapter
    /// automatically wires (typically wasi:*) but no custom host
    /// interfaces. Register via `.with_host_imports(HostImports::new()
    /// .register("wasmos:host/websocket", handler))`.
    pub host_imports: HostImports,

    /// Core-module import registrations (ADR-0029 Phase 6.5.a).
    /// Applies only to [`crate::Runtime::instantiate_module`] — the
    /// component-model instantiate path ignores this field. Each
    /// entry maps a `(module_name, function_name)` pair (e.g.
    /// `("env", "log")`) to a [`crate::CoreImportFn`] callback the
    /// adapter installs on the module's linker.
    pub core_imports: CoreImports,

    /// Shared-memory imports for core-module instantiation (ADR-0029
    /// Phase 6.5.b). Applies only to
    /// [`crate::Runtime::instantiate_module`] — the component-model
    /// path ignores this field. Each entry maps a `(module_name,
    /// memory_name)` pair (e.g. `("env", "memory")`) to a
    /// [`crate::SharedMemory`] handle the adapter installs on the
    /// module's linker as an imported memory. The caller may retain
    /// a separate handle (via [`crate::SharedMemory::clone_handle`])
    /// for host-side reads/writes after the guest starts.
    pub shared_memory_imports: SharedMemoryImports,

    /// Phase 6.18 Shape A — Wasm global imports for core-module
    /// instantiation. Applies only to
    /// [`crate::Runtime::instantiate_module`]. Each entry maps a
    /// `(module_name, global_name)` pair to a
    /// [`crate::GlobalDescriptor`]; the adapter creates the Global
    /// in its internal store at instantiate time and defines it as
    /// a named import on the linker.
    ///
    /// Used by wasi-sdk PIC dylink hosting (`env.__memory_base`,
    /// `env.__stack_pointer`, per-symbol `GOT.func.*`
    /// placeholders) and other core-module setups that need
    /// caller-defined imported globals. Design doc:
    /// `docs/design/runtime-abstraction/phase-6-18-prepared-instance.md`.
    pub core_global_imports:
        ::std::collections::BTreeMap<(String, String), crate::GlobalDescriptor>,

    /// Phase 6.18 Shape A — Wasm table imports for core-module
    /// instantiation. Sibling to [`Self::core_global_imports`]. Each
    /// entry maps a `(module_name, table_name)` pair to a
    /// [`crate::TableDescriptor`]; adapter creates + defines the
    /// table as an import at instantiate time.
    pub core_table_imports: ::std::collections::BTreeMap<(String, String), crate::TableDescriptor>,

    /// Optional cooperative-preemption slot (ADR-0029 Phase 6.10
    /// D1). When `Some(slot)`, the adapter binds the
    /// `(module, name)` yield-import named by
    /// [`PreemptionSlot::yield_import`] at instantiate time so
    /// [`crate::Instance::install_preemption_handler`] +
    /// [`crate::Instance::call_export_preemptible`] work
    /// afterwards. When `None`, the instance is not
    /// preemption-enabled and those two methods return
    /// [`crate::RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:cooperative-preemption` regardless of whether the
    /// adapter declares the capability. See
    /// [`crate::preemption`] for the primitive design.
    pub preemption_slot: Option<PreemptionSlot>,

    /// ADR-0029 Phase 6.5.e Session A (2026-09-02) — epoch
    /// callback fired on each engine-epoch tick during a guest
    /// call. Inspects [`Self::consumer_state`] (typed via Any
    /// downcast in the callback body) and returns
    /// [`crate::EpochDecision`] — either yield-and-update or trap.
    ///
    /// See [`crate::EpochCallback`] for the design — the shape a
    /// fairness-scheduled consumer uses to yield-between-epochs
    /// under budget and trap-over-budget.
    ///
    /// When `None`, the instance runs without periodic epoch
    /// interruption (the runtime's engine ticker still runs
    /// engine-globally, but this store's
    /// `set_epoch_deadline` is set to effectively-infinite so
    /// nothing fires). When `Some(_)`, the adapter wires the
    /// callback through the underlying runtime's per-store
    /// epoch-deadline-callback machinery.
    ///
    /// # Precedence over `execution_deadline`
    ///
    /// When both `epoch_callback` and
    /// [`crate::ExecutionLimits::execution_deadline`] are set on
    /// the same instance, the callback takes precedence
    /// (`execution_deadline`'s hard-trap timer is suppressed).
    /// The callback body can implement its own deadline logic
    /// against the consumer state if needed.
    pub epoch_callback: Option<std::sync::Arc<dyn crate::EpochCallback>>,

    /// Consumer-supplied per-instance state, opaque to the adapter.
    /// Reachable from host-import handlers via
    /// [`crate::HostCallContext::consumer_state`], which downcasts
    /// back to the caller's concrete type.
    ///
    /// The shape a consumer uses when their per-instance host state
    /// (routing tables, capability grants, mailbox handles,
    /// budgets, WASI ctx handles, …) needs to be reachable from
    /// host-import handlers without every handler routing through
    /// a global lookup. Landed at ADR-0029 Phase 6.5.e Session 5
    /// (2026-09-02).
    ///
    /// # Contract on the adapter side
    ///
    /// The adapter stashes this Box unchanged in its per-instance
    /// state and returns `&mut *box` (typed as `&mut dyn Any + Send`)
    /// through
    /// [`crate::HostCallCtxImpl::consumer_state`] on every host-call
    /// dispatch. Handlers pull `&mut T` via
    /// [`crate::HostCallContext::consumer_state::<T>()`]
    /// (Any downcast). Both the wasmos-native instantiation flow
    /// and the external-Linker install flow expose the same handler
    /// API.
    ///
    /// # Type contract
    ///
    /// `Send + 'static` are the minimums for the box to survive
    /// across `.await` points inside async host handlers.
    /// `T` is the caller's concrete state type; handlers do
    /// `ctx.consumer_state::<T>()` to downcast.
    pub consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,

    /// Per-instance outbound-HTTP allowlist. When `Some(list)`,
    /// adapters that wire `wasi:http/outgoing-handler` should
    /// install a `WasiHttpHooks::send_request` filter that
    /// rejects any host not in `list`; a miss surfaces to the
    /// guest as an HTTP protocol error, before opening a socket.
    /// When `None` (the default), the adapter's default hook
    /// behaviour applies — all outbound HTTP passes.
    ///
    /// Enforcement is per-adapter. Adapters that can't install
    /// the filter SHOULD reject `Some(_)` with
    /// [`crate::CapabilityError`] rather than silently drop
    /// (per ADR §12 capability honesty). Adapters that accept
    /// the field but haven't yet wired the `send_request`
    /// override should note that gap in their own capability
    /// declaration.
    pub http_allowlist: Option<crate::HttpAllowlist>,

    /// Per-instance outbound-socket allowlist for raw wasi:sockets
    /// authority. See [`crate::SocketAllowlist`]. When `None`
    /// (the default), no filter is installed. Adapters that wire
    /// `wasi:sockets/*` install a check via
    /// `WasiCtxBuilder::socket_addr_check` or the equivalent
    /// hook; a connect/bind whose `SocketAddr` is not in the list
    /// is refused before the syscall.
    pub socket_allowlist: Option<crate::SocketAllowlist>,

    /// Opt-in strict-registration check for [`Self::host_imports`].
    /// When `true`, the adapter MUST error at instantiate time if
    /// any interface the caller registered in `host_imports` is
    /// not among the component's imports. When `false` (the
    /// default), unused registrations are silently ignored — a
    /// consumer that reuses a single [`HostImports`] set across
    /// several components (only some of which use each interface)
    /// keeps working.
    ///
    /// Strict mode surfaces
    /// [`crate::RuntimeError::MissingImport`] naming the first
    /// unused interface. Callers that need the full list can
    /// iterate their own registrations against
    /// [`crate::Runtime::metadata`]-style component introspection
    /// before instantiating.
    ///
    /// Motivating workload: none in-tree today — this closes the
    /// long-standing `TODO(phase-3, workload=strict-registration)`
    /// in the v48/edge adapters' `host_imports.rs::unused_registrations`
    /// by making the choice caller-configurable rather than
    /// forcing a global policy. Consumers that want the tighter
    /// check (audit / conformance) can opt in without any other
    /// consumer breaking.
    pub strict_host_registration: bool,
}

impl std::fmt::Debug for ExecutionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Skip `consumer_state` (Box<dyn Any> has no Debug bound).
        f.debug_struct("ExecutionContext")
            .field("limits", &self.limits)
            .field("wasi", &self.wasi)
            .field("host_imports", &self.host_imports)
            .field("core_imports", &self.core_imports)
            .field("shared_memory_imports", &self.shared_memory_imports)
            .field("preemption_slot", &self.preemption_slot)
            .field(
                "consumer_state",
                &self.consumer_state.as_ref().map(|_| "<opaque>"),
            )
            .field(
                "epoch_callback",
                &self.epoch_callback.as_ref().map(|_| "<opaque>"),
            )
            .field("strict_host_registration", &self.strict_host_registration)
            .finish()
    }
}

impl ExecutionContext {
    /// Construct with all defaults (no WASI, no per-instance limits).
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach a WASI environment description. This is what enables
    /// the `wasi:cli/*`, `wasi:filesystem/*`, `wasi:sockets/*`,
    /// `wasi:http/*` imports on the guest.
    pub fn with_wasi(mut self, wasi: WasiEnvironment) -> Self {
        self.wasi = Some(wasi);
        self
    }

    /// Override the fuel limit for this instance.
    pub fn with_fuel(mut self, fuel: u64) -> Self {
        self.limits.fuel = Some(fuel);
        self
    }

    /// Override the memory-bytes limit for this instance.
    pub fn with_memory_limit(mut self, bytes: u64) -> Self {
        self.limits.memory_bytes = Some(bytes);
        self
    }

    /// Override the wall-clock execution deadline for this instance.
    pub fn with_deadline(mut self, deadline: std::time::Duration) -> Self {
        self.limits.execution_deadline = Some(deadline);
        self
    }

    /// Attach a set of host-interface registrations. This is where
    /// the ADR §9 "register a callback for a WIT interface" surface
    /// gets wired — the adapter iterates `imports` at instantiate
    /// time and wires every registered interface's methods.
    pub fn with_host_imports(mut self, imports: HostImports) -> Self {
        self.host_imports = imports;
        self
    }

    /// Apply every [`crate::Service`] in `registry` to `self`
    /// (Phase 2 of the database-API design; see
    /// `docs/design/database-api/`).
    ///
    /// Each service's [`crate::Service::bind`] runs in registration
    /// order and typically appends handlers to `self.host_imports`
    /// under the interface names the service claims via
    /// [`crate::Service::interfaces`]. Consumers can therefore
    /// declare "give this instance the SQLite service" once at the
    /// registry, then reuse the same registry across every
    /// instantiate — the same shape wasmos-crate consumers today
    /// use for `HostImports` composition, but concentrated behind
    /// a service abstraction.
    ///
    /// Returns `self` on success so calls chain, or the first
    /// binding error (registry short-circuits: later services
    /// don't run after a failure). The `Result` shape is why this
    /// method returns `RuntimeResult<Self>` rather than plain
    /// `Self` like every other `with_*` — a Service's `bind()`
    /// may consult external state (open a database, check a
    /// capability, etc.) that can legitimately fail.
    pub fn with_services(
        mut self,
        registry: &crate::ServiceRegistry,
    ) -> crate::RuntimeResult<Self> {
        registry.bind_all(&mut self)?;
        Ok(self)
    }

    /// Attach consumer-supplied per-instance state, reachable from
    /// host handlers via
    /// [`crate::HostCallContext::consumer_state`]. See the field's
    /// docstring for the full contract + motivating workload.
    pub fn with_consumer_state<T: std::any::Any + Send + 'static>(mut self, state: T) -> Self {
        self.consumer_state = Some(Box::new(state));
        self
    }

    /// Attach an [`crate::EpochCallback`] fired on each
    /// engine-epoch tick during a guest call. See the field's
    /// docstring for the full contract.
    pub fn with_epoch_callback(
        mut self,
        callback: std::sync::Arc<dyn crate::EpochCallback>,
    ) -> Self {
        self.epoch_callback = Some(callback);
        self
    }

    /// Attach a set of core-module import registrations. Consumed
    /// by [`crate::Runtime::instantiate_module`]; ignored on the
    /// component-model instantiate path.
    pub fn with_core_imports(mut self, imports: CoreImports) -> Self {
        self.core_imports = imports;
        self
    }

    /// Attach an aggregate set of shared-memory imports. Consumed by
    /// [`crate::Runtime::instantiate_module`]; ignored on the
    /// component-model instantiate path.
    pub fn with_shared_memory_imports(mut self, imports: SharedMemoryImports) -> Self {
        self.shared_memory_imports = imports;
        self
    }

    /// Enable cooperative preemption on this instance (ADR-0029
    /// Phase 6.10 D1) by naming the `(module, name)` pair the
    /// guest imports for its yield callback. wasm-continuity's
    /// convention:
    /// `.with_preemption_slot("wasm-continuity:substrate", "yield")`.
    ///
    /// The adapter binds the import at instantiate time. After
    /// instantiate, call
    /// [`crate::Instance::install_preemption_handler`] to
    /// install a [`crate::PreemptionHandler`], then
    /// [`crate::Instance::call_export_preemptible`] to run the
    /// guest under it.
    ///
    /// Requires the runtime to declare the
    /// `wasmos:cooperative-preemption` capability
    /// ([`crate::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION`]).
    /// Consumers guard on it via
    /// `runtime.metadata().capabilities().contains(...)`
    /// before enabling the slot.
    pub fn with_preemption_slot(
        mut self,
        yield_module: impl Into<String>,
        yield_name: impl Into<String>,
    ) -> Self {
        self.preemption_slot = Some(PreemptionSlot::new(yield_module, yield_name));
        self
    }

    /// Register one `(module, name)` → memory shared-memory import.
    /// Convenience wrapper that appends onto the existing
    /// [`Self::shared_memory_imports`]; equivalent to calling
    /// [`SharedMemoryImports::register`] then
    /// [`Self::with_shared_memory_imports`]. Consumed by
    /// [`crate::Runtime::instantiate_module`]; ignored on the
    /// component-model instantiate path.
    pub fn with_shared_memory_import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        memory: SharedMemory,
    ) -> Self {
        self.shared_memory_imports
            .memories
            .insert((module.into(), name.into()), memory);
        self
    }

    /// Phase 6.18 Shape A — register a Wasm global import.
    /// Consumed by [`crate::Runtime::instantiate_module`]; the
    /// adapter creates the Global in its internal store at
    /// instantiate time and installs it as a named import on
    /// the linker.
    pub fn with_global_import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        descriptor: crate::GlobalDescriptor,
    ) -> Self {
        self.core_global_imports
            .insert((module.into(), name.into()), descriptor);
        self
    }

    /// Phase 6.18 Shape A — register a Wasm function-table
    /// import. Sibling to [`Self::with_global_import`].
    pub fn with_table_import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        descriptor: crate::TableDescriptor,
    ) -> Self {
        self.core_table_imports
            .insert((module.into(), name.into()), descriptor);
        self
    }

    /// Opt into strict host-import registration checking. See
    /// [`Self::strict_host_registration`] for the full contract.
    pub fn with_strict_host_registration(mut self, strict: bool) -> Self {
        self.strict_host_registration = strict;
        self
    }

    /// Replace the [`Self::limits`] wholesale. Sits alongside the
    /// per-field `.with_fuel` / `.with_memory_limit` /
    /// `.with_deadline` builders — call this when constructing a
    /// full `ExecutionLimits` up front, then use the field-level
    /// builders for tweaks.
    pub fn with_limits(mut self, limits: crate::config::ExecutionLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Attach a per-instance outbound-HTTP allowlist. Adapters
    /// that wire `wasi:http/outgoing-handler` should install a
    /// hook that consults this list before opening the socket.
    /// Builder-style; returns self.
    pub fn with_http_allowlist(mut self, list: crate::HttpAllowlist) -> Self {
        self.http_allowlist = Some(list);
        self
    }

    /// Attach a per-instance outbound-socket allowlist for raw
    /// `wasi:sockets/*` connections. Builder-style; returns self.
    pub fn with_socket_allowlist(mut self, list: crate::SocketAllowlist) -> Self {
        self.socket_allowlist = Some(list);
        self
    }

    /// Apply a [`InstanceGrant`] to this context (engine-independence
    /// arc Slice 3, `docs/design/runtime-abstraction/
    /// engine-independence-arc.md`).
    ///
    /// The sanctioned capability-oriented instantiation verb. A
    /// grant package (typically a `StorageCapability`,
    /// `NetworkCapability`, etc. from a consumer's own crate)
    /// installs everything the instance needs to exercise a given
    /// capability — WASI environment adjustments, host-import
    /// registrations, consumer-state slots — behind a single
    /// call. Consumers write `.grant(storage)` instead of composing
    /// 3-4 lower-level `.with_*` builders by hand.
    ///
    /// Returns `RuntimeResult<Self>` because a grant may consult
    /// external state that can legitimately fail (open a storage
    /// backend, check an authority, materialise a token). Chain
    /// grants with `?` between calls, or use `.with_*` builders
    /// alongside `.grant(...)` where the low-level shape is
    /// preferred.
    pub fn grant<G: InstanceGrant>(mut self, cap: G) -> crate::RuntimeResult<Self> {
        cap.grant_on(&mut self)?;
        Ok(self)
    }

    /// Wrap the handler already registered under `iface` in a
    /// [`crate::policy::CapabilityPolicy`] decorator. Call after
    /// `with_services`. On every subsequent `HostCall::call` for
    /// this interface, the policy's `authorize` fires first; a
    /// denial returns `Err` and the inner handler is never
    /// invoked — no provider-side mutation can result.
    ///
    /// Returns `Err` if no handler is registered under `iface`.
    pub fn with_authority(
        mut self,
        iface: &str,
        policy: ::std::sync::Arc<dyn crate::policy::CapabilityPolicy>,
    ) -> crate::RuntimeResult<Self> {
        let existing = ::std::mem::take(&mut self.host_imports);
        self.host_imports = existing.protect(iface, policy)?;
        Ok(self)
    }
}

/// A capability package that mutates an [`ExecutionContext`] to
/// wire everything an instance needs to exercise the capability.
///
/// Implement this on your crate's capability types (storage,
/// network, telemetry, ...) so consumers can write
/// `ctx.grant(storage)` instead of composing several
/// `.with_*` builders by hand. The trait is intentionally
/// permissive: implementors mutate whatever slots on
/// [`ExecutionContext`] they need (typically
/// [`ExecutionContext::wasi`] +
/// [`ExecutionContext::host_imports`]).
///
/// See the engine-independence arc Slice 3 (`docs/design/
/// runtime-abstraction/engine-independence-arc.md`) for the
/// motivating shape from the WasmOS Runtime API Redesign
/// proposal §11.
///
/// # Example
///
/// ```ignore
/// struct StorageCapability { root: PathBuf }
///
/// impl InstanceGrant for StorageCapability {
///     fn grant_on(
///         self,
///         ctx: &mut ExecutionContext,
///     ) -> RuntimeResult<()> {
///         let env = WasiEnvironment::sandboxed()
///             .with_preopen(Preopen::read_write(self.root, "/data"));
///         ctx.wasi = Some(env);
///         Ok(())
///     }
/// }
///
/// let instance = runtime
///     .instantiate(
///         &component,
///         ExecutionContext::new()
///             .grant(StorageCapability { root: "/var/lib/db".into() })?,
///     )
///     .await?;
/// ```
pub trait InstanceGrant {
    /// Mutate `ctx` to wire everything the capability needs. Runs
    /// inside [`ExecutionContext::grant`]; may return an error if
    /// external state consultation fails.
    fn grant_on(self, ctx: &mut ExecutionContext) -> crate::RuntimeResult<()>;
}

/// Slice 1c (2026-09-27) of the execution-model arc
/// (`docs/design/runtime-abstraction/wasmos-execution-model.md`).
///
/// A bound service that delegates sub-capabilities to satisfy
/// the outer grant it was bound with. Sibling to
/// [`InstanceGrant`], distinct because services need to record
/// transitive delegations on the [`crate::AuthorityGraph`] —
/// the plain [`InstanceGrant`] path doesn't.
///
/// Consumers reach `ServiceGrant` via
/// [`crate::spec::ExecutionSpec::bind`]. A service typically
/// implements both traits: `InstanceGrant` for the raw
/// "install my imports" verb, `ServiceGrant` for the
/// authority-graph-aware "bind me and record what I delegated".
///
/// # Example
///
/// ```ignore
/// use std::borrow::Cow;
/// use wasmos_runtime_api::{Delegator, ExecutionContext, RuntimeResult};
/// use wasmos_runtime_api::context::ServiceGrant;
///
/// struct SqliteService {
///     database: String,
/// }
///
/// impl ServiceGrant for SqliteService {
///     fn service_identity(&self) -> Cow<'static, str> {
///         Cow::Owned(format!("wasmos:sqlite/database:{}", self.database))
///     }
///
///     fn bind_on(
///         self,
///         ctx: &mut ExecutionContext,
///         delegator: &mut Delegator<'_>,
///     ) -> RuntimeResult<()> {
///         // Record what this service needs internally.
///         delegator.delegate(format!("storage:blob:{}", self.database));
///         // Install imports on the context.
///         // ctx.host_imports.register(...);
///         Ok(())
///     }
/// }
/// ```
pub trait ServiceGrant {
    /// Stable service identity — becomes the parent of every
    /// delegated sub-capability this service records. Should
    /// be the WIT-canonical service name (`wasmos:sqlite/...`)
    /// or an equivalent stable string.
    fn service_identity(&self) -> std::borrow::Cow<'static, str>;

    /// Install the service on `ctx` + record every
    /// sub-capability it delegated on `delegator`. The
    /// delegator is scoped to this service's identity;
    /// [`crate::Delegator::delegate`] takes just the
    /// sub-capability identity — the parent is already
    /// captured.
    fn bind_on(
        self,
        ctx: &mut ExecutionContext,
        delegator: &mut crate::authority::Delegator<'_>,
    ) -> crate::RuntimeResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ExecutionLimits;

    #[test]
    fn default_context_has_expected_empty_state() {
        let c = ExecutionContext::default();
        assert!(c.wasi.is_none());
        assert!(c.host_imports.is_empty());
        assert!(c.consumer_state.is_none());
        assert!(c.http_allowlist.is_none());
        assert!(c.socket_allowlist.is_none());
        assert!(!c.strict_host_registration);
    }

    #[test]
    fn builders_compose_the_expected_context() {
        let ctx = ExecutionContext::new()
            .with_limits(ExecutionLimits::default())
            .with_fuel(1_000_000)
            .with_memory_limit(64 * 1024 * 1024)
            .with_strict_host_registration(true);
        assert_eq!(ctx.limits.fuel, Some(1_000_000));
        assert_eq!(ctx.limits.memory_bytes, Some(64 * 1024 * 1024));
        assert!(ctx.strict_host_registration);
    }

    #[test]
    fn grant_applies_capability_package() {
        struct StorageStub {
            fuel_bump: u64,
        }
        impl super::InstanceGrant for StorageStub {
            fn grant_on(self, ctx: &mut ExecutionContext) -> crate::RuntimeResult<()> {
                ctx.limits.fuel = Some(self.fuel_bump);
                Ok(())
            }
        }
        let ctx = ExecutionContext::new()
            .grant(StorageStub { fuel_bump: 42 })
            .expect("grant succeeds");
        assert_eq!(ctx.limits.fuel, Some(42));
    }
}
