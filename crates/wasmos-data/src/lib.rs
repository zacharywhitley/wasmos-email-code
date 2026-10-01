//! Rust mirror of the `wasmos:data@1.0.0` WIT package.
//!
//! # Scope
//!
//! Design/database-api/design.md §9-17 — the shared tabular-data
//! foundation the WasmOS database services (`wasmos:sqlite`,
//! `wasmos:duckdb`, future engines) build on.
//!
//! Types exposed:
//!
//! - Scalar payloads: [`DateValue`], [`TimeValue`], [`TimestampValue`],
//!   [`TimestampTzValue`], [`DecimalValue`], [`DataType`], [`Value`].
//! - Schema shape: [`Column`], [`Schema`].
//! - Batch shape: [`ColumnData`], [`Batch`].
//! - Error taxonomy: [`ErrorCategory`], [`DatabaseError`].
//!
//! # What's not here
//!
//! - **The `result-set` resource.** Guest-side, it's a WIT
//!   `resource result-set { schema; next-batch; }` — no Rust
//!   mirror is needed until an in-process consumer wants to hold
//!   one across suspending calls. When it does, the runtime-api's
//!   resource surface hosts it.
//! - **SQL / connection / statement / transaction.** Those live in
//!   `wasmos:sqlite` and `wasmos:duckdb` (Phases 4-5). Design
//!   invariant §3: "wasmos:data describes tabular data, not SQL
//!   databases."
//! - **Arrow / typed columnar packing.** Design §12 mandates the
//!   abstraction permit future zero-copy paths; today's
//!   [`ColumnData`] carries `Vec<Option<Value>>` (correctness first,
//!   optimisation on evidence — design §36, §37).
//!
//! # Ownership
//!
//! All types are plain data (`Debug + Clone + PartialEq` where the
//! payload allows it). Consumers pass them by value or shared
//! reference; nothing about this crate needs the wasmos-runtime-api
//! `Runtime` trait.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod predicate;
pub mod result_set_router;
pub mod tabular_source;

use wasmos_runtime_api::{WitEnum, WitRecord, WitVariant};

/// A calendar date in the proleptic Gregorian calendar.
///
/// `year` may be negative for BCE dates; `month` is 1-12; `day` is
/// 1-31 within the month. Consumers requiring calendar arithmetic
/// (e.g. adding a duration) do so above this ABI — the type carries
/// the value, not the ops.
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct DateValue {
    /// Year. May be negative for BCE.
    pub year: i32,
    /// Month, 1-12.
    pub month: u8,
    /// Day of month, 1-31.
    pub day: u8,
}

/// Wall-clock time-of-day at nanosecond resolution.
///
/// `second` allows 0-60 to accommodate leap seconds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct TimeValue {
    /// Hour, 0-23.
    pub hour: u8,
    /// Minute, 0-59.
    pub minute: u8,
    /// Second, 0-60 (60 for leap seconds).
    pub second: u8,
    /// Sub-second component, 0-999_999_999.
    pub nanosecond: u32,
}

/// A naïve timestamp — date + wall-clock time with no timezone.
///
/// Consumers requiring zoned semantics use [`TimestampTzValue`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct TimestampValue {
    /// Calendar date.
    pub date: DateValue,
    /// Wall-clock time-of-day.
    pub time: TimeValue,
}

/// A zoned timestamp — [`TimestampValue`] plus a fixed offset from
/// UTC in seconds. Positive offsets are east of UTC.
///
/// The offset is fixed, not a named zone — consumers requiring
/// DST/historical-rule semantics resolve them above this ABI.
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct TimestampTzValue {
    /// The wall-clock timestamp.
    pub timestamp: TimestampValue,
    /// Offset from UTC in seconds; positive = east of UTC.
    pub offset_seconds: i32,
}

