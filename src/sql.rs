//! Native SQL service — slices 4 (SQLite substrate) and 9a (dual-
//! engine routing) of the SQL-system-interface arc.
//!
//! Fronts TWO execution engines:
//!
//! - SQLink's [`sqlite-component-core`] SQLite wrapper for
//!   `wasmos.*` schemas (system state, joins matter, tiny row
//!   counts, no columnar advantage). Slice 6+ can register wasm-
//!   authored SQL extensions through SQLink's extension-loader
//!   without touching this file.
//! - The `duckdb` Rust crate (bundled) for `wasmos_history.*` and
//!   `telemetry.*` schemas per spec §24 (global-eventual analytical
//!   data). Slice 9c will layer DuckLink's WASM-authored extensions
//!   over the same duckdb::Connection once its wasmtime pin
//!   catches up with wasmos-runtime's.
//!
//! Query router: each SELECT's referenced tables map to owning
//! engines via a static schema-prefix rule (wasmos.* → SQLite;
//! wasmos_history.* / telemetry.* → DuckDB). If every reference
//! resolves to the same engine, the query runs there. Cross-engine
//! queries fail cleanly in slice 9a with a specific InvalidArgument
//! — the materialization-based JOIN path lands as slice 9b.
//!
//! [`sqlite-component-core`]: https://github.com/tegmentum/sqlink
//!
//! ## Why materialize?
//!
//! Slice 4 targets the catalog projections landed in slice 3 —
//! `wasmos.system.info`, `wasmos.runtime.providers`,
//! `wasmos.runtime.features`, `wasmos.components.instances`.
//! Row counts are tiny (a handful each), and none of them change
//! within a query. Eagerly copying every registered relation into
//! a temp SQLite database is O(rows) once per connection, and
//! subsequent queries run at full SQLite speed with real SQL
//! semantics (joins across projections, aggregates, sub-selects).
//!
//! When a projection's row count justifies it (audit history,
//! telemetry, distributed event logs), the right shape is a
//! SQLite virtual-table module that calls back into `scan()`
//! lazily — that lands as slice 4+ optimization. The public
//! `SqlService` surface here doesn't change; only the
//! materialization strategy internally does.
//!
//! ## Table naming
//!
//! Per spec §15: implementations may flatten catalog/schema
//! namespaces where the SQL engine lacks catalog + schema
//! separation, but the logical names stay stable. SQLite allows
//! dots in quoted identifiers, so we materialize
//! `wasmos.system.info` as the SQLite table `"wasmos.system.info"`.
//! Queries look like `SELECT * FROM "wasmos.system.info"`.
//!
//! ## Not in slice 4
//!
//! - Prepared statements (the WIT declares them; the native
//!   `execute()` handles both prepared + one-shot in one path).
//! - Authorization checks beyond the projection provider's own
//!   row-level filter. Central capability enforcement lives above
//!   the service and gates access to the SqlService itself; slice
//!   4+ grows a `session-context` that carries principal +
//!   capabilities through `execute` for per-relation gating.
//! - Procedure execution (`CALL wasmos.components.start(...)`).
//!   Slice 5+ wires this via the sql-procedure providers landed
//!   in slice 1.
//! - Streaming large result sets. Slice 4 collects into a
//!   `QueryResult`; the WIT `query-result` shape agrees. A cursor
//!   grows here later without an ABI change.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once};

use duckdb::types::Value as DuckValue;
use duckdb::Connection as DuckConn;
use sqlite_component_core::db::{
    Connection as SqliteConn, Error as SqliteError, StepResult, Value as SqliteValue,
};

use crate::procedures::{
    ExecutionClass, InvocationContext, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult, ReturnShape,
};
use crate::projections::{
    ColumnType, ProjectionError, ProjectionProvider, ScanRequest, Value,
};
use crate::sql_extensions::ExtensionInstance;
use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, Decision, Principal, PrincipalKind,
};

/// One of the two SQL execution engines the SqlService fronts.
/// Ownership of a relation is fixed at materialization time via
/// [`engine_for_schema`]; the query router uses the same rule to
/// pick which engine gets a given SELECT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Engine {
    /// SQLite via SQLink's sqlite-component-core. Owns wasmos.*
    /// schemas — control-plane state, small row counts, cross-
    /// service joins the norm.
    Sqlite,
    /// DuckDB via the `duckdb` crate (bundled). Owns
    /// wasmos_history.* + telemetry.* — analytical / append-only /
    /// columnar-friendly workloads.
    DuckDb,
}

/// Schema-prefix ownership rule. Stable per spec §24; adding new
/// analytical namespaces means growing the DuckDb arm rather than
/// changing the routing model.
pub fn engine_for_schema(schema_name: &str) -> Engine {
    if schema_name.starts_with("wasmos_history")
        || schema_name.starts_with("telemetry")
    {
        Engine::DuckDb
    } else {
        Engine::Sqlite
    }
}

/// Owned mirror of the WIT `wasmos:sql/types.query-result` record.
#[derive(Debug, Clone)]
pub struct QueryResult {
    pub column_names: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub rows_affected: u64,
}

/// Failure taxonomy — mirrors `wasmos:sql/types.sql-error`.
///
/// `PermissionDenied` is a native-only variant beyond the WIT taxonomy —
/// it distinguishes central capability-authority denials (ADR-0011 §S7)
/// from provider-level `Unauthorized` returns. The WIT bridge (when
/// the SqlService gets one) can coalesce both into the WIT's
/// `unauthorized(string)` arm since callers act on class, not source.
#[derive(Debug)]
pub enum SqlError {
    Syntax(String),
    NotFound(String),
    Unauthorized(String),
    /// The central capability check (S7) refused the CALL. The
    /// `reason` string is operator-facing and MUST NOT be
    /// programmatically parsed; distinct from provider-level
    /// [`SqlError::Unauthorized`] so audit + telemetry can attribute
    /// the denial to the central authority rather than a provider's
    /// own domain check.
    PermissionDenied(String),
    InvalidArgument(String),
    Conflict(String),
    ResourceExhausted(String),
    Internal(String),
    /// ADR-0011 Slice-S7 M-1 — a `ProcedureProvider` being registered
    /// declares a `(schema_name, procedure_name)` pair already claimed
    /// by an earlier-registered provider. Surfaced by
    /// [`SqlService::try_register_procedure_provider`]; the
    /// infallible [`SqlService::register_procedure_provider`] entry
    /// point panics on the same condition. The registration is
    /// refused — the existing provider remains bound — so the
    /// boot path can either swap the shadowed provider out or
    /// abort startup rather than let `execute_call` silently pick
    /// the first-registered one at dispatch time. See
    /// `docs/design/s7-capability-audit.md` §M-1 for the
    /// `wasmos-scheduler` vs `wasmos-scheduler-compat` footgun this
    /// closes.
    ProcedureCollision {
        schema: String,
        procedure: String,
        /// Index into `SqlService::procedure_providers` of the
        /// already-registered provider that owns the pair. Zero-
        /// based; useful for operator-side observability but MUST NOT
        /// be treated as a stable public identifier — providers'
        /// registration order is a boot-sequence detail.
        existing_provider_index: usize,
    },
}

impl std::fmt::Display for SqlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(s) => write!(f, "syntax: {s}"),
            Self::NotFound(s) => write!(f, "not found: {s}"),
            Self::Unauthorized(s) => write!(f, "unauthorized: {s}"),
            Self::PermissionDenied(s) => write!(f, "permission denied: {s}"),
            Self::InvalidArgument(s) => write!(f, "invalid argument: {s}"),
            Self::Conflict(s) => write!(f, "conflict: {s}"),
            Self::ResourceExhausted(s) => write!(f, "resource exhausted: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
            Self::ProcedureCollision {
                schema,
                procedure,
                existing_provider_index,
            } => write!(
                f,
                "procedure collision: ({schema}, {procedure}) already \
                 owned by procedure provider at index {existing_provider_index}"
            ),
        }
    }
}

impl std::error::Error for SqlError {}

