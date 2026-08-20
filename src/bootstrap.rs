//! Zero-argument WasmOS bootstrap — slice 5 of the
//! zero-arg-bootstrap-and-sql arc.
//!
//! Public entry point:
//!
//! ```no_run
//! # async fn demo() -> Result<(), wasmos_runtime::bootstrap::InitError> {
//! let system = wasmos_runtime::bootstrap::init().await?;
//! println!("wasmos booted: id={}, state={:?}", system.id(), system.state());
//! # Ok(())
//! # }
//! ```
//!
//! Slice 6 configuration discovery (this file):
//!
//! - Walks candidate configuration sources in the order spec §7
//!   documents (env-hinted path first, then in-code default, then
//!   recovery). Each candidate loads via
//!   [`crate::configuration::resolve_configuration_from_component_bytes`]
//!   when it points at a component, or direct construction when
//!   it's the built-in default. Discovery falls through on NotFound;
//!   the selected source + attempts land in the boot record.
//! - Full 5-candidate spec §7 list (persisted machine reference,
//!   host-bound registry, etc.) can grow into
//!   [`ConfigurationCandidate::enumerate`] without shape change.
//!
//! Recovery mode (slice 6):
//!
//! - When every discovery candidate errors, `init()` returns a
//!   `System` in [`SystemState::Failed`] with `description.degraded
//!   = true` and diagnostics populated. SQL stays available (the
//!   SystemProjections reflect the recovery-mode configuration id);
//!   no service graph runs. Existence of recovery mode prevents
//!   silent boot of a broadly-privileged default when configuration
//!   goes missing.
//!
//! Slice 5 MVP scope (still applies to what's outside discovery):
//!
//! - Skips per-service graph resolution (spec §6.6-6.7) — the
//!   initial service set is fixed at compile time (SystemProjections
//!   registered with a SqlService). Real graph resolution lands
//!   once there are actual service crates to compose.
//! - Publishes the boot record via SystemProjections's captured
//!   fields, so `SELECT * FROM "wasmos.system.info"` reflects the
//!   `init()` boot.
//!
//! Existing embedders (`HostState::new()` + `caps::*(linker, ...)`
//! + `add_all_to_linker`) continue to work unchanged; this module
//! is additive scaffolding.
//!
//! ADR-0027 resolves the earlier "cannot migrate to `init()`"
//! posture: `init_with(BootstrapOptions)` accepts an optional
//! `Arc<dyn LinkerBuilder<HostState>>` so custom-linker consumers
//! can boot through the supported API while still populating the
//! linker themselves. `init()` becomes `init_with(BootstrapOptions::
//! default()).await`. The `#[deprecated]` on crate-root
//! `HostState` / `caps::*` / `add_all_to_linker` stays as a steer to
//! new callers — `wasmos_runtime::internal::*` is the permanent
//! low-level home a `LinkerBuilder` impl reaches for. See
//! `docs/adr/ADR-0027-bootstrap-linker-builder-hook.md`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use wasmtime::{Config, Engine};
use wasmos_audit::AuditSink;
use wasmos_capability::{Provider, ProviderRegistry};
use wasmos_capability_authority::{
    install as install_authority, install_projections as install_authority_projections,
    CapabilityAuthority, CapabilityId,
};
use wasmos_metrics::{DenialCounter, DenialsProjection, InMemoryDenialCounter};
use wasmos_component_manager::{
    install as install_component_manager,
    install_projections as install_component_manager_projections, ComponentManager,
    Config as ComponentManagerConfig,
};
use crate::component_manager_boot::{RuntimeLaneDispatcher, RuntimeLinkerBuilder};
use wasmos_component_manager::{LaneDispatcher, LinkerBuilder};
#[allow(deprecated)]
use crate::HostState;
use wasmos_scheduler::{
    install as install_scheduler, InMemoryStore as SchedulerInMemoryStore,
    SchedulerEngine, SchedulerStore,
};
// ADR-0015 Chronos boot integration — the install helper wraps
// procedure + projection + dispatcher + planner + driver in one
// call and returns a handle carrying the shared late-swap slot the
// SqlService dispatcher swap fills in below.
use wasmos_chronos::{
    install_all_late_dispatcher, ChronosHandles, InstallOptions,
};
use wasmos_chronos::store::InMemoryStore as ChronosInMemoryStore;
use wasmos_chronos::store::ChronosStore as ChronosStoreTrait;
use wasmos_chronos::store_sqlite::SqliteStore as ChronosSqliteStore;
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{
    InvocationContext as ProcInvocationContext, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult,
};
use wasmos_sql_types::Value as ProcValue;

use crate::analytics::AnalyticsProjections;
use crate::audit_boot::{
    build_audit_wiring, scoped_sink as scoped_audit_sink, AuditWiring,
    CAPABILITY_AUTHORITY_COMPONENT_ID, CHRONOS_COMPONENT_ID,
    COMPONENT_MANAGER_COMPONENT_ID, SQL_SERVICE_COMPONENT_ID,
};
use crate::capability_authority_boot::{
    genesis_grant_count, load_enforce_flag, load_genesis_policy,
    open_authority_with_metrics_and_audit,
};
use crate::capability_translation::WasmosCapabilityRouter;
use crate::chronos_boot::load_chronos_storage_path;
use crate::configuration::{
    resolve_configuration_from_component_bytes, BootContext, ConfigurationError,
    ProvenanceRecord, SystemConfiguration,
};
use crate::projections::{
    BootEventRecord, ConfigurationAttemptRecord, ConfigurationSourceRecord,
    ProjectionProvider, SystemProjections,
};
use crate::providers_projection::DiscoveredProvidersProjection;
use crate::sql::{SqlError, SqlService};
use crate::sql_extensions::{
    discover_sql_extensions, parse_sql_extensions_from_body, DiscoveredExtension,
    ExtensionInstance,
};

/// Env var the [`ConfigurationCandidate::EnvPath`] discovery slot
/// reads for a componentized configuration-provider on disk. See
/// spec §7.1 (bootstrap locator). Set to an absolute path pointing
/// at a `.wasm` file that exports `wasmos:configuration/provider`.
pub const CONFIG_PROVIDER_ENV_VAR: &str = "WASMOS_CONFIG_PROVIDER_PATH";

/// Snapshot of the boot-record fields the `wasmos:bootstrap/types.
/// system-description` record carries. Owned Rust mirror so callers
/// don't depend on bindgen types.
#[derive(Debug, Clone)]
pub struct SystemDescription {
    pub system_id: String,
    pub configuration_id: String,
    pub configuration_version: String,
    pub active_profile: Option<String>,
    pub degraded: bool,
}

/// Lifecycle stage a `System` handle is in. Mirror of
/// `wasmos:bootstrap/types.system-state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemState {
    Bootstrapping,
    Ready,
    Degraded,
    Failed,
    ShuttingDown,
    Stopped,
}

/// Failure taxonomy for `init()`. Mirror of
/// `wasmos:bootstrap/types.init-error` variant arms.
#[derive(Debug)]
pub enum InitError {
    RuntimeUnavailable(String),
    BootstrapFeatureDetectionFailed(String),
    WasmcmBootstrapFailed(String),
    ConfigurationProviderNotFound,
    ConfigurationLoadFailed(String),
    ConfigurationInvalid(String),
    ServiceGraphResolutionFailed(String),
    ServiceInitializationFailed(String),
    PolicyDenied(String),
    InternalError(String),
}

impl std::fmt::Display for InitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RuntimeUnavailable(s) => write!(f, "runtime unavailable: {s}"),
            Self::BootstrapFeatureDetectionFailed(s) => {
                write!(f, "bootstrap feature detection failed: {s}")
            }
            Self::WasmcmBootstrapFailed(s) => write!(f, "wasmcm bootstrap failed: {s}"),
            Self::ConfigurationProviderNotFound => {
                write!(f, "configuration provider not found")
            }
            Self::ConfigurationLoadFailed(s) => {
                write!(f, "configuration load failed: {s}")
            }
            Self::ConfigurationInvalid(s) => write!(f, "configuration invalid: {s}"),
            Self::ServiceGraphResolutionFailed(s) => {
                write!(f, "service graph resolution failed: {s}")
            }
            Self::ServiceInitializationFailed(s) => {
                write!(f, "service initialization failed: {s}")
            }
            Self::PolicyDenied(s) => write!(f, "policy denied: {s}"),
            Self::InternalError(s) => write!(f, "internal error: {s}"),
        }
    }
}

impl std::error::Error for InitError {}

impl From<SqlError> for InitError {
    fn from(e: SqlError) -> Self {
        InitError::ServiceInitializationFailed(format!("sql service: {e}"))
    }
}

/// Live WasmOS instance handle. Owns the SqlService, projection
/// providers, and boot-record snapshot for the lifetime of the
/// system. Drop unwinds every service in reverse dependency order
/// (slice 5 has one service — the SqlService — so drop is trivial).
///
/// Slice 5 exposes the WIT-shaped accessors (`id`, `state`,
/// `description`) plus a native `sql()` view. Wiring the full
/// wasmos:bootstrap/types.system resource shape through wasmtime
/// bindgen lands when the bootstrap world gets a real WIT export
/// implementation in a later slice.
pub struct System {
    id: String,
    boot_id: String,
    state: SystemState,
    description: SystemDescription,
    sql: SqlService,
    /// Full discovery record — which candidates the walk tried,
    /// what happened to each, which one was selected. Useful for
    /// diagnostics + eventual `wasmos.configuration.sources` /
    /// `wasmos.configuration.attempts` projections.
    discovery: Vec<DiscoveryAttempt>,
    // Registered providers held for referential stability — dropping
    // the System drops them too, so any SqlService references stay
    // valid until the whole handle goes away.
    #[allow(dead_code)]
    providers: Vec<Arc<dyn ProjectionProvider>>,
    /// ADR-0011 Slice-S5 — the capability authority wired at boot.
    /// Held as an `Arc` here so downstream subsystems that reach
    /// through [`System::authority`] observe the same handle the
    /// SqlService's `procedure_providers` / `providers` vectors
    /// hold. Present-but-permissive at S5 (the CALL surface + the
    /// SELECT surface are both live; the central check flip lands
    /// with S7).
    authority: Arc<CapabilityAuthority>,
    /// ADR-0010 Slice-C — the component manager wired at boot as a
    /// [`ProcedureProvider`](wasmos_sql_types::procedures::ProcedureProvider)
    /// (CALL surface: `wasmos.components.*`). Held here so downstream
    /// subsystems reaching through [`System::components`] observe the
    /// same handle the SqlService's `procedure_providers` vector
    /// holds. No projection provider at this slice — CM projections
    /// (`wasmos.components.*` SELECT views) land in a separate slot.
    component_manager: Arc<ComponentManager<HostState>>,
    /// ADR-0013 Slice-S1/S2 — the scheduler engine wired at boot as
    /// a [`ProcedureProvider`](wasmos_sql_types::procedures::ProcedureProvider)
    /// (CALL surface: `wasmos.scheduler.*`). Constructed with an
    /// in-memory [`SchedulerInMemoryStore`] and an internal-error
    /// [`BootDispatcher`] stub — the real dispatcher requires a
    /// SqlService self-reference and lands in a follow-on slice.
    /// Cloned engine handle is what the CALL surface reads; the same
    /// `Arc` the SqlService's provider vector holds.
    scheduler: Arc<SchedulerEngine>,
    /// ADR-0015 Chronos wired at boot via `install_all_late_dispatcher`.
    /// Holds the running [`wasmos_chronos::ChronosDriver`] (drops =
    /// driver task exits via the mpsc-sender-drop signal), the
    /// shared cancellation registry (accessible for admin CLIs
    /// through [`System::chronos_cancellation`]), and the late-swap
    /// procedure-dispatcher slot that the SqlService dispatcher
    /// gets patched into after `build_service_graph`. Chronos runs
    /// with an in-memory store today — SqliteStore + config-driven
    /// storage path is a follow-up.
    chronos: ChronosHandles,
    /// ADR-0016 Phase 3 — per-consumer audit sinks the runtime
    /// vends to each subsystem that emits records. Both scopes
    /// share the same underlying `Arc<dyn AuditSink>` (the
    /// process-wide base sink from
    /// [`crate::audit_boot::build_audit_wiring`]) with the
    /// consumer's component-id baked into a
    /// [`wasmos_audit::ScopedAuditSink`] so a downstream
    /// `record(...)` call stamps the runtime-attested `producer`
    /// identity onto every event. Phases 4 + 5 consume these
    /// through [`System::chronos_audit_sink`] +
    /// [`System::authority_audit_sink`] respectively.
    chronos_audit_sink: Arc<dyn AuditSink>,
    /// Scoped audit sink for capability-authority — see
    /// `chronos_audit_sink` docstring.
    authority_audit_sink: Arc<dyn AuditSink>,
    /// ADR-0018 §Rollout follow-up — the audit tenant selected at
    /// boot. Captured on `System` so an embedder wiring
    /// [`crate::HostState::with_audit_tenant`] can read it from a
    /// single source (`system.audit_tenant()`) instead of re-plumbing
    /// [`crate::audit_boot::AuditWiring::tenant`] through the
    /// call-site alongside the scoped audit sinks. Same tenant every
    /// scoped sink here was constructed against, so a `stream_id`
    /// derived from this value matches what the sinks stamp.
    audit_tenant: String,
    /// Task #21 — shared runtime provider registry. Downstream
    /// consumers of the F5 platform-crate discovery path
    /// (wasmos-daemon's `discover_platform_providers`) and the
    /// Nanos TPM probe (wasmos-node's `probe_tpm`) push their
    /// discovered [`wasmos_capability::Provider`] rows into this
    /// registry via [`System::register_providers`]; the
    /// [`crate::providers_projection::DiscoveredProvidersProjection`]
    /// registered on the SqlService at boot vends the same handle
    /// so `SELECT * FROM "wasmos.providers.discovered"` reflects
    /// every registered row. Wrapped in `Arc<Mutex<...>>` so both
    /// the SQL scan path and the mutator hold the same handle
    /// (matches the shape the SqlService's own procedure /
    /// projection registries use for cross-boundary mutability).
    provider_registry: Arc<Mutex<ProviderRegistry>>,
}

