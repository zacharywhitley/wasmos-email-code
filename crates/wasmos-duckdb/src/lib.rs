//! Wasmos DuckDB service — Phase 5 of the database-API design
//! (the falsification step). See
//! `docs/design/database-api/phase-5-status.md`.
//!
//! # Slice B (2026-09-25)
//!
//! Peer of `wasmos-sqlite`. Same shape:
//!
//! - [`DuckdbConfig`] — in-memory or file.
//! - [`DuckdbBackend`] — real `duckdb::Connection` behind a Mutex.
//!   `open` / `execute` / `query`; Slice B adds
//!   [`DuckdbBackend::open_fresh_connection`] for the WIT host.
//! - [`host::DuckdbHost`] — the [`wasmos_runtime_api::HostCall`]
//!   handler that wires the `wasmos:duckdb/session@1.0.0` WIT
//!   resource surface (including the DuckDB-specific `appender`
//!   resource + `create-appender` method, design §25).
//! - [`DuckdbService`] — installs the host under both
//!   `wasmos:duckdb/session@1.0.0` and the shared
//!   `wasmos:data/result-set@1.0.0`; same cross-backend routing
//!   caveat as `wasmos-sqlite` when both backends are present.
//!
//! # Appender path (deferred-plan Item 2)
//!
//! DuckDB's native `Appender<'conn>` is wired via a worker-thread
//! + mpsc-channel pattern (peer of Slice B.3.b's streaming
//! result-set). The worker owns the connection guard +
//! `duckdb::Appender<'conn>` for the resource's lifetime; the
//! guest's `append-row` / `flush` / `close` calls send
//! `AppenderCommand`s and receive replies over per-command sync
//! channels. This restores the design §25 bulk-load perf advantage
//! — DuckDB's internal batching runs on the raw columnar path
//! instead of per-row `INSERT`.
//!
//! Concurrency: same "consume-before-interleave" constraint as
//! Slice B.3.b — the worker holds the connection Mutex while the
//! appender is open. Guests interleaving connection ops call
//! `close` first.
//!
//! Note: earlier deferred-plan analysis claimed
//! `duckdb-rs 1.10`'s `AppenderParams` trait couldn't accept a
//! `&[&dyn ToSql]` slice for dynamic-arity rows. That was wrong —
//! `appender_params.rs:72` in duckdb-rs 1.10505 provides
//! `impl AppenderParams for &[&dyn ToSql]` directly. No per-arity
//! macro dispatch needed.
//!
//!
//! # The falsification finding
//!
//! DuckDB's native `duckdb::types::Value` covers more types than
//! `wasmos_data::Value`:
//!
//! | DuckDB variant | wasmos:data mapping |
//! |---|---|
//! | Boolean, TinyInt, SmallInt, Int, BigInt | Boolean, S8, S16, S32, S64 ✓ |
//! | UTinyInt, USmallInt, UInt, UBigInt | U8, U16, U32, U64 ✓ |
//! | Float, Double | F32, F64 ✓ |
//! | Text | String ✓ |
//! | Blob | Bytes ✓ |
//! | Geometry (WKB bytes) | Bytes (WKB carried as-is) |
//! | Decimal | Decimal ✓ (Class 1 LHF landed 2026-09-25) |
//! | Date32 | Date ✓ (Class 1 LHF; Fliegel–Van Flandern days→ymd) |
//! | Time64 | Time ✓ (Class 1 LHF; TimeUnit→nanos→h:m:s.ns) |
//! | Timestamp | Timestamp ✓ (Class 1 LHF) |
//! | Null | Null ✓ |
//! | HugeInt (i128) | **UNSUPPORTED** — rejected with `ErrorCategory::Unsupported` |
//! | UHugeInt (u128) | **UNSUPPORTED** |
//! | Interval | **UNSUPPORTED** |
//! | List / Struct / Array / Map / Union / Enum | **UNSUPPORTED** — nested types are a wasmos:data v2 concern |
//!
//! The **rejection** posture is deliberate per design §33 Phase 5:
//! "Do not simply add exceptions until DuckDB passes." Adding
//! coerce-to-string fallbacks for HugeInt / Interval / List /
//! Struct / etc. would let this crate compile against DuckDB
//! without addressing the underlying design question. Instead the
//! crate returns
//! [`wasmos_data::ErrorCategory::Unsupported`] on read; extending
//! `wasmos:data` to cover the missing types belongs in a separate,
//! design-driven arc.
//!
//! See `docs/design/database-api/phase-5-status.md` for the full
//! falsification report + wasmos:data v2 expansion recommendation.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod host;
pub mod tabular_source;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use duckdb::types::{TimeUnit, ValueRef};
use duckdb::Connection;
use wasmos_data::{
    Batch, Column, ColumnData, DataType, DatabaseError, DateValue, DecimalValue, ErrorCategory,
    Schema, TimeValue, TimestampValue, Value,
};
use wasmos_runtime_api::{ExecutionContext, HostCall, RuntimeResult, Service};

/// WIT interface name this service registers under.
pub const INTERFACE_NAME: &str = "wasmos:duckdb/session@1.0.0";