/// SQL service that fronts BOTH SQLite (for wasmos.*) and DuckDB
/// (for wasmos_history.* / telemetry.*) execution against
/// registered projection providers. Public surface unchanged
/// across the slice-4 → slice-9a refactor — `new()` +
/// `register_provider()` + `refresh()` + `execute()` — with the
/// dual-engine details entirely internal.
///
/// Slice 5+ grows an explicit `connection` type when procedure
/// invocation + session state land.
pub struct SqlService {
    providers: Vec<Arc<dyn ProjectionProvider>>,
    /// External procedure providers registered via
    /// [`Self::register_procedure_provider`]. Intrinsic procedures
    /// (`wasmos.system.*`) are dispatched directly by
    /// [`Self::execute`] and don't appear here.
    procedure_providers: Vec<Arc<dyn ProcedureProvider>>,
    /// SQLite :memory: connection — home for wasmos.* relations.
    sqlite: SqliteConn,
    /// DuckDB in-memory connection — home for wasmos_history.* +
    /// telemetry.* relations.
    duckdb: DuckConn,
    /// Table → engine map maintained by `refresh()`. Populated at
    /// materialization time from each provider's schemas +
    /// [`engine_for_schema`]; consulted by [`Self::execute`] to
    /// route SELECT queries.
    ///
    /// Key format is the fully-qualified table name including the
    /// dotted schema prefix, e.g. `wasmos.system.info`. Values
    /// are the owning [`Engine`] variant.
    ///
    /// Mutex so `CALL wasmos.system.refresh()` can rebuild the map
    /// through a shared `&self` receiver — refresh needs to mutate
    /// this state, but the CALL surface passes `&self` all the
    /// way down.
    table_engines: Mutex<HashMap<String, Engine>>,
    /// Column declarations per materialized table. Populated by
    /// refresh() alongside `table_engines`. Used by slice-9b's
    /// cross-engine side-materialization to rebuild `CREATE TABLE`
    /// on the primary engine.
    table_schemas: Mutex<HashMap<String, Vec<crate::projections::ColumnDefinition>>>,
    /// Cached principal / capability snapshot passed to
    /// `ProjectionProvider::scan`. Zero values in slice 4/9a (the
    /// initial catalog has no row-level authorization); later
    /// slices grow a per-connection session context that populates
    /// these.
    principal: String,
    capabilities: Vec<String>,
    /// Slice 9c-2a — discovered WASM-authored DuckDB extensions.
    /// Populated by [`Self::with_extensions`] or
    /// [`Self::register_extension`]; installed onto the owned
    /// `duckdb::Connection` under [`Self::extensions_installed`]'s
    /// `Once` at [`Self::with_extensions`]'s tail. Stage 9c-2a's
    /// install is a stub (iterate + log); Stages 9c-2b/c grow the
    /// live wasm-load + `create_scalar_function` binding path.
    extensions: Vec<Arc<ExtensionInstance>>,
    /// One-shot install guard for [`Self::install_extensions`].
    /// Ensures the DuckDB-side registration path runs exactly once
    /// per SqlService, even if a future `refresh()` re-entry happens
    /// to touch this state.
    extensions_installed: Once,
    /// ADR-0011 Slice-S7 — the capability authority the central
    /// check in [`Self::execute_call`] consults when
    /// [`Self::enforce_capabilities`] is `true`. `None` until
    /// [`Self::attach_authority`] is called; with `enforce = false`
    /// (the default) the field is unused. Wired at boot by
    /// `bootstrap.rs` after the authority itself is opened.
    authority: Option<Arc<CapabilityAuthority>>,
    /// ADR-0011 Slice-S7 enforcement gate. `false` today (default)
    /// keeps the pre-S7 present-but-permissive behavior; flipping to
    /// `true` makes every external `ProcedureProvider::invoke` run
    /// through `authority.check(...)` before dispatch. Toggled by
    /// [`Self::set_enforce_capabilities`] — tests flip via the direct
    /// API; the operator-facing `capability-authority.enforce` config
    /// key that will drive it in production is a separate follow-on
    /// (see ADR-0011 §Rollout S7).
    enforce_capabilities: bool,
    /// ADR-0016 audit sink. Emits a single [`Outcome::Denied`] event
    /// on every central-check `Decision::Deny` returned from
    /// [`Self::check_capability`] in [`Self::execute_call`]. Constructor
    /// default is [`NullAuditSink`] with a construction-time WARN so an
    /// unwired boot path is visible in operator logs; runtime bootstrap
    /// swaps in a real per-consumer scoped sink via [`Self::with_audit`]
    /// (component-id [`crate::audit_boot::SQL_SERVICE_COMPONENT_ID`]).
    ///
    /// # Fail-closed
    ///
    /// Per ADR-0016 §Load-bearing invariants #4 the emission call is
    /// NOT wrapped in `catch_unwind` — a real sink that cannot commit
    /// is expected to panic, and that panic propagates by design (a
    /// failed audit is a failed authorization operation). Do NOT
    /// log-and-swallow.
    ///
    /// # What we deliberately do NOT audit
    ///
    /// - **Successful CALLs** — providers emit their own success
    ///   events (`chronos.job.create`, `capabilities.grant.create`,
    ///   `components.component.load`, …). Emitting a `Success` here
    ///   would double-record.
    /// - **Procedure-not-found** — a configuration bug, not
    ///   evidentiary of a policy decision.
    /// - **Argument-parse errors** — same class as not-found.
    /// - **Storage errors from providers** — the provider owns the
    ///   emission for its own failure surface.
    /// - **Successful capability checks** — evidence of deviation is
    ///   the auditable event, not confirmation.
    audit: Arc<dyn AuditSink>,
}

impl SqlService {
    /// Construct a service with an empty provider list and no
    /// materialized rows. Call [`register_provider`] to add
    /// providers, then [`refresh`] to (re)materialize.
    ///
    /// Opens both a SQLite :memory: connection and a DuckDB
    /// in-memory connection eagerly — cheap for both engines, and
    /// keeps the refresh path from having to conditionally
    /// initialize an engine based on which providers registered
    /// which schemas.
    pub fn new() -> Result<Self, SqlError> {
        Self::new_with_audit(default_null_audit_sink())
    }

