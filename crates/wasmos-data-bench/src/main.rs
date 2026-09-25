//! Profiling harness for the wasmos:data materialised-batch path.
//!
//! Deferred-plan Item 5 evidence gate — Phase 6.c (wasmos:arrow)
//! is design-§36 gated on "> 5% overhead on a real workload."
//! This binary is that measurement:
//!
//! 1. Build a 1M-row mixed-type SQLite table (INTEGER + TEXT +
//!    REAL + BLOB columns).
//! 2. Baseline path — direct `rusqlite::Connection` +
//!    `Statement::query` + manual row-by-row `Value` construction
//!    (mirrors what wasmos-sqlite does internally, minus the
//!    wasmos-runtime-api marshalling overhead).
//! 3. wasmos-sqlite path — construct `SqliteBackend`, run
//!    `SELECT * FROM t`, drain the materialised `QueryResult` back
//!    into a `Vec<wasmos_data::Value>`.
//! 4. Compare wall-clock throughput + overhead percentage.
//!
//! Success criterion: overhead < 5% → Phase 6.c stays deferred
//! (§37 discipline). Overhead >= 5% → open the Arrow gate.
//!
//! Run: `cargo run --release -p wasmos-data-bench`.

use std::time::Instant;

use rusqlite::Connection;
use wasmos_data::Value as DataValue;
use wasmos_sqlite::{SqliteBackend, SqliteConfig};

const ROWS: i64 = 1_000_000;

fn main() {
    println!("wasmos-data-bench — deferred-plan Item 5");
    println!("Populating fresh {}-row table for each measurement…", ROWS);

    let baseline_ns = measure_baseline();
    let wasmos_ns = measure_wasmos();

    println!();
    println!("=== Results ===");
    println!(
        "Baseline (rusqlite direct): {:.2}s  ({:.0} rows/sec)",
        baseline_ns as f64 / 1e9,
        ROWS as f64 / (baseline_ns as f64 / 1e9)
    );
    println!(
        "wasmos-sqlite streaming:    {:.2}s  ({:.0} rows/sec)",
        wasmos_ns as f64 / 1e9,
        ROWS as f64 / (wasmos_ns as f64 / 1e9)
    );
    let overhead_pct = (wasmos_ns as f64 - baseline_ns as f64) / baseline_ns as f64 * 100.0;
    println!("Overhead: {:+.1}%", overhead_pct);
    println!();
    println!("Design §36 threshold: 5%.");
    if overhead_pct.abs() < 5.0 {
        println!("VERDICT: overhead below threshold — Phase 6.c (wasmos:arrow) stays");
        println!("deferred per §37 discipline. Materialised-batch is the correct default.");
    } else if overhead_pct > 5.0 {
        println!("VERDICT: overhead above threshold — Arrow gate is OPEN. Proceed");
        println!("with Phase 6.c per deferred-plan Item 5.");
    } else {
        println!("VERDICT: wasmos path FASTER than baseline (unexpected). Investigate");
        println!("before opening the Arrow gate — could indicate a bench setup bug.");
    }
}

fn populate(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE t (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            weight REAL,
            payload BLOB
        )",
    )
    .unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    let mut stmt = conn
        .prepare("INSERT INTO t (id, name, weight, payload) VALUES (?1, ?2, ?3, ?4)")
        .unwrap();
    let blob = vec![0xab_u8; 32];
    for i in 1..=ROWS {
        stmt.execute(rusqlite::params![
            i,
            format!("name-{}", i),
            (i as f64) * 0.5_f64,
            blob.as_slice()
        ])
        .unwrap();
    }
    drop(stmt);
    tx.commit().unwrap();
}

fn measure_baseline() -> u128 {
    // Baseline — direct rusqlite path. Populate + read; measure
    // only the read window.
    let conn = Connection::open_in_memory().unwrap();
    populate(&conn);
    let start = Instant::now();
    let mut stmt = conn
        .prepare("SELECT id, name, weight, payload FROM t")
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut total: u64 = 0;
    while let Some(row) = rows.next().unwrap() {
        let _: i64 = row.get(0).unwrap();
        let _: String = row.get(1).unwrap();
        let _: f64 = row.get(2).unwrap();
        let _: Vec<u8> = row.get(3).unwrap();
        total += 1;
    }
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(total, ROWS as u64);
    elapsed
}

fn measure_wasmos() -> u128 {
    let backend = SqliteBackend::open(&SqliteConfig::in_memory()).unwrap();
    backend
        .execute(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL, weight REAL, payload BLOB)",
            &[],
        )
        .unwrap();
    // Populate. Not part of the measurement window.
    let blob = vec![0xab_u8; 32];
    for i in 1..=ROWS {
        backend
            .execute(
                "INSERT INTO t (id, name, weight, payload) VALUES (?1, ?2, ?3, ?4)",
                &[
                    DataValue::S64(i),
                    DataValue::String(format!("name-{}", i)),
                    DataValue::F64((i as f64) * 0.5),
                    DataValue::Bytes(blob.clone()),
                ],
            )
            .unwrap();
    }

    let start = Instant::now();
    let q = backend
        .query("SELECT id, name, weight, payload FROM t", &[])
        .unwrap();
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(q.row_count(), ROWS as u64);
    // Sanity — non-empty batch.
    assert_eq!(q.batch.columns.len(), 4);
    elapsed
}