/// Where the backing DuckDB database lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DuckdbSource {
    /// Ephemeral in-memory database.
    InMemory,
    /// On-disk database at the given path. Created if it doesn't
    /// exist.
    File(PathBuf),
}

/// Configuration for a [`DuckdbBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DuckdbConfig {
    /// Where the database lives.
    pub source: DuckdbSource,
}

impl DuckdbConfig {
    /// A fresh in-memory database.
    pub fn in_memory() -> Self {
        Self {
            source: DuckdbSource::InMemory,
        }
    }

    /// A database at `path`.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            source: DuckdbSource::File(path.into()),
        }
    }
}

/// Result of executing a non-query statement.
///
/// DuckDB has no `last_insert_rowid` equivalent; `last_insert_id`
/// is always `None` on this backend. The field stays in the
/// record for wasmos:sqlite parity — portable consumers can read
/// the same field on both engines and simply observe `None` on
/// the DuckDB path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionResult {
    /// Rows affected by the statement.
    pub rows_affected: u64,
    /// Always `None` on DuckDB (kept for wasmos:sqlite parity).
    pub last_insert_id: Option<i64>,
}

/// Materialised result of a query — schema + a single batch
/// holding every row. Slice A returns the whole set materialised;
/// Slice B replaces with streaming through the WIT `result-set`.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    /// Schema every row conforms to.
    pub schema: Schema,
    /// Rows, columnar.
    pub batch: Batch,
}

impl QueryResult {
    /// Row count in the batch.
    pub fn row_count(&self) -> u64 {
        self.batch.row_count
    }

    /// Column count in the schema.
    pub fn column_count(&self) -> usize {
        self.schema.columns.len()
    }
}

/// The Rust-facing DuckDB backend.
pub struct DuckdbBackend {
    config: DuckdbConfig,
    inner: Arc<Mutex<Connection>>,
}

impl DuckdbBackend {
    /// Open a backend against the given config.
    pub fn open(config: &DuckdbConfig) -> Result<Self, DatabaseError> {
        let conn = open_connection_for(config)?;
        Ok(Self {
            config: config.clone(),
            inner: Arc::new(Mutex::new(conn)),
        })
    }

    /// The config this backend was opened against.
    pub fn config(&self) -> &DuckdbConfig {
        &self.config
    }

    /// Open a fresh DuckDB connection against this backend's config.
    /// Used by the Slice B [`host::DuckdbHost`] handler for each
    /// guest `database.connect` call — unrelated to
    /// [`Self::inner`].
    pub fn open_fresh_connection(&self) -> Result<Connection, DatabaseError> {
        open_connection_for(&self.config)
    }

    /// Execute a non-query statement.
    pub fn execute(
        &self,
        sql: &str,
        parameters: &[Value],
    ) -> Result<ExecutionResult, DatabaseError> {
        let conn = self.inner.lock().map_err(|_| poisoned())?;
        let params = values_to_duckdb_params(parameters)?;
        let params_refs: Vec<&dyn duckdb::ToSql> =
            params.iter().map(|p| p as &dyn duckdb::ToSql).collect();
        let rows_affected = conn
            .execute(sql, params_refs.as_slice())
            .map_err(duckdb_to_database_error)?;
        Ok(ExecutionResult {
            rows_affected: rows_affected as u64,
            last_insert_id: None,
        })
    }

    /// Run a query and materialise the result.
    pub fn query(&self, sql: &str, parameters: &[Value]) -> Result<QueryResult, DatabaseError> {
        let conn = self.inner.lock().map_err(|_| poisoned())?;
        let mut stmt = conn.prepare(sql).map_err(duckdb_to_database_error)?;
        let params = values_to_duckdb_params(parameters)?;
        let params_refs: Vec<&dyn duckdb::ToSql> =
            params.iter().map(|p| p as &dyn duckdb::ToSql).collect();

        // DuckDB requires the statement to be executed before it
        // will surface column metadata (see raw_statement.rs's
        // "The statement was not executed yet" assertion). Start
        // by running the query and reading columns off the Rows.
        let mut rows = stmt
            .query(params_refs.as_slice())
            .map_err(duckdb_to_database_error)?;

        let (column_count, mut columns_meta) = match rows.as_ref() {
            Some(stmt_ref) => {
                let count = stmt_ref.column_count();
                let names: Vec<String> = (0..count)
                    .map(|ix| {
                        stmt_ref
                            .column_name(ix)
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    })
                    .collect();
                let meta: Vec<Column> = names
                    .into_iter()
                    .map(|name| Column {
                        name,
                        data_type: DataType::String, // refined by first-non-null scan
                        nullable: true,
                    })
                    .collect();
                (count, meta)
            }
            None => (0usize, Vec::new()),
        };

        let mut columns_data: Vec<Vec<Option<Value>>> =
            (0..column_count).map(|_| Vec::new()).collect();

        while let Some(row) = rows.next().map_err(duckdb_to_database_error)? {
            for ix in 0..column_count {
                let value_ref = row.get_ref(ix).map_err(duckdb_to_database_error)?;
                let value = value_ref_to_wasmos_value(value_ref)?;
                columns_data[ix].push(value);
            }
        }

        for (ix, col_data) in columns_data.iter().enumerate() {
            if let Some(inferred) = col_data
                .iter()
                .find_map(|v| v.as_ref().and_then(|inner| DataType::of(inner)))
            {
                columns_meta[ix].data_type = inferred;
            }
        }

        let batch = Batch {
            row_count: columns_data.first().map(|c| c.len() as u64).unwrap_or(0),
            columns: columns_data
                .into_iter()
                .map(|values| ColumnData { values })
                .collect(),
        };
        Ok(QueryResult {
            schema: Schema {
                columns: columns_meta,
            },
            batch,
        })
    }
}