    /// Same as [`Self::new`] but takes an explicit [`Arc<dyn AuditSink>`]
    /// — bootstrap wiring passes the runtime-installed scoped sink
    /// (`wasmos.sql-service`) through here so `execute_call`'s
    /// central-check deny emission lands on the real backend from the
    /// first invocation instead of the [`NullAuditSink`] default.
    ///
    /// Callers with a real sink in hand SHOULD prefer this constructor
    /// (or the sibling [`Self::with_extensions_and_audit`]) over
    /// [`Self::new`] + [`Self::with_audit`] because the two-step form
    /// still emits the construction-time WARN in [`Self::new`].
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`] — SQLite / DuckDB
    /// `open_in_memory` failures are propagated.
    pub fn new_with_audit(audit: Arc<dyn AuditSink>) -> Result<Self, SqlError> {
        let sqlite = SqliteConn::open_in_memory().map_err(map_sqlite_err)?;
        let duckdb = DuckConn::open_in_memory().map_err(map_duckdb_err)?;
        Ok(Self {
            providers: Vec::new(),
            procedure_providers: Vec::new(),
            sqlite,
            duckdb,
            table_engines: Mutex::new(HashMap::new()),
            table_schemas: Mutex::new(HashMap::new()),
            principal: "wasmos-runtime".into(),
            capabilities: Vec::new(),
            extensions: Vec::new(),
            extensions_installed: Once::new(),
            authority: None,
            enforce_capabilities: false,
            audit,
        })
    }

    /// Slice 9c-2a — construct a service with the given
    /// WASM-authored DuckDB extensions preloaded. Runs
    /// [`Self::install_extensions`] under a one-shot guard at the
    /// tail so extensions are bound onto the owned
    /// `duckdb::Connection` exactly once per service.
    ///
    /// Recovery-mode boot deliberately calls
    /// `with_extensions(Vec::new())` (or [`Self::new`], equivalent
    /// on the empty case): WASM extensions are capability-adjacent
    /// and MUST NOT run on a Failed system.
    ///
    /// Stage 9c-2a's install is a stub (iterate + log; no DuckDB
    /// binding yet). The Once guard is present so Stages 9c-2b/c
    /// grow the real binding without changing the public surface.
    pub fn with_extensions(
        extensions: Vec<ExtensionInstance>,
    ) -> Result<Self, SqlError> {
        Self::with_extensions_and_audit(extensions, default_null_audit_sink())
    }

    /// Same as [`Self::with_extensions`] but takes an explicit
    /// [`Arc<dyn AuditSink>`] — bootstrap wiring supplies the
    /// runtime-installed scoped sink so the SqlService lands on the
    /// real audit backend from the first invocation, without the
    /// two-step `.with_extensions()?.with_audit(...)` chain firing
    /// the construction-time WARN in [`Self::new`].
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::with_extensions`] — SQLite / DuckDB
    /// open failures and any [`Self::install_extensions`] error are
    /// propagated.
    pub fn with_extensions_and_audit(
        extensions: Vec<ExtensionInstance>,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, SqlError> {
        let mut svc = Self::new_with_audit(audit)?;
        for ext in extensions {
            svc.extensions.push(Arc::new(ext));
        }
        svc.install_extensions()?;
        Ok(svc)
    }

    /// Register a projection provider. Not materialized until the
    /// next [`refresh`] call.
    pub fn register_provider(&mut self, provider: Arc<dyn ProjectionProvider>) {
        self.providers.push(provider);
    }

    /// Register an external procedure provider. Intrinsic procedures
    /// (`wasmos.system.*`) are handled directly by the SqlService
    /// and don't need registration.
    ///
    /// # Panics
    ///
    /// Panics if any `(schema_name, procedure_name)` pair declared by
    /// `provider` is already owned by an earlier-registered provider
    /// — a Slice-S7 M-1 boot-guard against the
    /// `wasmos-scheduler` vs `wasmos-scheduler-compat` silent-shadow
    /// footgun. Boot callers that want to surface the collision as a
    /// clean startup error (rather than aborting the process) SHOULD
    /// use [`Self::try_register_procedure_provider`] instead. The
    /// panicking entry point is retained because every current
    /// caller assumes registration is infallible; the switch to the
    /// fallible surface is deferred to the S7 rollout of boot-error
    /// telemetry.
    pub fn register_procedure_provider(
        &mut self,
        provider: Arc<dyn ProcedureProvider>,
    ) {
        if let Err(e) = self.try_register_procedure_provider(provider) {
            panic!("register_procedure_provider: {e}");
        }
    }

    /// Fallible sibling of [`Self::register_procedure_provider`] —
    /// checks the incoming provider's declared
    /// `(schema_name, procedure_name)` pairs against every
    /// already-registered provider and returns
    /// [`SqlError::ProcedureCollision`] on the first overlap without
    /// mutating `self`. Slice-S7 M-1 (see
    /// `docs/design/s7-capability-audit.md` §M-1): closes the
    /// merge-order footgun where two boot-wireable providers claim
    /// the same schema (e.g. `wasmos-scheduler::SchedulerProcedureProvider`
    /// vs `wasmos-scheduler-compat::ChronosSchedulerCompat` both
    /// owning `wasmos.scheduler`) and `execute_call` silently picks
    /// the first-registered one.
    ///
    /// Intrinsic procedures (`wasmos.system.*` — see
    /// [`intrinsic_procedures`]) are NOT stored in
    /// `procedure_providers` and so are NOT checked here; a caller
    /// wanting to declare a provider that shadows an intrinsic would
    /// register successfully but never win dispatch, because
    /// [`Self::execute_call`] short-circuits `wasmos.system.*` to
    /// [`Self::invoke_intrinsic`] first. That is a deliberate
    /// asymmetry — intrinsics are runtime-owned, not part of the
    /// provider-registry contract.
    ///
    /// The collision walk is O(N * P_new * P_existing) where N is the
    /// number of already-registered providers; boot-time registration
    /// counts are single-digit, so no optimization is warranted.
    pub fn try_register_procedure_provider(
        &mut self,
        provider: Arc<dyn ProcedureProvider>,
    ) -> Result<(), SqlError> {
        let incoming = provider.procedures();
        for (existing_idx, existing) in self.procedure_providers.iter().enumerate() {
            for existing_def in existing.procedures() {
                for new_def in &incoming {
                    if existing_def.schema_name == new_def.schema_name
                        && existing_def.procedure_name == new_def.procedure_name
                    {
                        return Err(SqlError::ProcedureCollision {
                            schema: existing_def.schema_name.clone(),
                            procedure: existing_def.procedure_name.clone(),
                            existing_provider_index: existing_idx,
                        });
                    }
                }
            }
        }
        self.procedure_providers.push(provider);
        Ok(())
    }

    /// ADR-0016 — attach the per-consumer scoped audit sink. Runtime
    /// bootstrap calls this after
    /// [`crate::audit_boot::build_audit_wiring`] returns; the sink
    /// handed in is expected to be
    /// [`crate::audit_boot::scoped_sink(_, SQL_SERVICE_COMPONENT_ID)`]
    /// so every emitted event stamps `producer = wasmos.sql-service`.
    ///
    /// A `Self::new`-constructed SqlService starts with a
    /// [`NullAuditSink`] and a construction-time WARN; leaving that
    /// default in production means central-check deny events are
    /// discarded — set an operator-observable monitor on the boot
    /// event that names the audit-sink source.
    ///
    /// # Fail-closed
    ///
    /// Per ADR-0016 §Load-bearing invariants #4 the emission in
    /// [`Self::execute_call`] does NOT wrap `record(...)` in
    /// `catch_unwind`. A real sink that cannot commit MUST panic and
    /// the panic propagates by design.
    #[must_use]
    pub fn with_audit(mut self, audit: Arc<dyn AuditSink>) -> Self {
        self.audit = audit;
        self
    }

    /// ADR-0011 Slice-S7 — attach the capability authority the
    /// central check in [`Self::execute_call`] consults.
    ///
    /// A `None` authority + `enforce = false` (the constructor
    /// defaults) preserves the pre-S7 present-but-permissive
    /// behavior; wiring the authority alone (without flipping
    /// `enforce`) leaves it observable but inactive. The
    /// bootstrap-flip pattern is:
    ///
    /// ```ignore
    /// sql.attach_authority(authority.clone());
    /// // ...register providers...
    /// sql.set_enforce_capabilities(true); // S7 flip
    /// ```
    ///
    /// Replacing the authority is legal (the field is set-wins) but
    /// unusual in production: a running system's authority is the
    /// ground truth for who can do what, and swapping it out mid-flight
    /// is a security-relevant event that the caller MUST audit itself.
    pub fn attach_authority(&mut self, authority: Arc<CapabilityAuthority>) {
        self.authority = Some(authority);
    }

    /// ADR-0011 Slice-S7 — set the central-enforcement flag.
    ///
    /// Default is `false`; flipping to `true` makes every external
    /// [`ProcedureProvider::invoke`] run through `authority.check(...)`
    /// against the procedure's declared `required_capability` before
    /// dispatch. With `enforce = true` and no authority attached, the
    /// check treats the missing authority as "no grants" and denies
    /// every CALL — deliberate, so a misconfigured boot fails closed
    /// rather than silently permitting.
    ///
    /// Tests flip this via the direct API. Production plumbing under
    /// the `capability-authority.enforce` config key is a separate
    /// follow-on (ADR-0011 §Rollout S7).
    pub fn set_enforce_capabilities(&mut self, enforce: bool) {
        self.enforce_capabilities = enforce;
    }

    /// Whether the S7 central-enforcement gate is currently on. Test
    /// + observability accessor; production callers pin the value via
    /// [`Self::set_enforce_capabilities`] and don't need to read it
    /// back.
    #[must_use]
    pub fn enforce_capabilities(&self) -> bool {
        self.enforce_capabilities
    }

    /// Snapshot the current procedure-provider vector for the
    /// scheduler's re-entrant dispatcher (ADR-0013). Returned as a
    /// fresh `Vec` so the caller can hand it into
    /// `Arc<dyn ProcedureDispatcher>` construction without borrowing
    /// this SqlService. Each element is an `Arc<dyn ProcedureProvider>`
    /// — cheap to clone; the resulting snapshot shares live state
    /// with this SqlService.
    ///
    /// Providers registered AFTER the snapshot are not visible
    /// through it — the scheduler's dispatcher snapshot is taken
    /// once at boot after the service-graph finishes registering,
    /// which covers every provider in the current architecture.
    #[must_use]
    pub fn procedure_providers_snapshot(&self) -> Vec<Arc<dyn ProcedureProvider>> {
        self.procedure_providers.clone()
    }

    /// Snapshot the attached capability authority for the scheduler
    /// dispatcher's central-check path. Returns `None` when no
    /// authority has been attached (test paths); production boot
    /// always attaches one via
    /// [`Self::attach_authority`] before constructing the
    /// dispatcher.
    #[must_use]
    pub fn authority_snapshot(&self) -> Option<Arc<CapabilityAuthority>> {
        self.authority.clone()
    }

    /// Set the invocation principal for subsequent CALLs. Wire form
    /// is `"kind:id"` (e.g. `"user:alice"`, `"component:abc-123"`);
    /// bare strings fall back to `PrincipalKind::Service` per the
    /// legacy convention. Tests use this to exercise per-principal
    /// authority.check() semantics under `enforce = true`; production
    /// wiring pins the principal at construction (default
    /// `service:wasmos-runtime`) and flows caller identity through
    /// dedicated session-attached SqlService handles later.
    pub fn set_principal(&mut self, principal: impl Into<String>) {
        self.principal = principal.into();
    }

    /// Slice 9c-2a — register a WASM-authored DuckDB extension for
    /// later installation. Parity with
    /// [`Self::register_procedure_provider`] for the deferred-install
    /// path. The extension does not bind onto the owned
    /// `duckdb::Connection` until [`Self::install_extensions`] runs.
    ///
    /// Prefer [`Self::with_extensions`] when the extensions are
    /// known at construction time — it batches install into the
    /// same one-shot pass the boot path uses.
    pub fn register_extension(&mut self, extension: ExtensionInstance) {
        self.extensions.push(Arc::new(extension));
    }

    /// Number of registered extensions. Public for the bootstrap
    /// boot-event emitter and future `wasmos.system.sql_extensions`
    /// projection.
    pub fn extensions_len(&self) -> usize {
        self.extensions.len()
    }

    /// Iterator over registered extensions. Stable public accessor
    /// for the eventual `wasmos.system.sql_extensions` projection
    /// (Stage 9c-3).
    pub fn extensions(&self) -> impl Iterator<Item = &ExtensionInstance> + '_ {
        self.extensions.iter().map(|arc| arc.as_ref())
    }

    /// Slice 9c-2a — install every registered extension onto the
    /// owned `duckdb::Connection`. STAGE 9c-2a IS A STUB: iterates
    /// and logs; no DuckDB binding yet. Stage 9c-2c grows this into
    /// the real `create_scalar_function` call.
    ///
    /// Wrapped in `Once::call_once` so re-entry through a future
    /// `refresh()` cycle cannot re-register a scalar function and
    /// trigger DuckDB's duplicate-registration error.
    ///
    /// Never fails today (Stage 9c-2a install is infallible logging);
    /// the `Result` return is kept so Stage 9c-2c's real install can
    /// surface DuckDB errors without a signature bump.
    pub fn install_extensions(&self) -> Result<(), SqlError> {
        // Materialize a &self capture so the Once closure can log
        // details without threading data through call_once's opaque
        // Fn boundary.
        let mut install_result: Result<(), SqlError> = Ok(());
        self.extensions_installed.call_once(|| {
            log::info!(
                target: "wasmos.sql.extension",
                "installing {} SQL extension(s) (stage 9c-2a stub — no DuckDB binding yet)",
                self.extensions.len(),
            );
            for ext in &self.extensions {
                log::info!(
                    target: "wasmos.sql.extension",
                    "sql extension registered: name={} path={} size={}B (install deferred to slice 9c-2c)",
                    ext.name(),
                    ext.path().display(),
                    ext.size_bytes(),
                );
            }
            // Stage 9c-2c will call
            //   `self.duckdb.create_scalar_function(...)`
            // for each scalar registration harvested from the
            // ducklink `ExtensionInstance::drain_pending()`. Failures
            // will surface into `install_result` via a mutex-guarded
            // capture (or a redesign that hoists the loop OUT of the
            // Once closure). Left as-is for the stub — no failure
            // path exists yet.
            install_result = Ok(());
        });
        install_result
    }

    /// (Re)materialize every registered relation into the engine
    /// its schema owns per [`engine_for_schema`]. Drops any
    /// previously-materialized tables with the same name so
    /// re-refresh is idempotent — callers can update a provider's
    /// data by re-registering and refreshing.
    ///
    /// The `table_engines` map is rebuilt from scratch each call so
    /// an engine-assignment change (a schema moved from wasmos.* to
    /// wasmos_history.*, or vice versa) picks up cleanly.
    ///
    /// Takes `&self` rather than `&mut self` so it can run from the
    /// intrinsic `CALL wasmos.system.refresh()` dispatch path (which
    /// only holds `&self` from execute()). The state that changes
    /// lives behind a Mutex (`table_engines`) or uses interior
    /// mutability (sqlite / duckdb connections use their own
    /// internal synchronization).
    pub fn refresh(&self) -> Result<(), SqlError> {
        let mut engines_map = self
            .table_engines
            .lock()
            .expect("table_engines mutex poisoned");
        engines_map.clear();
        let mut schemas_map = self
            .table_schemas
            .lock()
            .expect("table_schemas mutex poisoned");
        schemas_map.clear();
        // Collect per-relation work in one pass so we can iterate
        // without holding a borrow on `self.providers` across engine
        // calls (borrow-checker friendly + easier reasoning about
        // ordering).
        let mut work: Vec<(
            String,
            Engine,
            Vec<crate::projections::ColumnDefinition>,
            Vec<crate::projections::Row>,
        )> = Vec::new();
        for provider in &self.providers {
            for schema in provider.schemas() {
                let engine = engine_for_schema(&schema.schema_name);
                for relation in schema.relations {
                    let qualified = format!(
                        "{}.{}",
                        schema.schema_name, relation.relation_name
                    );
                    let scan_req = ScanRequest {
                        schema_name: schema.schema_name.clone(),
                        relation_name: relation.relation_name.clone(),
                        filter: None,
                        limit: None,
                        principal: self.principal.clone(),
                        capabilities: self.capabilities.clone(),
                    };
                    let stream =
                        provider.scan(&scan_req).map_err(map_projection_err)?;
                    work.push((qualified, engine, relation.columns, stream.rows));
                }
            }
        }
        for (qualified, engine, columns, rows) in work {
            match engine {
                Engine::Sqlite => {
                    self.materialize_sqlite(&qualified, &columns, rows)?
                }
                Engine::DuckDb => {
                    self.materialize_duckdb(&qualified, &columns, rows)?
                }
            }
            engines_map.insert(qualified.clone(), engine);
            schemas_map.insert(qualified, columns);
        }
        Ok(())
    }

    fn materialize_sqlite(
        &self,
        qualified: &str,
        columns: &[crate::projections::ColumnDefinition],
        rows: Vec<crate::projections::Row>,
    ) -> Result<(), SqlError> {
        let drop_sql = format!("DROP TABLE IF EXISTS \"{qualified}\";");
        self.sqlite.execute_batch(&drop_sql).map_err(map_sqlite_err)?;
        let create_sql = build_create_table_sql(qualified, columns);
        self.sqlite.execute_batch(&create_sql).map_err(map_sqlite_err)?;
        if rows.is_empty() {
            return Ok(());
        }
        let insert_sql = build_insert_sql(qualified, columns.len());
        for row in rows {
            let mut stmt =
                self.sqlite.prepare(&insert_sql).map_err(map_sqlite_err)?;
            let params: Vec<SqliteValue> =
                row.columns.into_iter().map(value_to_sqlite).collect();
            stmt.bind_all(&params).map_err(map_sqlite_err)?;
            match stmt.step().map_err(map_sqlite_err)? {
                StepResult::Done => {}
                StepResult::Row => {
                    return Err(SqlError::Internal(
                        "INSERT unexpectedly returned a row".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn materialize_duckdb(
        &self,
        qualified: &str,
        columns: &[crate::projections::ColumnDefinition],
        rows: Vec<crate::projections::Row>,
    ) -> Result<(), SqlError> {
        // DuckDB accepts quoted-dotted identifiers in DDL, matching
        // the SQLite path.
        let drop_sql = format!("DROP TABLE IF EXISTS \"{qualified}\"");
        self.duckdb.execute(&drop_sql, []).map_err(map_duckdb_err)?;
        let create_sql = build_create_table_sql_duckdb(qualified, columns);
        self.duckdb.execute(&create_sql, []).map_err(map_duckdb_err)?;
        if rows.is_empty() {
            return Ok(());
        }
        let insert_sql = build_insert_sql(qualified, columns.len());
        for row in rows {
            let params: Vec<DuckValue> =
                row.columns.into_iter().map(value_to_duckdb).collect();
            self.duckdb
                .execute(&insert_sql, duckdb::params_from_iter(params))
                .map_err(map_duckdb_err)?;
        }
        Ok(())
    }

    /// Execute a SQL query. For SELECT / DML, extracts quoted table
    /// references from the SQL text, looks up each in the table→
    /// engine map, and routes the query to the appropriate engine.
    ///
    /// Cross-engine queries (slice 9b) — refs span both engines —
    /// pick a **primary** engine (whichever owns more refs; ties
    /// break toward SQLite for consistency with the zero-known-ref
    /// default) and side-materialize the non-primary tables into
    /// the primary engine as temp copies. Temp copies drop when
    /// the query returns via [`TempTableGuard`]'s `Drop`. Cost is
    /// proportional to the non-primary side's row count — cheap for
    /// wasmos-catalog-size data, meaningful for real analytical
    /// scans.
    ///
    /// Queries with no known table reference (`PRAGMA`,
    /// `sqlite_master` queries, expression evaluation) default to
    /// SQLite — the same behavior slices 4-8 exhibited.
    ///
    /// CALL statements route through [`Self::execute_call`] instead
    /// — dispatched to the intrinsic `wasmos.system.*` procedure
    /// set or to registered [`ProcedureProvider`]s (slice 11).
    pub fn execute(&self, sql: &str) -> Result<QueryResult, SqlError> {
        // Detect CALL prefix before routing — CALL doesn't reference
        // catalog tables, and running it through the query router
        // would default to SQLite (wrong) or fail (also wrong).
        if is_call_statement(sql) {
            return self.execute_call(sql);
        }

        // Extract refs + their engines, then decide the routing
        // strategy in one shot.
        let refs = extract_quoted_refs(sql);
        let ref_engines = self.classify_refs(&refs);

        let unique: std::collections::BTreeSet<Engine> =
            ref_engines.iter().map(|(_, e)| *e).collect();

        match unique.len() {
            // No known refs → default to SQLite (unchanged from
            // slices 4-8; catches PRAGMA / sqlite_master / etc).
            0 => self.execute_sqlite(sql),
            // Single engine → straight dispatch.
            1 => match unique.into_iter().next().unwrap() {
                Engine::Sqlite => self.execute_sqlite(sql),
                Engine::DuckDb => self.execute_duckdb(sql),
            },
            // Cross-engine → pick primary, side-materialize the
            // non-primary refs, run the query, drop temps via
            // guard.
            _ => self.execute_cross_engine(sql, &ref_engines),
        }
    }

    /// Look up which engine (if any) owns each table ref. Refs not
    /// in the map are omitted from the result — they'll flow through
    /// the default-Sqlite path.
    fn classify_refs(&self, refs: &[String]) -> Vec<(String, Engine)> {
        let engines_map = self
            .table_engines
            .lock()
            .expect("table_engines mutex poisoned");
        refs.iter()
            .filter_map(|r| engines_map.get(r).map(|&e| (r.clone(), e)))
            .collect()
    }

    /// Side-materialize non-primary tables into the primary engine,
    /// run the query, drop temps. Primary engine is whichever owns
    /// more refs; ties break toward SQLite.
    fn execute_cross_engine(
        &self,
        sql: &str,
        ref_engines: &[(String, Engine)],
    ) -> Result<QueryResult, SqlError> {
        let primary = choose_primary_engine(ref_engines);
        let non_primary: Vec<&(String, Engine)> =
            ref_engines.iter().filter(|(_, e)| *e != primary).collect();

        let mut guards: Vec<TempTableGuard<'_>> = Vec::with_capacity(non_primary.len());
        for (table, src_engine) in non_primary {
            guards.push(self.materialize_into_primary(*src_engine, primary, table)?);
        }

        let result = match primary {
            Engine::Sqlite => self.execute_sqlite(sql),
            Engine::DuckDb => self.execute_duckdb(sql),
        };
        // Explicit drop is not required — Rust drops `guards` at
        // scope end — but the sequencing here matters for
        // documentation: temps live until AFTER the query returns.
        drop(guards);
        result
    }

    /// Read all rows from `table` on `src_engine`, then CREATE
    /// TABLE + INSERT them into the primary engine under the same
    /// quoted name. Returns a guard that drops the temp copy on
    /// scope exit.
    fn materialize_into_primary(
        &self,
        src_engine: Engine,
        dst_engine: Engine,
        table: &str,
    ) -> Result<TempTableGuard<'_>, SqlError> {
        // Grab the column schema captured by refresh().
        let columns = {
            let schemas_map = self
                .table_schemas
                .lock()
                .expect("table_schemas mutex poisoned");
            schemas_map.get(table).cloned().ok_or_else(|| {
                SqlError::Internal(format!(
                    "cross-engine: no captured column schema for {table}"
                ))
            })?
        };

        // Read all rows from the source engine's copy. Uses the
        // same SELECT * codegen we'd expose to callers, but stays
        // internal.
        let scan_sql = format!("SELECT * FROM \"{table}\"");
        let src = match src_engine {
            Engine::Sqlite => self.execute_sqlite(&scan_sql)?,
            Engine::DuckDb => self.execute_duckdb(&scan_sql)?,
        };
        let rows: Vec<crate::projections::Row> = src
            .rows
            .into_iter()
            .map(|columns| crate::projections::Row { columns })
            .collect();

        // Materialize into the destination engine using the same
        // path refresh() takes.
        match dst_engine {
            Engine::Sqlite => self.materialize_sqlite(table, &columns, rows)?,
            Engine::DuckDb => self.materialize_duckdb(table, &columns, rows)?,
        }

        Ok(TempTableGuard {
            service: self,
            engine: dst_engine,
            table: table.to_string(),
        })
    }

    fn execute_sqlite(&self, sql: &str) -> Result<QueryResult, SqlError> {
        let mut stmt = self.sqlite.prepare(sql).map_err(map_sqlite_err)?;
        let column_count = stmt.column_count();
        let column_names: Vec<String> = stmt.column_names();

        // Empty column list is DML (INSERT / UPDATE / DELETE / DDL);
        // step through to completion and report the change count via
        // sqlite3_changes on the connection.
        if column_count == 0 {
            loop {
                match stmt.step().map_err(map_sqlite_err)? {
                    StepResult::Done => break,
                    StepResult::Row => {
                        // Non-select statement returning a row is
                        // unusual; consume and continue.
                    }
                }
            }
            let affected = self.sqlite.changes();
            return Ok(QueryResult {
                column_names: Vec::new(),
                rows: Vec::new(),
                rows_affected: affected as u64,
            });
        }

        let mut rows_out: Vec<Vec<Value>> = Vec::new();
        loop {
            match stmt.step().map_err(map_sqlite_err)? {
                StepResult::Row => {
                    let mut values = Vec::with_capacity(column_count);
                    for i in 0..column_count {
                        values.push(sqlite_to_value(stmt.column_value(i)));
                    }
                    rows_out.push(values);
                }
                StepResult::Done => break,
            }
        }

        Ok(QueryResult {
            column_names,
            rows: rows_out,
            rows_affected: 0,
        })
    }

    fn execute_duckdb(&self, sql: &str) -> Result<QueryResult, SqlError> {
        let mut stmt = self.duckdb.prepare(sql).map_err(map_duckdb_err)?;
        // DuckDB requires the statement to be executed before
        // column_count / column_name return sensible values. query()
        // is the executor for SELECT-shaped statements; DML uses
        // execute() and reports affected rows separately.
        //
        // Distinguish by looking at the SQL prefix — good enough for
        // slice 9a's controlled inputs (all queries flow from
        // in-process callers, no user-typed DML today). A more
        // principled approach parses the statement kind; falls out of
        // the sqlparser adoption in slice 9b or later.
        let is_query = looks_like_select_or_metadata(sql);
        if !is_query {
            let affected = self
                .duckdb
                .execute(sql, [])
                .map_err(map_duckdb_err)?;
            return Ok(QueryResult {
                column_names: Vec::new(),
                rows: Vec::new(),
                rows_affected: affected as u64,
            });
        }

        // query() executes and returns a Rows iterator. Column
        // metadata comes from the iterator once we've established
        // the query ran.
        let mut rows_iter = stmt.query([]).map_err(map_duckdb_err)?;
        let column_count = rows_iter.as_ref().map(|s| s.column_count()).unwrap_or(0);
        let column_names: Vec<String> = rows_iter
            .as_ref()
            .map(|s| {
                (0..s.column_count())
                    .map(|i| s.column_name(i).cloned().unwrap_or_default())
                    .collect()
            })
            .unwrap_or_default();

        let mut rows_out: Vec<Vec<Value>> = Vec::new();
        while let Some(row) = rows_iter.next().map_err(map_duckdb_err)? {
            let mut values = Vec::with_capacity(column_count);
            for i in 0..column_count {
                let dv: DuckValue = row.get(i).map_err(map_duckdb_err)?;
                values.push(duckdb_to_value(dv));
            }
            rows_out.push(values);
        }

        Ok(QueryResult {
            column_names,
            rows: rows_out,
            rows_affected: 0,
        })
    }

    /// Route a CALL statement to either an intrinsic procedure or
    /// a registered external [`ProcedureProvider`]. Slice 11 ships
    /// with one intrinsic (`wasmos.system.refresh`); external
    /// providers register via [`Self::register_procedure_provider`].
    ///
    /// Central authorization would check the procedure's
    /// `required_capability` against the session's capability set
    /// here; slice 11 stubs this as always-allow (the intrinsic
    /// refresh + the mock test provider both accept any principal),
    /// with real capability enforcement landing alongside the
    /// capability authority service.
    fn execute_call(&self, sql: &str) -> Result<QueryResult, SqlError> {
        let (schema, procedure, args) = parse_call(sql)?;
        let fqn = format!("{schema}.{procedure}");

        let ctx = InvocationContext {
            principal: self.principal.clone(),
            capabilities: self.capabilities.clone(),
            // Slice 11 stub — future slices grow real per-invocation
            // correlation ids threaded through audit.
            correlation_id: format!("corr-{fqn}"),
            operation_id: None,
            // SqlService callers do not currently mint per-CALL
            // cancellation tokens — a fresh un-raised token is the
            // no-op shape. Long-running caller paths that want to
            // wire real cancellation should mint one out-of-band and
            // stash it here (future work: session-scoped abort).
            cancel: Default::default(),
        };

        // Try intrinsic dispatch first. Intrinsic procedures live
        // on the SqlService directly since they operate on its own
        // state; external procedures fall through to the provider
        // registry.
        if schema == "wasmos.system" {
            return self.invoke_intrinsic(&procedure, &args, &ctx);
        }

        // External-provider dispatch.
        for p in &self.procedure_providers {
            for def in p.procedures() {
                if def.schema_name == schema && def.procedure_name == procedure {
                    // ADR-0011 Slice-S7 central capability check.
                    // enforce=false (default) preserves the pre-S7
                    // present-but-permissive posture — declared
                    // required_capability strings travel unenforced.
                    // enforce=true + no authority = fail-closed
                    // (deliberately: a misconfigured boot refuses
                    // CALLs rather than silently permitting).
                    if self.enforce_capabilities {
                        let decision = self.check_capability(&def, &ctx);
                        if let Decision::Deny(reason) = decision {
                            log::info!(
                                target: "wasmos.sql.capability_check",
                                "CALL {fqn} denied by capability-authority: {reason}"
                            );
                            // ADR-0016 emission — the ONE evidentiary
                            // event SqlService owns that no provider
                            // can emit (the denial precedes any
                            // provider dispatch). Outcome::Denied per
                            // ADR-0016 §Field conventions — the deny
                            // came from policy, not from the
                            // caller-side attempt failing to
                            // complete. Per invariant #4 the emission
                            // is NOT wrapped in `catch_unwind`; a
                            // real sink that cannot commit panics and
                            // the panic propagates by design.
                            self.audit.record(
                                AuditEvent::new(
                                    "wasmos.sql-service.call.denied",
                                    "check-capability",
                                    Outcome::Denied,
                                )
                                .with_subject(self.principal.clone())
                                .with_resource(format!("call:{schema}.{procedure}"))
                                .with_field(
                                    "required-capability",
                                    def.required_capability.clone(),
                                )
                                .with_field("deny-reason", reason.clone()),
                            );
                            return Err(SqlError::PermissionDenied(reason));
                        }
                    }
                    let result = p.invoke(&procedure, &args, &ctx).map_err(|e| {
                        map_procedure_err(e, &fqn)
                    })?;
                    return Ok(procedure_result_to_query_result(result));
                }
            }
        }

        Err(SqlError::NotFound(format!("procedure not found: {fqn}")))
    }

    /// Re-entrant dispatch entry point — same routing as
    /// [`Self::execute_call`] but bypasses the string-based CALL
    /// parser. Used by the scheduler's re-entrant
    /// [`ProcedureDispatcher`] path (ADR-0013) so a job whose target
    /// is `"schema.procedure"` runs through exactly the same central
    /// capability check + provider routing an external CALL would,
    /// without going through the fragile arg-splitting parser
    /// [`parse_call`] applies. Also lets the caller supply an
    /// [`InvocationContext`] carrying the job owner's principal
    /// rather than the SqlService's default principal — the
    /// scheduler firing runs UNDER the job owner, not the scheduler
    /// process's identity.
    ///
    /// Result mapping mirrors [`Self::execute_call`]: intrinsic
    /// `wasmos.system.*` procedures short-circuit through
    /// [`Self::invoke_intrinsic`]; external providers fan out
    /// through `procedure_providers`. Central capability enforcement
    /// applies iff [`Self::enforce_capabilities`] is `true` — the
    /// re-entrant path is treated identically to an external CALL
    /// so the audit trail is uniform.
    ///
    /// # Errors
    ///
    /// Returns [`ProcedureError`] variants directly (rather than the
    /// wrapping [`SqlError`] `execute_call` returns) so callers on
    /// the trait-object [`ProcedureDispatcher`] boundary don't have
    /// to re-map error taxonomies.
    pub fn dispatch_procedure(
        &self,
        schema: &str,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        // Intrinsic short-circuit. Same rule execute_call applies —
        // wasmos.system.* is owned by the SqlService itself.
        if schema == "wasmos.system" {
            return self
                .invoke_intrinsic(procedure, arguments, context)
                .map(|_qr| ProcedureResult::Void)
                .map_err(|e| ProcedureError::Internal(e.to_string()));
        }

        for p in &self.procedure_providers {
            for def in p.procedures() {
                if def.schema_name == schema && def.procedure_name == procedure {
                    // ADR-0011 Slice-S7 central capability check.
                    // The re-entrant path runs the same enforcement
                    // an external CALL would — a scheduler firing is
                    // an authorized invocation, not a bypass.
                    if self.enforce_capabilities {
                        let decision = self.check_capability(&def, context);
                        if let Decision::Deny(reason) = decision {
                            log::info!(
                                target: "wasmos.sql.capability_check",
                                "dispatch {schema}.{procedure} denied by capability-authority: {reason}"
                            );
                            return Err(ProcedureError::Unauthorized);
                        }
                    }
                    return p.invoke(procedure, arguments, context);
                }
            }
        }
        Err(ProcedureError::NotFound)
    }

    /// Invoke an intrinsic procedure implemented directly by the
    /// SqlService. These operate on SqlService state and thus can't
    /// register as external providers without a circular reference.
    fn invoke_intrinsic(
        &self,
        procedure: &str,
        _args: &[Value],
        _ctx: &InvocationContext,
    ) -> Result<QueryResult, SqlError> {
        match procedure {
            "refresh" => {
                self.refresh()?;
                Ok(QueryResult {
                    column_names: Vec::new(),
                    rows: Vec::new(),
                    rows_affected: 0,
                })
            }
            _ => Err(SqlError::NotFound(format!(
                "unknown intrinsic procedure: wasmos.system.{procedure}"
            ))),
        }
    }

    /// ADR-0011 Slice-S7 — check whether the current invocation is
    /// permitted to fire the given procedure. Returns `Decision::Deny`
    /// on any failure path so the caller only has to inspect the
    /// variant (no need to distinguish "no authority" from "malformed
    /// capability" from "no matching grant" at the call site — the
    /// reason string carries that detail for operator observability).
    ///
    /// Empty constraint list — the CALL path doesn't yet thread
    /// per-invocation constraints through (that's a Slice-12+ typed-
    /// parameters concern). Matching against grants with constraints
    /// therefore only succeeds when the grant itself was recorded
    /// with an empty constraint set. Once typed parameters land, the
    /// InvocationContext will carry a `Vec<Constraint>` and this
    /// helper will forward it.
    fn check_capability(
        &self,
        def: &ProcedureDefinition,
        _ctx: &InvocationContext,
    ) -> Decision {
        let authority = match &self.authority {
            Some(a) => a,
            None => {
                return Decision::Deny(
                    "capability-authority: enforcement enabled but no authority attached (fail-closed)"
                        .into(),
                );
            }
        };
        let capability = match CapabilityId::new(&def.required_capability) {
            Ok(c) => c,
            Err(e) => {
                return Decision::Deny(format!(
                    "malformed required_capability on {}.{}: {} ({:?})",
                    def.schema_name, def.procedure_name, def.required_capability, e
                ));
            }
        };
        let principal = parse_principal_wire(&self.principal);
        authority.check(&principal, &capability, &[])
    }

    /// Enumerate intrinsic + external procedure definitions. Useful
    /// for a future `wasmos.sql.procedures` projection.
    pub fn procedures(&self) -> Vec<ProcedureDefinition> {
        let mut out: Vec<ProcedureDefinition> = intrinsic_procedures();
        for p in &self.procedure_providers {
            out.extend(p.procedures());
        }
        out
    }
}

/// Parse a stringly-typed principal wire form into the typed
/// Construct a [`NullAuditSink`]-backed handle for the default
/// [`SqlService::new`] / [`SqlService::with_extensions`] constructor
/// path, emitting a WARN so operators see the drift.
///
/// [`NullAuditSink`] itself also emits a WARN on its first
/// [`AuditSink::record`] call — the two are complementary. This warn
/// fires at construction so the operator sees the default even on a
/// service that never handles a CALL; the record-time warn on
/// `NullAuditSink` fires when something is actually being dropped on
/// the floor. Mirrors the shape `wasmos-component-manager`'s and
/// `wasmos-capability-authority`'s `default_null_audit_sink` ship.
///
/// Callers that supply their own sink through the sibling
/// [`SqlService::new_with_audit`] / [`SqlService::with_extensions_and_audit`]
/// constructors do NOT hit this helper — that path stays quiet.
fn default_null_audit_sink() -> Arc<dyn AuditSink> {
    log::warn!(
        target: "wasmos.sql.audit",
        "SqlService constructed with NullAuditSink — central-check \
         deny events will be discarded until a real audit sink is \
         wired via SqlService::with_audit (ADR-0016)."
    );
    Arc::new(NullAuditSink::new())
}

/// [`Principal`] the authority's `check(...)` API expects. Wire
/// form is `"kind:id"` (e.g. `"user:alice"`); bare strings without
/// a recognized `kind:` prefix fall back to `PrincipalKind::Service`
/// so legacy callers (the default `"wasmos-runtime"` principal
/// SqlService uses when no operator sets one) still produce a
/// well-typed Principal rather than crashing the check.
fn parse_principal_wire(raw: &str) -> Principal {
    if let Some((kind_str, id)) = raw.split_once(':') {
        if !id.is_empty() {
            let kind = match kind_str {
                "boot" => Some(PrincipalKind::Boot),
                "component" => Some(PrincipalKind::Component),
                "session" => Some(PrincipalKind::Session),
                "service" => Some(PrincipalKind::Service),
                "user" => Some(PrincipalKind::User),
                _ => None,
            };
            if let Some(kind) = kind {
                return Principal::new(kind, id);
            }
        }
    }
    Principal::service(raw)
}

/// Pick the primary engine for a cross-engine query. Heuristic:
/// whichever engine owns more of the referenced tables. Ties break
/// toward SQLite for consistency with the zero-known-ref default —
/// callers who need DuckDB as primary can arrange for their query
/// to reference more DuckDB tables (usually the natural shape when
/// analytical data is the query's real target).
fn choose_primary_engine(ref_engines: &[(String, Engine)]) -> Engine {
    let (mut sqlite_count, mut duckdb_count) = (0u32, 0u32);
    for (_, e) in ref_engines {
        match e {
            Engine::Sqlite => sqlite_count += 1,
            Engine::DuckDb => duckdb_count += 1,
        }
    }
    if duckdb_count > sqlite_count {
        Engine::DuckDb
    } else {
        Engine::Sqlite
    }
}

/// RAII guard that drops a side-materialized temp table when it
/// falls out of scope. Kept alive across the primary-engine
/// execute() so the temp survives the query lifetime.
///
/// Ignores drop errors deliberately — if the DROP fails at scope
/// exit, the underlying engine will surface the leaked table on
/// next refresh() (which does DROP TABLE IF EXISTS first). Never
/// panics from Drop.
struct TempTableGuard<'a> {
    service: &'a SqlService,
    engine: Engine,
    table: String,
}

impl Drop for TempTableGuard<'_> {
    fn drop(&mut self) {
        let sql = format!("DROP TABLE IF EXISTS \"{}\"", self.table);
        match self.engine {
            Engine::Sqlite => {
                let _ = self.service.sqlite.execute_batch(&sql);
            }
            Engine::DuckDb => {
                let _ = self.service.duckdb.execute(&sql, []);
            }
        }
    }
}

/// Intrinsic procedures the SqlService hosts directly. Slice 11
/// ships `wasmos.system.refresh`; the same list backs both the
/// dispatch table and the eventual `wasmos.sql.procedures`
/// projection.
fn intrinsic_procedures() -> Vec<ProcedureDefinition> {
    vec![ProcedureDefinition {
        schema_name: "wasmos.system".into(),
        procedure_name: "refresh".into(),
        parameters: Vec::new(),
        returns: Some(ReturnShape {
            shape_kind: "void".into(),
        }),
        // ADR-0012 grammar: `<namespace>:<subsystem>/<action>`.
        // The old dotted form `wasmos.system.admin` (a) collides
        // visually with the SQL CALL name and (b) would never match
        // an operator-seeded grant written in the ADR grammar. The
        // `wasmos.system` schema is short-circuited to intrinsic
        // dispatch BEFORE `check_capability`, so the malformed
        // string was inert in production — but authoring it here
        // trained the pattern and broke the `wasmos.sql.procedures`
        // projection contract. See S7 audit H-1
        // (docs/design/s7-capability-audit.md) and the grammar test
        // `every_required_capability_matches_adr_0012_grammar` in
        // this file.
        required_capability: "wasmos:system/admin".into(),
        // Refresh is idempotent — re-materialization is safe to
        // retry; the second call produces the same catalog state.
        execution_class: ExecutionClass::Idempotent,
    }]
}

/// True iff the SQL text is a CALL statement. Case-insensitive
/// prefix match on the trimmed input; adequate for slice 11 since
/// callers feed the SqlService controlled text.
fn is_call_statement(sql: &str) -> bool {
    let trimmed = sql.trim_start();
    if trimmed.len() < 5 {
        return false;
    }
    trimmed[..5].eq_ignore_ascii_case("call ")
        || trimmed[..4].eq_ignore_ascii_case("call")
            && matches!(trimmed.as_bytes().get(4), Some(b'\t' | b'\n' | b'('))
}

/// Parse `CALL "schema.procedure"()` or `CALL schema.procedure(arg,
/// arg)` into (schema, procedure, args). Slice 11 supports:
///
/// - Fully-qualified quoted names: `CALL "wasmos.system.refresh"()`
/// - Fully-qualified unquoted names: `CALL wasmos.system.refresh()`
/// - Argument literals: single-quoted strings, integers, floats,
///   `NULL` (case-insensitive)
///
/// Both the `(...)` scan and the argument split honour SQL single-
/// quote strings: commas and parens inside `'...'` are literal. An
/// embedded single quote is written as `''` (SQL-standard); backslash
/// escapes are deliberately NOT supported because SQL does not treat
/// `\` as an escape inside single-quoted string literals.
///
/// Real SQL parsing lands with sqlparser-rs adoption; this parser is
/// deliberately narrow — enough to route the CALL surface's controlled
/// callers correctly, including scheduler triggers and capability
/// constraint JSON literals whose payloads contain commas.
fn parse_call(sql: &str) -> Result<(String, String, Vec<Value>), SqlError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    // Strip the CALL keyword.
    if trimmed.len() < 4 || !trimmed[..4].eq_ignore_ascii_case("call") {
        return Err(SqlError::Syntax(format!(
            "expected CALL statement, got: {sql}"
        )));
    }
    let rest = trimmed[4..].trim_start();

    // Find opening paren — but only outside a single-quoted string,
    // in case a bizarre future FQN quoting scheme puts one there.
    // Practically the FQN doesn't contain `'`, but scanning quote-
    // aware here costs nothing and keeps the two paren-scanning paths
    // consistent.
    let paren_open = find_unquoted(rest, b'(').ok_or_else(|| {
        SqlError::Syntax("CALL: missing '('".into())
    })?;
    let fqn_raw = rest[..paren_open].trim();

    // Locate the matching close paren scanning quote-aware from after
    // the open. Anything after the close paren must be whitespace (or
    // already-trimmed trailing `;`) — reject stray tokens rather than
    // silently ignoring them.
    let after_open = &rest[paren_open + 1..];
    let close_offset = find_unquoted(after_open, b')').ok_or_else(|| {
        SqlError::Syntax("CALL: missing ')'".into())
    })?;
    let args_raw = after_open[..close_offset].trim();
    let tail = after_open[close_offset + 1..].trim();
    if !tail.is_empty() {
        return Err(SqlError::Syntax(format!(
            "CALL: unexpected trailing tokens after ')': {tail}"
        )));
    }

    // Unquote the FQN if quoted.
    let fqn = if fqn_raw.starts_with('"') && fqn_raw.ends_with('"') && fqn_raw.len() >= 2 {
        &fqn_raw[1..fqn_raw.len() - 1]
    } else {
        fqn_raw
    };

    // Split fully-qualified name on the LAST dot: everything before is
    // the schema, last segment is the procedure. Handles nested
    // schema names like `wasmos.system.refresh` → schema=
    // `wasmos.system`, procedure=`refresh`.
    let last_dot = fqn
        .rfind('.')
        .ok_or_else(|| SqlError::Syntax(format!("CALL: name missing schema: {fqn}")))?;
    let schema = fqn[..last_dot].to_string();
    let procedure = fqn[last_dot + 1..].to_string();

    // Parse args — supports single-quoted strings (with `''` escape),
    // integers, floats, and `NULL`.
    let args = if args_raw.is_empty() {
        Vec::new()
    } else {
        parse_call_args(args_raw)?
    };

    Ok((schema, procedure, args))
}

/// Locate the first occurrence of `needle` in `s` that is NOT inside a
/// single-quoted string. `''` is treated as an escaped single quote
/// (SQL-standard), so it does NOT close the string. Returns `None`
/// when the byte is absent, or when the string it would fall in is
/// itself unterminated (the caller reports its own error message in
/// that case).
fn find_unquoted(s: &str, needle: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\'' {
                // SQL-standard `''` escape — a doubled quote inside a
                // string is a literal `'` and does NOT close the
                // string. Peek ahead to distinguish.
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_string = false;
                i += 1;
                continue;
            }
            i += 1;
        } else {
            if b == b'\'' {
                in_string = true;
                i += 1;
                continue;
            }
            if b == needle {
                return Some(i);
            }
            i += 1;
        }
    }
    None
}

