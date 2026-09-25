//! Slice B.7 wasm-component guest — imports `wasmos:sqlite/session`
//! + `wasmos:data/result-set` (through the `smoke` world) and
//! exports a `run` function that exercises the whole ABI end-to-end.
//!
//! Produced .wasm is loaded by the parent crate's e2e_wasm.rs test.

wit_bindgen::generate!({
    path: "wit",
    world: "smoke",
    generate_all,
});

use wasmos::data::types::{DatabaseError, ErrorCategory, Value};
use wasmos::sqlite::session as sess;

struct Component;

impl Component {
    fn go() -> Result<u64, DatabaseError> {
        let db = sess::open()?;
        let conn = db.connect()?;
        conn.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER)", &[])?;
        for n in [10i64, 20, 30] {
            conn.execute("INSERT INTO t (n) VALUES (?1)", &[Value::S64(n)])?;
        }
        let rs = conn.query("SELECT n FROM t ORDER BY id", &[])?;
        let batch = rs.next_batch()?.ok_or_else(|| DatabaseError {
            category: ErrorCategory::NotFound,
            message: "empty result set".to_string(),
            engine_code: None,
            detail: None,
        })?;
        Ok(batch.row_count)
    }
}

impl Guest for Component {
    fn run() -> Result<u64, String> {
        Component::go().map_err(|e| e.message)
    }
}

export!(Component);
