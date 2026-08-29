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

use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::projections::{
    ColumnType, ProjectionError, ProjectionProvider, ScanRequest,
};
use wasmos_sql_types::Value;
use crate::SqlExtensionLifecycle;
use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, Decision, Principal, PrincipalKind,
};
use crate::types::{engine_for_schema, Engine, QueryResult, SqlError};

use crate::duckdb_adapter::{
    build_create_table_sql_duckdb, column_type_duckdb, duckdb_to_value, map_duckdb_err,
    map_projection_err, value_to_duckdb,
};
use crate::helpers::{
    choose_primary_engine, default_null_audit_sink, intrinsic_procedures, map_procedure_err,
    parse_principal_wire, procedure_result_to_query_result,
};
use crate::parser::{is_call_statement, parse_call, parse_call_args};
use crate::shape::{extract_quoted_refs, looks_like_select_or_metadata};
use crate::sqlite_adapter::{
    build_create_table_sql, build_insert_sql, column_type_sqlite, map_sqlite_err,
    sqlite_to_value, value_to_sqlite,
};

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
    table_schemas: Mutex<HashMap<String, Vec<wasmos_sql_types::projections::ColumnDefinition>>>,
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
    extensions: Vec<Arc<dyn SqlExtensionLifecycle>>,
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
    /// (component-id [`wasmos_runtime::audit_boot::SQL_SERVICE_COMPONENT_ID`]).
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
        extensions: Vec<Arc<dyn SqlExtensionLifecycle>>,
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
        extensions: Vec<Arc<dyn SqlExtensionLifecycle>>,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, SqlError> {
        let mut svc = Self::new_with_audit(audit)?;
        for ext in extensions {
            svc.extensions.push(ext);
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
    /// [`wasmos_runtime::audit_boot::build_audit_wiring`] returns; the sink
    /// handed in is expected to be
    /// [`wasmos_runtime::audit_boot::scoped_sink(_, SQL_SERVICE_COMPONENT_ID)`]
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
    pub fn register_extension(&mut self, extension: Arc<dyn SqlExtensionLifecycle>) {
        self.extensions.push(extension);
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
    pub fn extensions(&self) -> impl Iterator<Item = &dyn SqlExtensionLifecycle> + '_ {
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
            Vec<wasmos_sql_types::projections::ColumnDefinition>,
            Vec<wasmos_sql_types::projections::Row>,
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
        columns: &[wasmos_sql_types::projections::ColumnDefinition],
        rows: Vec<wasmos_sql_types::projections::Row>,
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
        columns: &[wasmos_sql_types::projections::ColumnDefinition],
        rows: Vec<wasmos_sql_types::projections::Row>,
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
        let rows: Vec<wasmos_sql_types::projections::Row> = src
            .rows
            .into_iter()
            .map(|columns| wasmos_sql_types::projections::Row { columns })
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

