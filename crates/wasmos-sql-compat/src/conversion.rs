//! Deferred-plan Item 3 — type + error conversion between
//! `wasmos:sql/session@1.0.0`'s taxonomy and
//! `wasmos:data/types@1.0.0`.
//!
//! # Mapping tables
//!
//! ## `wasmos:relational-projection/types.value` ↔ `wasmos:data/types.value`
//!
//! The relational-projection value type has 9 arms; wasmos:data has
//! 19. The compat layer picks the closest match; widening
//! conversions are ok (S8 → v-s32), narrowing rejects
//! (`unsupported`).
//!
//! | SQL side (v-*)              | wasmos:data                    | Direction |
//! |-----------------------------|--------------------------------|-----------|
//! | `v-null`                    | `Null`                         | both      |
//! | `v-bool`                    | `Boolean`                      | both      |
//! | `v-s32`                     | `S32` (or widened S8/S16/U8/U16)| both      |
//! | `v-s64`                     | `S64` (or widened S32/U32)     | both      |
//! | `v-f64`                     | `F64` (or widened F32)         | both      |
//! | `v-string`                  | `String` (or Uuid/Json)        | both      |
//! | `v-bytes`                   | `Bytes`                        | both      |
//! | `v-timestamp-ns`            | `Timestamp` (ns-since-epoch)   | approximate — SQL uses u64 nanos, wasmos:data uses date+time+tz; conversion via UTC epoch, no tz preserved |
//! | `v-json`                    | `String` (JSON text)           | both      |
//!
//! `wasmos:data::Value::U64` on the sql-side conversion is a
//! partial function: values above `i64::MAX` overflow the SQL
//! v-s64 arm and surface as `sql-error::invalid-argument`.
//!
//! ## `wasmos:data::DatabaseError.category` → `wasmos:sql::sql-error`
//!
//! wasmos:data has 17 error categories, wasmos:sql has 7 variants.
//! The mapping is many-to-one and irreversible:
//!
//! | ErrorCategory            | sql-error       |
//! |--------------------------|-----------------|
//! | Syntax                   | syntax          |
//! | Constraint / Conflict / InvalidState | conflict |
//! | NotFound                 | not-found       |
//! | PermissionDenied         | unauthorized    |
//! | InvalidParameter         | invalid-argument|
//! | Busy / Locked / Cancelled / Timeout | resource-exhausted |
//! | Io / Corrupt / Unavailable / Internal / Unsupported / Engine | internal |

use wasmos_data::{
    DatabaseError, DateValue, ErrorCategory, TimeValue, TimestampValue, Value as DataValue,
};

/// A row from `wasmos:sql/session.query-result`. Compat-layer
/// materialisation is bounded by memory; consumers who need
/// streaming use `wasmos:sqlite/session` / `wasmos:duckdb/session`
/// directly.
pub struct SqlRow {
    /// One value per column, in declaration order.
    pub values: Vec<SqlValue>,
}

/// One arm of `wasmos:relational-projection/types.value` mirrored
/// on the Rust side. Not a WitBridge type today — the compat host
/// converts to/from `wasmos_runtime_api::Value` directly since the
/// SQL surface's `value` variant name convention (`v-*`) is unique
/// to this shape.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    /// SQL NULL.
    Null,
    /// Boolean.
    Bool(bool),
    /// Signed 32-bit integer.
    S32(i32),
    /// Signed 64-bit integer.
    S64(i64),
    /// 64-bit IEEE 754 float.
    F64(f64),
    /// UTF-8 string.
    String(String),
    /// Opaque bytes.
    Bytes(Vec<u8>),
    /// Nanoseconds since the Unix epoch (UTC).
    TimestampNs(u64),
    /// JSON text (parseability not enforced by the ABI).
    Json(String),
}

