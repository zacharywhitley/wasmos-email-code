//! In-process peer of the `wasmos:dataset` WIT records.
//!
//! Every type here mirrors — field-for-field, variant-for-variant —
//! the shapes in `wit/deps/wasmos-dataset/dataset.wit` and its
//! cross-package `use`s from `wit/deps/wasmos-viz/visualization.wit`.
//! When the eventual wasm-hosted provider lands, the host shim
//! between this crate and the WIT boundary is a mechanical field
//! mapping; any divergence here breaks that. Keep it 1:1.
//!
//! Naming: WIT kebab-case → Rust snake_case for field names; WIT
//! variants keep their WIT tag as the enum discriminant name. The
//! WIT `query-spec` record (renamed at the WIT layer to avoid a
//! namespace collision with the `query` verb) surfaces here as
//! [`Query`], since Rust's `impl Dataset::query(&self, q: Query)`
//! separates method and type namespaces cleanly.

use std::sync::Arc;

// ---------------------------------------------------------------------
// Viz payload mirrors
// ---------------------------------------------------------------------
// These mirror `wit/deps/wasmos-viz/visualization.wit`'s `dataset`,
// `delta`, `row`, `column`, `cell` records — the payload shapes the
// dataset ABI hands back to a caller wiring `visualization.set-data`
// / `visualization.apply-delta`. Duplicated here rather than
// imported from a `wasmos-viz` crate because that crate does not
// yet exist (Phase-1 shipped the JS runtime only, not a Rust peer).
// A later refactor MAY extract these into a shared crate; the shape
// won't change.

/// The type-tag a renderer branches on to pick an encoding. Matches
/// `wasmos:viz/visualization#column-type`. Phase-3 extends the
/// scalar quartet with `List` / `Blob` / `Decimal` to cover DuckDB's
/// LIST / BLOB / DECIMAL columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnType {
    String,
    Number,
    Boolean,
    Temporal,
    List,
    Blob,
    Decimal,
}

/// One column of a dataset. Matches `wasmos:viz/visualization#column`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: Arc<str>,
    pub column_type: ColumnType,
}

/// A precision-preserving decimal payload. Matches
/// `wasmos:viz/visualization#decimal-payload`. The `value` field is
/// a plain fixed-point string (`"123.45"`, `"-0.001"`) — not
/// scientific notation — so it round-trips DECIMAL(precision, scale)
/// without the truncation an `f64` payload would incur.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DecimalPayload {
    pub precision: u8,
    pub scale: u8,
    pub value: String,
}

impl DecimalPayload {
    #[must_use]
    pub fn new(precision: u8, scale: u8, value: impl Into<String>) -> Self {
        Self {
            precision,
            scale,
            value: value.into(),
        }
    }
}

/// A scalar cell — the shape a `Cell::List` carries in its elements.
/// Matches `wasmos:viz/visualization#scalar-cell`. Sibling to `Cell`
/// because wit-parser rejects a self-recursive `Cell::List(Vec<Cell>)`
/// variant, so lists carry scalars only (nested lists collapse to
/// `Cell::String` via the DuckDB lifter — a Phase-4 concern).
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarCell {
    String(String),
    Number(f64),
    Boolean(bool),
    /// Epoch-millis timestamp; see the WIT interface's "Ambiguity
    /// resolution" note.
    Temporal(u64),
    Null,
    Blob(Vec<u8>),
    Decimal(DecimalPayload),
}

/// One typed cell. Matches `wasmos:viz/visualization#cell`. The
/// variant tag corresponds to the column's `ColumnType`; `Null`
/// covers missing values uniformly.
///
/// # Phase-3 extensions
///
/// `List(Vec<ScalarCell>)` / `Blob(Vec<u8>)` / `Decimal(DecimalPayload)`
/// mirror the WIT `list-cell` / `blob-cell` / `decimal-cell` arms so
/// the viz payload round-trips DuckDB LIST / BLOB / DECIMAL columns
/// without a `String` fallback.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    String(String),
    Number(f64),
    Boolean(bool),
    /// Epoch-millis timestamp; see the WIT interface's "Ambiguity
    /// resolution" note.
    Temporal(u64),
    Null,
    List(Vec<ScalarCell>),
    Blob(Vec<u8>),
    Decimal(DecimalPayload),
}