impl System {
    /// System id assigned during Phase 0. Stable for the lifetime
    /// of this handle.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Per-boot id — distinct from `system_id` when a system
    /// restarts (same identity, new boot).
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Current lifecycle stage. Slice 5 goes straight to `Ready`
    /// on success — no in-flight `Bootstrapping` transition
    /// observable from the returned handle. `Degraded` /
    /// `ShuttingDown` / `Stopped` land when the config-provider
    /// discovery walk + graceful-shutdown path grow up.
    pub fn state(&self) -> SystemState {
        self.state
    }

    /// Immutable snapshot of the boot-record fields useful to a
    /// caller without SQL access.
    pub fn description(&self) -> &SystemDescription {
        &self.description
    }

    /// Native accessor to the SqlService — run SELECT / CALL through
    /// here. Not part of the WIT `system` resource; when the
    /// wasmos:sql/session interface grows a live connection factory
    /// off `system`, this bridges to it.
    pub fn sql(&self) -> &SqlService {
        &self.sql
    }

    /// Mutable access to the SqlService, primarily for test paths
    /// that need to vary the caller principal (via
    /// [`SqlService::set_principal`](crate::sql::SqlService::set_principal))
    /// or register additional providers beyond what bootstrap wires.
    /// Production code should not need this — bootstrap handles the
    /// full provider set.
    pub fn sql_mut(&mut self) -> &mut SqlService {
        &mut self.sql
    }

    /// Full record of the configuration-provider discovery walk —
    /// which candidates were tried, what each returned, which one
    /// won. Useful for diagnostics; slice 7+ surfaces this via a
    /// `wasmos.configuration.attempts` projection so operators can
    /// query the walk after the fact.
    pub fn discovery(&self) -> &[DiscoveryAttempt] {
        &self.discovery
    }

    /// Handle to the boot-wired capability authority. Downstream
    /// subsystems that need a direct `check()` call outside the SQL
    /// surface (matching the "component can't reach back through
    /// `procedure-provider` alone" gap ADR-0011 §Consequences
    /// names) resolve the authority through this accessor. Same
    /// `Arc` the SqlService's procedure + projection provider
    /// vectors hold — reads observe the same grant state the CALL
    /// / SELECT surfaces observe. Present-but-permissive at S5;
    /// S7 flips the central check.
    pub fn authority(&self) -> &Arc<CapabilityAuthority> {
        &self.authority
    }

    /// Handle to the boot-wired [`ComponentManager`]. ADR-0010
    /// Slice-C wired the manager as a
    /// [`ProcedureProvider`](wasmos_sql_types::procedures::ProcedureProvider)
    /// on the SqlService; this accessor exposes the same `Arc`
    /// so callers who need to reach the manager outside the SQL
    /// surface (native embedders driving `load` / `instantiate`
    /// directly) observe the same in-memory registry the CALL
    /// surface mutates.
    pub fn components(&self) -> &Arc<ComponentManager<HostState>> {
        &self.component_manager
    }

    /// Handle to the boot-wired [`SchedulerEngine`]. ADR-0013
    /// Slice-S1/S2 wired the scheduler as a
    /// [`ProcedureProvider`](wasmos_sql_types::procedures::ProcedureProvider)
    /// on the SqlService; this accessor exposes the same `Arc`
    /// so callers who need direct access to the engine (native
    /// embedders driving `trigger_now` or reading the store
    /// without a SQL round-trip) observe the same store the CALL
    /// surface mutates. The engine wired at boot is metadata-only
    /// (no driver task, an internal-error dispatcher stub) until a
    /// follow-on slice closes the SqlService self-reference and
    /// swaps in [`SchedulerEngine::spawn`].
    /// Handle to the boot-wired Chronos cancellation registry. Admin
    /// CLIs and other reach-back consumers use it to signal a
    /// cooperative cancel against a running execution — same
    /// registry the SqlService's `wasmos.chronos.cancel-execution`
    /// procedure writes into and the dispatcher polls.
    pub fn chronos_cancellation(&self) -> &std::sync::Arc<wasmos_chronos::cancel::ChronosCancellationRegistry> {
        &self.chronos.cancellation
    }

    pub fn scheduler(&self) -> &Arc<SchedulerEngine> {
        &self.scheduler
    }

    /// ADR-0016 Phase 3 — per-consumer audit sink handed to
    /// Chronos. Backed by the process-wide base sink
    /// [`crate::audit_boot::build_audit_wiring`] constructed
    /// (today always [`wasmos_audit::NullAuditSink`] until Phase
    /// 2b's `SecureLogSink` lands), wrapped in a
    /// [`wasmos_audit::ScopedAuditSink`] pre-filled with the
    /// [`crate::audit_boot::CHRONOS_COMPONENT_ID`] producer
    /// identity so every emitted event carries the runtime-
    /// attested `producer` field ADR-0016 §Runtime-attested
    /// context reserves for the runtime to stamp.
    ///
    /// Chronos consumption of this handle lands in Phase 4 (a
    /// parallel branch); this accessor stabilizes the handoff
    /// shape ahead of that landing.
    pub fn chronos_audit_sink(&self) -> Arc<dyn AuditSink> {
        Arc::clone(&self.chronos_audit_sink)
    }

    /// ADR-0016 Phase 3 — per-consumer audit sink handed to
    /// capability-authority. Same shape as
    /// [`System::chronos_audit_sink`] with the
    /// [`crate::audit_boot::CAPABILITY_AUTHORITY_COMPONENT_ID`]
    /// producer identity. Capability-authority consumption lands
    /// in Phase 5.
    pub fn authority_audit_sink(&self) -> Arc<dyn AuditSink> {
        Arc::clone(&self.authority_audit_sink)
    }

    /// ADR-0018 §Rollout follow-up — the audit tenant selected at
    /// boot. Embedders wiring [`crate::HostState::with_audit_tenant`]
    /// read it from here rather than re-invoking
    /// [`crate::audit_boot::build_audit_wiring`] just to reach the
    /// tenant string; same value the scoped audit sinks on this
    /// `System` were constructed against, so a `stream_id` derived
    /// from this tenant lines up with what the sinks stamp on every
    /// event.
    pub fn audit_tenant(&self) -> &str {
        &self.audit_tenant
    }

    /// Task #21 — shared runtime provider registry. Platform-crate
    /// discovery consumers (wasmos-daemon's F5 path, wasmos-node's
    /// TPM path) register discovered rows here after their env-probe
    /// returns. Queryable at runtime via the
    /// `wasmos.providers.discovered` SQL projection.
    ///
    /// The returned `Arc<Mutex<...>>` is the same handle
    /// [`crate::providers_projection::DiscoveredProvidersProjection`]
    /// scans through, so a mutation via
    /// [`Self::register_providers`] (or an out-of-band lock on the
    /// returned handle) is observable via
    /// `SELECT * FROM "wasmos.providers.discovered"` on the next
    /// [`crate::sql::SqlService::refresh`] pass (invocable via
    /// `CALL wasmos.system.refresh()`).
    #[must_use]
    pub fn provider_registry(&self) -> Arc<Mutex<ProviderRegistry>> {
        Arc::clone(&self.provider_registry)
    }

    /// Register a batch of [`Provider`] rows into the shared runtime
    /// catalogue. Returns the number of rows added.
    ///
    /// NB: the underlying [`ProviderRegistry`] has no dedup —
    /// calling `register_providers` with the same rows twice
    /// produces two entries per capability. Callers that need
    /// idempotency across repeated boot probes or test loops should
    /// hold their own state (or vend a fresh registry via a future
    /// `clear()` seam) rather than expecting merge semantics from
    /// this call.
    pub fn register_providers(&self, rows: Vec<Provider>) -> usize {
        let mut reg = self
            .provider_registry
            .lock()
            .expect("provider registry mutex poisoned");
        let n = rows.len();
        for row in rows {
            reg.register(row);
        }
        n
    }
}

/// Stub [`ProcedureDispatcher`] wired into the boot-time
/// [`SchedulerEngine`]. Every dispatch returns
/// [`ProcedureError::Internal`] because the real dispatcher needs a
/// SqlService self-reference the boot path cannot hand out until the
/// SqlService is already constructed — a chicken-and-egg the
/// scheduler's re-entrant-dispatch slice will resolve by threading a
/// `Weak<SqlService>` (or equivalent) into the engine. Until then
/// the scheduler's timer-driven + `trigger-now` paths through this
/// stub trip Internal, matching the "engine not spawned" behaviour
/// of a metadata-only engine — a permissive, non-firing wiring
/// while the boot surface stabilizes.
#[derive(Debug, Default)]
struct BootDispatcher;

impl ProcedureDispatcher for BootDispatcher {
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        _arguments: &[ProcValue],
        _context: &ProcInvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        Err(ProcedureError::Internal(format!(
            "bootstrap scheduler dispatcher stub: {schema}.{procedure} unreachable \
             until SqlService self-reference lands"
        )))
    }
}

// ---------------------------------------------------------------------
// Configuration discovery — spec §7 walk.
// ---------------------------------------------------------------------

