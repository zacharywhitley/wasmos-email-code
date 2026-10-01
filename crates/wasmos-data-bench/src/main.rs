//! Profiling harness for the wasmos:data materialised-batch path.
//!
//! Deferred-plan Item 5 evidence gate — Phase 6.c (wasmos:arrow) is
//! design-§36 gated on "> 5% overhead on a real workload." First
//! landing (2026-09-25) ran a single workload and reported +24%.
//!
//! **Category-2 follow-on expansion:** a matrix over three row counts
//! × three column shapes to see whether the overhead is uniform or
//! workload-dependent. Answers "how uniformly does Arrow adoption
//! matter?" — informs whether wasmos-arrow adoption should be
//! per-workload or a universal default.
//!
//! Shapes:
//!
//! - **all-i64**: 4 columns × BIGINT — pure primitive path.
//! - **mixed-scalar**: 1 BIGINT + 1 TEXT + 1 REAL + 1 BLOB — the
//!   original workload; representative of a "row with types."
//! - **wide-string**: 4 columns × TEXT — string-heavy read path
//!   (allocation-bound rather than integer-decode-bound).
//!
//! Row counts: 10 000, 100 000, 1 000 000.
//!
//! Each cell runs the baseline (direct rusqlite) and the
//! wasmos-sqlite streaming path and reports absolute time +
//! overhead percentage. Prints a formatted grid so the reader can
//! eyeball workload-shape sensitivity.
//!
//! Run: `cargo run --release -p wasmos-data-bench`.

use std::time::Instant;

use rusqlite::Connection;
use wasmos_data::Value as DataValue;
use wasmos_sqlite::{SqliteBackend, SqliteConfig};

#[derive(Copy, Clone, Debug)]
enum Shape {
    AllI64,
    MixedScalar,
    WideString,
}

impl Shape {
    fn label(self) -> &'static str {
        match self {
            Shape::AllI64 => "all-i64",
            Shape::MixedScalar => "mixed-scalar",
            Shape::WideString => "wide-string",
        }
    }
    fn ddl(self) -> &'static str {
        match self {
            Shape::AllI64 => "CREATE TABLE t (a INTEGER, b INTEGER, c INTEGER, d INTEGER)",
            Shape::MixedScalar => {
                "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL, weight REAL, payload BLOB)"
            }
            Shape::WideString => "CREATE TABLE t (a TEXT, b TEXT, c TEXT, d TEXT)",
        }
    }
    fn insert_sql(self) -> &'static str {
        match self {
            Shape::AllI64 | Shape::WideString => "INSERT INTO t VALUES (?1, ?2, ?3, ?4)",
            Shape::MixedScalar => {
                "INSERT INTO t (id, name, weight, payload) VALUES (?1, ?2, ?3, ?4)"
            }
        }
    }
    fn select_sql(self) -> &'static str {
        match self {
            Shape::AllI64 => "SELECT a, b, c, d FROM t",
            Shape::MixedScalar => "SELECT id, name, weight, payload FROM t",
            Shape::WideString => "SELECT a, b, c, d FROM t",
        }
    }
}

fn main() {
    let row_counts: [i64; 3] = [10_000, 100_000, 1_000_000];
    let shapes = [Shape::AllI64, Shape::MixedScalar, Shape::WideString];

    println!("wasmos-data-bench — deferred-plan Item 5 (expanded matrix)");
    println!("Baseline: direct rusqlite. Test: wasmos-sqlite streaming (post B.3.b).");
    println!("Reports elapsed time on the read (SELECT + drain) window only.");
    println!();

    // Header row.
    println!(
        "{:>14} │ {:>13} │ {:>13} │ {:>13}",
        "shape / rows", row_counts[0], row_counts[1], row_counts[2]
    );
    println!("{:─<14}─┼─{:─<13}─┼─{:─<13}─┼─{:─<13}", "", "", "", "");

    let mut all_overheads = Vec::new();
    for shape in shapes {
        let mut cells: Vec<String> = Vec::with_capacity(row_counts.len());
        for &rows in &row_counts {
            let baseline_ns = measure_baseline(shape, rows);
            let wasmos_ns = measure_wasmos(shape, rows);
            let overhead = (wasmos_ns as f64 - baseline_ns as f64) / baseline_ns as f64 * 100.0;
            all_overheads.push((shape, rows, overhead, baseline_ns, wasmos_ns));
            cells.push(format!(
                "{:+6.1}% (base {:>5.1}ms)",
                overhead,
                baseline_ns as f64 / 1e6
            ));
        }
        println!(
            "{:>14} │ {} │ {} │ {}",
            shape.label(),
            cells[0],
            cells[1],
            cells[2]
        );
    }

    println!();
    println!("=== Summary ===");
    let overhead_only: Vec<f64> = all_overheads.iter().map(|(_, _, o, _, _)| *o).collect();
    let min = overhead_only.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = overhead_only
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max);
    let avg = overhead_only.iter().sum::<f64>() / overhead_only.len() as f64;
    println!(
        "Overhead range: {:+.1}% ({}) … {:+.1}% ({})",
        min,
        overhead_only
            .iter()
            .position(|o| *o == min)
            .map(cell_key(&all_overheads))
            .unwrap_or_default(),
        max,
        overhead_only
            .iter()
            .position(|o| *o == max)
            .map(cell_key(&all_overheads))
            .unwrap_or_default(),
    );
    println!("Mean overhead: {:+.1}%", avg);
    println!();
    println!("Design §36 threshold: 5%.");
    if avg.abs() < 5.0 {
        println!("VERDICT: mean overhead below threshold — Phase 6.c stays deferred");
        println!("if profiling was uniform. Check per-cell for hot workloads.");
    } else {
        println!("VERDICT: mean overhead ABOVE threshold — Arrow gate is OPEN.");
    }
    // Also note per-shape hot cases.
    for shape in shapes {
        let per: Vec<f64> = all_overheads
            .iter()
            .filter(|(s, _, _, _, _)| shape_eq(*s, shape))
            .map(|(_, _, o, _, _)| *o)
            .collect();
        let smax = per.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        if smax > 5.0 {
            println!(
                "  ⚠ shape={} peak overhead {:+.1}% — this workload benefits from Arrow",
                shape.label(),
                smax
            );
        }
    }
}