/// One row of a dataset. Matches `wasmos:viz/visualization#row`.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub cells: Vec<Cell>,
}

/// A tabular data payload. Matches
/// `wasmos:viz/visualization#dataset`, aliased at the WIT layer as
/// `viz-dataset` to disambiguate from the `dataset` interface name.
/// Called [`DatasetPayload`] here so the Rust namespace disambiguates
/// from the `Dataset` trait.
#[derive(Debug, Clone, PartialEq)]
pub struct DatasetPayload {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

impl DatasetPayload {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
        }
    }
}

/// A DBSP-shaped incremental delta. Matches
/// `wasmos:viz/visualization#delta`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Delta {
    pub positive: Vec<Row>,
    pub negative: Vec<Row>,
}

impl Delta {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.positive.is_empty() && self.negative.is_empty()
    }
}

// ---------------------------------------------------------------------
// dataset interface records
// ---------------------------------------------------------------------

/// A scalar bind parameter — the shape a `ParameterValue::List`
/// carries in its elements. Matches
/// `wasmos:dataset/dataset#scalar-parameter`. Sibling to
/// [`ParameterValue`] because wit-parser rejects a self-recursive
/// `ParameterValue::List(Vec<ParameterValue>)` variant.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarParameter {
    String(String),
    Number(f64),
    Boolean(bool),
    Temporal(u64),
    Null,
    Blob(Vec<u8>),
    Decimal(DecimalPayload),
}

/// One bind parameter. Matches
/// `wasmos:dataset/dataset#parameter-value`. Phase-3 adds `List` /
/// `Blob` / `Decimal` for DuckDB LIST / BLOB / DECIMAL parameters.
#[derive(Debug, Clone, PartialEq)]
pub enum ParameterValue {
    String(String),
    Number(f64),
    Boolean(bool),
    Temporal(u64),
    Null,
    List(Vec<ScalarParameter>),
    Blob(Vec<u8>),
    Decimal(DecimalPayload),
}

/// One entry in a `QueryParams::Named` binding. Matches
/// `wasmos:dataset/dataset#named-parameter`.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedParameter {
    pub name: String,
    pub value: ParameterValue,
}

impl NamedParameter {
    #[must_use]
    pub fn new(name: impl Into<String>, value: ParameterValue) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }
}

/// Bind-parameter shape for a [`Query`]. Matches
/// `wasmos:dataset/dataset#query-params`. A single query binds EITHER
/// positionally OR by name — providers reject the mix at this layer
/// so the wire stays portable across providers that don't allow
/// mixing.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryParams {
    Positional(Vec<ParameterValue>),
    Named(Vec<NamedParameter>),
}

impl Default for QueryParams {
    fn default() -> Self {
        Self::Positional(Vec::new())
    }
}

impl QueryParams {
    /// True iff no parameters are attached (either an empty positional
    /// list or an empty named list).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Positional(ps) => ps.is_empty(),
            Self::Named(ps) => ps.is_empty(),
        }
    }
}

/// A query descriptor. Matches
/// `wasmos:dataset/dataset#query-spec` (renamed at the WIT layer to
/// avoid the `query` verb collision, unwound here — Rust separates
/// type and method namespaces).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    pub sql: String,
    pub parameters: QueryParams,
}

