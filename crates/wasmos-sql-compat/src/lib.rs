//! `wasmos-sql-compat` — cross-engine SQL routing primitive per
//! Slice C.2.a of the database-API plan.
//!
//! # Scope
//!
//! This crate lands the **schema-routing primitive** — the small
//! decision "does this SQL run against SQLite or DuckDB?" — plus
//! the service seam that a full `wasmos:sql/session@1.0.0` HostCall
//! dispatcher would build on. The full HostCall surface (mapping
//! `wasmos:sql/session.connection.execute` → `wasmos:sqlite`- or
//! `wasmos:duckdb`-backend calls, converting `wasmos:sql` types to
//! wasmos:data / engine types, translating the two error taxonomies)
//! is deferred until a real wasm-side consumer of
//! `wasmos:sql/session` emerges (see
//! [`phase-5-slice-c-inventory.md`](../../../docs/design/database-api/phase-5-slice-c-inventory.md)).
//!
//! # What lands here
//!
//! - [`Engine`] — the two-engine enum (SQLite / DuckDB).
//! - [`RoutingRule`] — how to pick the engine for a given SQL /
//!   schema.
//! - [`SchemaRouter`] — a mutable registry of `schema_prefix →
//!   engine` rules with a `default_engine` fallback. Cheap to
//!   clone; safe to share across services.
//! - Documented invariant: the routing rule matches
//!   `wasmos-sql-types::Engine::for_schema` shape (though this
//!   crate does NOT depend on `wasmos-sql-types` to keep the
//!   dep-graph minimal — the shape is textual, not typed).
//!
//! # What does NOT land here
//!
//! - A `HostCall` impl for `wasmos:sql/session@1.0.0`. That waits
//!   for a real consumer whose expected error/type semantics
//!   constrain the design. Building it speculatively risks
//!   locking in a taxonomy that doesn't match the eventual
//!   consumer's actual needs.
//! - A `Service` impl. Consumers plug the router into their own
//!   service constructor once the HostCall path is designed.
//! - Full type conversion between `wasmos:sql/types` and
//!   `wasmos:data/types`. Same rationale.
//!
//! # Slice C.5 — default registry wiring
//!
//! [`default_registry`] returns a
//! [`wasmos_runtime_api::ServiceRegistry`] preloaded with the
//! SQLite + DuckDB services, ready to hand to
//! [`wasmos_runtime_api::ExecutionContext::with_services`].
//! This is the concrete hook Slice C.5 asks for — a one-call helper
//! so wasmos-runtime's default construction path doesn't have to
//! re-derive which engines to preload.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod conversion;
pub mod host;

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmos_data::DatabaseError;
use wasmos_runtime_api::{HostCall, RuntimeResult, Service, ServiceRegistry};

/// The two engines the compat layer routes between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    /// `wasmos:sqlite/session@1.0.0` backend.
    Sqlite,
    /// `wasmos:duckdb/session@1.0.0` backend.
    Duckdb,
}

/// How a piece of SQL / a table reference gets routed.
///
/// [`RoutingRule::MatchSchemaPrefix`] is the primary shape:
/// `"chronos."` → SQLite; `"analytics."` → DuckDB. See
/// [`SchemaRouter::route`] for how prefixes are matched.
#[derive(Debug, Clone, PartialEq)]
pub enum RoutingRule {
    /// Match a fully-qualified schema prefix — e.g. `"chronos"`
    /// matches `chronos.jobs`, `chronos.transitions`.
    MatchSchemaPrefix(String, Engine),
    /// Match any SQL that references the named table (schema.table)
    /// literal — narrower than the prefix rule.
    MatchTable(String, Engine),
}

/// A mutable registry of routing rules with a default fallback.
///
/// Router lookups are `O(rules)` — the ruleset is expected to stay
/// small (a handful of prefix rules per deployment). Consumers who
/// need faster dispatch build their own indexed structure over
/// [`Self::rules`].
#[derive(Debug, Clone)]
pub struct SchemaRouter {
    /// Ordered rules; first match wins.
    rules: Vec<RoutingRule>,
    /// Fallback when no rule matches — the "unknown schema" arm.
    /// The plan calls this out explicitly: cross-engine SELECT
    /// consumers need a documented default.
    default_engine: Engine,
}

impl SchemaRouter {
    /// A router with no rules — every lookup returns `default`.
    pub fn new(default_engine: Engine) -> Self {
        Self {
            rules: Vec::new(),
            default_engine,
        }
    }

    /// Add a `schema` → `engine` prefix rule. Order matters —
    /// rules registered first match first. Chainable.
    pub fn with_schema(mut self, schema: impl Into<String>, engine: Engine) -> Self {
        self.rules
            .push(RoutingRule::MatchSchemaPrefix(schema.into(), engine));
        self
    }