/// One candidate slot in the discovery walk. Order matters — the
/// bootstrap tries them in `enumerate()` order and takes the first
/// that produces a valid configuration.
///
/// Slice 6 covers 2 of the 5 spec §7 slots (env-hinted component
/// path + in-code default). Future slots (embedded artefact via
/// `wasmos:bootstrap-host/artifact-source`, persisted machine
/// definition, host-bound registry) grow into `enumerate()`
/// without shape change.
#[derive(Debug, Clone)]
pub enum ConfigurationCandidate {
    /// Path pointed to by `WASMOS_CONFIG_PROVIDER_PATH`.
    /// Loaded via `configuration::resolve_configuration_from_
    /// component_bytes`, so the file must be a componentized wasm
    /// exporting `wasmos:configuration/provider@1.0.0`.
    EnvPath(PathBuf),
    /// In-code default — matches slice 5's hardcoded shape. Used
    /// when no earlier candidate produced a configuration. Always
    /// succeeds unless SqlService construction itself fails.
    HardcodedDefault,
}

/// Recorded outcome for one candidate attempt. Multiple attempts
/// accumulate into [`DiscoveryOutcome::attempts`].
#[derive(Debug, Clone)]
pub struct DiscoveryAttempt {
    /// Human-readable identifier for the candidate slot. Stable
    /// across runs so log aggregation groups meaningfully.
    pub candidate: String,
    /// True iff the candidate produced a usable configuration; the
    /// walk stops at the first `outcome = Selected`.
    pub outcome: DiscoveryAttemptOutcome,
}

#[derive(Debug, Clone)]
pub enum DiscoveryAttemptOutcome {
    /// The candidate wasn't present (env var unset, file missing,
    /// embedded artefact absent). Walk falls through.
    Skipped(String),
    /// The candidate was invoked but failed. Fatal for THIS
    /// candidate; walk falls through per §7. The message is
    /// diagnostic-only — callers act on the presence of the
    /// attempt, not the string content.
    Failed(String),
    /// The candidate produced the configuration used for the boot.
    /// Terminal — no further candidates are tried.
    Selected,
}

/// Result of the discovery walk. Either produced a configuration
/// (with a record of which candidate won + what earlier ones did)
/// or exhausted every slot and entered recovery mode.
pub struct DiscoveryOutcome {
    pub attempts: Vec<DiscoveryAttempt>,
    pub selected: Option<SystemConfiguration>,
}

impl ConfigurationCandidate {
    /// Enumerate slots in walk order. Slice 6 exposes 2; new slots
    /// insert at the appropriate priority.
    pub fn enumerate() -> Vec<Self> {
        let mut out = Vec::new();
        if let Ok(path) = std::env::var(CONFIG_PROVIDER_ENV_VAR) {
            out.push(ConfigurationCandidate::EnvPath(PathBuf::from(path)));
        }
        out.push(ConfigurationCandidate::HardcodedDefault);
        out
    }

    /// Short stable identifier for boot-record + logging.
    pub fn label(&self) -> &'static str {
        match self {
            ConfigurationCandidate::EnvPath(_) => "env-path",
            ConfigurationCandidate::HardcodedDefault => "hardcoded-default",
        }
    }
}

/// Load the componentized configuration-provider at `path` and
/// invoke it with a boot context. Wraps
/// [`resolve_configuration_from_component_bytes`] with the file-
/// read + engine construction.
async fn load_env_path_provider(
    path: &PathBuf,
    ctx: &BootContext,
) -> Result<SystemConfiguration, DiscoveryAttemptOutcome> {
    if !path.exists() {
        return Err(DiscoveryAttemptOutcome::Skipped(format!(
            "path does not exist: {}",
            path.display()
        )));
    }
    let bytes = std::fs::read(path).map_err(|e| {
        DiscoveryAttemptOutcome::Failed(format!("read {}: {e}", path.display()))
    })?;
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).map_err(|e| {
        DiscoveryAttemptOutcome::Failed(format!("engine construction: {e}"))
    })?;
    match resolve_configuration_from_component_bytes(&engine, &bytes, ctx).await {
        Ok(cfg) => Ok(cfg),
        // `NotFound` from a provider is the "I don't have anything
        // for this context" signal — treat as a skip so the walk
        // moves on. Every other error class is fatal for this slot.
        Err(ConfigurationError::NotFound) => Err(DiscoveryAttemptOutcome::Skipped(
            "provider returned not-found".into(),
        )),
        Err(e) => Err(DiscoveryAttemptOutcome::Failed(e.to_string())),
    }
}

/// Build the slice-5/slice-6 hardcoded default. Materialized as a
/// `SystemConfiguration` so the discovery walk treats it uniformly
/// with a provider-returned one. Only fails if the platform can't
/// read the current time (essentially never).
fn build_hardcoded_default(system_id: &str) -> SystemConfiguration {
    SystemConfiguration {
        configuration_id: "embedded-default".into(),
        version: "1.0.0".into(),
        digest: "sha256:embedded-provider-slice2-stub".into(),
        body_content_type: "application/json".into(),
        body: format!(
            r#"{{"metadata":{{"profile":"default","system_id":"{system_id}"}}}}"#
        )
        .into_bytes(),
        provenance: vec![crate::configuration::ProvenanceRecord {
            source_id: "hardcoded-default".into(),
            source_type: "in-code".into(),
            source_reference: "src/bootstrap.rs::build_hardcoded_default".into(),
            source_digest: "sha256:embedded-provider-slice2-stub".into(),
            priority: 0,
            signer: None,
        }],
    }
}

/// Walk the enumerated candidates in order, recording each attempt,
/// stopping at the first that produces a valid configuration.
///
/// Never fails at the type level — a fully-exhausted walk returns
/// `DiscoveryOutcome { selected: None, attempts: [...] }` and the
/// caller (`init()`) transitions to recovery mode.
pub async fn discover_configuration(ctx: &BootContext) -> DiscoveryOutcome {
    let mut attempts = Vec::new();
    for candidate in ConfigurationCandidate::enumerate() {
        let label = candidate.label().to_string();
        match candidate {
            ConfigurationCandidate::EnvPath(path) => {
                match load_env_path_provider(&path, ctx).await {
                    Ok(cfg) => {
                        attempts.push(DiscoveryAttempt {
                            candidate: label,
                            outcome: DiscoveryAttemptOutcome::Selected,
                        });
                        return DiscoveryOutcome {
                            attempts,
                            selected: Some(cfg),
                        };
                    }
                    Err(outcome) => {
                        attempts.push(DiscoveryAttempt {
                            candidate: label,
                            outcome,
                        });
                    }
                }
            }
            ConfigurationCandidate::HardcodedDefault => {
                let cfg = build_hardcoded_default(&ctx.system_id);
                attempts.push(DiscoveryAttempt {
                    candidate: label,
                    outcome: DiscoveryAttemptOutcome::Selected,
                });
                return DiscoveryOutcome {
                    attempts,
                    selected: Some(cfg),
                };
            }
        }
    }
    DiscoveryOutcome {
        attempts,
        selected: None,
    }
}

// ---------------------------------------------------------------------
// init() / init_with() — the top-level entry points.
// ---------------------------------------------------------------------

/// ADR-0027 §Decision — configuration for [`init_with`]. Empty by
/// default so [`init`]'s zero-arg contract (spec §2-3) is preserved:
/// `init()` is `init_with(BootstrapOptions::default()).await` and
/// runs the same code path as before this ADR landed.
///
/// `#[non_exhaustive]` so future bootstrap knobs (a `LaneDispatcher`
/// override, an audit-sink override) land as additive fields without
/// a source-breaking change. Construct with [`Self::default`] and
/// mutate the fields you care about, or use the chain-style helpers.
#[non_exhaustive]
#[derive(Default, Clone)]
pub struct BootstrapOptions {
    /// Custom `LinkerBuilder<HostState>` the bootstrap uses in place
    /// of [`crate::component_manager_boot::RuntimeLinkerBuilder`].
    /// `None` = use the default. See ADR-0027 §Decision (a) for the
    /// rationale on why the hook is `Arc<dyn LinkerBuilder<HostState>>`
    /// rather than generic over `S`.
    pub linker_builder: Option<Arc<dyn LinkerBuilder<HostState>>>,
}

impl BootstrapOptions {
    /// Attach a custom linker builder. Chain-style helper for the
    /// common case; the field itself is `pub` for callers who prefer
    /// struct-literal syntax.
    #[must_use]
    pub fn with_linker_builder(
        mut self,
        builder: Arc<dyn LinkerBuilder<HostState>>,
    ) -> Self {
        self.linker_builder = Some(builder);
        self
    }
}

/// Bring up a WasmOS instance. Zero arguments by design (spec §2-3);
/// every configuration knob is resolved behind this boundary.
///
/// Slice 5 boot sequence:
///
/// 1. Generate `system_id` + `boot_id`.
/// 2. Snapshot `started_at`.
/// 3. Build the hardcoded default `SystemConfiguration`. (Slice 6
///    will do the Phase-4 provider-discovery walk + provider
///    invocation here.)
/// 4. Construct `SystemProjections` from the boot fields.
/// 5. Construct `SqlService`, register the projections, refresh
///    materialization.
/// 6. Snapshot `ready_at`.
/// 7. Publish `SystemDescription`.
/// 8. Return `System`.
///
/// `async` for shape symmetry with the real bootstrap that will
/// call configuration-provider components (which are async imports).
/// Slice 5's implementation is synchronous internally.
pub async fn init() -> Result<System, InitError> {
    init_with(BootstrapOptions::default()).await
}