/// An arbitrary-precision decimal.
///
/// `unscaled_value` is the integer representation as a signed
/// base-10 string; `scale` is the number of digits after the
/// decimal point. Example: 12.345 = `{ unscaled_value: "12345",
/// scale: 3 }`.
///
/// The string form is the WIT ABI's carrier; consumers pick their
/// own decimal library above this type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct DecimalValue {
    /// Integer part as a base-10 signed string.
    pub unscaled_value: String,
    /// Number of digits after the decimal point.
    pub scale: u8,
}

/// A schema-level type discriminator. One arm per [`Value`] variant
/// that carries a payload; used inside [`Column::data_type`] so a
/// result-set consumer knows the shape of each column without
/// inspecting individual values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, WitEnum)]
pub enum DataType {
    /// [`Value::Boolean`].
    Boolean,
    /// [`Value::S8`].
    S8,
    /// [`Value::S16`].
    S16,
    /// [`Value::S32`].
    S32,
    /// [`Value::S64`].
    S64,
    /// [`Value::U8`].
    U8,
    /// [`Value::U16`].
    U16,
    /// [`Value::U32`].
    U32,
    /// [`Value::U64`].
    U64,
    /// [`Value::F32`].
    F32,
    /// [`Value::F64`].
    F64,
    /// [`Value::Decimal`].
    Decimal,
    /// [`Value::String`].
    String,
    /// [`Value::Bytes`].
    Bytes,
    /// [`Value::Date`].
    Date,
    /// [`Value::Time`].
    Time,
    /// [`Value::Timestamp`].
    Timestamp,
    /// [`Value::TimestampTz`].
    TimestampTz,
    /// [`Value::Uuid`].
    Uuid,
}

impl DataType {
    /// Return the `DataType` of `value`, or `None` for
    /// [`Value::Null`] (null has no type — its column carries the
    /// type separately).
    pub fn of(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Null => return None,
            Value::Boolean(_) => Self::Boolean,
            Value::S8(_) => Self::S8,
            Value::S16(_) => Self::S16,
            Value::S32(_) => Self::S32,
            Value::S64(_) => Self::S64,
            Value::U8(_) => Self::U8,
            Value::U16(_) => Self::U16,
            Value::U32(_) => Self::U32,
            Value::U64(_) => Self::U64,
            Value::F32(_) => Self::F32,
            Value::F64(_) => Self::F64,
            Value::Decimal(_) => Self::Decimal,
            Value::String(_) => Self::String,
            Value::Bytes(_) => Self::Bytes,
            Value::Date(_) => Self::Date,
            Value::Time(_) => Self::Time,
            Value::Timestamp(_) => Self::Timestamp,
            Value::TimestampTz(_) => Self::TimestampTz,
            Value::Uuid(_) => Self::Uuid,
        })
    }
}

/// A tabular scalar value.
///
/// Design §10 shape. Covers what SQLite and DuckDB both surface
/// plus a few types (decimal, dates, UUID) that DuckDB needs and
/// SQLite's dynamic types can also carry as strings.
///
/// This is **not** engine-specific. A SQLite service that receives
/// a [`Self::Decimal`] on write stores it as TEXT; a DuckDB service
/// receives the same [`Self::Decimal`] and stores it in a
/// `DECIMAL(_,_)` column. The engine handles the representation;
/// the ABI is uniform.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Value {
    /// SQL NULL.
    Null,
    /// Boolean.
    Boolean(bool),
    /// Signed 8-bit integer.
    S8(i8),
    /// Signed 16-bit integer.
    S16(i16),
    /// Signed 32-bit integer.
    S32(i32),
    /// Signed 64-bit integer.
    S64(i64),
    /// Unsigned 8-bit integer.
    U8(u8),
    /// Unsigned 16-bit integer.
    U16(u16),
    /// Unsigned 32-bit integer.
    U32(u32),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// 32-bit IEEE 754 float.
    F32(f32),
    /// 64-bit IEEE 754 float.
    F64(f64),
    /// Arbitrary-precision decimal.
    Decimal(DecimalValue),
    /// UTF-8 string.
    String(String),
    /// Opaque byte string.
    Bytes(Vec<u8>),
    /// Calendar date.
    Date(DateValue),
    /// Wall-clock time-of-day.
    Time(TimeValue),
    /// Naïve timestamp.
    Timestamp(TimestampValue),
    /// Zoned timestamp.
    TimestampTz(TimestampTzValue),
    /// UUID as a string (RFC 4122 formatting is caller's choice).
    Uuid(String),
}

