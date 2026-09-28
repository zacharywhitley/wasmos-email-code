//! ChimeraDB orchestrator — wasm component (spike).
//!
//! Drives *both* engines in wasm through `wac` composition, with no native host:
//! SQLite (the OLTP system of record) via the composed sqlite-lib's `spi` export,
//! and DuckDB (analytics on snapshots) via the composed ducklink standalone's
//! `database` export. The demo runs the whole ChimeraDB data path in 100% wasm:
//!
//!   1. write OLTP data into SQLite (`spi.execute`),
//!   2. snapshot the SQLite table into DuckDB (typed `CREATE TABLE` + appender),
//!   3. run an analytic query on the DuckDB snapshot,
//!   4. (next) return the result as Arrow IPC and decode it with arrow-wasm.

mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "orchestrator",
        generate_all,
    });
}

use bindings::arrow::arrow_wasm::{io, record_batch, types as arrow_types};
use bindings::duckdb::component::database::{self, Duckvalue};
use bindings::sqlite::extension::spi;
use bindings::sqlite::extension::types::SqlValue;

#[allow(unused_imports)]
use arrow_types::Field;
#[allow(unused_imports)]
use record_batch::RecordBatch;

mod bridge;

struct Orchestrator;

impl bindings::exports::wasi::cli::run::Guest for Orchestrator {
    fn run() -> Result<(), ()> {
        // argv[0] is the program name; the runner forwards the rest.
        let args: Vec<String> = std::env::args().collect();
        let result = match args.get(1).map(String::as_str) {
            None | Some("demo") => demo(),
            Some("run") => match (args.get(2), args.get(3)) {
                (Some(setup), Some(analytics)) => pipeline(setup, analytics),
                _ => Err(usage()),
            },
            Some("exec") => match (args.get(2), args.get(3)) {
                (Some(path), Some(sql)) => exec_sqlite(path, sql),
                _ => Err(usage()),
            },
            Some("analyze") => match (args.get(2), args.get(3)) {
                (Some(path), Some(sql)) => analyze(path, sql),
                _ => Err(usage()),
            },
            Some("arrow") => match (args.get(2), args.get(3), args.get(4)) {
                (Some(path), Some(sql), Some(out)) => arrow_out(path, sql, out),
                _ => Err(usage()),
            },
            Some("help") | Some("-h") | Some("--help") => {
                println!("{}", usage());
                Ok(())
            }
            Some(other) => Err(format!("unknown command '{other}'\n{}", usage())),
        };
        match result {
            Ok(()) => Ok(()),
            Err(e) => {
                eprintln!("chimera: {e}");
                Err(())
            }
        }
    }
}

// The in-process query surface (chimera:db/query) for an embedding host. Same
// engine paths as the CLI, but the results are returned as values instead of
// printed — the host receives rows-changed / Arrow IPC bytes directly.
impl bindings::exports::chimera::db::query::Guest for Orchestrator {
    fn exec(db_path: String, sql: String) -> Result<u64, String> {
        spi::open_db(&db_path).map_err(|e| format!("open-db {db_path}: {}", e.message))?;
        let qr = spi::execute(&sql, &[]).map_err(|e| format!("exec: {}", e.message))?;
        Ok(qr.changes.max(0) as u64)
    }

    fn analyze_arrow(db_path: String, sql: String) -> Result<Vec<u8>, String> {
        spi::open_db(&db_path).map_err(|e| format!("open-db {db_path}: {}", e.message))?;
        let conn = database::open(None).map_err(|e| format!("duckdb open: {e}"))?;
        // Snapshot every user table into DuckDB (silent — this is a library call).
        for table in bridge::list_tables()? {
            bridge::snapshot_table(&conn, &table)?;
        }
        let ipc = database::query_arrow(&conn, &sql)
            .map_err(|e| format!("query-arrow: {}", duckerr(&e)))?;
        database::close(conn);
        Ok(ipc)
    }