/// ADR-0027 §Decision — options-carrying entry. `init()` is a
/// zero-arg shim over this fn; the two share every step of the
/// boot sequence documented on [`init`]. The one place a
/// caller-supplied `LinkerBuilder<HostState>` enters the boot — it
/// reaches [`crate::component_manager_boot::RuntimeLinkerBuilder`]'s
/// slot on the CM's `new_with_linker_lane_and_audit` call.
pub async fn init_with(options: BootstrapOptions) -> Result<System, InitError> {
    let BootstrapOptions { linker_builder } = options;
    // Phase 0: bootstrap context — id assignment. Emit phase-0
    // event so the boot-events log shows the sequence starting.
    let system_id = fresh_id("sys");
    let boot_id = fresh_id("boot");
    let started_at_ns = now_ns();
    let mut seq: u32 = 0;
    let mut events: Vec<BootEventRecord> = Vec::new();
    events.push(make_boot_event(
        &mut seq,
        "phase-0",
        "info",
        "boot.context.assigned",
        format!("system_id={system_id} boot_id={boot_id}"),
    ));

    // Phase 4: configuration-provider discovery walk. Each candidate
    // is tried in the spec §7 order; the walk stops at the first
    // that produces a usable configuration.
    let boot_ctx = BootContext {
        system_id: system_id.clone(),
        environment_hints: Vec::new(),
    };
    let discovery = discover_configuration(&boot_ctx).await;

    // Recovery mode: every candidate exhausted. Return a Failed
    // System so callers see diagnostics rather than a silent boot
    // of the hardcoded default. In practice this only fires when
    // the env-path candidate errors AND a future slot's failure
    // path prevents the hardcoded-default fallback — the current
    // walk always terminates on HardcodedDefault. Kept for the
    // architectural guarantee.
    let cfg = match discovery.selected {
        Some(c) => c,
        None => {
            events.push(make_boot_event(
                &mut seq,
                "phase-4",
                "error",
                "config.discovery.exhausted",
                format!(
                    "all {} candidates failed; entering recovery",
                    discovery.attempts.len()
                ),
            ));
            return Ok(recovery_system(
                system_id,
                boot_id,
                discovery.attempts,
                events,
                started_at_ns,
                linker_builder,
            ));
        }
    };

    let selected_candidate = discovery
        .attempts
        .last()
        .map(|a| a.candidate.clone())
        .unwrap_or_else(|| "unknown".into());
    events.push(make_boot_event(
        &mut seq,
        "phase-4",
        "info",
        "config.discovery.selected",
        format!(
            "candidate={selected_candidate} configuration_id={} version={}",
            cfg.configuration_id, cfg.version
        ),
    ));

    // Slice 9c-2b — walk both discovery slots for WASM-authored
    // DuckDB extensions:
    //
    //   1. Configuration-provider slot — the `sql_extensions[]`
    //      array parsed out of the selected configuration's JSON
    //      body via `parse_sql_extensions_from_body`. Each entry
    //      carries `{name, path, config_map}` so the ExtensionConfig
    //      flows real values into `SqlHostServices::get_*`.
    //   2. Env-var operator override — `WASMOS_SQL_EXTENSIONS_PATH`
    //      (colon/semicolon list of `.wasm` paths). Extensions from
    //      this slot land with an empty config map — the env-var
    //      shape can't express key/values.
    //
    // Failed entries (missing / non-file) land as `Failed` outcomes
    // so the boot record surfaces them; successful entries flow into
    // `build_service_graph` for install-once semantics.
    let provider_specs =
        parse_sql_extensions_from_body(&cfg.body, &cfg.body_content_type);
    let discovered_exts = discover_sql_extensions(&boot_ctx, &provider_specs);
    let (loaded_exts, failed_exts): (Vec<_>, Vec<_>) = discovered_exts
        .into_iter()
        .partition(|d| d.is_loaded());
    let ext_paths: Vec<String> = loaded_exts
        .iter()
        .map(|d| d.path().display().to_string())
        .collect();
    // Total configured keys across every loaded extension. Feeds the
    // Stage 9c-2b `config_keys=N` payload so operators can spot a
    // silent config-provider drop (loaded=1 config_keys=0 when the
    // spec declared keys is a red flag).
    let total_config_keys: usize = loaded_exts
        .iter()
        .map(|d| match d {
            DiscoveredExtension::Loaded(inst) => inst.config().key_count(),
            DiscoveredExtension::Failed { .. } => 0,
        })
        .sum();
    events.push(make_boot_event(
        &mut seq,
        "phase-6a",
        "info",
        "sql.extensions.discovered",
        format!(
            "loaded={} failed={} config_keys={} paths=[{}]",
            loaded_exts.len(),
            failed_exts.len(),
            total_config_keys,
            ext_paths.join(", "),
        ),
    ));
    for failed in &failed_exts {
        if let DiscoveredExtension::Failed { path, reason } = failed {
            events.push(make_boot_event(
                &mut seq,
                "phase-6a",
                "warn",
                "sql.extensions.discovery_failed",
                format!("path={} reason={reason}", path.display()),
            ));
        }
    }
    let extension_instances: Vec<ExtensionInstance> = loaded_exts
        .into_iter()
        .filter_map(|d| match d {
            DiscoveredExtension::Loaded(inst) => Some(inst),
            DiscoveredExtension::Failed { .. } => None,
        })
        .collect();

    let active_profile = extract_active_profile(&cfg);
    let attempts_records = attempts_to_records(&discovery.attempts);
    let source_records = provenance_to_records(&cfg.provenance);

    // ADR-0011 Slice-S5 — resolve genesis-policy source (see the
    // `capability_authority_boot` module doc for the two-source
    // preference order + fallback rules), then construct the
    // authority behind an in-memory `SqliteGrantStore`. The store
    // is deliberately in-memory at S5 — the S5 posture is
    // present-but-permissive, so losing grants on restart is
    // harmless. A file-backed store is a separate slice that owns
    // the durable-store path decisions (see module doc). Emit the
    // wiring boot event BEFORE `build_service_graph` so it lands
    // in the boot_events projection alongside the other phase-*
    // events.
    // ADR-0016 companion (denial metrics) — construct the shared
    // in-memory counter BEFORE the authority / component-manager /
    // Chronos wiring so all three consumers bump into the same
    // aggregate. `Arc<InMemoryDenialCounter>` upcasts to both
    // `Arc<dyn DenialCounter>` (for consumers) and
    // `Arc<dyn DenialSnapshotProvider>` (for the `DenialsProjection`
    // adapter registered below).
    let denial_counter: Arc<InMemoryDenialCounter> =
        Arc::new(InMemoryDenialCounter::new());

    // ADR-0016 Phase 3 (G4a re-order) — resolve the audit wiring
    // BEFORE constructing the authority / component-manager /
    // SqlService so each can be handed its per-consumer scoped sink
    // at construction time instead of defaulting to
    // `NullAuditSink` with a boot-time WARN. `build_audit_wiring`
    // depends only on the selected [`SystemConfiguration`] body
    // (see [`crate::audit_boot`]) — no downstream construct feeds
    // back in — so the ordering swap is safe. The tenant string
    // resolved here also drives the denial-metrics wiring, keeping
    // audit + metrics rows for the same denial correlated on one
    // tenant identity.
    let audit_wiring: AuditWiring = build_audit_wiring(&cfg);
    let chronos_audit_sink =
        scoped_audit_sink(&audit_wiring, CHRONOS_COMPONENT_ID);
    let authority_audit_sink =
        scoped_audit_sink(&audit_wiring, CAPABILITY_AUTHORITY_COMPONENT_ID);
    // ADR-0016 Phase 5 — SqlService's own scoped sink for the
    // central-check deny emission in `execute_call`.
    let sql_audit_sink =
        scoped_audit_sink(&audit_wiring, SQL_SERVICE_COMPONENT_ID);
    // ADR-0016 Phase 4 — component-manager's own scoped sink for
    // load/unload lifecycle emission (`wasmos.components.component.{load,remove}`).
    let component_manager_audit_sink =
        scoped_audit_sink(&audit_wiring, COMPONENT_MANAGER_COMPONENT_ID);
    let metrics_tenant = audit_wiring.tenant.clone();

    let genesis = load_genesis_policy(&cfg);
    let genesis_count = genesis_grant_count(&genesis);
    let authority = open_authority_with_metrics_and_audit(
        genesis,
        Some((
            Arc::clone(&denial_counter) as Arc<dyn DenialCounter>,
            metrics_tenant.clone(),
        )),
        Some(Arc::clone(&authority_audit_sink)),
    )?;
    // Resolve the S7 enforcement flag ahead of the wiring event so
    // its payload records the boot-observed posture (rather than the
    // stale "enforce=false" the S5 slice hardcoded). Env var vs
    // config-body precedence lives in `load_enforce_flag`; the
    // enforce=true case also emits its own `enforce_flipped` event
    // below so operators see the flip as a distinct log record.
    let enforce_capabilities = load_enforce_flag(&cfg);
    events.push(make_boot_event(
        &mut seq,
        "phase-6b",
        "info",
        "system.capability_authority.wired",
        format!(
            "genesis_grants={genesis_count} enforce={enforce_capabilities} store=in-memory"
        ),
    ));
    if enforce_capabilities {
        // Emit the flip event only when enforce=true — a fresh boot
        // with the default (permissive) posture keeps the boot_events
        // count stable so downstream tests don't have to gate on the
        // config-provider shape. The event name mirrors the sibling
        // `authority.wired` payload so a `WHERE event_code LIKE
        // 'system.capability_authority.%'` operator query surfaces
        // both the wiring and the flip in one scan.
        events.push(make_boot_event(
            &mut seq,
            "phase-6b",
            "info",
            "system.capability_authority.enforce_flipped",
            "enforce=true source=configuration_or_env".to_string(),
        ));
    }

    // ADR-0010 Slice-C — construct the component manager. `Config`
    // is the empty Slice-B placeholder; a real config-derived shape
    // (default lane preference, size caps, principal source) lands
    // when the manager's config surface grows. Any construction
    // failure funnels through `InitError::ServiceInitializationFailed`
    // via the `From<EngineInitError>` we implement below so the boot
    // record surfaces the failure in the same shape as the
    // capability-authority error path.
    // ADR-0026 §Rollout F.4c — build the authority-backed router
    // and hand it to the CM builder so any policy-json `caps` list
    // reaches CapabilityAuthority::check via the WasmCm arm. Cheap
    // (Arc-wraps the shared authority handle) and no runtime cost
    // on the caps-empty backward-compat path.
    // ADR-0026 §Rollout F.7 — dispatcher takes the concrete Arc so
    // it can call set_principal per invocation. Trait-object shape
    // stays available via WasmosCapabilityRouter::shared for other
    // consumers (e.g. CoreEngineView::capability_router).
    let capability_router = WasmosCapabilityRouter::arc(Arc::clone(&authority));
    let component_manager = build_component_manager_with_metrics_and_audit_and_wasmcm(
        Some((
            Arc::clone(&denial_counter) as Arc<dyn DenialCounter>,
            metrics_tenant.clone(),
        )),
        Some(Arc::clone(&component_manager_audit_sink)),
        None,
        Some(capability_router),
        linker_builder.clone(),
    )?;
    events.push(make_boot_event(
        &mut seq,
        "phase-6c",
        "info",
        "system.component_manager.wired",
        "engine=wasmtime registry=in-memory".to_string(),
    ));

    // ADR-0013 Slice-S1/S2 — spawn the scheduler engine's driver on
    // the current tokio runtime, initialized with the internal-error
    // `BootDispatcher` stub. The real dispatcher requires a
    // SqlService self-reference that does not exist yet in `init()`
    // (the SqlService is built two steps down in
    // `build_service_graph`); after the graph is up we swap the
    // stub for a `SqlServiceDispatcher` backed by a
    // [`std::sync::Weak<SqlService>`] via
    // [`SchedulerEngine::set_dispatcher`], so the SqlService →
    // scheduler-provider → engine → dispatcher path does not form a
    // strong cycle. Spawning early lets the sync-side
    // `SchedulerEngine::trigger_now` bridge stay live in the same
    // Arc the SqlService's provider vector holds — no post-boot
    // reach-in required.
    let scheduler = spawn_scheduler(tokio::runtime::Handle::current());
    events.push(make_boot_event(
        &mut seq,
        "phase-6d",
        "info",
        "system.scheduler.wired",
        "store=in-memory driver=spawned dispatcher=stub".to_string(),
    ));

    // ADR-0015 — construct Chronos and let it start its async
    // driver BEFORE build_service_graph so it goes into the graph
    // in one pass. Store selection: `chronos.storage_path` on the
    // configuration-provider body picks a file-backed
    // [`ChronosSqliteStore`]; absent OR SqliteStore::open failing
    // falls back to the in-memory store with a warning log. Matches
    // the "degrade rather than fail hard" posture the authority
    // takes when its own genesis/enforce parse fails. Projection
    // authority: the same Arc the SqlService's central check uses,
    // so row-level filter on `wasmos.chronos.jobs` etc. works the
    // moment the enforce flag flips. Dispatcher: BootStubDispatcher
    // — swapped below after `build_service_graph` produces the
    // SqlService.
    let (chronos_store, chronos_store_kind): (Arc<dyn ChronosStoreTrait>, String) =
        match load_chronos_storage_path(&cfg) {
            Some(path) => match ChronosSqliteStore::open(&path) {
                Ok(store) => (Arc::new(store), format!("sqlite:{path}")),
                Err(e) => {
                    log::warn!(
                        "chronos: SqliteStore::open({path}) failed: {e}; \
                         falling back to in-memory store"
                    );
                    (Arc::new(ChronosInMemoryStore::new()), "in-memory".to_string())
                }
            },
            None => (Arc::new(ChronosInMemoryStore::new()), "in-memory".to_string()),
        };
    let chronos_clock: Arc<dyn wasmos_time::Clock> = Arc::new(wasmos_time::SystemClock);
    let chronos = install_all_late_dispatcher(
        chronos_store,
        chronos_clock,
        InstallOptions {
            projection_authority: Some(Arc::clone(&authority)),
            // ADR-0016 companion — Chronos dispatcher bumps
            // `wasmos.chronos.execution.blocked` on the deny path,
            // matching the audit `Outcome::Denied` event committed
            // by ADR-0015 §Consequences.
            metrics: Some(
                Arc::clone(&denial_counter) as Arc<dyn DenialCounter>,
            ),
            tenant: Some(metrics_tenant.clone()),
            ..InstallOptions::default()
        },
    );
    events.push(make_boot_event(
        &mut seq,
        "phase-6e",
        "info",
        "system.chronos.wired",
        format!(
            "store={chronos_store_kind} driver=spawned dispatcher=stub"
        ),
    ));

    // ADR-0016 Phase 3 boot event (G4a re-order note) — the
    // `audit_wiring` + per-consumer `scoped_audit_sink` handles were
    // constructed at the top of this phase-6 block so the authority
    // / component-manager / SqlService could be handed their sinks
    // at construction time (silencing the three
    // `no AuditSink configured` WARNs those constructors' default
    // paths otherwise emit). This block emits the boot event
    // describing that wiring so the `boot_events` projection still
    // records the audit-sink source + tenant + storage path in the
    // usual phase-6f slot.
    events.push(make_boot_event(
        &mut seq,
        "phase-6f",
        "info",
        "system.audit.wired",
        format!(
            "sink={sink} tenant={tenant} storage_path={path} consumers=chronos,capability-authority,sql-service,component-manager",
            sink = audit_wiring.source.label(),
            tenant = audit_wiring.tenant,
            path = audit_wiring
                .storage_path
                .as_deref()
                .unwrap_or("<none>"),
        ),
    ));
    // ADR-0016 companion — emit a distinct boot event for the
    // metrics wiring so ops can see the (tenant, source) picked at
    // startup on the same projection they read audit-source from.
    // `metrics_tenant` was cloned from `audit_wiring.tenant` above
    // so no drift-check is needed — one helper, one boot arm.
    events.push(make_boot_event(
        &mut seq,
        "phase-6g",
        "info",
        "system.metrics.wired",
        format!(
            "counter=in-memory tenant={tenant} consumers=chronos,capability-authority,component-manager",
            tenant = metrics_tenant,
        ),
    ));

    // Phase 6-7: build the initial service graph. Slice 6 still has
    // one service (SqlService fronting SystemProjections); the
    // configuration id/version/digest come from whichever candidate
    // discovery picked. Slice 7 threads attempts + sources + events
    // through so the SQL projections reflect the whole boot record.
    //
    // The event we emit BELOW isn't in the log the SqlService sees —
    // capturing it after service graph is up would need a
    // re-materialization pass. Instead we emit the "published"
    // event before build_service_graph so the log stays coherent
    // and the SqlService materializes the full sequence.
    events.push(make_boot_event(
        &mut seq,
        "phase-8",
        "info",
        "boot.record.published",
        format!("state=ready degraded=false attempts={}", discovery.attempts.len()),
    ));

    // Task #21 — construct the shared runtime provider registry.
    // Starts empty; consumers (wasmos-daemon's F5 platform-crate
    // discovery, wasmos-node's TPM probe) call
    // `System::register_providers(...)` after bootstrap returns to
    // populate it. Seeding with
    // `wasmos_security::discover_security_providers` was considered
    // and deferred: the runtime crate would grow a `wasmos-security`
    // dep (which itself pulls a no_std probe surface) with no
    // downstream consumer of the seeded rows today. The seam exists
    // (`System::register_providers` + the projection) — content is a
    // consumer-side concern.
    let provider_registry: Arc<Mutex<ProviderRegistry>> =
        Arc::new(Mutex::new(ProviderRegistry::new()));

    let (mut sql, mut providers) = build_service_graph(
        &system_id,
        &boot_id,
        &cfg,
        started_at_ns,
        false, // degraded
        attempts_records,
        source_records,
        events,
        extension_instances,
        authority.clone(),
        enforce_capabilities,
        component_manager.clone(),
        scheduler.clone(),
        Arc::clone(&sql_audit_sink),
        Arc::clone(&provider_registry),
    )?;

    // ADR-0015 — register Chronos's ProcedureProvider +
    // ProjectionProvider AFTER build_service_graph so the schema-
    // collision guard added for M-1 (`wasmos.chronos.*` doesn't
    // collide with `wasmos.scheduler.*`, but the check is cheap
    // and defense-in-depth). Both providers observe the enforce
    // flag `build_service_graph` set — post-S7 flip, CALLs need a
    // `wasmos:chronos/admin`-or-`/read` grant, and SELECTs of
    // `wasmos.chronos.*` get row-level filtering through the
    // authority wired above via `InstallOptions.projection_authority`.
    sql.register_procedure_provider(Arc::clone(&chronos.procedure_provider));
    sql.register_provider(Arc::clone(&chronos.projection_provider));
    providers.push(Arc::clone(&chronos.projection_provider));

    // ADR-0016 companion — register the denial-metrics projection so
    // operators can `SELECT * FROM "wasmos.system.metrics.denials"`.
    // Registered after build_service_graph like the Chronos surfaces
    // so a future central-check flip on the `wasmos.system.metrics`
    // schema reads the enforce state build_service_graph set.
    let denials_projection: Arc<dyn ProjectionProvider> = Arc::new(
        DenialsProjection::new(
            Arc::clone(&denial_counter)
                as Arc<dyn wasmos_metrics::DenialSnapshotProvider>,
        ),
    );
    sql.register_provider(Arc::clone(&denials_projection));
    providers.push(Arc::clone(&denials_projection));

    // Re-refresh: `build_service_graph` runs `sql.refresh()` at its
    // tail, but the Chronos projection surface above and the
    // metrics projection just registered land AFTER that call so
    // their schemas would otherwise sit unmaterialized in the
    // :memory: SQLite until the next `CALL wasmos.system.refresh()`.
    // A single refresh pass here brings both surfaces online at
    // boot without callers having to `CALL wasmos.system.refresh()`
    // before their first SELECT.
    sql.refresh()?;

    // ADR-0013 dispatcher swap — the scheduler's driver was spawned
    // above with the internal-error `BootDispatcher` stub because
    // `build_service_graph` hadn't produced the SqlService yet. Now
    // that the SqlService is populated, snapshot its provider
    // registry + authority + enforce flag into a real re-entrant
    // dispatcher and swap it in. The snapshot approach sidesteps
    // the `SqlService: !Sync` blocker (see
    // `scheduler_dispatcher.rs` module doc) — every element of the
    // snapshot is already `Arc<...+Send+Sync>` so the resulting
    // dispatcher lands cleanly as `Arc<dyn ProcedureDispatcher>`
    // for the scheduler's slot.
    //
    // `set_dispatcher` on a spawned engine is infallible-in-practice
    // — the failure paths are "metadata-only engine" (we spawned
    // above) and "poisoned mutex" (nothing has taken the slot's lock
    // yet). Log a warning if it ever fails; the boot proceeds
    // regardless (dispatch would fall back to the stub and firings
    // would report err:internal).
    let dispatcher: Arc<dyn ProcedureDispatcher> = Arc::new(
        crate::scheduler_dispatcher::SqlServiceDispatcher::from_sql_service(&sql),
    );
    if let Err(e) = scheduler.set_dispatcher(Arc::clone(&dispatcher)) {
        log::warn!(
            "scheduler dispatcher swap failed at boot: {e}; \
             scheduler firings will hit the BootDispatcher stub"
        );
    }
    // ADR-0015 Chronos dispatcher swap — same SqlServiceDispatcher
    // serves as reach-back for Chronos's `service`-target
    // invocation path. Until this call lands, Chronos-scheduled
    // service calls would hit `BootStubDispatcher` and return
    // `ProcedureError::Internal("not yet attached")`.
    chronos.set_procedure_dispatcher(dispatcher);

    let description = SystemDescription {
        system_id: system_id.clone(),
        configuration_id: cfg.configuration_id,
        configuration_version: cfg.version,
        active_profile,
        degraded: false,
    };

    // ADR-0018 §Rollout — capture the boot-time audit tenant on
    // `System` so `HostState::with_audit_tenant` has a single source
    // to read from. Same value the scoped sinks above were built
    // against; `audit_wiring` is not held further so its
    // authoritative field moves onto `System::audit_tenant`.
    let audit_tenant = audit_wiring.tenant.clone();
    Ok(System {
        id: system_id,
        boot_id,
        state: SystemState::Ready,
        description,
        sql,
        discovery: discovery.attempts,
        providers,
        authority,
        component_manager,
        scheduler,
        chronos,
        chronos_audit_sink,
        authority_audit_sink,
        audit_tenant,
        provider_registry,
    })
}