/// Split `input` into argument tokens on unquoted commas, then decode
/// each token into a [`Value`]. String literals are single-quoted with
/// SQL-standard `''` for embedded quotes; unquoted tokens are decoded
/// as integer (i64), then float (f64), then `NULL` (case-insensitive),
/// in that order.
///
/// # Errors
///
/// * [`SqlError::Syntax`] — unterminated single-quoted string.
/// * [`SqlError::InvalidArgument`] — a token that is neither a valid
///   string literal, integer, float, nor `NULL`.
fn parse_call_args(input: &str) -> Result<Vec<Value>, SqlError> {
    let tokens = split_call_args(input)?;
    let mut args = Vec::with_capacity(tokens.len());
    for raw in tokens {
        let s = raw.trim();
        if s.starts_with('\'') {
            // Must be a properly-closed quoted string ending at the
            // final byte of the token — `split_call_args` guarantees
            // it does, since it scans quote-aware. Decode `''` back
            // to `'`.
            if !s.ends_with('\'') || s.len() < 2 {
                return Err(SqlError::Syntax(format!(
                    "CALL: unterminated string literal: {s}"
                )));
            }
            let inner = &s[1..s.len() - 1];
            args.push(Value::String(inner.replace("''", "'")));
        } else if let Ok(n) = s.parse::<i64>() {
            args.push(Value::S64(n));
        } else if let Ok(f) = s.parse::<f64>() {
            args.push(Value::F64(f));
        } else if s.eq_ignore_ascii_case("null") {
            args.push(Value::Null);
        } else {
            return Err(SqlError::InvalidArgument(format!(
                "cannot parse CALL argument: {s}"
            )));
        }
    }
    Ok(args)
}