    fn run(
        setup_sql: String,
        analytics_sql: String,
    ) -> Result<bindings::exports::chimera::db::query::ResultSet, String> {
        use bindings::exports::chimera::db::query::{Cell, ResultSet};

        // OLTP setup on an in-memory SQLite (a single invocation, so no file).
        spi::open_db(":memory:").map_err(|e| format!("open-db: {}", e.message))?;
        spi::execute_batch(&setup_sql).map_err(|e| format!("setup sql: {}", e.message))?;

        // Snapshot every user table into a fresh DuckDB and run the analytics.
        let conn = database::open(None).map_err(|e| format!("duckdb open: {e}"))?;
        for table in bridge::list_tables()? {
            bridge::snapshot_table(&conn, &table)?;
        }
        let qr = database::execute(&conn, &analytics_sql)
            .map_err(|e| format!("analytics: {}", duckerr(&e)))?;
        database::close(conn);

        let to_cell = |v: &Duckvalue| match v {
            Duckvalue::Null => Cell::Null,
            Duckvalue::Boolean(b) => Cell::Int(*b as i64),
            Duckvalue::Int64(i) | Duckvalue::Timestamp(i) | Duckvalue::Time(i) => Cell::Int(*i),
            Duckvalue::Int32(i) | Duckvalue::Date(i) => Cell::Int(*i as i64),
            Duckvalue::Int8(i) => Cell::Int(*i as i64),
            Duckvalue::Int16(i) => Cell::Int(*i as i64),
            Duckvalue::Uint8(i) => Cell::Int(*i as i64),
            Duckvalue::Uint16(i) => Cell::Int(*i as i64),
            Duckvalue::Uint32(i) => Cell::Int(*i as i64),
            Duckvalue::Uint64(i) => Cell::Int(*i as i64),
            Duckvalue::Float64(f) => Cell::Float(*f),
            Duckvalue::Float32(f) => Cell::Float(*f as f64),
            Duckvalue::Text(s) => Cell::Text(s.clone()),
            Duckvalue::Blob(b) => Cell::Blob(b.len() as u32),
            other => Cell::Text(format!("{other:?}")),
        };
        Ok(ResultSet {
            columns: qr.columns.iter().map(|c| c.name.clone()).collect(),
            rows: qr.rows.iter().map(|r| r.iter().map(to_cell).collect()).collect(),
        })
    }
}

fn usage() -> String {
    "usage:\n  \
     chimera demo                              # built-in end-to-end demo\n  \
     chimera run <setup-sql> <analytics-sql>   # OLTP setup on SQLite, snapshot to DuckDB, run analytics\n  \
     chimera exec <db-path> <sql>              # run one SQL statement on a file-backed SQLite db (persistent)\n  \
     chimera analyze <db-path> <analytics-sql> # snapshot a persistent SQLite db into DuckDB, run analytics\n  \
     chimera arrow <db-path> <sql> <out.arrow> # like analyze, but write the result as an Arrow IPC file\n\
\nFile paths resolve inside the runner's preopened working dir (chimera-runner --dir)."
        .to_string()
}

/// Like `analyze`, but hand the result to the caller as Arrow: snapshot the
/// persistent SQLite db into DuckDB, run `sql`, and write the `query-arrow` IPC
/// stream to `out_path` (in the preopened dir). The file is a standard Arrow IPC
/// stream any consumer (pandas/polars/duckdb/arrow) can read.
fn arrow_out(db_path: &str, sql: &str, out_path: &str) -> Result<(), String> {
    spi::open_db(db_path).map_err(|e| format!("open-db {db_path}: {}", e.message))?;
    let conn = database::open(None).map_err(|e| format!("duckdb open: {e}"))?;
    let moved = snapshot_all(&conn)?;
    println!("[snap]  snapshot of `{db_path}` complete ({moved} row(s) total)");

    let ipc = database::query_arrow(&conn, sql).map_err(|e| format!("query-arrow: {}", duckerr(&e)))?;
    database::close(conn);

    // Report what we're writing (decode for a friendly summary), then write it.
    let batches = io::ipc_read_stream(&ipc).map_err(|e| format!("arrow decode: {e:?}"))?;
    let rows: u64 = batches.iter().map(|b| b.num_rows()).sum();
    std::fs::write(out_path, &ipc).map_err(|e| format!("writing {out_path}: {e}"))?;
    println!(
        "[arrow] wrote {} bytes of Arrow IPC to `{out_path}` ({} batch(es), {} row(s))",
        ipc.len(),
        batches.len(),
        rows,
    );
    println!("CHIMERA_WASM_OK: persistent SQLite -> snapshot -> Arrow IPC out");
    Ok(())
}

