//! Minimal native LiteRT bench harness.
//!
//! Usage:
//!
//!     litert-bench-native --model path/to/model.tflite [--legs cpu,xnnpack] \
//!                         [--runs 10] [--warmup 3]
//!
//! Loads the `.tflite` bytes, spins up a `TfLiteInterpreter` per leg
//! (via `litert_runtime_native_w48::BenchSession`), synthesizes an
//! ImageNet-shaped input (1x3x224x224 fp32 ramp when the shape looks
//! like MobileNetV2), runs `runs + warmup` times, and emits one
//! `BENCH:` line per leg. Output shape mirrors cognition's ORT and
//! ExecuTorch lanes so a downstream aggregator can slot LiteRT
//! numbers into the same comparison table.
//!
//! Exit codes:
//!   0 — every leg produced a BENCH: line
//!   1 — some leg failed (message on stderr); other legs still ran
//!   2 — bad CLI usage / model file missing
//!
//! ── Design notes ────────────────────────────────────────────────────
//!
//! * Warmup iters do NOT count toward median/min/max/p95.
//! * Deterministic ramp input: `0.5 + 0.25 * (j % 4)` — same
//!   discipline as `executorch-bench-native`. Produces a stable
//!   argmax on every run.
//! * Argmax is computed from the first fp32 output tensor; matches
//!   MobileNetV2 / ImageNet convention.

#[cfg(target_family = "wasm")]
fn main() {}

#[cfg(not(target_family = "wasm"))]
fn main() -> std::process::ExitCode {
    real::main()
}

#[cfg(not(target_family = "wasm"))]
mod real {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::time::Instant;

    use anyhow::{Context, Result};
    use clap::Parser;

    use litert_runtime_native_w48::{BenchDelegate, BenchSession};

    /// Bench CLI. All args have sensible defaults so `just bench-native`
    /// runs meaningful numbers with only `--model` supplied.
    #[derive(Parser, Debug)]
    #[command(
        name = "litert-bench-native",
        about = "LiteRT native bench (cpu + xnnpack legs)"
    )]
    struct Cli {
        /// Path to a `.tflite` flatbuffer model. Convention:
        /// $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite
        #[arg(long)]
        model: PathBuf,
        /// Comma-separated legs to run. Valid arms: `cpu`, `xnnpack`.
        #[arg(long, default_value = "cpu,xnnpack")]
        legs: String,
        /// Warm iterations counted toward stats. Default 10.
        #[arg(long, default_value_t = 10)]
        runs: usize,
        /// Warmup iterations discarded before timing starts. Default 3.
        #[arg(long, default_value_t = 3)]
        warmup: usize,
    }

    pub fn main() -> ExitCode {
        let cli = Cli::parse();

        if !cli.model.exists() {
            eprintln!(
                "litert-bench-native: model file does not exist: {:?}",
                cli.model
            );
            return ExitCode::from(2);
        }
        if cli.runs == 0 {
            eprintln!("litert-bench-native: --runs must be >= 1");
            return ExitCode::from(2);
        }

        let bytes = match std::fs::read(&cli.model) {
            Ok(b) => b,
            Err(e) => {
                eprintln!(
                    "litert-bench-native: failed to read {:?}: {e}",
                    cli.model
                );
                return ExitCode::from(2);
            }
        };
        eprintln!(
            "litert-bench-native: loaded {} bytes from {:?}",
            bytes.len(),
            cli.model
        );

        let legs = parse_legs(&cli.legs);
        let mut had_failure = false;
        for leg in &legs {
            match run_leg(&bytes, &cli.model, *leg, cli.runs, cli.warmup) {
                Ok(()) => {}
                Err(e) => {
                    eprintln!("litert-bench-native: leg {leg:?} failed: {e:#}");
                    had_failure = true;
                }
            }
        }
        if had_failure {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        }
    }

    fn parse_legs(s: &str) -> Vec<BenchDelegate> {
        s.split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .filter_map(|s| match s.to_ascii_lowercase().as_str() {
                "cpu" => Some(BenchDelegate::Cpu),
                "xnnpack" => Some(BenchDelegate::Xnnpack),
                other => {
                    eprintln!(
                        "litert-bench-native: unknown leg '{other}' — valid arms are cpu, xnnpack. Skipping."
                    );
                    None
                }
            })
            .collect()
    }

    fn run_leg(
        bytes: &[u8],
        model_path: &std::path::Path,
        leg: BenchDelegate,
        runs: usize,
        warmup: usize,
    ) -> Result<()> {
        let leg_tag = match leg {
            BenchDelegate::Cpu => "cpu",
            BenchDelegate::Xnnpack => "xnnpack",
        };
        eprintln!("litert-bench-native: [{leg_tag}] opening session");
        let t_load = Instant::now();
        let mut session = BenchSession::open(bytes, leg)
            .map_err(|e| anyhow::anyhow!("BenchSession::open failed: {e}"))
            .with_context(|| format!("leg={leg_tag}"))?;
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

        let shape = session.input_shape();
        let numel = session.input_numel();
        eprintln!(
            "litert-bench-native: [{leg_tag}] loaded in {load_ms:.1} ms input_shape={shape:?} numel={numel}"
        );

        // Deterministic ramp input — matches executorch lane.
        let input: Vec<f32> = (0..numel)
            .map(|j| 0.5f32 + 0.25 * ((j % 4) as f32))
            .collect();

        // Warmup pass.
        for i in 0..warmup {
            let _ = session
                .run(&input)
                .map_err(|e| anyhow::anyhow!("warmup iter {i}: {e}"))?;
        }

        // Timed passes.
        let mut samples: Vec<f64> = Vec::with_capacity(runs);
        let mut argmax_idx: usize = usize::MAX;
        let mut argmax_val: f32 = f32::NEG_INFINITY;
        let mut sample_count: usize = 0;
        for i in 0..runs {
            let t = Instant::now();
            let out = session
                .run(&input)
                .map_err(|e| anyhow::anyhow!("iter {i}: {e}"))?;
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            samples.push(ms);

            if i == 0 {
                sample_count = out.data.len();
                for (j, v) in out.data.iter().enumerate() {
                    if *v > argmax_val {
                        argmax_val = *v;
                        argmax_idx = j;
                    }
                }
            }
        }

        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = if samples.len() % 2 == 1 {
            samples[samples.len() / 2]
        } else {
            let hi = samples.len() / 2;
            (samples[hi - 1] + samples[hi]) / 2.0
        };
        let min = samples.first().copied().unwrap_or(f64::NAN);
        let max = samples.last().copied().unwrap_or(f64::NAN);
        let p95 = percentile(&samples, 95.0);

        let model_tag = model_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        println!(
            "BENCH: provider=litert-native leg={leg_tag} model={model_tag} \
             warmup={warmup} runs={runs} \
             inference_median_ms={median:.2} inference_min_ms={min:.2} \
             inference_max_ms={max:.2} inference_p95_ms={p95:.2} \
             load_ms={load_ms:.2} samples={sample_count} \
             argmax={argmax_idx} argmax_value={argmax_val:.4}"
        );
        Ok(())
    }

    /// Linear-interpolation percentile. Input must be pre-sorted.
    fn percentile(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return f64::NAN;
        }
        if sorted.len() == 1 {
            return sorted[0];
        }
        let rank = (p / 100.0) * (sorted.len() as f64 - 1.0);
        let lo = rank.floor() as usize;
        let hi = (lo + 1).min(sorted.len() - 1);
        let frac = rank - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}