/// Lift a `wasmos:data::Value` into a `SqlValue`. Widening
/// conversions succeed; narrowing conversions surface as
/// `invalid-argument`-classified `DatabaseError`.
pub fn data_value_to_sql_value(v: &DataValue) -> Result<SqlValue, DatabaseError> {
    Ok(match v {
        DataValue::Null => SqlValue::Null,
        DataValue::Boolean(b) => SqlValue::Bool(*b),
        DataValue::S8(n) => SqlValue::S32(*n as i32),
        DataValue::S16(n) => SqlValue::S32(*n as i32),
        DataValue::S32(n) => SqlValue::S32(*n),
        DataValue::S64(n) => SqlValue::S64(*n),
        DataValue::U8(n) => SqlValue::S32(*n as i32),
        DataValue::U16(n) => SqlValue::S32(*n as i32),
        DataValue::U32(n) => SqlValue::S64(*n as i64),
        DataValue::U64(n) => {
            if *n > i64::MAX as u64 {
                return Err(DatabaseError::new(
                    ErrorCategory::InvalidParameter,
                    format!("wasmos-sql-compat: u64 value {n} exceeds SQL v-s64 range (i64)"),
                ));
            }
            SqlValue::S64(*n as i64)
        }
        DataValue::F32(f) => SqlValue::F64(*f as f64),
        DataValue::F64(f) => SqlValue::F64(*f),
        DataValue::String(s) => SqlValue::String(s.clone()),
        DataValue::Bytes(b) => SqlValue::Bytes(b.clone()),
        DataValue::Uuid(s) => SqlValue::String(s.clone()),
        DataValue::Decimal(d) => {
            // The SQL surface has no dedicated decimal arm.
            // Preserve via textual encoding (matches wasmos-sqlite /
            // wasmos-duckdb's ISO-string convention).
            SqlValue::String(format!("{}e-{}", d.unscaled_value, d.scale))
        }
        DataValue::Date(d) => {
            SqlValue::String(format!("{:04}-{:02}-{:02}", d.year, d.month, d.day))
        }
        DataValue::Time(t) => SqlValue::String(format!(
            "{:02}:{:02}:{:02}.{:09}",
            t.hour, t.minute, t.second, t.nanosecond
        )),
        DataValue::Timestamp(ts) => {
            match timestamp_to_unix_nanos(&ts.date, &ts.time) {
                Some(n) => SqlValue::TimestampNs(n),
                None => {
                    // Pre-1970 or post-year-2554 falls outside u64
                    // nanos-since-epoch; surface as text.
                    SqlValue::String(format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}",
                        ts.date.year,
                        ts.date.month,
                        ts.date.day,
                        ts.time.hour,
                        ts.time.minute,
                        ts.time.second,
                        ts.time.nanosecond,
                    ))
                }
            }
        }
        DataValue::TimestampTz(tz) => {
            // The v-timestamp-ns SQL arm is UTC nanoseconds. Adjust
            // wall-clock by the offset to normalise to UTC.
            let secs_offset = i64::from(tz.offset_seconds);
            let base = timestamp_to_unix_nanos(&tz.timestamp.date, &tz.timestamp.time);
            match base {
                Some(base_ns) => {
                    let utc = base_ns as i128 - (secs_offset as i128 * 1_000_000_000);
                    if utc < 0 || utc > u64::MAX as i128 {
                        SqlValue::String(format!(
                            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}+{}",
                            tz.timestamp.date.year,
                            tz.timestamp.date.month,
                            tz.timestamp.date.day,
                            tz.timestamp.time.hour,
                            tz.timestamp.time.minute,
                            tz.timestamp.time.second,
                            tz.timestamp.time.nanosecond,
                            secs_offset,
                        ))
                    } else {
                        SqlValue::TimestampNs(utc as u64)
                    }
                }
                None => SqlValue::String("out-of-range-timestamp-tz".into()),
            }
        }
    })
}