/// Construct the boot-time [`ComponentManager`] with (optionally)
/// an aggregate denial counter + tenant string via
/// [`ComponentManager::with_metrics`] and a per-consumer
/// [`Arc<dyn wasmos_audit::AuditSink>`] via
/// [`ComponentManager::new_with_audit`]. `None` on either argument
/// skips that wiring — the manager defaults to a
/// [`wasmos_metrics::NullDenialCounter`] / [`wasmos_audit::NullAuditSink`]
/// respectively (tests that don't observe the counter or the sink).
///
/// Split out so the happy-path boot and the recovery-mode boot share
/// one construction site — if the manager grows a boot-record write,
/// both paths pick it up. See the `From<EngineInitError>` impl below
/// for the failure mapping.
fn build_component_manager_with_metrics_and_audit_and_wasmcm(
    metrics: Option<(Arc<dyn DenialCounter>, String)>,
    audit: Option<Arc<dyn wasmos_audit::AuditSink>>,
    wasmcm_runtime_guest: Option<
        wasmcm_cm_host::component_runtime::RuntimeGuest,
    >,
    capability_router: Option<Arc<WasmosCapabilityRouter>>,
    linker_builder: Option<Arc<dyn LinkerBuilder<HostState>>>,
) -> Result<Arc<ComponentManager<HostState>>, InitError> {
    // ADR-0027 §Decision (a) — caller-supplied builder overrides the
    // built-in `RuntimeLinkerBuilder` slot. `None` = today's default
    // behaviour, bit-for-bit.
    let builder = linker_builder.unwrap_or_else(RuntimeLinkerBuilder::shared);
    // ADR-0026 §Rollout F.4c — assemble the dispatcher via the
    // chained builder so both optional inputs (runtime-guest for the
    // WasmCm arm; capability-router for the F.4b caps translation)
    // compose cleanly. Both `None` reduces to `RuntimeLaneDispatcher::
    // shared()` — behaviour parity with the pre-F.4c bootstrap.
    let mut dispatcher = RuntimeLaneDispatcher::new();
    if let Some(guest) = wasmcm_runtime_guest {
        dispatcher = dispatcher.with_wasmcm_runtime_guest(guest);
    }
    if let Some(router) = capability_router {
        dispatcher = dispatcher.with_capability_router(router);
    }
    let lane_dispatcher: Arc<dyn LaneDispatcher<HostState>> =
        Arc::new(dispatcher);
    let sink: Arc<dyn wasmos_audit::AuditSink> = audit
        .unwrap_or_else(|| Arc::new(wasmos_audit::NullAuditSink::new()));
    let mut cm = ComponentManager::<HostState>::new_with_linker_lane_and_audit(
        ComponentManagerConfig::default(),
        builder,
        lane_dispatcher,
        sink,
    )?;
    if let Some((counter, tenant)) = metrics {
        cm = cm.with_metrics(counter, tenant);
    }
    Ok(Arc::new(cm))
}