    /// Add a `schema.table` → `engine` literal rule. Chainable.
    pub fn with_table(mut self, qualified: impl Into<String>, engine: Engine) -> Self {
        self.rules
            .push(RoutingRule::MatchTable(qualified.into(), engine));
        self
    }

    /// Read-only access to the current rule ordering. Consumers who
    /// need atypical dispatch (round-robin, tenant-scoped
    /// overrides) inspect this list and build their own decision
    /// tree.
    pub fn rules(&self) -> &[RoutingRule] {
        &self.rules
    }

    /// The default engine when no rule matches.
    pub fn default_engine(&self) -> Engine {
        self.default_engine
    }

    /// Resolve a schema-qualified table (e.g. `"chronos.jobs"`)
    /// or a bare schema (`"chronos"`) to an [`Engine`]. First
    /// matching rule wins; falls back to
    /// [`Self::default_engine`].
    pub fn route(&self, schema_or_table: &str) -> Engine {
        // Extract the schema part (everything before the first '.').
        let schema = match schema_or_table.split_once('.') {
            Some((s, _)) => s,
            None => schema_or_table,
        };
        for rule in &self.rules {
            match rule {
                RoutingRule::MatchTable(qualified, engine) => {
                    if qualified == schema_or_table {
                        return *engine;
                    }
                }
                RoutingRule::MatchSchemaPrefix(prefix, engine) => {
                    if prefix == schema {
                        return *engine;
                    }
                }
            }
        }
        self.default_engine
    }

    /// Diagnostic — the rule ordering exposed as a
    /// `BTreeMap<schema, engine>` for stable Debug output.
    /// Aggregates duplicates by keeping the FIRST rule (matches
    /// [`Self::route`] semantics).
    pub fn schema_map(&self) -> BTreeMap<String, Engine> {
        let mut out = BTreeMap::new();
        for rule in &self.rules {
            match rule {
                RoutingRule::MatchSchemaPrefix(s, e) | RoutingRule::MatchTable(s, e) => {
                    out.entry(s.clone()).or_insert(*e);
                }
            }
        }
        out
    }
}

/// Handle to both engines' backends behind the compat surface.
///
/// Consumers construct a `Router` when they want the compat layer
/// to hold onto (and reach for) both engine services. When only
/// one engine is registered, the other side is `None` — routing to
/// the absent engine surfaces as [`RouteError::EngineUnavailable`].
///
/// The backend slots are held behind `Mutex<Option<...>>` so
/// operators can detach an engine at runtime — powers the Tier-2
/// prepared-statement failover in `wasmos-sql-compat`'s compat
/// host (a statement bound to a now-detached engine falls over to
/// the other engine on next execute).
#[derive(Clone)]
pub struct Router {
    schema_router: SchemaRouter,
    inner: Arc<RouterInner>,
}

struct RouterInner {
    sqlite: std::sync::Mutex<Option<Arc<wasmos_sqlite::SqliteBackend>>>,
    duckdb: std::sync::Mutex<Option<Arc<wasmos_duckdb::DuckdbBackend>>>,
}

/// Reasons a route lookup can fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    /// The route resolved to an engine whose backend is not
    /// registered on this router. Reasoning: a caller registered
    /// only SQLite but a query referenced a schema mapped to
    /// DuckDB (or vice versa).
    EngineUnavailable {
        /// Which engine was requested by the schema-routing rule.
        engine: Engine,
    },
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EngineUnavailable { engine } => {
                write!(
                    f,
                    "wasmos-sql-compat: engine {engine:?} not registered on the router"
                )
            }
        }
    }
}

impl std::error::Error for RouteError {}

/// One backend picked out by [`Router::backend_for`].
pub enum ResolvedBackend {
    /// Route lands on the SQLite backend.
    Sqlite(Arc<wasmos_sqlite::SqliteBackend>),
    /// Route lands on the DuckDB backend.
    Duckdb(Arc<wasmos_duckdb::DuckdbBackend>),
}

impl Router {
    /// New router with the given schema rules and both engines
    /// unset. Use [`Self::with_sqlite`] / [`Self::with_duckdb`] to
    /// attach backends.
    pub fn new(schema_router: SchemaRouter) -> Self {
        Self {
            schema_router,
            inner: Arc::new(RouterInner {
                sqlite: std::sync::Mutex::new(None),
                duckdb: std::sync::Mutex::new(None),
            }),
        }
    }

    /// Attach a SQLite backend.
    pub fn with_sqlite(self, backend: Arc<wasmos_sqlite::SqliteBackend>) -> Self {
        *self.inner.sqlite.lock().unwrap() = Some(backend);
        self
    }

    /// Attach a DuckDB backend.
    pub fn with_duckdb(self, backend: Arc<wasmos_duckdb::DuckdbBackend>) -> Self {
        *self.inner.duckdb.lock().unwrap() = Some(backend);
        self
    }

