//! Native Rust `ProjectionProvider` — mirror of the
//! `wasmos:relational-projection/provider@1.0.0` WIT interface.
//!
//! Phase 0 of the unified ProcedureProvider roadmap extracted
//! [`crate::procedures`] + [`crate::Value`] into this crate; ADR-0011
//! Slice-S4 completes the same shim for the projection surface.
//! Provider crates that want to publish `SELECT`-visible tables (the
//! capability authority's `wasmos.principals` / `wasmos.capabilities`
//! / `wasmos.grants` projections; scheduler + component-manager
//! projections when they land) now depend on `wasmos-sql-types` for
//! the trait rather than the runtime root crate — same cycle-free
//! shape [`crate::procedures::ProcedureProvider`] already established.
//!
//! Types deliberately parallel the WIT (`Value` mirrors `value`,
//! `RelationKind` mirrors `relation-kind`, etc.). A projection
//! authored today against this trait can be re-exposed via the WIT
//! interface later with no reshaping.
//!
//! Design notes:
//!
//! - Row-level authorization lives inside [`ProjectionProvider::scan`] —
//!   providers receive `principal` + `capabilities` in [`ScanRequest`]
//!   and filter accordingly.
//! - `scan()` returns whole batches ([`RowStream`]); a cursor shape is
//!   an additive superset if the SQL layer ever wants backpressure.
//! - [`ProjectionProvider::subscribe`] is defined for API symmetry but
//!   implementations MAY return [`ProjectionError::Unsupported`] until
//!   the event-log delivery machinery lands.

use crate::value::Value;

/// SQL-mappable primitive column types. Mirror of WIT `column-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Bool,
    S32,
    S64,
    F64,
    String,
    Bytes,
    TimestampNs,
    Json,
}

/// Freshness / update-model semantics. Mirror of WIT `relation-kind`.
///
/// The query planner uses this to decide whether scan results can
/// be cached within a query, whether `subscribe()` yields events,
/// and how distributed-state metadata annotations apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationKind {
    /// Current-state view; each scan returns the authoritative
    /// current set.
    Snapshot,
    /// Append-only event log; rows never mutate.
    EventLog,
    /// Provider-maintained materialized view. Cacheable per the
    /// provider's freshness contract.
    MaterializedView,
}

/// One column's shape within a relation.
#[derive(Debug, Clone)]
pub struct ColumnDefinition {
    pub column_name: String,
    pub column_type: ColumnType,
    pub nullable: bool,
}

impl ColumnDefinition {
    /// Small helper — non-null column of the given name + type.
    #[must_use]
    pub fn required(name: &str, ty: ColumnType) -> Self {
        Self {
            column_name: name.into(),
            column_type: ty,
            nullable: false,
        }
    }

    /// Small helper — nullable column of the given name + type.
    #[must_use]
    pub fn nullable(name: &str, ty: ColumnType) -> Self {
        Self {
            column_name: name.into(),
            column_type: ty,
            nullable: true,
        }
    }
}

/// One relation this provider owns.
#[derive(Debug, Clone)]
pub struct RelationDefinition {
    pub relation_name: String,
    pub columns: Vec<ColumnDefinition>,
    pub kind: RelationKind,
}

/// One schema — a bag of relations under a common name.
#[derive(Debug, Clone)]
pub struct SchemaDefinition {
    pub schema_name: String,
    pub relations: Vec<RelationDefinition>,
}

/// One row in a projected relation.
#[derive(Debug, Clone)]
pub struct Row {
    pub columns: Vec<Value>,
}

/// Request the SQL service dispatches to a provider on SELECT.
/// `principal` + `capabilities` reach the provider so row-level
/// filtering can happen inside the provider where the auth model is
/// understood.
#[derive(Debug, Clone)]
pub struct ScanRequest {
    pub schema_name: String,
    pub relation_name: String,
    /// Opaque predicate expression the provider MAY push down.
    /// Providers that don't recognize a filter MUST return the full
    /// relation and let the SQL layer filter atop.
    pub filter: Option<String>,
    pub limit: Option<u64>,
    pub principal: String,
    pub capabilities: Vec<String>,
}

/// Batch of rows returned from [`ProjectionProvider::scan`].
#[derive(Debug, Clone)]
pub struct RowStream {
    pub rows: Vec<Row>,
}

/// Subscription request for event-log or materialized-view
/// relations.
#[derive(Debug, Clone)]
pub struct SubscriptionRequest {
    pub schema_name: String,
    pub relation_name: String,
    pub principal: String,
    pub capabilities: Vec<String>,
}

/// Opaque handle for an event subscription. Delivery lands with the
/// event-log pump.
#[derive(Debug, Clone)]
pub struct EventStream {
    pub stream_id: String,
}

/// Failure taxonomy for provider calls. Mirror of WIT
/// `projection-error`.
#[derive(Debug, Clone, PartialEq)]
pub enum ProjectionError {
    SchemaNotFound,
    RelationNotFound,
    /// Principal lacks the capability the provider requires for this
    /// relation. Distinct from row-level filtering, which is
    /// invisible.
    Unauthorized,
    UnsupportedFilter(String),
    /// This provider doesn't support the requested op — used by
    /// `subscribe()` on snapshot relations, or `scan()` on write-
    /// only relations.
    Unsupported(String),
    Internal(String),
}

impl std::fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SchemaNotFound => write!(f, "schema not found"),
            Self::RelationNotFound => write!(f, "relation not found"),
            Self::Unauthorized => write!(f, "unauthorized"),
            Self::UnsupportedFilter(s) => write!(f, "unsupported filter: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
        }
    }
}

impl std::error::Error for ProjectionError {}

/// Native Rust trait mirroring the WIT `provider` interface. Every
/// subsystem that publishes state to the SQL catalog implements
/// this. The bindgen bridge to the WIT is a mechanical adapter
/// around it.
pub trait ProjectionProvider: Send + Sync {
    /// Declare every schema + relation this provider owns. Called
    /// once at catalog assembly time; not polled for schema drift
    /// within a boot.
    fn schemas(&self) -> Vec<SchemaDefinition>;

    /// Return current rows for the requested relation.
    ///
    /// # Errors
    ///
    /// Per [`ProjectionError`] — unknown schema / relation, provider-
    /// internal failure, unsupported filter, or unauthorized access.
    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError>;

    /// Open a subscription. Default: unsupported. Providers with
    /// event-log or materialized-view relations override.
    ///
    /// # Errors
    ///
    /// Default impl returns [`ProjectionError::Unsupported`]; real
    /// impls surface their own subset of [`ProjectionError`].
    fn subscribe(
        &self,
        _request: &SubscriptionRequest,
    ) -> Result<EventStream, ProjectionError> {
        Err(ProjectionError::Unsupported(
            "subscribe() not implemented by this provider".into(),
        ))
    }
}