/// Tokenize `input` on unquoted commas, honouring SQL single-quoted
/// strings (`''` inside a string is an escaped quote, not a
/// terminator). Returns each raw token (still bearing its enclosing
/// `'…'` for string literals) in order. An unterminated string is a
/// [`SqlError::Syntax`].
fn split_call_args(input: &str) -> Result<Vec<&str>, SqlError> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    // `''` escape — consume both, stay inside string.
                    i += 2;
                    continue;
                }
                in_string = false;
                i += 1;
                continue;
            }
            i += 1;
        } else {
            match b {
                b'\'' => {
                    in_string = true;
                    i += 1;
                }
                b',' => {
                    out.push(&input[start..i]);
                    i += 1;
                    start = i;
                }
                _ => i += 1,
            }
        }
    }
    if in_string {
        return Err(SqlError::Syntax(format!(
            "CALL: unterminated string literal in argument list: {input}"
        )));
    }
    out.push(&input[start..]);
    Ok(out)
}

fn procedure_result_to_query_result(r: ProcedureResult) -> QueryResult {
    match r {
        ProcedureResult::Void => QueryResult {
            column_names: Vec::new(),
            rows: Vec::new(),
            rows_affected: 0,
        },
        ProcedureResult::Rows(values) => QueryResult {
            column_names: vec!["result".into()],
            rows: values.into_iter().map(|v| vec![v]).collect(),
            rows_affected: 0,
        },
        ProcedureResult::WorkflowId(id) => QueryResult {
            column_names: vec!["workflow_id".into()],
            rows: vec![vec![Value::String(id)]],
            rows_affected: 0,
        },
    }
}