/// Metadata for one column in a schema.
///
/// The `nullable` flag is a semantic hint from the engine
/// (SQLite NOT NULL, DuckDB NOT NULL): a `nullable = false` column
/// may still transport `None` in [`ColumnData::values`] when the
/// engine reports missing data through the ABI (e.g. a LEFT JOIN
/// result on a NOT NULL column after a non-matching row).
/// Consumers should read the column's actual nulls, not just the
/// flag.
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct Column {
    /// Column name. Engine-supplied and may not be unique across
    /// columns in one schema (SELECT a, a FROM t is legal);
    /// position is authoritative.
    pub name: String,
    /// Column type. Determines the expected [`Value`] variant tag
    /// for non-null entries in [`ColumnData::values`].
    pub data_type: DataType,
    /// Whether the engine reports this column as nullable in its
    /// declared schema.
    pub nullable: bool,
}

/// Ordered set of columns describing a result-set or table.
///
/// Column names are engine-supplied and may not be unique; position
/// is authoritative for join / select semantics.
#[derive(Debug, Clone, PartialEq, Eq, Hash, WitRecord)]
pub struct Schema {
    /// Columns in declaration order.
    pub columns: Vec<Column>,
}

impl Schema {
    /// An empty schema — zero columns.
    pub fn empty() -> Self {
        Self {
            columns: Vec::new(),
        }
    }

    /// Number of columns.
    pub fn width(&self) -> usize {
        self.columns.len()
    }
}

/// Values for one column across all rows in a batch, in row order.
///
/// `None` denotes SQL null; `Some(v)` a non-null value. The variant
/// tag on `v` is expected to match the column's declared
/// [`DataType`], but this crate does not enforce the correspondence
/// automatically — see [`ColumnData::validate_against`] for the
/// opt-in check.
///
/// Phase 3 shape (design §12): `Vec<Option<Value>>`. Phase 6 may
/// add typed columnar arms (dedicated `Vec<i64>` + null-mask for
/// zero-copy) as a peer type; today's shape stays as the
/// correctness baseline.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ColumnData {
    /// Row values in row order. Length must match the batch's
    /// `row_count`.
    pub values: Vec<Option<Value>>,
}

impl ColumnData {
    /// Empty column with zero rows.
    pub fn empty() -> Self {
        Self { values: Vec::new() }
    }

    /// Column pre-populated with `values`.
    pub fn from_values(values: Vec<Option<Value>>) -> Self {
        Self { values }
    }

    /// Row count for this column.
    pub fn row_count(&self) -> u64 {
        self.values.len() as u64
    }

    /// Check every non-null value's type matches `data_type`.
    /// Returns the row-index + observed [`DataType`] on first
    /// mismatch; `Ok(())` when all values agree.
    ///
    /// Rows with `None` (SQL null) are always accepted regardless
    /// of `data_type`.
    pub fn validate_against(&self, data_type: DataType) -> Result<(), (usize, DataType)> {
        for (row_ix, entry) in self.values.iter().enumerate() {
            if let Some(value) = entry {
                if let Some(actual) = DataType::of(value) {
                    if actual != data_type {
                        return Err((row_ix, actual));
                    }
                }
            }
        }
        Ok(())
    }
}

/// One transferable slice of a result set.
///
/// Invariants (design §12-13):
/// - `columns.len()` matches the containing schema's column count.
/// - Every `column_data` in `columns` has `values.len() == row_count`.
///
/// Consumers loop `next_batch()` on a result-set resource until it
/// returns `None`, aggregating batches as they arrive. Batch size
/// is engine-chosen.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Batch {
    /// Column-oriented data. One entry per column in the batch's
    /// schema, in column order.
    pub columns: Vec<ColumnData>,
    /// Number of rows in this batch. Must equal `values.len()` for
    /// every [`ColumnData`] in [`Self::columns`].
    pub row_count: u64,
}