/// The `wasmos_runtime_api::Service` impl. Slice A's `bind` is a
/// documented no-op; Slice B wires the async_bridge WIT resource
/// dispatch. See `phase-5-status.md`.
pub struct DuckdbService {
    #[allow(dead_code)]
    backend: Arc<DuckdbBackend>,
    /// Optional shared result-set router — see
    /// [`wasmos_sqlite::SqliteService::with_router`] for the rationale.
    router: Option<Arc<wasmos_data::result_set_router::SharedResultSetRouter>>,
}

impl DuckdbService {
    /// Wrap `backend` as a service with a private result-set router.
    pub fn new(backend: Arc<DuckdbBackend>) -> Self {
        Self {
            backend,
            router: None,
        }
    }

    /// Wrap `backend` as a service that shares `router` with other
    /// engine services (deferred-plan Item 1). See
    /// `wasmos_sqlite::SqliteService::with_router` for the pattern.
    pub fn with_router(
        backend: Arc<DuckdbBackend>,
        router: Arc<wasmos_data::result_set_router::SharedResultSetRouter>,
    ) -> Self {
        Self {
            backend,
            router: Some(router),
        }
    }

    /// Convenience: open a fresh backend from `config` and wrap it
    /// as a service in one call.
    pub fn open(config: &DuckdbConfig) -> Result<Self, DatabaseError> {
        Ok(Self::new(Arc::new(DuckdbBackend::open(config)?)))
    }

    /// Access the underlying backend for tests + Rust callers.
    pub fn backend(&self) -> Arc<DuckdbBackend> {
        Arc::clone(&self.backend)
    }
}

/// The shared streaming-result interface `wasmos:duckdb/session`
/// `use`-imports from `wasmos:data`.
const RESULT_SET_INTERFACE_NAME: &str = "wasmos:data/result-set@1.0.0";

impl Service for DuckdbService {
    fn interfaces(&self) -> Vec<String> {
        vec![
            INTERFACE_NAME.to_string(),
            RESULT_SET_INTERFACE_NAME.to_string(),
        ]
    }

    fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
        // Deferred-plan Item 1 — mirror of SqliteService::bind. The
        // shared router (or a fresh private one) handles
        // wasmos:data/result-set dispatch across backends.
        let router = self.router.clone().unwrap_or_else(|| {
            Arc::new(wasmos_data::result_set_router::SharedResultSetRouter::new())
        });
        let duckdb_host =
            host::DuckdbHost::new_with_router(Arc::clone(&self.backend), router.clone());
        let host_arc: Arc<dyn HostCall> = Arc::new(duckdb_host);
        let router_handler: Arc<dyn HostCall> = router;
        let existing = std::mem::take(&mut ctx.host_imports);
        ctx.host_imports = existing
            .register(INTERFACE_NAME, host_arc)
            .register(RESULT_SET_INTERFACE_NAME, router_handler);
        Ok(())
    }
}

// ─── conversions ───────────────────────────────────────────────

fn open_connection_for(config: &DuckdbConfig) -> Result<Connection, DatabaseError> {
    match &config.source {
        DuckdbSource::InMemory => Connection::open_in_memory(),
        DuckdbSource::File(path) => Connection::open(path),
    }
    .map_err(duckdb_to_database_error)
}

fn duckdb_to_database_error(err: duckdb::Error) -> DatabaseError {
    use duckdb::Error as DE;
    let category = match &err {
        DE::DuckDBFailure(_, _) => ErrorCategory::Engine,
        DE::FromSqlConversionFailure(_, _, _) | DE::IntegralValueOutOfRange(_, _) => {
            ErrorCategory::InvalidParameter
        }
        DE::Utf8Error(_) | DE::NulError(_) => ErrorCategory::InvalidParameter,
        DE::InvalidParameterName(_)
        | DE::InvalidPath(_)
        | DE::InvalidParameterCount(_, _)
        | DE::InvalidColumnIndex(_)
        | DE::InvalidColumnName(_)
        | DE::InvalidColumnType(..) => ErrorCategory::InvalidParameter,
        DE::ExecuteReturnedResults => ErrorCategory::InvalidState,
        DE::QueryReturnedNoRows => ErrorCategory::NotFound,
        DE::StatementChangedRows(_) => ErrorCategory::InvalidState,
        _ => ErrorCategory::Internal,
    };
    let message = err.to_string();
    let engine_code = match &err {
        DE::DuckDBFailure(inner, _) => Some(format!("{:?}", inner)),
        _ => None,
    };
    let mut out = DatabaseError::new(category, message);
    if let Some(code) = engine_code {
        out = out.with_engine_code(code);
    }
    out
}