fn shape_eq(a: Shape, b: Shape) -> bool {
    matches!(
        (a, b),
        (Shape::AllI64, Shape::AllI64)
            | (Shape::MixedScalar, Shape::MixedScalar)
            | (Shape::WideString, Shape::WideString)
    )
}

fn cell_key<'a>(all: &'a [(Shape, i64, f64, u128, u128)]) -> impl Fn(usize) -> String + 'a {
    move |ix| {
        let (shape, rows, _, _, _) = all[ix];
        format!("{} × {}", shape.label(), rows)
    }
}

fn populate(conn: &Connection, shape: Shape, rows: i64) {
    conn.execute_batch(shape.ddl()).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    let mut stmt = conn.prepare(shape.insert_sql()).unwrap();
    match shape {
        Shape::AllI64 => {
            for i in 1..=rows {
                stmt.execute(rusqlite::params![i, i * 2, i * 3, i * 4])
                    .unwrap();
            }
        }
        Shape::MixedScalar => {
            let blob = vec![0xab_u8; 32];
            for i in 1..=rows {
                stmt.execute(rusqlite::params![
                    i,
                    format!("name-{}", i),
                    (i as f64) * 0.5,
                    blob.as_slice()
                ])
                .unwrap();
            }
        }
        Shape::WideString => {
            for i in 1..=rows {
                stmt.execute(rusqlite::params![
                    format!("aaa-{}", i),
                    format!("bbb-{}", i * 3),
                    format!("ccc-{}", i * 5),
                    format!("ddd-{}", i * 7),
                ])
                .unwrap();
            }
        }
    }
    drop(stmt);
    tx.commit().unwrap();
}

fn measure_baseline(shape: Shape, rows: i64) -> u128 {
    let conn = Connection::open_in_memory().unwrap();
    populate(&conn, shape, rows);
    let start = Instant::now();
    let mut stmt = conn.prepare(shape.select_sql()).unwrap();
    let mut r = stmt.query([]).unwrap();
    let mut n = 0u64;
    while let Some(row) = r.next().unwrap() {
        match shape {
            Shape::AllI64 => {
                let _: i64 = row.get(0).unwrap();
                let _: i64 = row.get(1).unwrap();
                let _: i64 = row.get(2).unwrap();
                let _: i64 = row.get(3).unwrap();
            }
            Shape::MixedScalar => {
                let _: i64 = row.get(0).unwrap();
                let _: String = row.get(1).unwrap();
                let _: f64 = row.get(2).unwrap();
                let _: Vec<u8> = row.get(3).unwrap();
            }
            Shape::WideString => {
                let _: String = row.get(0).unwrap();
                let _: String = row.get(1).unwrap();
                let _: String = row.get(2).unwrap();
                let _: String = row.get(3).unwrap();
            }
        }
        n += 1;
    }
    let ns = start.elapsed().as_nanos();
    assert_eq!(n, rows as u64);
    ns
}

fn measure_wasmos(shape: Shape, rows: i64) -> u128 {
    let backend = SqliteBackend::open(&SqliteConfig::in_memory()).unwrap();
    backend.execute(shape.ddl(), &[]).unwrap();
    match shape {
        Shape::AllI64 => {
            for i in 1..=rows {
                backend
                    .execute(
                        shape.insert_sql(),
                        &[
                            DataValue::S64(i),
                            DataValue::S64(i * 2),
                            DataValue::S64(i * 3),
                            DataValue::S64(i * 4),
                        ],
                    )
                    .unwrap();
            }
        }
        Shape::MixedScalar => {
            let blob = vec![0xab_u8; 32];
            for i in 1..=rows {
                backend
                    .execute(
                        shape.insert_sql(),
                        &[
                            DataValue::S64(i),
                            DataValue::String(format!("name-{}", i)),
                            DataValue::F64((i as f64) * 0.5),
                            DataValue::Bytes(blob.clone()),
                        ],
                    )
                    .unwrap();
            }
        }
        Shape::WideString => {
            for i in 1..=rows {
                backend
                    .execute(
                        shape.insert_sql(),
                        &[
                            DataValue::String(format!("aaa-{}", i)),
                            DataValue::String(format!("bbb-{}", i * 3)),
                            DataValue::String(format!("ccc-{}", i * 5)),
                            DataValue::String(format!("ddd-{}", i * 7)),
                        ],
                    )
                    .unwrap();
            }
        }
    }

    let start = Instant::now();
    let q = backend.query(shape.select_sql(), &[]).unwrap();
    let ns = start.elapsed().as_nanos();
    assert_eq!(q.row_count(), rows as u64);
    assert_eq!(q.batch.columns.len(), 4);
    ns
}