impl Batch {
    /// Empty batch — zero rows, zero columns.
    pub fn empty() -> Self {
        Self {
            columns: Vec::new(),
            row_count: 0,
        }
    }

    /// Check the batch invariants: every column has exactly
    /// [`Self::row_count`] entries, and `columns.len()` matches
    /// `expected_column_count` if supplied.
    pub fn validate(&self, expected_column_count: Option<usize>) -> Result<(), BatchInvariant> {
        if let Some(width) = expected_column_count {
            if self.columns.len() != width {
                return Err(BatchInvariant::ColumnCountMismatch {
                    expected: width,
                    actual: self.columns.len(),
                });
            }
        }
        for (col_ix, col) in self.columns.iter().enumerate() {
            if col.values.len() as u64 != self.row_count {
                return Err(BatchInvariant::RowCountMismatch {
                    column_index: col_ix,
                    batch_row_count: self.row_count,
                    column_row_count: col.values.len() as u64,
                });
            }
        }
        Ok(())
    }
}

/// Failure modes for [`Batch::validate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchInvariant {
    /// Batch has a different number of columns than the caller
    /// expected (typically the schema's declared width).
    ColumnCountMismatch {
        /// Column count the caller expected.
        expected: usize,
        /// Column count the batch actually carries.
        actual: usize,
    },
    /// A column's row count disagrees with the batch's row count.
    RowCountMismatch {
        /// Column index with the mismatch.
        column_index: usize,
        /// Row count the batch reports.
        batch_row_count: u64,
        /// Row count the offending column carries.
        column_row_count: u64,
    },
}

/// The portable failure taxonomy for database operations.
///
/// Consumers act on [`Self::category`]; [`Self::engine_code`] +
/// [`Self::detail`] preserve engine-specific fidelity for logging
/// and debugging.
///
/// The taxonomy is deliberately not normalising every SQLite and
/// DuckDB error — the optional fields carry the engine's diagnostic
/// so downstream tools can display or match on the raw message
/// without losing the portable category.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct DatabaseError {
    /// Portable error class.
    pub category: ErrorCategory,
    /// Human-readable message. Engine-supplied; MUST NOT be
    /// programmatically parsed.
    pub message: String,
    /// Engine-specific error code (e.g. "SQLITE_BUSY" or DuckDB
    /// error label), stringified. Absent when the engine emits no
    /// stable code for the failure.
    pub engine_code: Option<String>,
    /// Engine-supplied detail message with context that didn't fit
    /// in the primary `message`.
    pub detail: Option<String>,
}

impl DatabaseError {
    /// Construct an error with just a category + message; engine
    /// diagnostics absent.
    pub fn new(category: ErrorCategory, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
            engine_code: None,
            detail: None,
        }
    }

    /// Attach an engine-specific code.
    pub fn with_engine_code(mut self, code: impl Into<String>) -> Self {
        self.engine_code = Some(code.into());
        self
    }

    /// Attach an engine-supplied detail line.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl std::fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.category, self.message)?;
        if let Some(code) = &self.engine_code {
            write!(f, " [engine-code: {code}]")?;
        }
        if let Some(detail) = &self.detail {
            write!(f, " ({detail})")?;
        }
        Ok(())
    }
}

impl std::error::Error for DatabaseError {}