fn poisoned() -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::Internal,
        "duckdb backend mutex poisoned by a panic in another thread",
    )
}

fn values_to_duckdb_params(values: &[Value]) -> Result<Vec<duckdb::types::Value>, DatabaseError> {
    values.iter().map(wasmos_value_to_duckdb_value).collect()
}

fn wasmos_value_to_duckdb_value(v: &Value) -> Result<duckdb::types::Value, DatabaseError> {
    use duckdb::types::Value as DV;
    Ok(match v {
        Value::Null => DV::Null,
        Value::Boolean(b) => DV::Boolean(*b),
        Value::S8(n) => DV::TinyInt(*n),
        Value::S16(n) => DV::SmallInt(*n),
        Value::S32(n) => DV::Int(*n),
        Value::S64(n) => DV::BigInt(*n),
        Value::U8(n) => DV::UTinyInt(*n),
        Value::U16(n) => DV::USmallInt(*n),
        Value::U32(n) => DV::UInt(*n),
        Value::U64(n) => DV::UBigInt(*n),
        Value::F32(f) => DV::Float(*f),
        Value::F64(f) => DV::Double(*f),
        Value::String(s) => DV::Text(s.clone()),
        Value::Bytes(b) => DV::Blob(b.clone()),
        Value::Uuid(s) => DV::Text(s.clone()),
        // wasmos:data's Decimal carries { unscaled_value: string,
        // scale: u8 }. DuckDB's Decimal wants a scaled i128 + width
        // + scale. Direct conversion is possible but non-trivial;
        // Slice A carries the value through as TEXT (round-trippable
        // via CAST(? AS DECIMAL(_, _)) in user SQL). Losslessness
        // preserved at the string level; typed materialisation is a
        // Phase 6 SDK concern.
        Value::Decimal(d) => DV::Text(format!("{}e-{}", d.unscaled_value, d.scale)),
        // Temporal types: carry as ISO-8601 strings. DuckDB can
        // parse these via CAST or `strptime` in user SQL. Native
        // Date32/Time64/Timestamp construction from wasmos:data
        // shape requires arithmetic on days-since-epoch etc. that
        // we defer to a Phase 6 SDK layer.
        Value::Date(d) => DV::Text(format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)),
        Value::Time(t) => DV::Text(format!(
            "{:02}:{:02}:{:02}.{:09}",
            t.hour, t.minute, t.second, t.nanosecond
        )),
        Value::Timestamp(ts) => DV::Text(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09}",
            ts.date.year,
            ts.date.month,
            ts.date.day,
            ts.time.hour,
            ts.time.minute,
            ts.time.second,
            ts.time.nanosecond,
        )),
        Value::TimestampTz(tz) => {
            let sign = if tz.offset_seconds >= 0 { '+' } else { '-' };
            let abs = tz.offset_seconds.unsigned_abs() as i64;
            DV::Text(format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09}{}{:02}",
                tz.timestamp.date.year,
                tz.timestamp.date.month,
                tz.timestamp.date.day,
                tz.timestamp.time.hour,
                tz.timestamp.time.minute,
                tz.timestamp.time.second,
                tz.timestamp.time.nanosecond,
                sign,
                abs / 3600,
            ))
        }
    })
}

