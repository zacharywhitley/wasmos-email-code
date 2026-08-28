//! DuckDB-side conversions between projection `Value` / `ColumnType`
//! and duckdb's `DuckValue`, plus the `CREATE TABLE` builder, the
//! `duckdb::Error → SqlError` classifier, and the
//! `ProjectionError → SqlError` mapper. Extracted from `sql/mod.rs`
//! unchanged.

use duckdb::types::Value as DuckValue;

use wasmos_sql_types::projections::{ColumnType, ProjectionError};
use wasmos_sql_types::Value;

use super::types::SqlError;

/// DuckDB has a richer type surface than SQLite (real BOOLEAN,
/// TIMESTAMP, JSON, DECIMAL). For slice 9a we stay conservative
/// and match the projection ColumnType 1:1 with DuckDB's closest
/// primitive; downstream slices can migrate specific columns to
/// DuckDB-native types (real TIMESTAMP for timestamp_ns, real
/// JSON with dot-access) as the analytical workload demands.
pub(crate) fn column_type_duckdb(ct: ColumnType) -> &'static str {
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

pub(crate) fn build_create_table_sql_duckdb(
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
                column_type_duckdb(c.column_type),
                null_clause
            )
        })
        .collect();
    format!("CREATE TABLE \"{qualified}\" ({})", cols.join(", "))
}

pub(crate) fn value_to_duckdb(v: Value) -> DuckValue {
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
pub(crate) fn duckdb_to_value(v: DuckValue) -> Value {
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

pub(crate) fn map_duckdb_err(e: duckdb::Error) -> SqlError {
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

pub(crate) fn map_projection_err(e: ProjectionError) -> SqlError {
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