/// Construct the boot-time metadata-only [`SchedulerEngine`]. Store
/// is a fresh [`SchedulerInMemoryStore`]; no driver task is spawned
/// and the engine's dispatch slot lands on the internal-error
/// [`BootDispatcher`] stub. See `BootDispatcher`'s doc for the
/// self-reference deferral rationale.
///
/// Retained for the recovery-mode boot path — a Failed system does
/// NOT need a live driver task, and the metadata-only mode still
/// keeps the CALL / SELECT surfaces of the scheduler queryable so
/// operators inspecting the recovery boot see the (empty) catalog.
fn build_scheduler() -> Arc<SchedulerEngine> {
    let store: Arc<dyn SchedulerStore> = Arc::new(SchedulerInMemoryStore::new());
    Arc::new(SchedulerEngine::new(store))
}

/// Happy-path boot's scheduler builder — spawns the driver task on
/// the current tokio runtime, initialized with the internal-error
/// [`BootDispatcher`] stub. The boot-flow then swaps to the real
/// dispatcher via [`SchedulerEngine::set_dispatcher`] after the
/// SqlService is constructed (breaking the SqlService → scheduler-
/// provider → engine → dispatcher cycle by using a
/// [`std::sync::Weak`] back-reference on the dispatcher side).
///
/// Spawning at boot with the stub — rather than deferring the
/// spawn until after `set_dispatcher` — keeps the `cmd_tx` bridge
/// live in the same Arc the SqlService's provider vector holds, so
/// the swap does not have to reach in and mutate handles the
/// provider has already captured.
fn spawn_scheduler(rt_handle: tokio::runtime::Handle) -> Arc<SchedulerEngine> {
    let store: Arc<dyn SchedulerStore> = Arc::new(SchedulerInMemoryStore::new());
    let stub: Arc<dyn ProcedureDispatcher> = Arc::new(BootDispatcher);
    Arc::new(SchedulerEngine::spawn(rt_handle, store, stub))
}

impl From<wasmos_component_manager::EngineInitError> for InitError {
    fn from(e: wasmos_component_manager::EngineInitError) -> Self {
        InitError::ServiceInitializationFailed(format!(
            "component-manager engine: {e}"
        ))
    }
}

/// Build the SqlService + projection providers with the current
/// boot fields. `ready_at` is snapshotted at the end so a slow
/// service graph reports its actual ready time rather than the
/// call site's.
///
/// Discovery attempts, configuration sources, and boot events are
/// threaded through so the SqlService materialization surfaces the
/// full boot record via `wasmos.configuration.attempts`,
/// `wasmos.configuration.sources`, and
/// `wasmos.system.events.boot_events`.
fn build_service_graph(
    system_id: &str,
    boot_id: &str,
    cfg: &SystemConfiguration,
    started_at_ns: u64,
    degraded: bool,
    attempts: Vec<ConfigurationAttemptRecord>,
    sources: Vec<ConfigurationSourceRecord>,
    boot_events: Vec<BootEventRecord>,
    // Slice 9c-2a — WASM-authored DuckDB extensions discovered by
    // `discover_sql_extensions`. Recovery mode deliberately passes
    // an empty Vec: extensions are capability-adjacent and MUST NOT
    // run on a Failed system.
    extensions: Vec<ExtensionInstance>,
    // ADR-0011 Slice-S5 — the capability authority to register on
    // the SqlService as both a `ProcedureProvider`
    // (`CALL wasmos.capabilities.*`) and a `ProjectionProvider`
    // (`SELECT * FROM "wasmos.{principals,capabilities,grants}.*"`).
    // Recovery-mode boot passes an authority too so the observability
    // surfaces are live in Failed state — operators inspecting a
    // recovery boot get to see the (empty) grant catalog through the
    // same SELECT / CALL surface a healthy boot exposes. Central
    // enforcement flips separately via `enforce_capabilities` below —
    // wiring the authority alone leaves it observable but inactive,
    // matching the S5 present-but-permissive posture.
    authority: Arc<CapabilityAuthority>,
    // ADR-0011 Slice-S7 — the boot-observed value of the enforcement
    // flag resolved by `load_enforce_flag`. `true` calls
    // `sql.set_enforce_capabilities(true)` after the authority is
    // attached; every subsequent CALL runs through the central check.
    // Recovery-mode boot deliberately passes `false` — a Failed
    // system MUST NOT flip enforcement on top of a broken
    // configuration (a config that couldn't validate genesis grants
    // is also not one to trust for the flip).
    enforce_capabilities: bool,
    // ADR-0010 Slice-C — the component manager registered on the
    // SqlService as a ProcedureProvider (CALL surface:
    // `wasmos.components.*`). Recovery-mode boot passes a manager
    // too so the CALL surface remains live under Failed — the
    // catalog is empty but reachable, matching the shape the
    // authority observability surfaces take for consistency.
    component_manager: Arc<ComponentManager<HostState>>,
    // ADR-0013 Slice-S1/S2 — the scheduler engine registered on the
    // SqlService as a ProcedureProvider (CALL surface:
    // `wasmos.scheduler.*`). Metadata-only in this slice (no driver
    // task) — the CALL surface reads the store; `trigger-now` errors
    // Internal until the driver + real dispatcher land. Recovery-mode
    // boot passes an engine so operators inspecting a Failed system
    // still see the (empty) scheduler catalog.
    scheduler: Arc<SchedulerEngine>,
    // ADR-0016 Phase 5 — per-consumer scoped audit sink for
    // `SqlService::execute_call`'s central-check deny emission.
    // Built via `scoped_sink(&audit_wiring, SQL_SERVICE_COMPONENT_ID)`
    // on both the happy-path and recovery-mode boots so every
    // Decision::Deny returned from `check_capability` lands as an
    // Outcome::Denied audit event with `producer = wasmos.sql-service`.
    sql_audit_sink: Arc<dyn wasmos_audit::AuditSink>,
    // Task #21 — the shared runtime provider registry the
    // `wasmos.providers.discovered` SQL projection scans through.
    // Both the happy path and recovery mode pass their `System`'s
    // registry handle here so `SELECT` of the discovered surface is
    // live under Failed too (empty catalog until a consumer registers
    // rows). Same referential-stability discipline the authority /
    // component-manager projection providers observe below —
    // wrapping the projection in an Arc means dropping the
    // SqlService does not orphan the registry.
    provider_registry: Arc<Mutex<ProviderRegistry>>,
) -> Result<(SqlService, Vec<Arc<dyn ProjectionProvider>>), InitError> {
    // Ready state string mirrors what SystemState::Ready serializes
    // to in the projection — "ready" for healthy, "degraded" when
    // degradation policies land.
    let state_str = if degraded { "degraded" } else { "ready" };
    let ready_at_ns = now_ns();
    let projections = Arc::new(
        SystemProjections::new(
            system_id,
            boot_id,
            state_str,
            cfg.configuration_id.clone(),
            cfg.version.clone(),
            cfg.digest.clone(),
            "wasmtime",
            env!("CARGO_PKG_VERSION"),
            "native",
            started_at_ns,
            Some(ready_at_ns),
            degraded,
        )
        .with_discovery_attempts(attempts)
        .with_configuration_sources(sources)
        .with_boot_events(boot_events),
    ) as Arc<dyn ProjectionProvider>;

    // Slice 9c-2a — construct the SqlService with any pre-discovered
    // WASM-authored DuckDB extensions. `with_extensions` runs
    // `install_extensions` under a one-shot guard at the tail; Stage
    // 9c-2a install is a stub (log-only), so this is effectively
    // `SqlService::new` + a boot-log record. Recovery mode passes
    // `vec![]` and lands on the same code path (empty install list).
    //
    // ADR-0016 Phase 5 (G4a) — construct the SqlService with the
    // per-consumer scoped audit sink baked in from the first
    // instantiation so `execute_call`'s central-check deny emission
    // reaches the boot-time scoped sink (component-id
    // `wasmos.sql-service`) from row zero. This is the
    // `with_extensions_and_audit` shape: the old
    // `with_extensions(...)?.with_audit(...)` chain still emitted the
    // `SqlService constructed with NullAuditSink` WARN inside
    // `Self::new` before the `.with_audit` swap-in landed.
    let mut sql =
        SqlService::with_extensions_and_audit(extensions, sql_audit_sink)?;
    sql.register_provider(projections.clone());

    // Slice 8: register the analytical projections alongside
    // system projections. Both providers materialize into the same
    // :memory: SQLite; tables coexist since the schemas don't
    // collide (wasmos.* vs wasmos_history.* / telemetry.*).
    // Empty relations in slice 8 — the shape DuckLink integration
    // plugs into. Present in recovery mode too, deliberately:
    // schema queryability is not capability, and operators
    // inspecting a failed boot may want to check that history
    // hasn't drifted.
    let analytics = Arc::new(AnalyticsProjections::new()) as Arc<dyn ProjectionProvider>;
    sql.register_provider(analytics.clone());

    // ADR-0011 Slice-S5 — wire the capability authority as both a
    // ProcedureProvider (CALL surface at `wasmos.capabilities.*`)
    // and a ProjectionProvider (SELECT surface at
    // `wasmos.{principals,capabilities,grants}.*`). Both handles
    // upcast internally via `install*`; the vec returned at the
    // end retains the projection wrapper for referential stability
    // so a caller dropping the SqlService (or its providers vec)
    // does not orphan the authority mid-scan.
    sql.register_procedure_provider(install_authority(authority.clone()));
    let authority_projections = install_authority_projections(authority.clone());
    sql.register_provider(authority_projections.clone());

    // ADR-0011 Slice-S7 — attach the authority as the central check's
    // ground truth and flip enforcement per the boot-observed flag.
    // Attaching without flipping (the `enforce_capabilities = false`
    // path) keeps the authority live for observability but bypasses
    // the check on every CALL — matches the pre-S7 present-but-
    // permissive posture. Recovery-mode boot always lands here with
    // `false`; healthy boots follow whichever source
    // `load_enforce_flag` resolved to.
    // Capture the authority's WorkflowState BEFORE attach_authority
    // consumes the Arc — ADR-0014 §S4 needs it below to wire the
    // `auth:` workflow provider onto the substrate.
    let authority_workflow_state = Arc::clone(authority.workflow_state());
    sql.attach_authority(authority);

    // ADR-0010 Slice-C — register the component manager as a
    // ProcedureProvider. Slice-E (unblocked half) also registers its
    // ProjectionProvider so `SELECT * FROM "wasmos.components.components"`
    // + `SELECT * FROM "wasmos.instances.instances"` reach the same
    // in-memory registry the CALL surface mutates. The two wrappers
    // share the same `Arc<ComponentManager>` so a `load()` visible
    // through CALL is visible through SELECT in the same materialization
    // window.
    sql.register_procedure_provider(install_component_manager(component_manager.clone()));
    // Capture the CM's WorkflowState handle BEFORE the projection
    // wire-up consumes the Arc<ComponentManager> — both handles
    // share the same underlying Arc<WorkflowState>, so a
    // `handle_start` transition through the procedure surface is
    // immediately visible through the substrate's `cm:` provider.
    let cm_workflow_state = Arc::clone(component_manager.workflow_state());
    let component_manager_projections =
        install_component_manager_projections(component_manager);
    sql.register_provider(component_manager_projections.clone());

    // ADR-0013 Slice-S1/S2 — register the scheduler engine as a
    // ProcedureProvider. No projection provider — the scheduler
    // ships its catalog through CALLs today; SELECT-side projections
    // are a separate slice.
    // Keep a store handle for ADR-0014 §S2 workflow-provider
    // registration below (scheduler firings materialise as
    // `sched:...` workflow rows through the substrate).
    let scheduler_store = scheduler.store().clone();
    sql.register_procedure_provider(install_scheduler(scheduler));

    // ADR-0014 §S1.d + §S2 — register the workflow substrate as a
    // ProcedureProvider (`wasmos.workflow.status/describe/cancel/
    // list/firings-history`) + ProjectionProvider
    // (`wasmos.workflows.workflows`). The null provider is registered
    // ONCE at bootstrap so both surfaces return zero rows against a
    // bare install rather than "no providers registered" errors —
    // this is the §S1 acceptance criterion. §S2 additionally
    // registers the scheduler's SchedulerWorkflowProvider under the
    // `sched:` prefix so `wasmos.workflow.status('sched:...')`
    // hydrates from the scheduler's firing history. The component-
    // manager (`cm:`) and capability-authority (`auth:`) providers
    // register alongside in the follow-up slices (§S3/S4).
    let workflow_substrate =
        Arc::new(wasmos_workflow::WorkflowSubstrate::new());
    workflow_substrate
        .install_workflow(Arc::new(
            wasmos_workflow::NullWorkflowProvider::new(),
        ))
        .expect("null workflow provider registers");
    // ADR-0014 §S2 wire-through — the scheduler's firings become
    // `sched:*` workflows the substrate can query. Uses the store
    // handle captured just before install_scheduler consumed the
    // Arc<SchedulerEngine>; both handles share the same
    // Arc<dyn SchedulerStore>, so a firing recorded through the
    // scheduler's dispatcher is immediately visible through
    // wasmos.workflow.status.
    workflow_substrate
        .install_workflow(
            wasmos_scheduler::SchedulerWorkflowProvider::shared(scheduler_store),
        )
        .expect("scheduler workflow provider registers");
    // ADR-0014 §S3 — component-manager provider under `cm:`
    // hydrates from the CM's in-memory WorkflowState. Shares the
    // same Arc<WorkflowState> the ComponentManager writes into so
    // `wasmos.components.start` transitions are immediately visible
    // through `wasmos.workflow.status('cm:<uuid>')`.
    workflow_substrate
        .install_workflow(
            wasmos_component_manager::ComponentManagerWorkflowProvider::shared(
                cm_workflow_state,
            ),
        )
        .expect("component-manager workflow provider registers");
    // ADR-0014 §S4 — authority provider under `auth:` hydrates
    // from the CapabilityAuthority's in-memory WorkflowState. The
    // authority's first workflow-class CALL is `bulk-grant`; the
    // provider surface is prewired so future workflow-class ops
    // (bulk-revoke, long-running admin migrations) drop in without
    // touching bootstrap.
    workflow_substrate
        .install_workflow(
            wasmos_capability_authority::AuthorityWorkflowProvider::shared(
                authority_workflow_state,
            ),
        )
        .expect("authority workflow provider registers");
    sql.register_procedure_provider(
        workflow_substrate.clone() as Arc<dyn ProcedureProvider>,
    );
    let workflows_projection: Arc<dyn ProjectionProvider> = Arc::new(
        wasmos_workflow::WorkflowsProjection::new(workflow_substrate.clone()),
    );
    sql.register_provider(workflows_projection.clone());

    // Task #21 — register the discovered-providers projection so
    // `SELECT * FROM "wasmos.providers.discovered"` reaches the
    // shared `ProviderRegistry` the F5 platform-crate discovery
    // path (and any other consumer holding a
    // [`System::provider_registry`] handle) writes into via
    // [`System::register_providers`]. The projection is registered
    // before enforcement flips so the SELECT surface is live at
    // boot even when no rows are present yet.
    let discovered_providers_projection: Arc<dyn ProjectionProvider> = Arc::new(
        DiscoveredProvidersProjection::new(Arc::clone(&provider_registry)),
    );
    sql.register_provider(Arc::clone(&discovered_providers_projection));

    // ADR-0012 §Version-suffix normalization — S7 audit L-1 /
    // Recommendation 5. Walk every registered procedure and log the
    // caps whose `required_capability` omits `@<version>`; the
    // authority resolves those to the workspace default
    // (`@1.0.0`) at grant-check time. Operators need this audit
    // trail so they can plan grant re-issuance the first time a
    // cap bumps to `@2.0.0`.
    //
    // Ordering: after every `register_procedure_provider` (so the
    // walk sees the full catalog — the authority, component
    // manager, and scheduler providers' caps all show up) but
    // before the S7 enforcement flip below (the pin resolution is
    // what enforcement then reads through). Log only when the list
    // is non-empty — a clean boot with every cap already versioned
    // stays quiet.
    let pinned = default_version_pinned_caps(&sql.procedures());
    if !pinned.is_empty() {
        log::info!(
            "capability-authority: default @version pinning at \
             first-boot — {count} cap(s) pinned to {version} ({caps}). \
             ADR-0012 §Version-suffix normalization; bumping a cap \
             requires operator re-issuance of every grant that omits \
             @version.",
            count = pinned.len(),
            version = DEFAULT_CAPABILITY_VERSION,
            caps = pinned.join(", "),
        );
    }

    // ADR-0011 Slice-S7 — flip enforcement per the boot-observed
    // flag. Recovery-mode boot always lands here with `false`;
    // healthy boots follow whichever source `load_enforce_flag`
    // resolved to. The prior `attach_authority` call keeps the
    // authority live for observability even under
    // `enforce_capabilities = false`.
    if enforce_capabilities {
        sql.set_enforce_capabilities(true);
    }

    sql.refresh()?;

    Ok((
        sql,
        vec![
            projections,
            analytics,
            authority_projections,
            component_manager_projections,
            discovered_providers_projection,
        ],
    ))
}