impl Query {
    /// Build a bare query with no bind parameters. Defaults to the
    /// positional shape (matches the Phase-2 shape a caller can port
    /// mechanically to Phase-3).
    #[must_use]
    pub fn new(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            parameters: QueryParams::Positional(Vec::new()),
        }
    }

    /// Chaining-style builder — attach one positional parameter.
    /// Panics if the query was already switched to
    /// `QueryParams::Named` (mixing is forbidden by design).
    #[must_use]
    pub fn with_param(mut self, p: ParameterValue) -> Self {
        match &mut self.parameters {
            QueryParams::Positional(ps) => ps.push(p),
            QueryParams::Named(_) => panic!(
                "Query::with_param called on a named-parameter query; \
                 use Query::with_named to attach named bindings"
            ),
        }
        self
    }

    /// Chaining-style builder — attach one named parameter. Switches
    /// the query to `QueryParams::Named` on first call (only legal if
    /// no positional parameters were attached).
    #[must_use]
    pub fn with_named(mut self, name: impl Into<String>, value: ParameterValue) -> Self {
        let entry = NamedParameter::new(name, value);
        match &mut self.parameters {
            QueryParams::Named(ps) => ps.push(entry),
            QueryParams::Positional(ps) if ps.is_empty() => {
                self.parameters = QueryParams::Named(vec![entry]);
            }
            QueryParams::Positional(_) => panic!(
                "Query::with_named called on a positional-parameter query; \
                 mixing shapes is forbidden — start over with Query::new"
            ),
        }
        self
    }
}

/// Why a `query`, `subscribe`, or `apply` call failed. Matches
/// `wasmos:dataset/dataset#dataset-error`.
///
/// `derive(thiserror::Error)` so the enum plugs into standard
/// Rust error chains; `From<duckdb::Error>` lives in the
/// [`crate::duckdb`] module so this file stays dependency-free
/// on the DuckDB crate.
///
/// # Phase-3 write-side extensions (2026-08-08)
///
/// `WriteConflict` / `WriteForbidden` / `UnknownTable` are only
/// surfaced by the write path (`apply`). Reads pass the table
/// name through the SQL and land in `ParseError` / `ExecutionError`
/// instead.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DatasetError {
    #[error("parse error: {0}")]
    ParseError(String),
    #[error("execution error: {0}")]
    ExecutionError(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// An `apply` mutation was refused by a unique / primary-key
    /// constraint. The string carries the driver's diagnostic.
    #[error("write conflict: {0}")]
    WriteConflict(String),
    /// An `apply` mutation was denied by a policy layer wrapping
    /// this provider (D-016 / D-017). The DuckDB reference does
    /// NOT itself emit this; a policy-aware wrapping provider
    /// propagates its denial through the ABI without collapsing
    /// into `ExecutionError`.
    #[error("write forbidden: {0}")]
    WriteForbidden(String),
    /// The `apply-spec.table` names a table the provider does not
    /// know. Only surfaced by `apply` — reads pass the table name
    /// through the SQL.
    #[error("unknown table: {0}")]
    UnknownTable(String),
}

/// One update yielded from a `Subscription`. Matches
/// `wasmos:dataset/dataset#subscription-update`.
#[derive(Debug, Clone, PartialEq)]
pub enum SubscriptionUpdate {
    /// The full dataset at subscription time; delivered exactly
    /// once, before any `Delta`.
    Initial(DatasetPayload),
    /// An incremental delta on top of the last-seen dataset.
    Delta(Delta),
}

// ---------------------------------------------------------------------
// Phase-3 write side — mirror of `wasmos:dataset#apply-*` records
// Landed 2026-08-08 per D-018 §Follows-from write-side candidate. Every
// shape here maps 1:1 onto its WIT sibling; the DuckDB reference builds
// parameterized SQL from these shapes and fans the resulting delta
// through the subscribe channel.
// ---------------------------------------------------------------------

/// One `SET <col> = <value>` pair for an `ApplyOp::Update`. Matches
/// `wasmos:dataset/dataset#column-value`.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnValue {
    pub name: String,
    pub value: ParameterValue,
}

