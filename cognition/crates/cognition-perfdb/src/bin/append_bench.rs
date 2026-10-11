//! `cognition-perfdb-append-bench` — scan stdin for `BENCH:`
//! lines emitted by the individual leg scripts under
//! `scripts/bench-*.sh` and append one `PerfRecord` per line to
//! `$HOME/.cognition/perf.json`.
//!
//! Every leg script in the workspace ends its run with a line
//! matching:
//!
//! ```text
//! BENCH: provider=<name> [leg=<x>] [model=<y>] runs=<n>
//!        inference_median_ms=<f> [inference_min_ms=<f>]
//!        [wall_median_ms=<f>] [argmax=<n>] [argmax_value=<f>] ...
//! ```
//!
//! Fields are `key=value` pairs separated by whitespace.  Callers
//! pipe:
//!
//! ```text
//! bash scripts/bench-wasi-nn-litert-cpu.sh | cognition-perfdb-append-bench
//! ```
//!
//! Also echoes every input line unchanged so the caller can
//! `| tee >(cognition-perfdb-append-bench) | grep BENCH:` without
//! losing the BENCH line downstream.
//!
//! Row → record mapping:
//!
//! - engine                 = `provider` (fully qualified with `leg`
//!                            when present: `"litert-wasm.xnnpack"`)
//! - engine_version         = `runs=N`
//! - model_artifact         = `model` when present, else `unknown`
//! - device_fingerprint     = platform arch/os
//! - configuration          = every remaining field concatenated
//!                            as `k=v,k=v,...` so consumers can
//!                            filter on argmax match etc.
//! - decode_tokens_per_sec  = 1000 / inference_median_ms (rough
//!                            "inferences/sec" for cross-engine
//!                            comparison)
//! - first_token_latency_ns = inference_median_ms * 1e6

use std::io::{BufRead, BufReader, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use cognition_perfdb::{
    open_default, PerfDatabase, PerfKey, PerfMeasurement, PerfRecord,
};

fn parse_fields(line: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    // Split on whitespace + collect k=v tokens.
    for tok in line.split_whitespace() {
        if let Some((k, v)) = tok.split_once('=') {
            out.insert(k.to_string(), v.to_string());
        }
    }
    out
}

fn main() -> ExitCode {
    let db = match open_default() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cognition-perfdb-append-bench: open perfdb failed: {e}");
            return ExitCode::from(3);
        }
    };
    let device = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .ok();

    let stdin = std::io::stdin();
    let reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut recorded = 0usize;
    let mut skipped = 0usize;

    for line_result in reader.lines() {
        let line = match line_result {
            Ok(l) => l,
            Err(_) => break,
        };
        // Echo verbatim so pipes downstream still see the line.
        let _ = writeln!(out, "{}", line);

        // Find the "BENCH:" marker; ignore lines that don't have
        // it (progress output, warnings, etc.).
        let bench_start = match line.find("BENCH:") {
            Some(i) => i,
            None => continue,
        };
        let payload = &line[bench_start + "BENCH:".len()..];
        let fields = parse_fields(payload.trim());

        let provider = match fields.get("provider") {
            Some(p) => p.clone(),
            None => {
                skipped += 1;
                continue;
            }
        };
        let engine = match fields.get("leg") {
            Some(leg) => format!("{provider}.{leg}"),
            None => provider,
        };
        let inference_ms = match fields
            .get("inference_median_ms")
            .and_then(|s| s.parse::<f64>().ok())
        {
            Some(n) if n > 0.0 => n,
            _ => {
                skipped += 1;
                continue;
            }
        };
        let runs = fields
            .get("runs")
            .cloned()
            .unwrap_or_else(|| "unknown".into());
        let model = fields
            .get("model")
            .cloned()
            .unwrap_or_else(|| "unknown".into());

        // Preserve every field the leg emitted in `configuration`
        // so downstream queries can filter on argmax match etc.
        let configuration = fields
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "provider" | "leg" | "runs" | "model" | "inference_median_ms"
                )
            })
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(",");

        db.insert(PerfRecord {
            key: PerfKey {
                engine,
                engine_version: format!("runs={runs}"),
                model_artifact: model,
                device_fingerprint: device.clone(),
                runtime_version: String::new(),
                configuration,
            },
            measurement: PerfMeasurement {
                decode_tokens_per_sec: Some(1000.0 / inference_ms),
                first_token_latency_ns: Some((inference_ms * 1_000_000.0) as u64),
                ..PerfMeasurement::empty()
            },
            stamp_ns: stamp,
        });
        recorded += 1;
    }

    eprintln!(
        "cognition-perfdb-append-bench: recorded {recorded} BENCH rows, skipped {skipped}"
    );
    ExitCode::SUCCESS
}
