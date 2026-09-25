//! Dual-engine wasm guest — imports both `wasmos:sqlite/session`
//! and `wasmos:duckdb/session` in one instance and drains
//! result-sets from both engines through the shared
//! `wasmos:data/result-set` router.

wit_bindgen::generate!({
    path: "wit",
    world: "dual",
    generate_all,
});

use wasmos::data::types::{DatabaseError, ErrorCategory, Value};

struct Component;

impl Component {
    fn go() -> Result<(u64, u64), DatabaseError> {
        // ── SQLite side ──
        let sqlite_db = wasmos::sqlite::session::open()?;
        let sqlite_conn = sqlite_db.connect()?;
        sqlite_conn.execute(
            "CREATE TABLE lite (id INTEGER PRIMARY KEY, n INTEGER)",
            &[],
        )?;
        for n in [1i64, 2, 3, 4, 5] {
            sqlite_conn.execute(
                "INSERT INTO lite (n) VALUES (?1)",
                &[Value::S64(n)],
            )?;
        }
        let sqlite_rs =
            sqlite_conn.query("SELECT n FROM lite ORDER BY id", &[])?;
        let sqlite_batch = sqlite_rs.next_batch()?.ok_or_else(|| DatabaseError {
            category: ErrorCategory::NotFound,
            message: "sqlite: empty result set".to_string(),
            engine_code: None,
            detail: None,
        })?;

        // ── DuckDB side ──
        let duckdb_db = wasmos::duckdb::session::open()?;
        let duckdb_conn = duckdb_db.connect()?;
        duckdb_conn.execute(
            "CREATE TABLE duck (id INTEGER, label VARCHAR)",
            &[],
        )?;
        for (id, label) in [(10i32, "a"), (20, "b"), (30, "c")] {
            duckdb_conn.execute(
                "INSERT INTO duck VALUES (?, ?)",
                &[Value::S32(id), Value::String(label.to_string())],
            )?;
        }
        let duckdb_rs =
            duckdb_conn.query("SELECT id FROM duck ORDER BY id", &[])?;
        let duckdb_batch = duckdb_rs.next_batch()?.ok_or_else(|| DatabaseError {
            category: ErrorCategory::NotFound,
            message: "duckdb: empty result set".to_string(),
            engine_code: None,
            detail: None,
        })?;

        Ok((sqlite_batch.row_count, duckdb_batch.row_count))
    }
}

impl Guest for Component {
    fn run() -> Result<(u64, u64), String> {
        Component::go().map_err(|e| e.message)
    }
}

export!(Component);