/// Portable error class.
///
/// Consumers pattern-match on this to decide retry / abort /
/// fail-fast. Message strings in [`DatabaseError::message`] are
/// engine-supplied and MUST NOT be programmatically parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, WitEnum)]
pub enum ErrorCategory {
    /// SQL text couldn't be parsed by the engine.
    Syntax,
    /// Constraint (UNIQUE / CHECK / FK / NOT NULL) violated.
    Constraint,
    /// Optimistic-lock or state-transition conflict.
    Conflict,
    /// Engine is momentarily unable to accept the operation
    /// (SQLite SQLITE_BUSY). Callers MAY retry.
    Busy,
    /// Table / row lock held by another connection.
    Locked,
    /// Referenced table / column / schema does not exist, or the
    /// caller cannot see it.
    NotFound,
    /// Type mismatch or parameter binding error in the request.
    InvalidParameter,
    /// Operation issued against an invalid session state
    /// (e.g. commit outside a transaction).
    InvalidState,
    /// Operation not supported by the engine or the current
    /// service configuration.
    Unsupported,
    /// Central capability authority refused the request.
    PermissionDenied,
    /// Underlying I/O error (disk full, network, etc.).
    Io,
    /// Database file / stream is corrupted.
    Corrupt,
    /// Engine is not currently available (starting up, shutting
    /// down, disconnected).
    Unavailable,
    /// Caller-requested cancellation observed.
    Cancelled,
    /// Operation exceeded a deadline.
    Timeout,
    /// Query-processor internal error the engine service couldn't
    /// classify further.
    Internal,
    /// Engine emitted a diagnostic the service couldn't map to a
    /// portable category. `engine_code` + `detail` carry the raw
    /// diagnostic.
    Engine,
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::WitBridge;

    // ─── DataType::of ────────────────────────────────────────────

    #[test]
    fn data_type_of_null_is_none() {
        assert_eq!(DataType::of(&Value::Null), None);
    }

    #[test]
    fn data_type_of_every_scalar() {
        let cases: Vec<(Value, DataType)> = vec![
            (Value::Boolean(true), DataType::Boolean),
            (Value::S8(1), DataType::S8),
            (Value::S16(1), DataType::S16),
            (Value::S32(1), DataType::S32),
            (Value::S64(1), DataType::S64),
            (Value::U8(1), DataType::U8),
            (Value::U16(1), DataType::U16),
            (Value::U32(1), DataType::U32),
            (Value::U64(1), DataType::U64),
            (Value::F32(1.0), DataType::F32),
            (Value::F64(1.0), DataType::F64),
            (
                Value::Decimal(DecimalValue {
                    unscaled_value: "1".into(),
                    scale: 0,
                }),
                DataType::Decimal,
            ),
            (Value::String("x".into()), DataType::String),
            (Value::Bytes(vec![0]), DataType::Bytes),
            (
                Value::Date(DateValue {
                    year: 2026,
                    month: 9,
                    day: 25,
                }),
                DataType::Date,
            ),
            (
                Value::Time(TimeValue {
                    hour: 0,
                    minute: 0,
                    second: 0,
                    nanosecond: 0,
                }),
                DataType::Time,
            ),
            (
                Value::Uuid("00000000-0000-0000-0000-000000000000".into()),
                DataType::Uuid,
            ),
        ];
        for (val, expected) in cases {
            assert_eq!(DataType::of(&val), Some(expected), "value: {val:?}");
        }
    }

    // ─── Schema helpers ──────────────────────────────────────────

    #[test]
    fn empty_schema_width_zero() {
        assert_eq!(Schema::empty().width(), 0);
    }

    #[test]
    fn schema_width_reports_column_count() {
        let s = Schema {
            columns: vec![
                Column {
                    name: "id".into(),
                    data_type: DataType::S64,
                    nullable: false,
                },
                Column {
                    name: "label".into(),
                    data_type: DataType::String,
                    nullable: true,
                },
            ],
        };
        assert_eq!(s.width(), 2);
    }

    // ─── ColumnData::validate_against ────────────────────────────

    #[test]
    fn column_data_validate_all_matching() {
        let c = ColumnData::from_values(vec![
            Some(Value::S64(1)),
            Some(Value::S64(2)),
            None,
            Some(Value::S64(3)),
        ]);
        assert!(c.validate_against(DataType::S64).is_ok());
    }