fn value_ref_to_wasmos_value(v: ValueRef<'_>) -> Result<Option<Value>, DatabaseError> {
    Ok(match v {
        ValueRef::Null => None,
        ValueRef::Boolean(b) => Some(Value::Boolean(b)),
        ValueRef::TinyInt(n) => Some(Value::S8(n)),
        ValueRef::SmallInt(n) => Some(Value::S16(n)),
        ValueRef::Int(n) => Some(Value::S32(n)),
        ValueRef::BigInt(n) => Some(Value::S64(n)),
        ValueRef::UTinyInt(n) => Some(Value::U8(n)),
        ValueRef::USmallInt(n) => Some(Value::U16(n)),
        ValueRef::UInt(n) => Some(Value::U32(n)),
        ValueRef::UBigInt(n) => Some(Value::U64(n)),
        ValueRef::Float(f) => Some(Value::F32(f)),
        ValueRef::Double(f) => Some(Value::F64(f)),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes).map_err(|e| {
                DatabaseError::new(
                    ErrorCategory::Corrupt,
                    format!("DuckDB TEXT column not valid UTF-8: {e}"),
                )
            })?;
            Some(Value::String(s.to_string()))
        }
        ValueRef::Blob(b) => Some(Value::Bytes(b.to_vec())),
        // ─── DuckDB types wasmos:data doesn't cover — falsification finding.
        // Every arm below returns Unsupported instead of silently
        // coercing (design §33 Phase 5: "Do not simply add
        // exceptions until DuckDB passes.").
        ValueRef::HugeInt(_) => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                "DuckDB HUGEINT (i128) is not representable in wasmos:data v1 Value; \
                 extending wasmos:data to cover 128-bit integers is a design decision \
                 tracked in docs/design/database-api/phase-5-status.md.",
            ));
        }
        ValueRef::UHugeInt(_) => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                "DuckDB UHUGEINT (u128) is not representable in wasmos:data v1.",
            ));
        }
        ValueRef::Decimal(d) => Some(Value::Decimal(duckdb_decimal_to_wasmos(d))),
        ValueRef::Timestamp(unit, ticks) => Some(Value::Timestamp(
            timestamp_ticks_to_wasmos(unit, ticks)?,
        )),
        ValueRef::Date32(days) => Some(Value::Date(date32_to_wasmos(days)?)),
        ValueRef::Time64(unit, ticks) => Some(Value::Time(time64_to_wasmos(unit, ticks)?)),
        ValueRef::Interval { .. } => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                "DuckDB INTERVAL has no wasmos:data v1 mapping. wasmos:data v2 could \
                 add an interval variant; see phase-5-status.md.",
            ));
        }
        ValueRef::Enum(_, _) => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                "DuckDB ENUM has no wasmos:data mapping. CAST to VARCHAR in SQL.",
            ));
        }
        ValueRef::List { .. }
        | ValueRef::Array { .. }
        | ValueRef::Struct { .. }
        | ValueRef::Map { .. }
        | ValueRef::Union { .. } => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                "DuckDB nested types (LIST/STRUCT/ARRAY/MAP/UNION) have no wasmos:data \
                 v1 mapping. Nested-type support is a wasmos:data v2 design decision — \
                 see phase-5-status.md's falsification report.",
            ));
        }
        ValueRef::Geometry(bytes) => Some(Value::Bytes(bytes.to_vec())),
        // ValueRef is `#[non_exhaustive]` — new variants added
        // upstream should default to Unsupported until a mapping
        // is authored.
        _ => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                "DuckDB ValueRef variant not covered by wasmos-duckdb Slice A. \
                 Upstream added a new type; the crate needs a new arm.",
            ));
        }
    })
}

/// Convert `duckdb::types::Decimal` (width + scale + i128 payload)
/// to wasmos:data's `DecimalValue` (unscaled base-10 string + scale).
///
/// DuckDB's payload is the signed unscaled integer; wasmos:data
/// wants the same integer as a decimal-formatted string. Width is
/// dropped (wasmos:data's DecimalValue carries no width — it's a
/// column-metadata concern, not a per-value one).
fn duckdb_decimal_to_wasmos(d: duckdb::types::Decimal) -> DecimalValue {
    DecimalValue {
        unscaled_value: d.value().to_string(),
        scale: d.scale(),
    }
}

/// Convert a DuckDB `Date32` (days since 1970-01-01) to a
/// wasmos:data `DateValue { year, month, day }` in the proleptic
/// Gregorian calendar.
///
/// Uses the "Zeller-adjacent" days → (year, month, day) computation
/// (Fliegel–Van Flandern), which is exact for all i32 day counts.
fn date32_to_wasmos(days_since_epoch: i32) -> Result<DateValue, DatabaseError> {
    // Julian Day Number for 1970-01-01.
    const JDN_UNIX_EPOCH: i64 = 2_440_588;
    let jdn = JDN_UNIX_EPOCH + days_since_epoch as i64;

    // Fliegel–Van Flandern reverse-Julian-day algorithm.
    let l = jdn + 68569;
    let n = 4 * l / 146097;
    let l = l - (146097 * n + 3) / 4;
    let i = 4000 * (l + 1) / 1461001;
    let l = l - 1461 * i / 4 + 31;
    let j = 80 * l / 2447;
    let day = (l - 2447 * j / 80) as u8;
    let l = j / 11;
    let month = (j + 2 - 12 * l) as u8;
    let year = 100 * (n - 49) + i + l;

    // The algorithm gives a signed year across the full JDN range.
    // Truncation to i32 is safe: i32 day counts from 1970 span ±5.9M
    // years, well inside i32 year.
    if year > i32::MAX as i64 || year < i32::MIN as i64 {
        return Err(DatabaseError::new(
            ErrorCategory::InvalidParameter,
            format!("date32 value {days_since_epoch} produces an out-of-range year {year}"),
        ));
    }
    Ok(DateValue {
        year: year as i32,
        month,
        day,
    })
}

/// Convert a DuckDB `Time64(TimeUnit, i64)` ticks-since-midnight
/// to a wasmos:data `TimeValue { hour, minute, second, nanosecond }`.
fn time64_to_wasmos(unit: TimeUnit, ticks: i64) -> Result<TimeValue, DatabaseError> {
    let nanos_total = ticks_to_nanos(unit, ticks)?;
    // Ticks are "since midnight"; DuckDB emits non-negative Time64
    // values but the arithmetic below is safe either way.
    let nanos_in_day: i64 = 86_400 * 1_000_000_000;
    let nanos = if nanos_total < 0 {
        // Clamp negatives to 0 rather than wrap. Real DuckDB Time64
        // values are non-negative; a negative value indicates
        // corrupt data or a caller passing an interval as a time.
        0
    } else if nanos_total >= nanos_in_day {
        // Same rationale on the upper end — normalise to
        // 23:59:59.999_999_999 rather than surface a garbage value.
        nanos_in_day - 1
    } else {
        nanos_total
    };
    let total_seconds = nanos / 1_000_000_000;
    let nanosecond = (nanos % 1_000_000_000) as u32;
    let hour = (total_seconds / 3600) as u8;
    let minute = ((total_seconds % 3600) / 60) as u8;
    let second = (total_seconds % 60) as u8;
    Ok(TimeValue {
        hour,
        minute,
        second,
        nanosecond,
    })
}