/// Lower a `SqlValue` into `wasmos:data::Value`. Every SQL arm has
/// a natural wasmos:data mapping; conversion never fails.
pub fn sql_value_to_data_value(v: &SqlValue) -> DataValue {
    match v {
        SqlValue::Null => DataValue::Null,
        SqlValue::Bool(b) => DataValue::Boolean(*b),
        SqlValue::S32(n) => DataValue::S32(*n),
        SqlValue::S64(n) => DataValue::S64(*n),
        SqlValue::F64(f) => DataValue::F64(*f),
        SqlValue::String(s) => DataValue::String(s.clone()),
        SqlValue::Bytes(b) => DataValue::Bytes(b.clone()),
        SqlValue::TimestampNs(ns) => {
            // Reverse the epoch-based conversion. For values outside
            // the representable date range, fall back to a string
            // encoding (the SQL side loses precision either way).
            unix_nanos_to_timestamp(*ns)
                .map(DataValue::Timestamp)
                .unwrap_or_else(|| DataValue::String(format!("timestamp-ns:{ns}")))
        }
        SqlValue::Json(s) => DataValue::String(s.clone()),
    }
}

/// Map a wasmos:data error category to the closest `sql-error`
/// variant name. See the module docstring for the mapping table.
pub fn database_category_to_sql_error_arm(cat: ErrorCategory) -> &'static str {
    match cat {
        ErrorCategory::Syntax => "syntax",
        ErrorCategory::Constraint | ErrorCategory::Conflict | ErrorCategory::InvalidState => {
            "conflict"
        }
        ErrorCategory::NotFound => "not-found",
        ErrorCategory::PermissionDenied => "unauthorized",
        ErrorCategory::InvalidParameter => "invalid-argument",
        ErrorCategory::Busy
        | ErrorCategory::Locked
        | ErrorCategory::Cancelled
        | ErrorCategory::Timeout => "resource-exhausted",
        ErrorCategory::Io
        | ErrorCategory::Corrupt
        | ErrorCategory::Unavailable
        | ErrorCategory::Internal
        | ErrorCategory::Unsupported
        | ErrorCategory::Engine => "internal",
    }
}

// ─── Epoch conversion helpers ───────────────────────────────────

const NANOS_PER_SEC: u64 = 1_000_000_000;

/// Convert a (proleptic Gregorian) date + time to nanoseconds since
/// 1970-01-01T00:00:00 UTC. `None` if outside u64 range.
fn timestamp_to_unix_nanos(d: &DateValue, t: &TimeValue) -> Option<u64> {
    let days_since_epoch = date_to_unix_days(d)?;
    if days_since_epoch < 0 {
        return None;
    }
    let day_secs = (t.hour as u64) * 3600 + (t.minute as u64) * 60 + (t.second as u64);
    let secs = (days_since_epoch as u64)
        .checked_mul(86_400)?
        .checked_add(day_secs)?;
    let nanos = secs
        .checked_mul(NANOS_PER_SEC)?
        .checked_add(t.nanosecond as u64)?;
    Some(nanos)
}

/// Fliegel–Van Flandern forward — (year, month, day) → days since
/// 1970-01-01. Same shape as `wasmos-duckdb`'s reverse conversion.
fn date_to_unix_days(d: &DateValue) -> Option<i64> {
    let year = d.year as i64;
    let month = d.month as i64;
    let day = d.day as i64;
    let a = (14 - month) / 12;
    let y = year + 4800 - a;
    let m = month + 12 * a - 3;
    let jdn = day + (153 * m + 2) / 5 + 365 * y + y / 4 - y / 100 + y / 400 - 32045;
    Some(jdn - 2_440_588)
}

fn unix_nanos_to_timestamp(ns: u64) -> Option<TimestampValue> {
    let total_secs = ns / NANOS_PER_SEC;
    let nanosecond = (ns % NANOS_PER_SEC) as u32;
    let days = total_secs / 86_400;
    let intra = total_secs % 86_400;
    let hour = (intra / 3600) as u8;
    let minute = ((intra % 3600) / 60) as u8;
    let second = (intra % 60) as u8;
    let date = unix_days_to_date(days as i64)?;
    Some(TimestampValue {
        date,
        time: TimeValue {
            hour,
            minute,
            second,
            nanosecond,
        },
    })
}