/// Convert bootstrap's DiscoveryAttempt records into the projection-
/// side ConfigurationAttemptRecord shape. Boundary layer so the
/// projections crate stays independent of bootstrap types.
fn attempts_to_records(
    attempts: &[DiscoveryAttempt],
) -> Vec<ConfigurationAttemptRecord> {
    attempts
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let (kind, detail) = match &a.outcome {
                DiscoveryAttemptOutcome::Skipped(reason) => {
                    ("skipped", reason.clone())
                }
                DiscoveryAttemptOutcome::Failed(reason) => {
                    ("failed", reason.clone())
                }
                DiscoveryAttemptOutcome::Selected => ("selected", String::new()),
            };
            ConfigurationAttemptRecord {
                attempt_index: i as u32,
                candidate: a.candidate.clone(),
                outcome_kind: kind.into(),
                outcome_detail: detail,
            }
        })
        .collect()
}

/// Convert configuration provenance records into the projection-
/// side ConfigurationSourceRecord shape.
fn provenance_to_records(
    provenance: &[ProvenanceRecord],
) -> Vec<ConfigurationSourceRecord> {
    provenance
        .iter()
        .map(|p| ConfigurationSourceRecord {
            source_id: p.source_id.clone(),
            source_type: p.source_type.clone(),
            source_reference: p.source_reference.clone(),
            source_digest: p.source_digest.clone(),
            priority: p.priority,
            signer: p.signer.clone(),
        })
        .collect()
}

/// Emit one boot-event record with the current timestamp and the
/// next sequence number. Sequence + timestamp captured atomically
/// per call so the boot_events relation orders deterministically.
fn make_boot_event(
    seq: &mut u32,
    phase: &str,
    severity: &str,
    event_code: &str,
    message: impl Into<String>,
) -> BootEventRecord {
    let event = BootEventRecord {
        sequence: *seq,
        timestamp_ns: now_ns(),
        phase: phase.into(),
        severity: severity.into(),
        event_code: event_code.into(),
        message: message.into(),
    };
    *seq += 1;
    event
}