    #[test]
    fn column_data_validate_null_only() {
        let c = ColumnData::from_values(vec![None, None]);
        // Nulls fit any declared type.
        assert!(c.validate_against(DataType::S64).is_ok());
        assert!(c.validate_against(DataType::String).is_ok());
    }

    #[test]
    fn column_data_validate_type_mismatch() {
        let c = ColumnData::from_values(vec![
            Some(Value::S64(1)),
            Some(Value::String("oops".into())),
            Some(Value::S64(3)),
        ]);
        let err = c.validate_against(DataType::S64).expect_err("mismatch");
        assert_eq!(err, (1, DataType::String));
    }

    // ─── Batch::validate ─────────────────────────────────────────

    #[test]
    fn empty_batch_validates() {
        let b = Batch::empty();
        assert_eq!(b.validate(None), Ok(()));
        assert_eq!(b.validate(Some(0)), Ok(()));
    }

    #[test]
    fn batch_validate_matching() {
        let b = Batch {
            row_count: 2,
            columns: vec![
                ColumnData::from_values(vec![Some(Value::S64(1)), Some(Value::S64(2))]),
                ColumnData::from_values(vec![Some(Value::String("a".into())), None]),
            ],
        };
        assert_eq!(b.validate(Some(2)), Ok(()));
    }

    #[test]
    fn batch_column_count_mismatch() {
        let b = Batch {
            row_count: 1,
            columns: vec![ColumnData::from_values(vec![Some(Value::S64(1))])],
        };
        assert_eq!(
            b.validate(Some(2)),
            Err(BatchInvariant::ColumnCountMismatch {
                expected: 2,
                actual: 1,
            })
        );
    }

    #[test]
    fn batch_row_count_mismatch() {
        let b = Batch {
            row_count: 3,
            columns: vec![
                ColumnData::from_values(vec![
                    Some(Value::S64(1)),
                    Some(Value::S64(2)),
                    Some(Value::S64(3)),
                ]),
                // Column 1 has only 2 values — mismatch.
                ColumnData::from_values(vec![
                    Some(Value::String("a".into())),
                    Some(Value::String("b".into())),
                ]),
            ],
        };
        assert_eq!(
            b.validate(None),
            Err(BatchInvariant::RowCountMismatch {
                column_index: 1,
                batch_row_count: 3,
                column_row_count: 2,
            })
        );
    }

    // ─── DatabaseError builder + Display ─────────────────────────

    #[test]
    fn database_error_builder() {
        let e = DatabaseError::new(ErrorCategory::Constraint, "UNIQUE violated")
            .with_engine_code("SQLITE_CONSTRAINT_UNIQUE")
            .with_detail("column: users.email");
        assert_eq!(e.category, ErrorCategory::Constraint);
        assert_eq!(e.engine_code.as_deref(), Some("SQLITE_CONSTRAINT_UNIQUE"));
        assert_eq!(e.detail.as_deref(), Some("column: users.email"));
        let rendered = format!("{e}");
        assert!(rendered.contains("Constraint"));
        assert!(rendered.contains("UNIQUE violated"));
        assert!(rendered.contains("SQLITE_CONSTRAINT_UNIQUE"));
        assert!(rendered.contains("column: users.email"));
    }

    // ─── WIT round-trip smoke ────────────────────────────────────

    #[test]
    fn value_wit_roundtrip_null() {
        let v = Value::Null;
        let wit = v.clone().to_value();
        let back = Value::from_value(wit).expect("null round-trip");
        assert_eq!(v, back);
    }