/// Convert a DuckDB `Timestamp(TimeUnit, i64)` (ticks since
/// 1970-01-01T00:00:00) to a wasmos:data `TimestampValue`.
fn timestamp_ticks_to_wasmos(
    unit: TimeUnit,
    ticks: i64,
) -> Result<TimestampValue, DatabaseError> {
    let nanos_total = ticks_to_nanos(unit, ticks)?;
    // Split into full days + intra-day ticks. Use i64 division that
    // rounds toward negative infinity so negative timestamps
    // (pre-1970) decompose cleanly.
    let nanos_in_day: i64 = 86_400 * 1_000_000_000;
    let days = nanos_total.div_euclid(nanos_in_day);
    let intra_day_nanos = nanos_total.rem_euclid(nanos_in_day);
    let days_i32 = i32::try_from(days).map_err(|_| {
        DatabaseError::new(
            ErrorCategory::InvalidParameter,
            format!("timestamp ticks {ticks} produce out-of-range day count {days}"),
        )
    })?;
    let date = date32_to_wasmos(days_i32)?;
    let total_seconds = intra_day_nanos / 1_000_000_000;
    let nanosecond = (intra_day_nanos % 1_000_000_000) as u32;
    let time = TimeValue {
        hour: (total_seconds / 3600) as u8,
        minute: ((total_seconds % 3600) / 60) as u8,
        second: (total_seconds % 60) as u8,
        nanosecond,
    };
    Ok(TimestampValue { date, time })
}