fn map_procedure_err(e: ProcedureError, fqn: &str) -> SqlError {
    match e {
        ProcedureError::NotFound => SqlError::NotFound(format!("procedure: {fqn}")),
        ProcedureError::Unauthorized => {
            SqlError::Unauthorized(format!("procedure: {fqn}"))
        }
        ProcedureError::InvalidArgument(s) => SqlError::InvalidArgument(s),
        ProcedureError::Conflict(s) => SqlError::Conflict(s),
        ProcedureError::Internal(s) => SqlError::Internal(s),
    }
}

/// Cheap heuristic — returns true for statements that produce
/// tabular results (SELECT + a handful of SQL utility surfaces).
/// Slice 9a inputs are entirely controlled; slice 9b or later
/// swaps this for a real parse-tree check.
fn looks_like_select_or_metadata(sql: &str) -> bool {
    let trimmed = sql.trim_start().to_lowercase();
    trimmed.starts_with("select")
        || trimmed.starts_with("with")
        || trimmed.starts_with("show")
        || trimmed.starts_with("describe")
        || trimmed.starts_with("explain")
        || trimmed.starts_with("pragma")
}

/// Extract quoted table references from a SQL string. The SqlService
/// routes on these — every catalog table uses quoted dotted
/// identifiers like `"wasmos.system.info"`, so quote-matching is a
/// good-enough parser for slice 9a. Unquoted identifiers (SQLite /
/// DuckDB built-ins like `sqlite_master`, `duckdb_tables`) don't
/// match and fall through to the default engine.
///
/// Slice 9b or later swaps this for a real SQL parser (sqlparser-rs)
/// when the routing needs to handle unquoted refs, CTEs, or
/// sub-queries with independent FROM lists.
fn extract_quoted_refs(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' {
                end += 1;
            }
            if end < bytes.len() {
                if let Ok(s) = std::str::from_utf8(&bytes[start..end]) {
                    // Filter to identifiers that look like a
                    // catalog table (contain a dot). Excludes
                    // stringy quoted literals SQL might carry.
                    if s.contains('.') {
                        out.push(s.to_string());
                    }
                }
                i = end + 1;
            } else {
                break;
            }
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------
// Type + error conversions.
// ---------------------------------------------------------------------

