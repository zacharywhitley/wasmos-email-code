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
/// `wasmos:viz/visualization#column-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnType {
    String,
    Number,
    Boolean,
    Temporal,
}

/// One column of a dataset. Matches `wasmos:viz/visualization#column`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: Arc<str>,
    pub column_type: ColumnType,
}

/// One typed cell. Matches `wasmos:viz/visualization#cell`. The
/// variant tag corresponds to the column's `ColumnType`; `Null`
/// covers missing values uniformly.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    String(String),
    Number(f64),
    Boolean(bool),
    /// Epoch-millis timestamp; see the WIT interface's "Ambiguity
    /// resolution" note.
    Temporal(u64),
    Null,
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

/// One positional bind parameter. Matches
/// `wasmos:dataset/dataset#parameter-value`.
#[derive(Debug, Clone, PartialEq)]
pub enum ParameterValue {
    String(String),
    Number(f64),
    Boolean(bool),
    Temporal(u64),
    Null,
}

/// A query descriptor. Matches
/// `wasmos:dataset/dataset#query-spec` (renamed at the WIT layer to
/// avoid the `query` verb collision, unwound here — Rust separates
/// type and method namespaces). Positional bind parameters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    pub sql: String,
    pub parameters: Vec<ParameterValue>,
}

impl Query {
    /// Build a bare query with no bind parameters.
    #[must_use]
    pub fn new(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            parameters: Vec::new(),
        }
    }

    /// Chaining-style builder — attach one parameter.
    #[must_use]
    pub fn with_param(mut self, p: ParameterValue) -> Self {
        self.parameters.push(p);
        self
    }
}

/// Why a `query` or `subscribe` call failed. Matches
/// `wasmos:dataset/dataset#dataset-error`.
///
/// `derive(thiserror::Error)` so the enum plugs into standard
/// Rust error chains; `From<duckdb::Error>` lives in the
/// [`crate::duckdb`] module so this file stays dependency-free
/// on the DuckDB crate.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DatasetError {
    #[error("parse error: {0}")]
    ParseError(String),
    #[error("execution error: {0}")]
    ExecutionError(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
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
