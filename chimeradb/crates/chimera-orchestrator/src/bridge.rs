//! SQLite -> DuckDB snapshot bridge (in-memory, typed) for the wasm orchestrator.
//!
//! Ports the native host's snapshot discipline (chimera-host `bridge.rs`) to the
//! 100%-wasm path. Instead of staging typed CSV through the filesystem, this
//! reads SQLite's declared column types, creates a typed DuckDB table, and moves
//! the rows in memory through the DuckDB appender — so `BLOB` and exact integer
//! widths are preserved (the CSV bridge widened them). The snapshot is a
//! validated, typed materialization, not a best-effort inference.

use crate::bindings::duckdb::component::database::{self, Connection};
use crate::bindings::sqlite::extension::spi;
use crate::bindings::sqlite::extension::types::SqlValue;
use crate::sql_to_duck;

/// Snapshot one SQLite table into DuckDB: read the declared schema, create a
/// typed DuckDB table, and append every row via the appender. Returns the row
/// count moved.
pub fn snapshot_table(conn: &Connection, table: &str) -> Result<usize, String> {
    let cols = table_schema(table)?;
    let coldefs = cols
        .iter()
        .map(|(n, t)| format!("{} {}", quote_ident(n), sqlite_to_duckdb(t)))
        .collect::<Vec<_>>()
        .join(", ");
    database::execute(
        conn,
        &format!("CREATE OR REPLACE TABLE {} ({});", quote_ident(table), coldefs),
    )
    .map_err(|e| format!("create table {table}: {e:?}"))?;

    let data = spi::execute(&format!("SELECT * FROM {};", quote_ident(table)), &[])
        .map_err(|e| format!("select {table}: {}", e.message))?;

    let app = database::create_appender(conn, None, table)
        .map_err(|e| format!("appender {table}: {e:?}"))?;
    for row in &data.rows {
        let vals: Vec<_> = row.iter().map(sql_to_duck).collect();
        app.append_row(&vals)
            .map_err(|e| format!("append into {table}: {e:?}"))?;
    }
    app.flush().map_err(|e| format!("flush {table}: {e:?}"))?;
    app.close().map_err(|e| format!("close {table}: {e:?}"))?;
    Ok(data.rows.len())
}

/// List user tables (excludes `sqlite_*` internals and sqlink's bookkeeping).
pub fn list_tables() -> Result<Vec<String>, String> {
    let qr = spi::execute(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name;",
        &[],
    )
    .map_err(|e| format!("list tables: {}", e.message))?;
    Ok(qr
        .rows
        .into_iter()
        .filter_map(|r| match r.into_iter().next() {
            Some(SqlValue::Text(n)) => Some(n),
            _ => None,
        })
        .filter(|n| !is_internal_table(n))
        .collect())
}

fn is_internal_table(name: &str) -> bool {
    const PREFIXES: [&str; 4] = ["sqlink_", "__sqlink", "_component", "sqlite_"];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// `(column_name, sqlite_declared_type)` in column order, via `PRAGMA table_info`.
fn table_schema(table: &str) -> Result<Vec<(String, String)>, String> {
    let info = spi::execute(&format!("PRAGMA table_info('{}');", sql_str(table)), &[])
        .map_err(|e| format!("table_info {table}: {}", e.message))?;
    // table_info columns: cid | name | type | notnull | dflt_value | pk
    let cols: Vec<(String, String)> = info
        .rows
        .iter()
        .filter_map(|r| match (r.get(1), r.get(2)) {
            (Some(SqlValue::Text(n)), Some(SqlValue::Text(t))) => Some((n.clone(), t.clone())),
            _ => None,
        })
        .collect();
    if cols.is_empty() {
        return Err(format!("table '{table}' not found or has no columns"));
    }
    Ok(cols)
}

/// SQLite-declared-type -> DuckDB-type, following SQLite's affinity rules
/// (<https://sqlite.org/datatype3.html>). Unlike the CSV bridge, the in-memory
/// appender carries binary, so `BLOB` affinity maps to DuckDB `BLOB`.
fn sqlite_to_duckdb(declared: &str) -> &'static str {
    let t = declared.to_ascii_uppercase();
    if t.contains("INT") {
        "BIGINT"
    } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
        "VARCHAR"
    } else if t.contains("BLOB") {
        "BLOB"
    } else if t.is_empty() {
        // NONE affinity: no declared type. Keep it textual.
        "VARCHAR"
    } else if t.contains("REAL") || t.contains("FLOA") || t.contains("DOUB") {
        "DOUBLE"
    } else {
        // NUMERIC affinity (NUMERIC/DECIMAL/BOOLEAN/DATE/DATETIME). v1 widens to
        // DOUBLE; honoring DECIMAL(p,s)/DATE is a later refinement.
        "DOUBLE"
    }
}

/// Quote a DuckDB / SQLite identifier (double quotes; embedded `"` doubled).
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Escape the contents of a single-quoted SQL string literal.
fn sql_str(s: &str) -> String {
    s.replace('\'', "''")
}