/// Build the recovery-mode System. Called when discovery exhausts
/// every candidate. State = Failed; description carries the
/// diagnostic id; the SqlService materializes a stripped
/// SystemProjections so operators can inspect the failure via SQL.
///
/// No service graph runs; no capabilities granted. The caller
/// sees an honest Failed system rather than a silent boot with
/// the hardcoded default masking a discovery bug.
fn recovery_system(
    system_id: String,
    boot_id: String,
    attempts: Vec<DiscoveryAttempt>,
    boot_events: Vec<BootEventRecord>,
    started_at_ns: u64,
    linker_builder: Option<Arc<dyn LinkerBuilder<HostState>>>,
) -> System {
    let recovery_cfg = SystemConfiguration {
        configuration_id: "recovery-mode".into(),
        version: "0.0.0".into(),
        digest: "sha256:recovery".into(),
        body_content_type: "application/x-recovery".into(),
        body: Vec::new(),
        provenance: Vec::new(),
    };
    let attempts_records = attempts_to_records(&attempts);
    // ADR-0011 Slice-S5 — recovery-mode boot still wires the
    // capability authority so the CALL + SELECT observability
    // surfaces are live under a Failed system. The genesis policy
    // is fixed at `None` (no config to trust for genesis; the S5
    // scope also does NOT implement `GenesisPolicy::Recovery`, see
    // the `capability_authority_boot` module doc). If the authority
    // itself fails to open (essentially impossible for an in-memory
    // SQLite handle), fall back to no authority — the caller sees
    // state=Failed regardless and observability is best-effort in
    // the degraded branch.
    //
    // Slice 9c-2a: recovery-mode boot deliberately passes an empty
    // extension set. WASM-authored SQL extensions are capability-
    // adjacent — running them under a Failed system would silently
    // grant compute against a broken configuration. Operators
    // inspecting a recovery boot still get the empty catalog view
    // via `wasmos.system.info`.
    // ADR-0016 Phase 3 (G4a re-order) — build the recovery-mode audit
    // wiring BEFORE the authority / component-manager constructions
    // so each can be handed its per-consumer scoped sink at
    // construction time (silencing the three
    // `no AuditSink configured` WARNs the default paths otherwise
    // emit). Same shape as the happy path: a NullAuditSink base
    // (Failed system has no trusted configuration, so honoring
    // `audit.storage_path` from the broken body would be surprising)
    // wrapped in per-consumer ScopedAuditSinks so Phase 4/5
    // consumption still finds live handles under a Failed system.
    let recovery_audit_wiring = build_audit_wiring(&recovery_cfg);
    let recovery_chronos_audit_sink =
        scoped_audit_sink(&recovery_audit_wiring, CHRONOS_COMPONENT_ID);
    let recovery_authority_audit_sink =
        scoped_audit_sink(&recovery_audit_wiring, CAPABILITY_AUTHORITY_COMPONENT_ID);
    // ADR-0016 Phase 5 — SqlService's own scoped sink even under
    // recovery mode so the fail-closed deny path in `execute_call`
    // still emits (`enforce_capabilities = false` in recovery keeps
    // the check inert today, but leaving the sink wired matches the
    // shape the happy path exposes and lets any future recovery-mode
    // enforcement flip go live without re-touching the wiring).
    let recovery_sql_audit_sink =
        scoped_audit_sink(&recovery_audit_wiring, SQL_SERVICE_COMPONENT_ID);
    // ADR-0016 Phase 4 — component-manager's own scoped sink for
    // load/unload lifecycle emission (recovery mode).
    let recovery_component_manager_audit_sink =
        scoped_audit_sink(&recovery_audit_wiring, COMPONENT_MANAGER_COMPONENT_ID);

    let recovery_authority = open_authority_with_metrics_and_audit(
        wasmos_capability_authority::GenesisPolicy::None,
        None,
        Some(Arc::clone(&recovery_authority_audit_sink)),
    )
    .expect("in-memory capability-authority store always opens");
    // ADR-0010 Slice-C — recovery-mode boot wires the component
    // manager too so the CALL surface is live under Failed and the
    // catalog view (empty) is queryable. Construction failure here
    // (essentially "wasmtime engine init broken") falls back to
    // panic through `expect`, matching the recovery-authority path
    // above — a wasmtime that cannot construct an Engine cannot run
    // wasmos in any mode.
    // ADR-0026 §Rollout F.4c — recovery-mode CM gets the router too
    // so a caller that lands here + calls instantiate with caps sees
    // the same authority-backed translation path the happy boot uses.
    // recovery_authority has an empty genesis (see above), so every
    // check denies — matches recovery mode's "no grants available"
    // posture without a special-case code path.
    let recovery_capability_router =
        WasmosCapabilityRouter::arc(Arc::clone(&recovery_authority));
    let recovery_component_manager = build_component_manager_with_metrics_and_audit_and_wasmcm(
        None,
        Some(Arc::clone(&recovery_component_manager_audit_sink)),
        None,
        Some(recovery_capability_router),
        linker_builder,
    )
    .expect("component-manager engine construction infallible in practice");
    // ADR-0013 Slice-S1/S2 — recovery-mode boot wires the scheduler
    // engine too. Metadata-only + dispatcher stub matches the happy
    // path; construction is infallible.
    let recovery_scheduler = build_scheduler();
    // ADR-0015 — recovery-mode Chronos wiring. Same pattern as the
    // happy path (in-memory store + BootStubDispatcher + shared
    // authority for projection auth), just under state=Failed. The
    // driver ticks against an empty store, which is harmless and
    // preserves symmetry so the CALL / SELECT surfaces remain live
    // for operators inspecting a degraded system.
    let recovery_chronos_store: Arc<dyn ChronosStoreTrait> =
        Arc::new(ChronosInMemoryStore::new());
    let recovery_chronos_clock: Arc<dyn wasmos_time::Clock> = Arc::new(wasmos_time::SystemClock);
    let recovery_chronos = install_all_late_dispatcher(
        recovery_chronos_store,
        recovery_chronos_clock,
        InstallOptions {
            projection_authority: Some(Arc::clone(&recovery_authority)),
            ..InstallOptions::default()
        },
    );
    // ADR-0016 companion — recovery-mode denial metrics wiring. A
    // Failed system's consumers never mutate the counter in
    // practice (Chronos's dispatcher does not tick against a real
    // load, cap-authority is not gating enforcement, cm is not
    // being invoked), but registering the projection keeps
    // `SELECT * FROM "wasmos.system.metrics.denials"` queryable so
    // operators inspecting a Failed system see an empty row set
    // rather than a "relation not found" error. Symmetric with the
    // recovery-mode audit wiring above.
    let recovery_denial_counter: Arc<InMemoryDenialCounter> =
        Arc::new(InMemoryDenialCounter::new());

    // Task #21 — recovery-mode provider registry. Empty on a Failed
    // system; the `wasmos.providers.discovered` projection remains
    // queryable (surface symmetry with the recovery-mode authority
    // + chronos + denial-metrics surfaces above) but no consumer
    // wiring runs in this branch — a broken configuration is not
    // one to trust for platform-crate discovery either.
    let recovery_provider_registry: Arc<Mutex<ProviderRegistry>> =
        Arc::new(Mutex::new(ProviderRegistry::new()));

    let (mut sql, mut providers) = build_service_graph(
        &system_id,
        &boot_id,
        &recovery_cfg,
        started_at_ns,
        true,
        attempts_records,
        Vec::new(), // no provenance in recovery
        boot_events,
        Vec::new(), // no extensions in recovery — see rationale above
        recovery_authority.clone(),
        false, // recovery-mode never flips enforcement — see comment above
        recovery_component_manager.clone(),
        recovery_scheduler.clone(),
        Arc::clone(&recovery_sql_audit_sink),
        Arc::clone(&recovery_provider_registry),
    )
    .unwrap_or_else(|_| {
        (SqlService::new().expect("in-memory sqlite always opens"), Vec::new())
    });

    // ADR-0015 — register Chronos surfaces on the recovery SqlService
    // just like the happy path. Recovery skips the dispatcher swap:
    // the scheduler doesn't get its real dispatcher wired here either
    // (see build_scheduler docstring), so Chronos's `service`-target
    // invocations would hit the BootStubDispatcher stub anyway. The
    // CALL/SELECT surface stays live for operator inspection.
    sql.register_procedure_provider(Arc::clone(&recovery_chronos.procedure_provider));
    sql.register_provider(Arc::clone(&recovery_chronos.projection_provider));
    providers.push(Arc::clone(&recovery_chronos.projection_provider));

    // ADR-0016 companion — recovery-mode metrics projection. Empty
    // rows but queryable, matching the surface symmetry the recovery
    // authority + chronos surfaces already provide.
    let recovery_denials_projection: Arc<dyn ProjectionProvider> = Arc::new(
        DenialsProjection::new(
            Arc::clone(&recovery_denial_counter)
                as Arc<dyn wasmos_metrics::DenialSnapshotProvider>,
        ),
    );
    sql.register_provider(Arc::clone(&recovery_denials_projection));
    providers.push(Arc::clone(&recovery_denials_projection));

    // Re-refresh — same rationale as the happy-path re-refresh: the
    // Chronos and denial-metrics projections registered above sit
    // unmaterialized without this call, and a Failed system's
    // operator SELECTing the surface should not have to first
    // `CALL wasmos.system.refresh()`. Best-effort — if refresh errors
    // here we silently continue; the caller is already inspecting a
    // Failed system.
    if let Err(e) = sql.refresh() {
        log::warn!(
            "recovery-mode boot: SqlService::refresh after post-graph \
             registrations failed: {e}. Chronos and metrics projections \
             may require an explicit `CALL wasmos.system.refresh()` \
             before their first SELECT."
        );
    }

    let description = SystemDescription {
        system_id: system_id.clone(),
        configuration_id: recovery_cfg.configuration_id,
        configuration_version: recovery_cfg.version,
        active_profile: Some("recovery".into()),
        degraded: true,
    };

    // ADR-0018 §Rollout — capture the recovery-mode audit tenant the
    // same way the happy path does; a Failed system's tenant string
    // is stable enough for the embedder to derive `stream_id`s off
    // (see `System::audit_tenant`).
    let audit_tenant = recovery_audit_wiring.tenant.clone();
    System {
        id: system_id,
        boot_id,
        state: SystemState::Failed,
        description,
        sql,
        discovery: attempts,
        providers,
        authority: recovery_authority,
        component_manager: recovery_component_manager,
        scheduler: recovery_scheduler,
        chronos: recovery_chronos,
        chronos_audit_sink: recovery_chronos_audit_sink,
        authority_audit_sink: recovery_authority_audit_sink,
        audit_tenant,
        provider_registry: recovery_provider_registry,
    }
}

/// Extract the `profile` field from a well-known-shape configuration
/// body when present. Slice 6 body is JSON-shaped per
/// [`build_hardcoded_default`]; grows with a real JSON parser once
/// the typed system-configuration record lands (slice 7+).
fn extract_active_profile(cfg: &SystemConfiguration) -> Option<String> {
    if cfg.body_content_type != "application/json" {
        return None;
    }
    let text = std::str::from_utf8(&cfg.body).ok()?;
    // Cheap substring extraction — enough for the slice-6 JSON body
    // shape `{"metadata":{"profile":"NAME", ...}}`. Real JSON
    // parsing lands with the typed system-configuration shape.
    let key = "\"profile\":\"";
    let start = text.find(key)? + key.len();
    let tail = &text[start..];
    let end = tail.find('"')?;
    Some(tail[..end].to_string())
}

// ---------------------------------------------------------------------
// Small helpers — id + timestamp generation.
// ---------------------------------------------------------------------

/// Generate a per-boot id. Format: `<prefix>-<random hex>-<nanos>`.
/// Not a cryptographic identifier; slice 5+ can grow to UUIDs via
/// getrandom if a stable format is called for.
fn fresh_id(prefix: &str) -> String {
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    let rand_hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{rand_hex}-{}", now_ns())
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

// ---------------------------------------------------------------------
// ADR-0012 §Version-suffix normalization — first-boot pin audit (L-1)
// ---------------------------------------------------------------------

/// Default `@<version>` the authority pins unversioned wasmos-namespaced
/// caps to at first-boot.
///
/// ADR-0012 §Version-suffix normalization is the source of truth: "First
/// default for every wasmos-owned procedure-guarding cap is `@1.0.0`;
/// subsystem ADRs bump this when their argument shape changes." No
/// runtime crate exposes this as a shared const yet — grants stored in
/// `SqliteGrantStore` carry the resolved form as an inline string, and
/// the authority's `check(...)` path treats both forms as equivalent
/// pre-S8 — so this constant is copy-pasted here with the ADR as the
/// referent. Bump both together when the workspace default shifts.
pub const DEFAULT_CAPABILITY_VERSION: &str = "@1.0.0";

/// Return the sorted, deduplicated list of `required_capability`
/// strings across `procs` that are ADR-0012 grammar-conformant, sit in
/// the `wasmos:` namespace, and omit `@<version>` — i.e. the caps the
/// authority will silently pin to [`DEFAULT_CAPABILITY_VERSION`] at
/// registration time (audit doc L-1).
///
/// Filter rationale:
/// - Grammar filter (`:` + `/`): non-conformant strings (e.g. the
///   intrinsic `wasmos.system.admin` — H-1) are audit-doc concerns
///   handled by Recommendation 3's grammar-parse test. This helper
///   deliberately does not double-report them.
/// - Namespace filter (`wasmos:` prefix): ADR-0012 rule 3 says
///   foreign-namespace caps (`wasmcm:*`, `wasip2:*`, `host:wasmtime@*`)
///   MUST carry the version the foreign WIT declares — no implicit
///   `@1.0.0` fallback. Only wasmos-owned caps are subject to the
///   default-version pinning this audit records.
/// - Alphabetical sort + dedup: the log line is deterministic across
///   runs and unaffected by provider-registration order. Two providers
///   claiming the same fully-qualified cap (e.g. `wasmos-scheduler` and
///   `wasmos-scheduler-compat` shadowing per M-1) collapse into one
///   pinning entry rather than two.
///
/// Exposed for the L-1 integration tests in
/// `tests/bootstrap_l1_default_version_pinning.rs`. Reused by the
/// bootstrap boot-log emitter above; a stable input/output contract
/// (`&[ProcedureDefinition] -> Vec<String>`) makes the pin audit
/// testable without spinning up a full boot.
#[must_use]
pub fn default_version_pinned_caps(procs: &[ProcedureDefinition]) -> Vec<String> {
    let mut caps: Vec<String> = procs
        .iter()
        .filter_map(|def| {
            // Cheap grammar prefilter — the ADR-0012 shape is
            // `<ns>:<subsystem>/<action>[@<ver>]`. Reject strings
            // missing either separator; those are H-1-shaped
            // (audit doc Recommendation 3 covers the grammar test).
            let raw = def.required_capability.as_str();
            if !raw.contains(':') || !raw.contains('/') {
                return None;
            }
            let cid = CapabilityId::new(raw).ok()?;
            if !cid.as_str().starts_with("wasmos:") {
                return None;
            }
            if cid.as_str().contains('@') {
                return None;
            }
            Some(cid.into_string())
        })
        .collect();
    caps.sort();
    caps.dedup();
    caps
}