fn value_to_sqlite(v: Value) -> SqliteValue {
    match v {
        Value::Null => SqliteValue::Null,
        Value::Bool(b) => SqliteValue::Integer(if b { 1 } else { 0 }),
        Value::S32(i) => SqliteValue::Integer(i as i64),
        Value::S64(i) => SqliteValue::Integer(i),
        Value::F64(f) => SqliteValue::Real(f),
        Value::String(s) => SqliteValue::Text(s),
        Value::Bytes(b) => SqliteValue::Blob(b),
        // Nanoseconds since epoch — SQLite stores as INTEGER. Cast
        // to i64 loses the top bit for timestamps past ~2262-04-11;
        // acceptable for catalog use (real timestamps here are
        // seconds-since-boot or SystemTime::now).
        Value::TimestampNs(ns) => SqliteValue::Integer(ns as i64),
        Value::Json(s) => SqliteValue::Text(s),
    }
}

fn sqlite_to_value(v: SqliteValue) -> Value {
    // SQLite doesn't preserve column-type declarations at the row
    // level; a column declared TIMESTAMP_NS still returns Integer.
    // Downstream callers that care about the semantic type consult
    // the schema definition; here we surface the wire representation.
    //
    // The `WitValue` arm is sqlite-component-core's carrier for
    // WIT-encoded values produced by wasm extensions (SPI encoded
    // record/variant payloads). Slice-4 catalog projections don't
    // produce those — they only round-trip through the primitive
    // Null/Integer/Real/Text/Blob classes. When wasm extensions
    // register aggregates or scalar functions that emit WIT-shaped
    // values, this arm grows a real conversion path; today it
    // surfaces as a Bytes-carried opaque payload so callers see
    // something rather than a panic.
    match v {
        SqliteValue::Null => Value::Null,
        SqliteValue::Integer(i) => Value::S64(i),
        SqliteValue::Real(f) => Value::F64(f),
        SqliteValue::Text(s) => Value::String(s),
        SqliteValue::Blob(b) => Value::Bytes(b),
        SqliteValue::WitValue(payload) => Value::Bytes(payload.bytes),
    }
}

/// Column-type → SQLite storage class string. Column definitions
/// are advisory in SQLite (dynamic typing); we still declare them
/// so `PRAGMA table_info` reads meaningfully and future strict-mode
/// tables land cleanly.
fn column_type_sqlite(ct: ColumnType) -> &'static str {
    match ct {
        ColumnType::Bool => "INTEGER",
        ColumnType::S32 => "INTEGER",
        ColumnType::S64 => "INTEGER",
        ColumnType::F64 => "REAL",
        ColumnType::String => "TEXT",
        ColumnType::Bytes => "BLOB",
        ColumnType::TimestampNs => "INTEGER",
        ColumnType::Json => "TEXT",
    }
}

fn build_create_table_sql(
    qualified: &str,
    columns: &[crate::projections::ColumnDefinition],
) -> String {
    let cols: Vec<String> = columns
        .iter()
        .map(|c| {
            let null_clause = if c.nullable { "" } else { " NOT NULL" };
            format!(
                "\"{}\" {}{}",
                c.column_name,
                column_type_sqlite(c.column_type),
                null_clause
            )
        })
        .collect();
    format!("CREATE TABLE \"{qualified}\" ({})", cols.join(", "))
}

fn build_insert_sql(qualified: &str, column_count: usize) -> String {
    let placeholders = std::iter::repeat_n("?", column_count)
        .collect::<Vec<_>>()
        .join(", ");
    format!("INSERT INTO \"{qualified}\" VALUES ({placeholders})")
}

// ---------------------------------------------------------------------
// DuckDB engine helpers.
// ---------------------------------------------------------------------

/// DuckDB has a richer type surface than SQLite (real BOOLEAN,
/// TIMESTAMP, JSON, DECIMAL). For slice 9a we stay conservative
/// and match the projection ColumnType 1:1 with DuckDB's closest
/// primitive; downstream slices can migrate specific columns to
/// DuckDB-native types (real TIMESTAMP for timestamp_ns, real
/// JSON with dot-access) as the analytical workload demands.
fn column_type_duckdb(ct: ColumnType) -> &'static str {
    match ct {
        ColumnType::Bool => "BOOLEAN",
        ColumnType::S32 => "INTEGER",
        ColumnType::S64 => "BIGINT",
        ColumnType::F64 => "DOUBLE",
        ColumnType::String => "VARCHAR",
        ColumnType::Bytes => "BLOB",
        // Native TIMESTAMP would be nicer but changes the wire
        // representation on read — stay with BIGINT-ns for now.
        ColumnType::TimestampNs => "BIGINT",
        // Slice 9a: JSON as VARCHAR. Native DuckDB JSON extension
        // lands when we register it via DuckLink (slice 9c).
        ColumnType::Json => "VARCHAR",
    }
}

fn build_create_table_sql_duckdb(
    qualified: &str,
    columns: &[crate::projections::ColumnDefinition],
) -> String {
    let cols: Vec<String> = columns
        .iter()
        .map(|c| {
            let null_clause = if c.nullable { "" } else { " NOT NULL" };
            format!(
                "\"{}\" {}{}",
                c.column_name,
                column_type_duckdb(c.column_type),
                null_clause
            )
        })
        .collect();
    format!("CREATE TABLE \"{qualified}\" ({})", cols.join(", "))
}

fn value_to_duckdb(v: Value) -> DuckValue {
    match v {
        Value::Null => DuckValue::Null,
        Value::Bool(b) => DuckValue::Boolean(b),
        Value::S32(i) => DuckValue::Int(i),
        Value::S64(i) => DuckValue::BigInt(i),
        Value::F64(f) => DuckValue::Double(f),
        Value::String(s) => DuckValue::Text(s),
        Value::Bytes(b) => DuckValue::Blob(b),
        Value::TimestampNs(ns) => DuckValue::BigInt(ns as i64),
        Value::Json(s) => DuckValue::Text(s),
    }
}

/// DuckDB value → projection Value. DuckDB's value type is rich;
/// we surface the primitives we know about and coerce unknown
/// variants into Bytes so callers see something reasonable rather
/// than losing data. When we adopt DuckDB-native TIMESTAMP / JSON
/// column declarations, the mapping here grows correspondingly.
fn duckdb_to_value(v: DuckValue) -> Value {
    match v {
        DuckValue::Null => Value::Null,
        DuckValue::Boolean(b) => Value::Bool(b),
        DuckValue::TinyInt(i) => Value::S32(i as i32),
        DuckValue::SmallInt(i) => Value::S32(i as i32),
        DuckValue::Int(i) => Value::S32(i),
        DuckValue::BigInt(i) => Value::S64(i),
        DuckValue::HugeInt(i) => Value::S64(i as i64),
        DuckValue::UTinyInt(i) => Value::S32(i as i32),
        DuckValue::USmallInt(i) => Value::S32(i as i32),
        DuckValue::UInt(i) => Value::S64(i as i64),
        DuckValue::UBigInt(i) => Value::S64(i as i64),
        DuckValue::Float(f) => Value::F64(f as f64),
        DuckValue::Double(f) => Value::F64(f),
        DuckValue::Text(s) => Value::String(s),
        DuckValue::Blob(b) => Value::Bytes(b),
        // Everything else — Decimal, Timestamp, Date, Time,
        // Interval, List, Struct, Map, Union, Array, Enum — round-
        // trips through Debug into a string. Loses type fidelity;
        // acceptable for slice 9a's empty projections. Real fidelity
        // lands when DuckLink extensions register typed conversions.
        other => Value::String(format!("{other:?}")),
    }
}

fn map_duckdb_err(e: duckdb::Error) -> SqlError {
    let m = format!("{e}");
    if m.contains("does not exist")
        || m.contains("no such table")
        || m.contains("Catalog Error")
        || m.contains("Referenced column")
    {
        return SqlError::NotFound(m);
    }
    if m.contains("syntax error")
        || m.contains("Parser Error")
        || m.contains("unrecognized")
    {
        return SqlError::Syntax(m);
    }
    if m.contains("Type Error")
        || m.contains("Conversion Error")
        || m.contains("Constraint Error")
    {
        return SqlError::InvalidArgument(m);
    }
    SqlError::Internal(format!("duckdb: {m}"))
}

