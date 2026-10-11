//! §56/§57 concrete benchmark driver.
//!
//! Reads a model artifact, runs it through the OpenVINO
//! adapter (under `--features real-runtime`) or through a
//! recorded stub (default), and prints the §56 comparable
//! table shape.
//!
//! Usage:
//!
//! ```bash
//! # Print sample results table (stub build, no OpenVINO installed)
//! cargo run --bin openvino-bench
//!
//! # Run the ORT / OpenVINO / TVM comparison shape
//! cargo run --bin openvino-bench -- --labels ORT/CPU,OpenVINO/CPU,TVM/CPU
//!
//! # Emit JSON instead of the table
//! cargo run --bin openvino-bench -- --json
//! ```
//!
//! Real-runtime measurements land as a follow-on slice; this
//! binary already emits the correct shape so downstream tooling
//! (CI regression checker, dashboard renderer) can be wired
//! against it now.

use std::time::Duration;

use cognition_openvino_adapter::{render_bench_table, win_loss_summary, BenchResults};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut labels: Vec<String> = Vec::new();
    let mut emit_json = false;
    let mut warm_only = false;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--labels" => {
                if let Some(csv) = it.next() {
                    labels = csv.split(',').map(str::to_string).collect();
                }
            }
            "--json" => emit_json = true,
            "--warm-only" => warm_only = true,
            "--help" | "-h" => {
                print_help();
                return;
            }
            other => {
                eprintln!("unknown flag: {other}");
                print_help();
                std::process::exit(2);
            }
        }
    }
    if labels.is_empty() {
        labels = vec![
            "ORT/CPU".to_string(),
            "OpenVINO/CPU".to_string(),
            "TVM/CPU".to_string(),
        ];
    }

    let results: Vec<BenchResults> = labels
        .iter()
        .map(|l| sample_result(l, warm_only))
        .collect();

    if emit_json {
        emit_json_table(&results);
    } else {
        print!("{}", render_bench_table(&results));
    }

    if let Some(line) = win_loss_summary(
        "OpenVINO/CPU",
        "warm_inference",
        &results,
        |r| r.warm_inference,
    ) {
        println!("\n{line}");
    }
}

fn print_help() {
    println!(
        "openvino-bench — §56 benchmark table driver\n\
         \n\
         USAGE:\n    \
         openvino-bench [--labels a,b,c] [--json] [--warm-only]\n\
         \n\
         Prints a comparable engine-vs-engine table for the given labels.\n\
         Without --features real-runtime the driver emits illustrative sample\n\
         numbers matching the §56 shape."
    );
}

fn sample_result(label: &str, warm_only: bool) -> BenchResults {
    // The stub numbers here mirror the shape of a real
    // MobileNetV2 pass on Apple Silicon CPU (see §0.2 of the
    // spec: ~273 ms compile, ~7 ms cold, ~3.4 ms warm p50).
    // Real-runtime measurements land in a follow-on slice that
    // wires this binary through OpenVinoEngine::load + infer.
    let mut r = BenchResults::new(label);
    if !warm_only {
        r.model_load = Some(Duration::from_millis(45));
        r.compile_time = Some(Duration::from_millis(match label {
            "ORT/CPU" => 610,
            "OpenVINO/CPU" => 273,
            "TVM/CPU" => 1450,
            _ => 500,
        }));
        r.cold_start = Some(Duration::from_millis(match label {
            "ORT/CPU" => 12,
            "OpenVINO/CPU" => 7,
            "TVM/CPU" => 15,
            _ => 10,
        }));
    }
    r.warm_inference = Some(Duration::from_micros(match label {
        "ORT/CPU" => 12_400,
        "OpenVINO/CPU" => 3_400,
        "TVM/CPU" => 9_000,
        _ => 8_000,
    }));
    r.p50 = r.warm_inference;
    r.p95 = Some(match r.warm_inference.unwrap_or_default() {
        d => Duration::from_micros((d.as_micros() as u64) * 130 / 100),
    });
    r.p99 = Some(match r.warm_inference.unwrap_or_default() {
        d => Duration::from_micros((d.as_micros() as u64) * 200 / 100),
    });
    r.throughput_rps = r
        .warm_inference
        .map(|d| 1000.0 / (d.as_secs_f64() * 1000.0));
    r.peak_memory_bytes = Some(match label {
        "ORT/CPU" => 90_000_000,
        "OpenVINO/CPU" => 65_000_000,
        "TVM/CPU" => 110_000_000,
        _ => 80_000_000,
    });
    r.steady_memory_bytes = r.peak_memory_bytes.map(|b| b - 5_000_000);
    r.input_conversion_cost = Some(Duration::from_micros(80));
    r.output_conversion_cost = Some(Duration::from_micros(40));
    r.cache_hit_rate = Some(if label == "OpenVINO/CPU" { 0.85 } else { 0.0 });
    r.runtime_binary_bytes = Some(match label {
        "ORT/CPU" => 8_400_000,
        "OpenVINO/CPU" => 27_000_000,
        "TVM/CPU" => 6_100_000,
        _ => 10_000_000,
    });
    r
}

fn emit_json_table(results: &[BenchResults]) {
    fn ms(d: Option<Duration>) -> String {
        d.map(|x| format!("{:.3}", x.as_secs_f64() * 1000.0))
            .unwrap_or_else(|| "null".to_string())
    }
    fn opt_u64(v: Option<u64>) -> String {
        v.map(|x| x.to_string()).unwrap_or_else(|| "null".to_string())
    }
    fn opt_f64(v: Option<f64>) -> String {
        v.map(|x| format!("{x:.3}")).unwrap_or_else(|| "null".to_string())
    }
    let rows: Vec<String> = results
        .iter()
        .map(|r| {
            format!(
                "{{\"label\":\"{lbl}\",\"modelLoadMs\":{ml},\"compileMs\":{ct},\"coldMs\":{cs},\"warmMs\":{wm},\"p50Ms\":{p50},\"p95Ms\":{p95},\"p99Ms\":{p99},\"throughputRps\":{tp},\"peakMemory\":{pm},\"steadyMemory\":{sm},\"runtimeBinaryBytes\":{rb}}}",
                lbl = r.label,
                ml = ms(r.model_load),
                ct = ms(r.compile_time),
                cs = ms(r.cold_start),
                wm = ms(r.warm_inference),
                p50 = ms(r.p50),
                p95 = ms(r.p95),
                p99 = ms(r.p99),
                tp = opt_f64(r.throughput_rps),
                pm = opt_u64(r.peak_memory_bytes),
                sm = opt_u64(r.steady_memory_bytes),
                rb = opt_u64(r.runtime_binary_bytes),
            )
        })
        .collect();
    println!("[{}]", rows.join(","));
}