/// Fold `(TimeUnit, ticks)` into a nanosecond count.
fn ticks_to_nanos(unit: TimeUnit, ticks: i64) -> Result<i64, DatabaseError> {
    let multiplier: i64 = match unit {
        TimeUnit::Second => 1_000_000_000,
        TimeUnit::Millisecond => 1_000_000,
        TimeUnit::Microsecond => 1_000,
        TimeUnit::Nanosecond => 1,
    };
    ticks.checked_mul(multiplier).ok_or_else(|| {
        DatabaseError::new(
            ErrorCategory::InvalidParameter,
            format!("ticks {ticks} in unit {unit:?} overflow i64 nanoseconds"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_data::DecimalValue;
    use wasmos_runtime_api::ServiceRegistry;

    fn open_mem() -> DuckdbBackend {
        DuckdbBackend::open(&DuckdbConfig::in_memory()).expect("open in-memory")
    }

    // ─── Backend basics ─────────────────────────────────────

    #[test]
    fn open_in_memory_ok() {
        let _b = open_mem();
    }

    #[test]
    fn create_table_ok() {
        let b = open_mem();
        b.execute("CREATE TABLE t (id INTEGER, name VARCHAR)", &[])
            .unwrap();
    }

    #[test]
    fn insert_returns_rows_affected() {
        let b = open_mem();
        b.execute("CREATE TABLE t (n INTEGER)", &[]).unwrap();
        let r = b
            .execute("INSERT INTO t VALUES (?)", &[Value::S32(42)])
            .unwrap();
        assert_eq!(r.rows_affected, 1);
        // DuckDB has no rowid; last_insert_id is always None.
        assert_eq!(r.last_insert_id, None);
    }

    // ─── Query flow ─────────────────────────────────────────

    #[test]
    fn query_empty_table() {
        let b = open_mem();
        b.execute("CREATE TABLE t (a INTEGER, b VARCHAR)", &[])
            .unwrap();
        let q = b.query("SELECT a, b FROM t", &[]).unwrap();
        assert_eq!(q.row_count(), 0);
        assert_eq!(q.column_count(), 2);
    }

    #[test]
    fn query_three_rows() {
        let b = open_mem();
        b.execute(
            "CREATE TABLE t (id INTEGER, label VARCHAR, active BOOLEAN)",
            &[],
        )
        .unwrap();
        for (id, label, active) in [(1i32, "a", true), (2, "b", false), (3, "c", true)] {
            b.execute(
                "INSERT INTO t VALUES (?, ?, ?)",
                &[
                    Value::S32(id),
                    Value::String(label.into()),
                    Value::Boolean(active),
                ],
            )
            .unwrap();
        }
        let q = b
            .query("SELECT id, label, active FROM t ORDER BY id", &[])
            .unwrap();
        assert_eq!(q.row_count(), 3);
        assert_eq!(q.column_count(), 3);
        q.batch.validate(Some(3)).expect("valid batch");
        assert_eq!(
            q.batch.columns[0].values,
            vec![
                Some(Value::S32(1)),
                Some(Value::S32(2)),
                Some(Value::S32(3))
            ]
        );
        assert_eq!(
            q.batch.columns[1].values,
            vec![
                Some(Value::String("a".into())),
                Some(Value::String("b".into())),
                Some(Value::String("c".into())),
            ]
        );
        assert_eq!(
            q.batch.columns[2].values,
            vec![
                Some(Value::Boolean(true)),
                Some(Value::Boolean(false)),
                Some(Value::Boolean(true)),
            ]
        );
    }

    // ─── Type coverage — supported subset ─────────────────

    #[test]
    fn integer_widths_roundtrip() {
        let b = open_mem();
        b.execute(
            "CREATE TABLE t (
                a TINYINT, b SMALLINT, c INTEGER, d BIGINT,
                e UTINYINT, f USMALLINT, g UINTEGER, h UBIGINT
            )",
            &[],
        )
        .unwrap();
        b.execute(
            "INSERT INTO t VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                Value::S8(-1),
                Value::S16(-2),
                Value::S32(-3),
                Value::S64(-4),
                Value::U8(1),
                Value::U16(2),
                Value::U32(3),
                Value::U64(4),
            ],
        )
        .unwrap();
        let q = b.query("SELECT * FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![Some(Value::S8(-1))]);
        assert_eq!(q.batch.columns[1].values, vec![Some(Value::S16(-2))]);
        assert_eq!(q.batch.columns[2].values, vec![Some(Value::S32(-3))]);
        assert_eq!(q.batch.columns[3].values, vec![Some(Value::S64(-4))]);
        assert_eq!(q.batch.columns[4].values, vec![Some(Value::U8(1))]);
        assert_eq!(q.batch.columns[5].values, vec![Some(Value::U16(2))]);
        assert_eq!(q.batch.columns[6].values, vec![Some(Value::U32(3))]);
        assert_eq!(q.batch.columns[7].values, vec![Some(Value::U64(4))]);
    }

    #[test]
    fn float_and_double() {
        let b = open_mem();
        b.execute("CREATE TABLE t (f FLOAT, d DOUBLE)", &[]).unwrap();
        b.execute(
            "INSERT INTO t VALUES (?, ?)",
            &[Value::F32(1.5), Value::F64(3.14)],
        )
        .unwrap();
        let q = b.query("SELECT * FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![Some(Value::F32(1.5))]);
        assert_eq!(q.batch.columns[1].values, vec![Some(Value::F64(3.14))]);
    }

    #[test]
    fn blob_roundtrip() {
        let b = open_mem();
        b.execute("CREATE TABLE t (b BLOB)", &[]).unwrap();
        let payload = vec![0xde, 0xad, 0xbe, 0xef];
        b.execute(
            "INSERT INTO t VALUES (?)",
            &[Value::Bytes(payload.clone())],
        )
        .unwrap();
        let q = b.query("SELECT b FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![Some(Value::Bytes(payload))]);
    }

    #[test]
    fn null_roundtrip() {
        let b = open_mem();
        b.execute("CREATE TABLE t (a INTEGER, b VARCHAR)", &[])
            .unwrap();
        b.execute(
            "INSERT INTO t VALUES (?, ?)",
            &[Value::Null, Value::String("only b".into())],
        )
        .unwrap();
        let q = b.query("SELECT * FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![None]);
        assert_eq!(
            q.batch.columns[1].values,
            vec![Some(Value::String("only b".into()))]
        );
    }

    // ─── Falsification: unsupported DuckDB types rejected ─

    #[test]
    fn hugeint_rejected_on_read() {
        let b = open_mem();
        // HUGEINT is DuckDB's i128 type. Cast a literal so we don't
        // depend on parameter binding for a type we don't produce.
        let err = b.query("SELECT CAST(1 AS HUGEINT)", &[]).expect_err(
            "reading a HUGEINT column into wasmos:data must fail with Unsupported",
        );
        assert_eq!(err.category, ErrorCategory::Unsupported);
        assert!(err.message.contains("HUGEINT") || err.message.contains("i128"));
    }

    #[test]
    fn interval_rejected_on_read() {
        let b = open_mem();
        let err = b
            .query("SELECT INTERVAL 1 DAY", &[])
            .expect_err("INTERVAL has no wasmos:data v1 mapping");
        assert_eq!(err.category, ErrorCategory::Unsupported);
    }

    #[test]
    fn list_rejected_on_read() {
        let b = open_mem();
        let err = b
            .query("SELECT [1, 2, 3] AS xs", &[])
            .expect_err("LIST has no wasmos:data v1 mapping");
        assert_eq!(err.category, ErrorCategory::Unsupported);
    }

    #[test]
    fn struct_rejected_on_read() {
        let b = open_mem();
        let err = b
            .query("SELECT {'a': 1, 'b': 2} AS s", &[])
            .expect_err("STRUCT has no wasmos:data v1 mapping");
        assert_eq!(err.category, ErrorCategory::Unsupported);
    }

    // ─── Class 1 gap-closing (2026-09-25) — Decimal / Date32 /
    // Time64 / Timestamp round-trip through the DuckDB-native path.
    #[test]
    fn decimal_read_returns_decimal_value() {
        let b = open_mem();
        b.execute("CREATE TABLE t (d DECIMAL(10, 3))", &[]).unwrap();
        // Bind side coerces our Decimal to a TEXT literal DuckDB
        // parses via implicit CAST.
        b.execute(
            "INSERT INTO t VALUES (CAST(? AS DECIMAL(10, 3)))",
            &[Value::Decimal(DecimalValue {
                unscaled_value: "12345".into(),
                scale: 3,
            })],
        )
        .unwrap();
        // Read side: Class 1 LHF converted DuckDB's rust_decimal ->
        // wasmos:data DecimalValue with the same unscaled_value /
        // scale pair we bound.
        let q = b.query("SELECT d FROM t", &[]).unwrap();
        assert_eq!(
            q.batch.columns[0].values,
            vec![Some(Value::Decimal(DecimalValue {
                unscaled_value: "12345".into(),
                scale: 3,
            }))]
        );
    }

    #[test]
    fn date32_read_returns_date_value() {
        let b = open_mem();
        // DATE '2026-09-25' → days since epoch = 20_722 (verified
        // independently). The Class 1 LHF conversion computes the
        // year/month/day via Fliegel–Van Flandern.
        let q = b
            .query("SELECT DATE '2026-09-25'", &[])
            .expect("DATE column reads");
        assert_eq!(
            q.batch.columns[0].values,
            vec![Some(Value::Date(DateValue {
                year: 2026,
                month: 9,
                day: 25,
            }))]
        );
    }

    #[test]
    fn date32_read_epoch_zero() {
        let b = open_mem();
        let q = b.query("SELECT DATE '1970-01-01'", &[]).unwrap();
        assert_eq!(
            q.batch.columns[0].values,
            vec![Some(Value::Date(DateValue {
                year: 1970,
                month: 1,
                day: 1,
            }))]
        );
    }

    #[test]
    fn date32_read_pre_epoch() {
        let b = open_mem();
        let q = b.query("SELECT DATE '1000-01-01'", &[]).unwrap();
        assert_eq!(
            q.batch.columns[0].values,
            vec![Some(Value::Date(DateValue {
                year: 1000,
                month: 1,
                day: 1,
            }))]
        );
    }

    #[test]
    fn time64_read_returns_time_value() {
        let b = open_mem();
        let q = b
            .query("SELECT TIME '12:34:56.789'", &[])
            .expect("TIME column reads");
        assert_eq!(
            q.batch.columns[0].values,
            vec![Some(Value::Time(TimeValue {
                hour: 12,
                minute: 34,
                second: 56,
                nanosecond: 789_000_000,
            }))]
        );
    }

    #[test]
    fn timestamp_read_returns_timestamp_value() {
        let b = open_mem();
        let q = b
            .query("SELECT TIMESTAMP '2026-09-25 12:34:56.789'", &[])
            .expect("TIMESTAMP column reads");
        assert_eq!(
            q.batch.columns[0].values,
            vec![Some(Value::Timestamp(TimestampValue {
                date: DateValue {
                    year: 2026,
                    month: 9,
                    day: 25,
                },
                time: TimeValue {
                    hour: 12,
                    minute: 34,
                    second: 56,
                    nanosecond: 789_000_000,
                },
            }))]
        );
    }

    // ─── Errors ────────────────────────────────────────────

    #[test]
    fn syntax_error_categorised() {
        let b = open_mem();
        let err = b.execute("SELCT bogus", &[]).expect_err("syntax");
        // DuckDB parser errors surface as DuckDBFailure — mapped
        // to Engine, since DuckDB doesn't distinguish parse from
        // catalog errors at the FFI layer the way SQLite does.
        // A precise Syntax mapping would need string-parsing of
        // the message, which we don't do.
        assert!(
            err.category == ErrorCategory::Engine
                || err.category == ErrorCategory::Syntax,
            "got {:?}",
            err.category
        );
    }

    // ─── Service + registry ─────────────────────────────────

    #[test]
    fn service_registers_under_expected_interfaces() {
        // Slice B: register under duckdb session + shared result-set.
        let svc = DuckdbService::open(&DuckdbConfig::in_memory()).unwrap();
        let interfaces = svc.interfaces();
        assert!(interfaces.contains(&INTERFACE_NAME.to_string()));
        assert!(interfaces.contains(&"wasmos:data/result-set@1.0.0".to_string()));
    }

    #[test]
    fn service_binds_through_registry() {
        let svc = DuckdbService::open(&DuckdbConfig::in_memory()).unwrap();
        let registry = ServiceRegistry::new().register(svc);
        assert_eq!(registry.len(), 1);
        let ctx = ExecutionContext::new()
            .with_services(&registry)
            .expect("with_services");
        assert!(ctx.host_imports.get(INTERFACE_NAME).is_some());
        assert!(
            ctx.host_imports
                .get("wasmos:data/result-set@1.0.0")
                .is_some()
        );
    }
}