fn map_projection_err(e: ProjectionError) -> SqlError {
    match e {
        ProjectionError::SchemaNotFound => {
            SqlError::NotFound("schema not found".into())
        }
        ProjectionError::RelationNotFound => {
            SqlError::NotFound("relation not found".into())
        }
        ProjectionError::Unauthorized => {
            SqlError::Unauthorized("projection provider denied".into())
        }
        ProjectionError::UnsupportedFilter(s) => SqlError::InvalidArgument(s),
        ProjectionError::Unsupported(s) => SqlError::Internal(s),
        ProjectionError::Internal(s) => SqlError::Internal(s),
    }
}

/// SQLite error → SqlError. sqlite-component-core surfaces a
/// flat `Error { code, extended_code, message }` where the message
/// carries the sqlite3_errmsg text. We classify by message-substring
/// rather than by numeric code because SQLITE_ERROR (code 1) is the
/// catch-all sqlite uses for both "no such table" AND generic syntax
/// errors — the specific class only lives in the message.
///
/// Substring matching is brittle in principle; in practice the
/// SQLite error messages here are stable ABI (documented in
/// https://sqlite.org/rescode.html) and the classifications
/// downstream callers care about (NotFound vs Syntax vs Internal)
/// map to distinct message prefixes.
fn map_sqlite_err(e: SqliteError) -> SqlError {
    let m = e.message;
    // Missing-table / missing-column → NotFound.
    if m.contains("no such table")
        || m.contains("no such column")
        || m.contains("no such index")
        || m.contains("no such view")
    {
        return SqlError::NotFound(m);
    }
    // Syntax errors → Syntax. SQLite prefixes with "near "..."" +
    // "syntax error", or "unrecognized token", or "incomplete input".
    if m.contains("syntax error")
        || m.contains("unrecognized token")
        || m.contains("incomplete input")
        || m.starts_with("near ")
    {
        return SqlError::Syntax(m);
    }
    // Type / constraint issues surface as InvalidArgument.
    if m.contains("datatype mismatch")
        || m.contains("constraint failed")
        || m.contains("misuse")
    {
        return SqlError::InvalidArgument(m);
    }
    // Everything else falls through as Internal with the SQLite
    // message preserved. Callers reading the message can still
    // distinguish sub-classes; the enum-level classification is
    // conservative on purpose.
    SqlError::Internal(format!("sqlite: {m}"))
}

#[cfg(test)]
mod grammar_tests {
    //! ADR-0012 grammar guardrail — S7 audit Recommendation 3.
    //!
    //! Walks the intrinsic procedure list this crate ships and
    //! asserts every `required_capability` is (a) accepted by
    //! `wasmos_capability::CapabilityId::new` and (b) matches the
    //! ADR-0012 grammar regex
    //! `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`.
    //!
    //! Scope note: this test intentionally audits ONLY the intrinsic
    //! procedures owned by `wasmos-runtime` (the source of audit
    //! finding H-1). Provider-owned `required_capability` strings
    //! (component-manager, scheduler, capability-authority, etc.)
    //! are audited by each provider's own tests — constructing the
    //! full boot provider set here would drag in state (SQLite
    //! files, authority configuration) unrelated to the grammar
    //! invariant. The `CapabilityId::new` sink in
    //! `SqlService::dispatch_procedure` is the last-mile defense
    //! for anything that slips a provider's local test.
    use super::intrinsic_procedures;
    use regex::Regex;
    use wasmos_capability_authority::CapabilityId;

    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        let mut violations: Vec<String> = Vec::new();
        for def in intrinsic_procedures() {
            let fqn = format!("{}.{}", def.schema_name, def.procedure_name);
            let cap = &def.required_capability;

            if let Err(e) = CapabilityId::new(cap.as_str()) {
                violations.push(format!(
                    "{fqn}: required_capability {cap:?} rejected by \
                     CapabilityId::new ({e})"
                ));
                continue;
            }
            if !re.is_match(cap) {
                violations.push(format!(
                    "{fqn}: required_capability {cap:?} does not match \
                     ADR-0012 grammar \
                     `<namespace>:<subsystem>/<action>[@<version>]`"
                ));
            }
        }

        assert!(
            violations.is_empty(),
            "ADR-0012 grammar violations in intrinsic procedures:\n  {}",
            violations.join("\n  "),
        );
    }
}

#[cfg(test)]
mod call_parser_tests {
    //! Unit coverage for the Slice-11 CALL argument parser rewritten
    //! to honour single-quoted string literals (see [`parse_call`] +
    //! [`parse_call_args`]). Ensures commas / parens inside `'...'`
    //! are literal, that `''` is decoded to a single quote, and that
    //! unterminated strings and malformed tokens surface the
    //! documented error taxonomy.
    use super::{parse_call, parse_call_args, SqlError, Value};

    // ---- happy-path regressions (well-formed CALLs stay working) --

    #[test]
    fn zero_arg_call_still_parses() {
        let (schema, procedure, args) =
            parse_call("CALL wasmos.system.refresh()").expect("parse");
        assert_eq!(schema, "wasmos.system");
        assert_eq!(procedure, "refresh");
        assert!(args.is_empty());
    }

    #[test]
    fn quoted_fqn_zero_arg_still_parses() {
        let (schema, procedure, args) =
            parse_call("CALL \"wasmos.components.list\"()").expect("parse");
        assert_eq!(schema, "wasmos.components");
        assert_eq!(procedure, "list");
        assert!(args.is_empty());
    }

    #[test]
    fn single_quoted_single_arg_still_parses() {
        let (_s, _p, args) =
            parse_call("CALL mock.demo.echo('hello')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "hello"));
    }

    #[test]
    fn three_arg_all_quoted_still_parses() {
        let (_s, _p, args) = parse_call(
            "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
        )
        .expect("parse");
        assert_eq!(args.len(), 3);
        assert!(matches!(&args[0], Value::String(s) if s == "user:alice"));
        assert!(matches!(&args[1], Value::String(s) if s == "wasmos:component-manager/load"));
        assert!(matches!(&args[2], Value::String(s) if s == "[]"));
    }

    #[test]
    fn integer_and_null_and_float_args_decode() {
        let (_s, _p, args) =
            parse_call("CALL mock.demo.echo('x', 42, 3.5, NULL, null)")
                .expect("parse");
        assert_eq!(args.len(), 5);
        assert!(matches!(&args[0], Value::String(s) if s == "x"));
        assert!(matches!(&args[1], Value::S64(42)));
        assert!(matches!(&args[2], Value::F64(v) if (v - 3.5).abs() < 1e-9));
        assert!(matches!(args[3], Value::Null));
        assert!(matches!(args[4], Value::Null));
    }

    // ---- the S1/S3 workaround-motivating cases -------------------

    #[test]
    fn comma_inside_single_quoted_string_is_literal() {
        // Motivating case: scheduler triggers + authority constraint
        // JSON literals both carry commas.
        let (_s, _p, args) = parse_call("CALL foo.bar('a,b,c')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "a,b,c"));
    }

    #[test]
    fn double_single_quote_escapes_embedded_quote() {
        // SQL-standard escape: `'it''s ok'` → `it's ok`.
        let (_s, _p, args) = parse_call("CALL foo.bar('it''s ok')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "it's ok"));
    }

    #[test]
    fn multi_arg_with_commas_inside_strings() {
        let (_s, _p, args) =
            parse_call("CALL foo.bar('a,b', 'c,d', 3)").expect("parse");
        assert_eq!(args.len(), 3);
        assert!(matches!(&args[0], Value::String(s) if s == "a,b"));
        assert!(matches!(&args[1], Value::String(s) if s == "c,d"));
        assert!(matches!(&args[2], Value::S64(3)));
    }

    #[test]
    fn scheduler_cron_trigger_json_round_trips() {
        // The exact shape scheduler S1 comments out — cron trigger
        // JSON with a comma-bearing value.
        let sql = "CALL wasmos.scheduler.schedule('nightly', 'wasmos.system.refresh', '[]', '{\"kind\":\"cron\",\"value\":\"0 3 * * *\"}')";
        let (_s, _p, args) = parse_call(sql).expect("parse");
        assert_eq!(args.len(), 4);
        assert!(matches!(&args[3], Value::String(s) if s == "{\"kind\":\"cron\",\"value\":\"0 3 * * *\"}"));
    }

    #[test]
    fn authority_constraints_json_round_trips() {
        // The exact shape authority S3 comments out.
        let sql = "CALL wasmos.capabilities.grant('user:dave', 'wasmos:component-manager/instantiate', '[{\"key\":\"env\",\"value\":\"prod\"}]')";
        let (_s, _p, args) = parse_call(sql).expect("parse");
        assert_eq!(args.len(), 3);
        assert!(
            matches!(&args[2], Value::String(s) if s == "[{\"key\":\"env\",\"value\":\"prod\"}]")
        );
    }

    #[test]
    fn paren_inside_single_quoted_string_is_literal() {
        // The close-paren scan is quote-aware too — a `)` inside a
        // string must not close the argument list.
        let (_s, _p, args) =
            parse_call("CALL foo.bar('a(b)c', 1)").expect("parse");
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[0], Value::String(s) if s == "a(b)c"));
        assert!(matches!(&args[1], Value::S64(1)));
    }

    // ---- error taxonomy -----------------------------------------

    #[test]
    fn unterminated_string_is_syntax_error() {
        let err = parse_call("CALL foo.bar('unclosed").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn unterminated_string_mid_arglist_is_syntax_error() {
        // Odd number of `'` chars — the second arg opens but never
        // closes. Should surface as Syntax, not InvalidArgument.
        // `find_unquoted` returns None for `)` because the string never
        // closes, so `parse_call` fails at the paren scan first.
        let err = parse_call("CALL foo.bar('ok', 'not-ok)").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn malformed_bare_token_is_invalid_argument() {
        // Token that isn't a string, number, or NULL. Preserves the
        // existing "cannot parse CALL argument" wording.
        let err = parse_call_args("bogus").expect_err("must error");
        match err {
            SqlError::InvalidArgument(msg) => {
                assert!(msg.contains("cannot parse CALL argument"), "msg: {msg}");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }
    }

    #[test]
    fn missing_open_paren_is_syntax_error() {
        let err = parse_call("CALL wasmos.system.refresh").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn missing_close_paren_is_syntax_error() {
        let err = parse_call("CALL wasmos.system.refresh(").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn trailing_tokens_after_close_paren_are_syntax_error() {
        let err = parse_call("CALL foo.bar() extra").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn trailing_semicolon_still_ok() {
        let (_s, _p, args) =
            parse_call("CALL foo.bar('a,b') ; ").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "a,b"));
    }

    #[test]
    fn empty_quoted_string_decodes_to_empty() {
        let (_s, _p, args) = parse_call("CALL foo.bar('')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s.is_empty()));
    }
}