impl ColumnValue {
    #[must_use]
    pub fn new(name: impl Into<String>, value: ParameterValue) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }
}

/// Body of an `insert` mutation — the rows to append. Matches
/// `wasmos:dataset/dataset#insert-spec`.
#[derive(Debug, Clone, PartialEq)]
pub struct InsertSpec {
    pub rows: Vec<Row>,
}

/// Body of an `upsert` mutation. Matches
/// `wasmos:dataset/dataset#upsert-spec`.
///
/// `key_columns` MUST match a declared UNIQUE / PRIMARY KEY index on
/// the target table. Idempotent: two identical upserts converge on the
/// same table state (one row per key).
#[derive(Debug, Clone, PartialEq)]
pub struct UpsertSpec {
    pub rows: Vec<Row>,
    pub key_columns: Vec<String>,
}

/// Body of an `update` mutation. Matches
/// `wasmos:dataset/dataset#update-spec`. The `r#where` field reuses
/// [`Query`] so the WHERE clause carries the same bind-parameter
/// vocabulary as reads (positional / named; list / blob / decimal).
/// Empty `where_.sql` updates every row in the target table.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateSpec {
    pub set: Vec<ColumnValue>,
    pub where_: Query,
}

/// Body of a `delete` mutation. Matches
/// `wasmos:dataset/dataset#delete-spec`. Empty `where_.sql` deletes
/// every row in the target table. A zero-match delete is NOT an
/// error — `ApplyResult::affected_rows` is `0` and `delta` is empty.
#[derive(Debug, Clone, PartialEq)]
pub struct DeleteSpec {
    pub where_: Query,
}

/// Which mutation an [`ApplySpec`] performs. Matches
/// `wasmos:dataset/dataset#apply-op`.
#[derive(Debug, Clone, PartialEq)]
pub enum ApplyOp {
    Insert(InsertSpec),
    Upsert(UpsertSpec),
    Update(UpdateSpec),
    Delete(DeleteSpec),
}

/// A mutation descriptor. Matches `wasmos:dataset/dataset#apply-spec`.
///
/// `table` is the target's unquoted name; `op` carries the mutation
/// body. Writes always target one table — multi-table mutations
/// decompose into multiple `apply` calls (the Phase-3 landing does
/// not include transactions).
#[derive(Debug, Clone, PartialEq)]
pub struct ApplySpec {
    pub table: String,
    pub op: ApplyOp,
}

impl ApplySpec {
    #[must_use]
    pub fn insert(table: impl Into<String>, rows: Vec<Row>) -> Self {
        Self {
            table: table.into(),
            op: ApplyOp::Insert(InsertSpec { rows }),
        }
    }

    #[must_use]
    pub fn upsert(table: impl Into<String>, rows: Vec<Row>, key_columns: Vec<String>) -> Self {
        Self {
            table: table.into(),
            op: ApplyOp::Upsert(UpsertSpec { rows, key_columns }),
        }
    }

    #[must_use]
    pub fn update(table: impl Into<String>, set: Vec<ColumnValue>, where_: Query) -> Self {
        Self {
            table: table.into(),
            op: ApplyOp::Update(UpdateSpec { set, where_ }),
        }
    }

    #[must_use]
    pub fn delete(table: impl Into<String>, where_: Query) -> Self {
        Self {
            table: table.into(),
            op: ApplyOp::Delete(DeleteSpec { where_ }),
        }
    }
}

/// The result of a successful `apply`. Matches
/// `wasmos:dataset/dataset#apply-result`.
///
/// `affected_rows` is the count the driver reports (inserts touched,
/// updates touched, deletes matched). `delta` is the DBSP-shaped delta
/// a subscriber against the target table would observe from this
/// mutation — the same wire shape [`SubscriptionUpdate::Delta`]
/// carries.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyResult {
    pub affected_rows: u64,
    pub delta: Delta,
}
