//! SQLite-side conversions between projection `Value` / `ColumnType`
//! and sqlite-component-core's `SqliteValue`, plus SQL-text builders
//! for `CREATE TABLE` / `INSERT` and the `SqliteError → SqlError`
//! classifier. Extracted from `sql/mod.rs` unchanged.

use sqlite_component_core::db::{Error as SqliteError, Value as SqliteValue};

use wasmos_sql_types::projections::ColumnType;
use wasmos_sql_types::Value;

use super::types::SqlError;

pub(crate) fn value_to_sqlite(v: Value) -> SqliteValue {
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

pub(crate) fn sqlite_to_value(v: SqliteValue) -> Value {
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
pub(crate) fn column_type_sqlite(ct: ColumnType) -> &'static str {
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

pub(crate) fn build_create_table_sql(
    qualified: &str,
    columns: &[wasmos_sql_types::projections::ColumnDefinition],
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

pub(crate) fn build_insert_sql(qualified: &str, column_count: usize) -> String {
    let placeholders = std::iter::repeat_n("?", column_count)
        .collect::<Vec<_>>()
        .join(", ");
    format!("INSERT INTO \"{qualified}\" VALUES ({placeholders})")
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
pub(crate) fn map_sqlite_err(e: SqliteError) -> SqlError {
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