fn unix_days_to_date(days: i64) -> Option<DateValue> {
    // Mirror of wasmos-duckdb::date32_to_wasmos, minus the error
    // wrapping.
    const JDN_UNIX_EPOCH: i64 = 2_440_588;
    let jdn = JDN_UNIX_EPOCH + days;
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
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&year) {
        return None;
    }
    Some(DateValue {
        year: year as i32,
        month,
        day,
    })
}

// ─── Value: WitBridge-shaped lowering to Value::Variant ────────
//
// The SQL surface's value variant uses `v-*` case names (WIT
// `v-null`, `v-bool`, …). The compat host builds
// `wasmos_runtime_api::Value::Variant { discriminant: "v-null", payload: None }`
// etc. — matching what wasmos:relational-projection/types.value
// produces on the wire.

use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};

/// Lower a `SqlValue` into a `Value::Variant` matching the SQL
/// wire shape.
pub fn sql_value_to_wire(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Variant {
            discriminant: "v-null".into(),
            payload: None,
        },
        SqlValue::Bool(b) => wire_variant("v-bool", Value::Bool(*b)),
        SqlValue::S32(n) => wire_variant("v-s32", Value::S32(*n)),
        SqlValue::S64(n) => wire_variant("v-s64", Value::S64(*n)),
        SqlValue::F64(f) => wire_variant("v-f64", Value::F64(*f)),
        SqlValue::String(s) => wire_variant("v-string", Value::String(s.clone())),
        SqlValue::Bytes(b) => wire_variant("v-bytes", Value::Bytes(bytes::Bytes::from(b.clone()))),
        SqlValue::TimestampNs(n) => wire_variant("v-timestamp-ns", Value::U64(*n)),
        SqlValue::Json(s) => wire_variant("v-json", Value::String(s.clone())),
    }
}

/// Lift a `Value::Variant` off the SQL wire into a `SqlValue`.
pub fn sql_value_from_wire(v: &Value) -> RuntimeResult<SqlValue> {
    let (case, payload) = match v {
        Value::Variant {
            discriminant,
            payload,
        } => (discriminant.as_str(), payload.as_deref()),
        other => {
            return Err(RuntimeError::msg(format!(
                "wasmos-sql-compat: expected wasmos:sql value variant, got {other:?}"
            )));
        }
    };
    Ok(match (case, payload) {
        ("v-null", None) => SqlValue::Null,
        ("v-bool", Some(Value::Bool(b))) => SqlValue::Bool(*b),
        ("v-s32", Some(Value::S32(n))) => SqlValue::S32(*n),
        ("v-s64", Some(Value::S64(n))) => SqlValue::S64(*n),
        ("v-f64", Some(Value::F64(f))) => SqlValue::F64(*f),
        ("v-string", Some(Value::String(s))) => SqlValue::String(s.clone()),
        ("v-bytes", Some(Value::Bytes(b))) => SqlValue::Bytes(b.to_vec()),
        ("v-bytes", Some(Value::List(items)))
            if items.iter().all(|v| matches!(v, Value::U8(_))) =>
        {
            let bytes: Vec<u8> = items
                .iter()
                .map(|v| match v {
                    Value::U8(b) => *b,
                    _ => unreachable!(),
                })
                .collect();
            SqlValue::Bytes(bytes)
        }
        ("v-timestamp-ns", Some(Value::U64(n))) => SqlValue::TimestampNs(*n),
        ("v-json", Some(Value::String(s))) => SqlValue::Json(s.clone()),
        (case, payload) => {
            return Err(RuntimeError::msg(format!(
                "wasmos-sql-compat: unknown wasmos:sql value case {case:?} \
                 (payload = {payload:?})"
            )));
        }
    })
}