    /// Detach an engine at runtime. Powers the Tier-2 prepared-
    /// statement failover: an operator taking one engine offline
    /// causes statements bound to it to fail over to the other
    /// engine on next execute.
    pub fn detach_engine(&self, engine: Engine) {
        match engine {
            Engine::Sqlite => *self.inner.sqlite.lock().unwrap() = None,
            Engine::Duckdb => *self.inner.duckdb.lock().unwrap() = None,
        }
    }

    /// The routing rule set.
    pub fn schema_router(&self) -> &SchemaRouter {
        &self.schema_router
    }

    /// Direct handle to the sqlite backend, if attached. Used by
    /// the compat host's statement.execute to dispatch by the
    /// statement's bound engine (Category-2 follow-on #5).
    pub fn sqlite_backend(&self) -> Option<Arc<wasmos_sqlite::SqliteBackend>> {
        self.inner.sqlite.lock().ok().and_then(|g| g.clone())
    }

    /// Direct handle to the duckdb backend, if attached. Peer of
    /// [`Self::sqlite_backend`].
    pub fn duckdb_backend(&self) -> Option<Arc<wasmos_duckdb::DuckdbBackend>> {
        self.inner.duckdb.lock().ok().and_then(|g| g.clone())
    }

    /// Resolve `schema_or_table` to an engine + backend.
    pub fn backend_for(&self, schema_or_table: &str) -> Result<ResolvedBackend, RouteError> {
        let engine = self.schema_router.route(schema_or_table);
        match engine {
            Engine::Sqlite => self
                .sqlite_backend()
                .map(ResolvedBackend::Sqlite)
                .ok_or(RouteError::EngineUnavailable { engine }),
            Engine::Duckdb => self
                .duckdb_backend()
                .map(ResolvedBackend::Duckdb)
                .ok_or(RouteError::EngineUnavailable { engine }),
        }
    }
}

/// Wasmos-runtime-api `Service` that installs a
/// [`host::WasmosSqlCompatHost`] under
/// `wasmos:sql/session@1.0.0` (deferred-plan Item 3). The service
/// wraps a [`Router`] — the caller constructs the router with
/// engine backends + routing rules, hands it to the service, and
/// the service does the bind.
pub struct WasmosSqlCompatService {
    router: Arc<Router>,
}

impl WasmosSqlCompatService {
    /// Wrap `router` as a service.
    pub fn new(router: Arc<Router>) -> Self {
        Self { router }
    }
}

impl Service for WasmosSqlCompatService {
    fn interfaces(&self) -> Vec<String> {
        vec![host::INTERFACE_NAME.to_string()]
    }

    fn bind(&self, ctx: &mut wasmos_runtime_api::ExecutionContext) -> RuntimeResult<()> {
        let handler: Arc<dyn HostCall> =
            Arc::new(host::WasmosSqlCompatHost::new(Arc::clone(&self.router)));
        let existing = std::mem::take(&mut ctx.host_imports);
        ctx.host_imports = existing.register(host::INTERFACE_NAME, handler);
        Ok(())
    }
}