    #[test]
    fn value_wit_roundtrip_every_scalar() {
        let originals = vec![
            Value::Null,
            Value::Boolean(true),
            Value::S64(-42),
            Value::U64(u64::MAX),
            Value::F64(1.5),
            Value::String("hello".into()),
            Value::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
            Value::Uuid("00000000-0000-0000-0000-000000000001".into()),
            Value::Date(DateValue {
                year: -44,
                month: 3,
                day: 15,
            }),
            Value::TimestampTz(TimestampTzValue {
                timestamp: TimestampValue {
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
                },
                offset_seconds: -5 * 3600,
            }),
            Value::Decimal(DecimalValue {
                unscaled_value: "12345".into(),
                scale: 3,
            }),
        ];
        for v in originals {
            let wit = v.clone().to_value();
            let back = Value::from_value(wit).expect("round-trip");
            assert_eq!(v, back);
        }
    }

    #[test]
    fn schema_wit_roundtrip() {
        let s = Schema {
            columns: vec![
                Column {
                    name: "id".into(),
                    data_type: DataType::S64,
                    nullable: false,
                },
                Column {
                    name: "label".into(),
                    data_type: DataType::String,
                    nullable: true,
                },
                Column {
                    name: "ts".into(),
                    data_type: DataType::TimestampTz,
                    nullable: true,
                },
            ],
        };
        let wit = s.clone().to_value();
        let back = Schema::from_value(wit).expect("schema round-trip");
        assert_eq!(s, back);
    }

    #[test]
    fn batch_wit_roundtrip_many_batches_shape() {
        // Simulate three batches worth of the same schema.
        let mk_batch = |offset: i64| Batch {
            row_count: 3,
            columns: vec![
                ColumnData::from_values(vec![
                    Some(Value::S64(offset)),
                    Some(Value::S64(offset + 1)),
                    Some(Value::S64(offset + 2)),
                ]),
                ColumnData::from_values(vec![
                    Some(Value::String(format!("row-{offset}"))),
                    None,
                    Some(Value::String(format!("row-{}", offset + 2))),
                ]),
            ],
        };
        for offset in [0i64, 3, 6] {
            let b = mk_batch(offset);
            b.validate(Some(2)).expect("valid batch");
            let wit = b.clone().to_value();
            let back = Batch::from_value(wit).expect("batch round-trip");
            assert_eq!(b, back);
        }
    }

    #[test]
    fn database_error_wit_roundtrip() {
        let e = DatabaseError::new(ErrorCategory::Busy, "database is locked")
            .with_engine_code("SQLITE_BUSY")
            .with_detail("wal-mode contention");
        let wit = e.clone().to_value();
        let back = DatabaseError::from_value(wit).expect("error round-trip");
        assert_eq!(e, back);
    }

    #[test]
    fn every_error_category_roundtrips() {
        let all = [
            ErrorCategory::Syntax,
            ErrorCategory::Constraint,
            ErrorCategory::Conflict,
            ErrorCategory::Busy,
            ErrorCategory::Locked,
            ErrorCategory::NotFound,
            ErrorCategory::InvalidParameter,
            ErrorCategory::InvalidState,
            ErrorCategory::Unsupported,
            ErrorCategory::PermissionDenied,
            ErrorCategory::Io,
            ErrorCategory::Corrupt,
            ErrorCategory::Unavailable,
            ErrorCategory::Cancelled,
            ErrorCategory::Timeout,
            ErrorCategory::Internal,
            ErrorCategory::Engine,
        ];
        for cat in all {
            let wit = cat.to_value();
            let back = ErrorCategory::from_value(wit).expect("category round-trip");
            assert_eq!(cat, back);
        }
    }

    #[test]
    fn every_data_type_roundtrips() {
        let all = [
            DataType::Boolean,
            DataType::S8,
            DataType::S16,
            DataType::S32,
            DataType::S64,
            DataType::U8,
            DataType::U16,
            DataType::U32,
            DataType::U64,
            DataType::F32,
            DataType::F64,
            DataType::Decimal,
            DataType::String,
            DataType::Bytes,
            DataType::Date,
            DataType::Time,
            DataType::Timestamp,
            DataType::TimestampTz,
            DataType::Uuid,
        ];
        for ty in all {
            let wit = ty.to_value();
            let back = DataType::from_value(wit).expect("data_type round-trip");
            assert_eq!(ty, back);
        }
    }
}