/// Lower a `SqlRow` into a `Value::Record { values: list<value> }`.
pub fn sql_row_to_wire(row: &SqlRow) -> Value {
    let values: Vec<Value> = row.values.iter().map(sql_value_to_wire).collect();
    Value::Record(vec![("values".into(), Value::List(values))])
}

/// Lower a materialised `query-result` into its `Value::Record`.
pub fn query_result_to_wire(column_names: &[String], rows: &[SqlRow], rows_affected: u64) -> Value {
    Value::Record(vec![
        (
            "column-names".into(),
            Value::List(
                column_names
                    .iter()
                    .map(|n| Value::String(n.clone()))
                    .collect(),
            ),
        ),
        (
            "rows".into(),
            Value::List(rows.iter().map(sql_row_to_wire).collect()),
        ),
        ("rows-affected".into(), Value::U64(rows_affected)),
    ])
}

/// Lower a `DatabaseError` into a `sql-error` variant.
pub fn database_error_to_sql_error_wire(err: &DatabaseError) -> Value {
    let case = database_category_to_sql_error_arm(err.category);
    wire_variant(case, Value::String(err.message.clone()))
}

fn wire_variant(case: &str, payload: Value) -> Value {
    Value::Variant {
        discriminant: case.into(),
        payload: Some(Box::new(payload)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_data::Value as DV;

    #[test]
    fn primitive_data_to_sql_widens_correctly() {
        assert_eq!(
            data_value_to_sql_value(&DV::S8(-1)).unwrap(),
            SqlValue::S32(-1)
        );
        assert_eq!(
            data_value_to_sql_value(&DV::U16(300)).unwrap(),
            SqlValue::S32(300)
        );
        assert_eq!(
            data_value_to_sql_value(&DV::U32(1_000_000)).unwrap(),
            SqlValue::S64(1_000_000)
        );
        assert_eq!(
            data_value_to_sql_value(&DV::F32(1.5)).unwrap(),
            SqlValue::F64(1.5)
        );
    }

    #[test]
    fn u64_overflow_rejects_cleanly() {
        let err = data_value_to_sql_value(&DV::U64(u64::MAX)).unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidParameter);
    }

    #[test]
    fn timestamp_roundtrips_through_unix_nanos() {
        // 2026-09-25 12:00:00 UTC
        let ts = TimestampValue {
            date: DateValue {
                year: 2026,
                month: 9,
                day: 25,
            },
            time: TimeValue {
                hour: 12,
                minute: 0,
                second: 0,
                nanosecond: 0,
            },
        };
        let ns = timestamp_to_unix_nanos(&ts.date, &ts.time).unwrap();
        let recovered = unix_nanos_to_timestamp(ns).unwrap();
        assert_eq!(recovered, ts);
    }

    #[test]
    fn error_category_maps_to_sql_error_arm() {
        assert_eq!(
            database_category_to_sql_error_arm(ErrorCategory::Syntax),
            "syntax"
        );
        assert_eq!(
            database_category_to_sql_error_arm(ErrorCategory::Constraint),
            "conflict"
        );
        assert_eq!(
            database_category_to_sql_error_arm(ErrorCategory::Busy),
            "resource-exhausted"
        );
        assert_eq!(
            database_category_to_sql_error_arm(ErrorCategory::Corrupt),
            "internal"
        );
    }

    #[test]
    fn sql_value_wire_roundtrips_every_arm() {
        for v in [
            SqlValue::Null,
            SqlValue::Bool(true),
            SqlValue::S32(-42),
            SqlValue::S64(1234567890),
            SqlValue::F64(3.14),
            SqlValue::String("hello".into()),
            SqlValue::Bytes(vec![1, 2, 3]),
            SqlValue::TimestampNs(1_700_000_000_000_000_000),
            SqlValue::Json("{\"k\":1}".into()),
        ] {
            let wire = sql_value_to_wire(&v);
            let back = sql_value_from_wire(&wire).unwrap();
            assert_eq!(back, v, "roundtrip: {v:?} → {wire:?} → {back:?}");
        }
    }
}