/// Slice C.5 — build a [`ServiceRegistry`] preloaded with both
/// engine services.
///
/// When both `sqlite` and `duckdb` configs are `Some`, this
/// function constructs a **shared**
/// [`wasmos_data::result_set_router::SharedResultSetRouter`] and
/// passes it to both engine services via
/// `SqliteService::with_router` / `DuckdbService::with_router`
/// (deferred-plan Item 1). This makes cross-backend result-set
/// dispatch work — a guest importing both engines in the same
/// instance sees `[method]result-set.*` routed to the correct
/// backend.
///
/// Passing `None` for either config skips that engine.
pub fn default_registry(
    sqlite: Option<&wasmos_sqlite::SqliteConfig>,
    duckdb: Option<&wasmos_duckdb::DuckdbConfig>,
) -> Result<ServiceRegistry, DatabaseError> {
    let mut registry = ServiceRegistry::new();
    let shared_router = match (sqlite, duckdb) {
        (Some(_), Some(_)) => Some(Arc::new(
            wasmos_data::result_set_router::SharedResultSetRouter::new(),
        )),
        _ => None,
    };
    if let Some(cfg) = sqlite {
        let backend = Arc::new(wasmos_sqlite::SqliteBackend::open(cfg)?);
        let svc = if let Some(router) = shared_router.clone() {
            wasmos_sqlite::SqliteService::with_router(backend, router)
        } else {
            wasmos_sqlite::SqliteService::new(backend)
        };
        registry = registry.register(svc);
    }
    if let Some(cfg) = duckdb {
        let backend = Arc::new(wasmos_duckdb::DuckdbBackend::open(cfg)?);
        let svc = if let Some(router) = shared_router.clone() {
            wasmos_duckdb::DuckdbService::with_router(backend, router)
        } else {
            wasmos_duckdb::DuckdbService::new(backend)
        };
        registry = registry.register(svc);
    }
    Ok(registry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_duckdb::DuckdbConfig;
    use wasmos_runtime_api::ExecutionContext;
    use wasmos_sqlite::SqliteConfig;

    #[test]
    fn empty_router_returns_default() {
        let r = SchemaRouter::new(Engine::Sqlite);
        assert_eq!(r.route("anything"), Engine::Sqlite);
        assert_eq!(r.route("chronos.jobs"), Engine::Sqlite);
    }

    #[test]
    fn schema_prefix_rule_wins() {
        let r = SchemaRouter::new(Engine::Sqlite).with_schema("analytics", Engine::Duckdb);
        assert_eq!(r.route("analytics"), Engine::Duckdb);
        assert_eq!(r.route("analytics.events"), Engine::Duckdb);
        assert_eq!(r.route("chronos.jobs"), Engine::Sqlite);
    }

    #[test]
    fn table_literal_beats_schema_prefix() {
        // Rule ordering: literal registered first wins over prefix.
        let r = SchemaRouter::new(Engine::Sqlite)
            .with_table("analytics.hot_table", Engine::Sqlite)
            .with_schema("analytics", Engine::Duckdb);
        assert_eq!(r.route("analytics.hot_table"), Engine::Sqlite);
        assert_eq!(r.route("analytics.other"), Engine::Duckdb);
    }

    #[test]
    fn schema_map_dedupes() {
        let r = SchemaRouter::new(Engine::Sqlite)
            .with_schema("a", Engine::Duckdb)
            .with_schema("b", Engine::Sqlite)
            .with_schema("a", Engine::Sqlite); // duplicate, first wins
        let map = r.schema_map();
        assert_eq!(map.get("a"), Some(&Engine::Duckdb));
        assert_eq!(map.get("b"), Some(&Engine::Sqlite));
    }

    #[test]
    fn router_resolves_to_backend_when_engine_available() {
        let sqlite =
            Arc::new(wasmos_sqlite::SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
        let duckdb =
            Arc::new(wasmos_duckdb::DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap());
        let router =
            Router::new(SchemaRouter::new(Engine::Sqlite).with_schema("analytics", Engine::Duckdb))
                .with_sqlite(sqlite)
                .with_duckdb(duckdb);
        assert!(matches!(
            router.backend_for("chronos.jobs"),
            Ok(ResolvedBackend::Sqlite(_))
        ));
        assert!(matches!(
            router.backend_for("analytics.events"),
            Ok(ResolvedBackend::Duckdb(_))
        ));
    }

    #[test]
    fn default_registry_wires_both_engines() {
        let reg = default_registry(
            Some(&SqliteConfig::in_memory()),
            Some(&DuckdbConfig::in_memory()),
        )
        .expect("open both");
        assert_eq!(reg.len(), 2);
        // Every interface a registered service claims must land in
        // the ExecutionContext's host_imports after bind_all.
        let mut ctx = ExecutionContext::new();
        reg.bind_all(&mut ctx).expect("bind_all");
        assert!(
            ctx.host_imports
                .get("wasmos:sqlite/session@1.0.0")
                .is_some(),
            "sqlite session iface"
        );
        assert!(
            ctx.host_imports
                .get("wasmos:duckdb/session@1.0.0")
                .is_some(),
            "duckdb session iface"
        );
        assert!(
            ctx.host_imports
                .get("wasmos:data/result-set@1.0.0")
                .is_some(),
            "shared result-set router iface — deferred-plan Item 1 \
             lands the router as the sole wasmos:data/result-set \
             handler across both backends"
        );
    }

    #[test]
    fn default_registry_skips_absent_engines() {
        let sqlite_only = default_registry(Some(&SqliteConfig::in_memory()), None).unwrap();
        assert_eq!(sqlite_only.len(), 1);
        let duckdb_only = default_registry(None, Some(&DuckdbConfig::in_memory())).unwrap();
        assert_eq!(duckdb_only.len(), 1);
        let empty = default_registry(None, None).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn router_reports_missing_engine_cleanly() {
        // No sqlite backend attached — a chronos.* route surfaces
        // EngineUnavailable rather than silently mis-dispatching.
        let duckdb =
            Arc::new(wasmos_duckdb::DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap());
        let router = Router::new(SchemaRouter::new(Engine::Sqlite)).with_duckdb(duckdb);
        let err = router
            .backend_for("chronos.jobs")
            .err()
            .expect("missing sqlite");
        assert_eq!(
            err,
            RouteError::EngineUnavailable {
                engine: Engine::Sqlite
            }
        );
    }
}
