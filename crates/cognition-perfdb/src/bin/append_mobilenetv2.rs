//! `cognition-perfdb-append-mobilenetv2` — read the JSON output
//! of `scripts/bench-mobilenetv2-all-runtimes.sh --json` on
//! stdin (or `--input <path>`) and append one `PerfRecord` per
//! ok leg to `$HOME/.cognition/perf.json`.
//!
//! Row → record mapping:
//!
//! - engine                 = `"mobilenetv2." + runtime_key`
//! - engine_version         = the mobilenetv2 aggregator run's
//!                            `runs` value ("N runs per leg")
//! - model_artifact         = `"mobilenetv2"`
//! - device_fingerprint     = platform arch/os
//! - configuration          = `"warm_median"` — the aggregator's
//!                            per-leg headline metric
//! - decode_tokens_per_sec  = 1000 / inference_median_ms
//!                            (approximate "inferences/sec")
//! - first_token_latency_ns = inference_median_ms * 1e6
//!
//! SKIP rows are ignored — no numeric value to store.
//! !argmax(...) rows ARE recorded (the warm-median timing is
//! still meaningful even when the class output is corrupted);
//! the aggregator's `notes` field carries the correctness
//! caveat if a downstream query wants to filter it out.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use cognition_perfdb::{
    open_default, PerfDatabase, PerfKey, PerfMeasurement, PerfRecord,
};

fn usage() -> &'static str {
    "cognition-perfdb-append-mobilenetv2 — record aggregator JSON into perfdb\n\n\
     USAGE:\n  \
       cognition-perfdb-append-mobilenetv2 [--input PATH]\n\n\
     OPTIONAL:\n  \
       --input PATH   Read JSON from PATH instead of stdin.\n  \
       -h, --help     Show this help.\n"
}

fn parse_args() -> Result<Option<PathBuf>, String> {
    let mut input: Option<PathBuf> = None;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--input" => {
                input = Some(PathBuf::from(
                    it.next().ok_or_else(|| "--input needs a value".to_string())?,
                ));
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("unknown flag {other}\n{}", usage())),
        }
    }
    Ok(input)
}

fn read_input(input: &Option<PathBuf>) -> std::io::Result<String> {
    match input {
        Some(p) => std::fs::read_to_string(p),
        None => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            Ok(s)
        }
    }
}

fn main() -> ExitCode {
    let input = match parse_args() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let body = match read_input(&input) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: read input: {e}");
            return ExitCode::from(3);
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: parse JSON: {e}");
            return ExitCode::from(3);
        }
    };

    let runs = value
        .get("runs")
        .and_then(|v| v.as_i64())
        .map(|n| n.to_string())
        .unwrap_or_else(|| "unknown".into());
    let runtimes = match value.get("runtimes").and_then(|v| v.as_object()) {
        Some(m) => m,
        None => {
            eprintln!("error: JSON missing top-level `runtimes` object");
            return ExitCode::from(3);
        }
    };

    let db = match open_default() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: open perfdb: {e}");
            return ExitCode::from(4);
        }
    };
    let device = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .ok();

    let mut recorded = 0usize;
    let mut skipped = 0usize;
    for (leg, row) in runtimes {
        let notes = row.get("notes").and_then(|v| v.as_str()).unwrap_or("");
        if notes == "SKIP" {
            skipped += 1;
            continue;
        }
        let inference_ms = match row.get("inference_median_ms").and_then(|v| v.as_str()) {
            Some(s) if s != "-" => match s.parse::<f64>() {
                Ok(n) if n > 0.0 => n,
                _ => {
                    skipped += 1;
                    continue;
                }
            },
            _ => {
                skipped += 1;
                continue;
            }
        };
        let wall_ms = row
            .get("wall_median_ms")
            .and_then(|v| v.as_str())
            .and_then(|s| if s == "-" { None } else { s.parse::<f64>().ok() });

        let inferences_per_sec = 1000.0 / inference_ms;
        let mut config = format!("warm_median,{notes}");
        // If we have wall-median, expose it alongside inference-median
        // through the configuration slot since PerfMeasurement doesn't
        // have a separate wall-vs-inference distinction.
        if let Some(w) = wall_ms {
            config = format!("{config},wall_median_ms={w}");
        }
        db.insert(PerfRecord {
            key: PerfKey {
                engine: format!("mobilenetv2.{leg}"),
                engine_version: format!("aggregator-runs={runs}"),
                model_artifact: "mobilenetv2".into(),
                device_fingerprint: device.clone(),
                runtime_version: String::new(),
                configuration: config,
            },
            measurement: PerfMeasurement {
                decode_tokens_per_sec: Some(inferences_per_sec),
                first_token_latency_ns: Some((inference_ms * 1_000_000.0) as u64),
                ..PerfMeasurement::empty()
            },
            stamp_ns: stamp,
        });
        recorded += 1;
    }

    eprintln!(
        "cognition-perfdb-append-mobilenetv2: recorded {recorded} rows, skipped {skipped}"
    );
    ExitCode::SUCCESS
}