/// Snapshot a *persistent* SQLite database (the OLTP system of record) into a
/// fresh in-memory DuckDB and run an analytic query on it. DuckDB is transient
/// and rebuilt from the snapshot each time — the SQLite file is the source of
/// truth (ChimeraDB's system-of-record -> analytics model).
fn analyze(db_path: &str, sql: &str) -> Result<(), String> {
    spi::open_db(db_path).map_err(|e| format!("open-db {db_path}: {}", e.message))?;
    let conn = database::open(None).map_err(|e| format!("duckdb open: {e}"))?;
    let moved = snapshot_all(&conn)?;
    println!("[snap]  snapshot of `{db_path}` complete ({moved} row(s) total)");
    report_analytics(&conn, sql)?;
    database::close(conn);
    println!("CHIMERA_WASM_OK: persistent SQLite -> snapshot -> analytics(duckdb)");
    Ok(())
}

/// Run one SQL statement against a file-backed SQLite database. The DB file
/// persists in the runner's preopened working directory across invocations —
/// this is the OLTP system of record.
fn exec_sqlite(path: &str, sql: &str) -> Result<(), String> {
    spi::open_db(path).map_err(|e| format!("open-db {path}: {}", e.message))?;
    let qr = spi::execute(sql, &[]).map_err(|e| format!("exec: {}", e.message))?;
    if qr.columns.is_empty() {
        println!(
            "[sqlite] ok — {} row(s) changed, last rowid {}",
            qr.changes, qr.last_insert_rowid
        );
    } else {
        println!("[sqlite] {:?}", qr.columns);
        for row in &qr.rows {
            println!("         {}", fmt_sql_row(row));
        }
        println!("[sqlite] {} row(s)", qr.rows.len());
    }
    Ok(())
}

