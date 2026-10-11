//! `cognition-perfdb-summary` — walk `$HOME/.cognition/perf.json`
//! and print a grouped `mean(decode_tokens_per_sec)` +
//! `p95(first_token_latency_ns)` table per engine.  Useful as a
//! dashboard-style readout after any bench pass and as a smoke
//! that the JSON schema is intact.

use std::process::ExitCode;

use cognition_perfdb::{aggregate, default_path, PerfKey, PerfRecord};

fn usage() -> &'static str {
    "cognition-perfdb-summary — dashboard readout of $HOME/.cognition/perf.json\n\n\
     USAGE:\n  \
       cognition-perfdb-summary [--engine PATTERN]\n\n\
     OPTIONAL:\n  \
       --engine PATTERN   Filter to engines whose name equals PATTERN.\n  \
       -h, --help         Show this help.\n"
}

fn parse_args() -> Result<Option<String>, String> {
    let mut engine: Option<String> = None;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--engine" => {
                engine = Some(
                    it.next().ok_or_else(|| "--engine needs a value".to_string())?,
                );
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("unknown flag {other}\n{}", usage())),
        }
    }
    Ok(engine)
}

fn main() -> ExitCode {
    let engine_filter = match parse_args() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let path = default_path();
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "cognition-perfdb-summary: no perf DB at {} — run a bench first",
                path.display()
            );
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: read {}: {e}", path.display());
            return ExitCode::from(3);
        }
    };
    let all: Vec<PerfRecord> = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: parse {}: {e}", path.display());
            return ExitCode::from(3);
        }
    };

    // Group by engine name.  Ignore engine version so multiple
    // runs of the same engine collapse into one summary row.
    use std::collections::BTreeMap;
    let mut by_engine: BTreeMap<String, Vec<PerfRecord>> = BTreeMap::new();
    for r in all {
        if let Some(pat) = &engine_filter {
            if r.key.engine != *pat {
                continue;
            }
        }
        by_engine
            .entry(r.key.engine.clone())
            .or_default()
            .push(r);
    }

    if by_engine.is_empty() {
        eprintln!("cognition-perfdb-summary: no matching records");
        return ExitCode::SUCCESS;
    }

    println!(
        "{:<48} {:>7} {:>13} {:>16}",
        "engine", "samples", "mean_tps", "p95_ttft_ms"
    );
    println!("{}", "-".repeat(48 + 7 + 13 + 16 + 3));
    for (engine, records) in by_engine {
        let sum = aggregate(&records);
        let tps = sum
            .mean_decode_tokens_per_sec
            .map(|v| format!("{v:>13.3}"))
            .unwrap_or_else(|| format!("{:>13}", "-"));
        let ttft_ms = sum
            .p95_first_token_latency_ns
            .map(|ns| format!("{:>16.3}", ns as f64 / 1_000_000.0))
            .unwrap_or_else(|| format!("{:>16}", "-"));
        println!("{engine:<48} {:>7} {tps} {ttft_ms}", sum.sample_count);
    }

    // Silence unused-warning on PerfKey — it's imported for API
    // shape completeness in case a caller wants pattern queries.
    let _ = PerfKey::any();

    ExitCode::SUCCESS
}