fn fmt_sql_row(row: &[SqlValue]) -> String {
    row.iter()
        .map(|v| match v {
            SqlValue::Null => "NULL".to_string(),
            SqlValue::Integer(i) => i.to_string(),
            SqlValue::Real(f) => format!("{f}"),
            SqlValue::Text(s) => s.clone(),
            SqlValue::Blob(b) => format!("<{} bytes>", b.len()),
            SqlValue::WitValue(_) => "<wit-value>".to_string(),
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The built-in end-to-end ChimeraDB path, in wasm: seed a `sales` table in
/// SQLite, snapshot to DuckDB, and run a GROUP BY analytic query.
fn demo() -> Result<(), String> {
    seed_sqlite()?;
    let n = spi::execute("SELECT count(*) FROM sales;", &[])
        .map_err(|e| format!("sqlite count: {}", e.message))?;
    println!("[oltp]  SQLite `sales` seeded: {} row(s)", scalar_i64(&n));

    let conn = database::open(None).map_err(|e| format!("duckdb open: {e}"))?;
    snapshot_all(&conn)?;
    report_analytics(
        &conn,
        "SELECT region, sum(amount) AS total FROM sales GROUP BY region ORDER BY total DESC;",
    )?;
    database::close(conn);
    println!("CHIMERA_WASM_OK: OLTP(sqlite) -> snapshot -> analytics(duckdb), 100% wasm");
    Ok(())
}

/// User-driven pipeline: run `setup` (one or more statements) against SQLite as
/// the OLTP store, snapshot every resulting user table into DuckDB, then run the
/// `analytics` query on the snapshot (printed and Arrow-decoded).
fn pipeline(setup: &str, analytics: &str) -> Result<(), String> {
    let changed = spi::execute_batch(setup).map_err(|e| format!("setup sql: {}", e.message))?;
    println!("[oltp]  ran setup SQL on SQLite ({changed} row(s) changed)");

    let conn = database::open(None).map_err(|e| format!("duckdb open: {e}"))?;
    snapshot_all(&conn)?;
    report_analytics(&conn, analytics)?;
    database::close(conn);
    println!("CHIMERA_WASM_OK: OLTP(sqlite) -> snapshot -> analytics(duckdb), 100% wasm");
    Ok(())
}

/// Snapshot every user table from SQLite into DuckDB (typed, in-memory via the
/// appender). Returns the total rows moved.
fn snapshot_all(conn: &database::Connection) -> Result<usize, String> {
    let mut total = 0;
    for table in bridge::list_tables()? {
        let copied = bridge::snapshot_table(conn, &table)?;
        println!("[snap]  snapshotted `{table}` into DuckDB: {copied} row(s)");
        total += copied;
    }
    if total == 0 {
        println!("[snap]  (no user tables to snapshot)");
    }
    Ok(total)
}

/// Run `sql` on the DuckDB snapshot: print the row-major result, then fetch the
/// same query as Arrow IPC and decode it with arrow-wasm (the interchange bridge).
fn report_analytics(conn: &database::Connection, sql: &str) -> Result<(), String> {
    let agg = database::execute(conn, sql).map_err(|e| format!("duckdb analytics: {}", duckerr(&e)))?;
    println!(
        "[duck]  analytics -> {} column(s) {:?}, {} row(s):",
        agg.columns.len(),
        agg.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        agg.rows.len(),
    );
    for row in &agg.rows {
        println!("        {}", fmt_row(row));
    }

    // The same query as Arrow IPC, decoded by arrow-wasm. DuckDB emits the IPC
    // *stream* format; arrow-wasm parses it into record-batch resources.
    let ipc = database::query_arrow(conn, sql).map_err(|e| format!("duckdb query-arrow: {}", duckerr(&e)))?;
    let schema = io::ipc_read_schema(&ipc).map_err(|e| format!("arrow read schema: {e:?}"))?;
    let field_names: Vec<String> = schema.fields().iter().map(|f| f.name()).collect();
    let batches = io::ipc_read_stream(&ipc).map_err(|e| format!("arrow read stream: {e:?}"))?;
    let total_rows: u64 = batches.iter().map(|b| b.num_rows()).sum();
    println!(
        "[arrow] query-arrow -> {} bytes IPC; arrow-wasm decoded {} batch(es), schema {:?}, {} row(s)",
        ipc.len(),
        batches.len(),
        field_names,
        total_rows,
    );
    Ok(())
}

/// Seed the SQLite OLTP store with a small `sales` table.
fn seed_sqlite() -> Result<(), String> {
    let exec = |sql: &str| spi::execute(sql, &[]).map(|_| ()).map_err(|e| e.message);
    exec("DROP TABLE IF EXISTS sales;")?;
    exec("CREATE TABLE sales (id INTEGER PRIMARY KEY, region TEXT, amount REAL);")?;
    exec(
        "INSERT INTO sales (region, amount) VALUES \
         ('west', 100.5), ('east', 40.0), ('west', 60.0), \
         ('north', 12.25), ('east', 8.0);",
    )?;
    Ok(())
}

// --- small value helpers shared with the bridge ------------------------------

/// Convert a SQLite `sql-value` to the matching DuckDB `duckvalue` by runtime
/// variant. SQLite is dynamically typed, so we bind by the value actually
/// present; the DuckDB appender coerces into the (declared) column type.
pub(crate) fn sql_to_duck(v: &SqlValue) -> Duckvalue {
    match v {
        SqlValue::Null => Duckvalue::Null,
        SqlValue::Integer(i) => Duckvalue::Int64(*i),
        SqlValue::Real(f) => Duckvalue::Float64(*f),
        SqlValue::Text(s) => Duckvalue::Text(s.clone()),
        SqlValue::Blob(b) => Duckvalue::Blob(b.clone()),
        // A structurally-typed WIT record has no scalar SQL rendering; snapshot
        // it as NULL (these don't appear in ordinary user tables).
        SqlValue::WitValue(_) => Duckvalue::Null,
    }
}

fn scalar_i64(qr: &spi::QueryResult) -> i64 {
    match qr.rows.first().and_then(|r| r.first()) {
        Some(SqlValue::Integer(i)) => *i,
        _ => 0,
    }
}

fn duckerr(e: &database::Duckerror) -> String {
    format!("{e:?}")
}

fn fmt_row(row: &[Duckvalue]) -> String {
    row.iter()
        .map(|v| match v {
            Duckvalue::Null => "NULL".to_string(),
            Duckvalue::Text(s) => s.clone(),
            Duckvalue::Int64(i) => i.to_string(),
            Duckvalue::Float64(f) => format!("{f:.2}"),
            other => format!("{other:?}"),
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

bindings::export!(Orchestrator with_types_in bindings);
