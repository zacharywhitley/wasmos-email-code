//! `cognition-t5-bench-kv` — head-to-head wall-clock benchmark
//! comparing the T5 slice-4 no-cache path vs the slice-4.5
//! past-kv-cache path on the same prompt + max_tokens.
//!
//! # Usage
//!
//! ```text
//! COGNITION_T5_TEST_MODEL_DIR=/path/to/xenova-t5-small \
//! cognition-t5-bench-kv \
//!     [--no-cache dist/text-generation.t5.composed.wasm] \
//!     [--past-kv  dist/text-generation.t5.past-kv.composed.wasm] \
//!     [--prompt "translate English to German: Hello world."] \
//!     [--max-tokens 32] \
//!     [--runs 3]
//! ```
//!
//! Prints one summary line per path plus a delta:
//!
//! ```text
//! no-cache  32 tokens  avg 543.2 ms   (min 512.1, max 601.4, over 3 runs)
//! past-kv   32 tokens  avg 361.7 ms   (min 348.9, max 379.0, over 3 runs)
//! delta     -181.5 ms  (-33.4% wall-clock)
//! ```
//!
//! The past-kv path amortises the encoder pass across every decode
//! step (self-attention KV cache reuse), so the speedup grows with
//! `max_tokens`; a `max_tokens=1` bench is roughly a wash.  Under
//! ~8 tokens the runtime overhead of loading three ORT sessions
//! (encoder + decoder_first + decoder_with_past) vs two can flip
//! the ratio; the default 32 is where the KV win is clear on
//! `Xenova/t5-small`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use cognition_perfdb::{self as perfdb, PerfDatabase, PerfKey, PerfMeasurement, PerfRecord};
use cognition_t5_runner::Runner;

const DEFAULT_NO_CACHE: &str = "dist/text-generation.t5.composed.wasm";
const DEFAULT_PAST_KV: &str = "dist/text-generation.t5.past-kv.composed.wasm";
const DEFAULT_PROMPT: &str = "translate English to German: Hello world.";
const DEFAULT_MAX_TOKENS: u32 = 32;
const DEFAULT_RUNS: usize = 3;

struct Args {
    no_cache: PathBuf,
    past_kv: PathBuf,
    prompt: String,
    max_tokens: u32,
    runs: usize,
}

fn usage() -> &'static str {
    "cognition-t5-bench-kv — head-to-head T5 slice-4 vs slice-4.5 wall-clock bench\n\n\
     USAGE:\n  \
       cognition-t5-bench-kv [--no-cache PATH] [--past-kv PATH] \\\n                        \
                             [--prompt TEXT] [--max-tokens N] [--runs N]\n\n\
     Requires COGNITION_T5_TEST_MODEL_DIR in the environment;\n  \
     the dir must contain encoder_model.onnx + decoder_model.onnx\n  \
     for the no-cache side, and decoder_with_past_model.onnx for\n  \
     the past-kv side.\n\n\
     DEFAULTS:\n  \
       --no-cache   dist/text-generation.t5.composed.wasm\n  \
       --past-kv    dist/text-generation.t5.past-kv.composed.wasm\n  \
       --prompt     \"translate English to German: Hello world.\"\n  \
       --max-tokens 32\n  \
       --runs       3\n"
}

fn parse_args() -> Result<Args> {
    let mut no_cache: PathBuf = DEFAULT_NO_CACHE.into();
    let mut past_kv: PathBuf = DEFAULT_PAST_KV.into();
    let mut prompt: String = DEFAULT_PROMPT.into();
    let mut max_tokens: u32 = DEFAULT_MAX_TOKENS;
    let mut runs: usize = DEFAULT_RUNS;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--no-cache" => no_cache = PathBuf::from(it.next().context("--no-cache needs a value")?),
            "--past-kv" => past_kv = PathBuf::from(it.next().context("--past-kv needs a value")?),
            "--prompt" => prompt = it.next().context("--prompt needs a value")?,
            "--max-tokens" => {
                let s = it.next().context("--max-tokens needs a value")?;
                max_tokens = s.parse().with_context(|| format!("parse --max-tokens {s:?}"))?;
            }
            "--runs" => {
                let s = it.next().context("--runs needs a value")?;
                runs = s.parse().with_context(|| format!("parse --runs {s:?}"))?;
                if runs == 0 {
                    anyhow::bail!("--runs must be >= 1");
                }
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown flag {other}\n{}", usage()),
        }
    }
    Ok(Args {
        no_cache,
        past_kv,
        prompt,
        max_tokens,
        runs,
    })
}

fn run_bench(
    label: &str,
    wasm_path: &PathBuf,
    model_dir: &PathBuf,
    prompt: &str,
    max_tokens: u32,
    runs: usize,
) -> Result<BenchStats> {
    if !wasm_path.is_file() {
        anyhow::bail!(
            "{label}: wasm not found at {} — compose it before running the bench",
            wasm_path.display()
        );
    }
    let runner = Runner::from_file(wasm_path)
        .with_context(|| format!("{label}: load {}", wasm_path.display()))?
        .with_model_dir(model_dir);

    // Warm-up run (not counted): first call amortises ORT session
    // load + wasmtime JIT.  Report only steady-state after that.
    let _ = runner
        .generate_composed(prompt, Some(max_tokens))
        .with_context(|| format!("{label}: warm-up generate_composed"))?;

    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t0 = Instant::now();
        let _ = runner
            .generate_composed(prompt, Some(max_tokens))
            .with_context(|| format!("{label}: timed generate_composed"))?;
        samples.push(t0.elapsed());
    }
    Ok(BenchStats::from_samples(samples))
}

#[derive(Debug)]
struct BenchStats {
    avg: Duration,
    min: Duration,
    max: Duration,
    n: usize,
}

impl BenchStats {
    fn from_samples(mut samples: Vec<Duration>) -> Self {
        assert!(!samples.is_empty());
        samples.sort();
        let n = samples.len();
        let min = samples[0];
        let max = samples[n - 1];
        let sum: Duration = samples.iter().sum();
        let avg = sum / (n as u32);
        Self { avg, min, max, n }
    }
    fn avg_ms(&self) -> f64 {
        self.avg.as_secs_f64() * 1000.0
    }
    fn min_ms(&self) -> f64 {
        self.min.as_secs_f64() * 1000.0
    }
    fn max_ms(&self) -> f64 {
        self.max.as_secs_f64() * 1000.0
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(2);
        }
    };
    let model_dir = match std::env::var("COGNITION_T5_TEST_MODEL_DIR") {
        Ok(p) => PathBuf::from(p),
        Err(_) => {
            eprintln!("error: COGNITION_T5_TEST_MODEL_DIR not set");
            return ExitCode::from(2);
        }
    };

    eprintln!(
        "bench prompt = {:?}, max-tokens = {}, runs = {} (plus warm-up)",
        args.prompt, args.max_tokens, args.runs
    );

    let nc = match run_bench(
        "no-cache",
        &args.no_cache,
        &model_dir,
        &args.prompt,
        args.max_tokens,
        args.runs,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("no-cache bench failed: {e:#}");
            return ExitCode::from(3);
        }
    };
    let pk = match run_bench(
        "past-kv",
        &args.past_kv,
        &model_dir,
        &args.prompt,
        args.max_tokens,
        args.runs,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("past-kv bench failed: {e:#}");
            return ExitCode::from(3);
        }
    };

    println!(
        "no-cache  {:>3} tokens  avg {:>7.1} ms   (min {:.1}, max {:.1}, over {} runs)",
        args.max_tokens,
        nc.avg_ms(),
        nc.min_ms(),
        nc.max_ms(),
        nc.n
    );
    println!(
        "past-kv   {:>3} tokens  avg {:>7.1} ms   (min {:.1}, max {:.1}, over {} runs)",
        args.max_tokens,
        pk.avg_ms(),
        pk.min_ms(),
        pk.max_ms(),
        pk.n
    );
    let delta_ms = pk.avg_ms() - nc.avg_ms();
    let delta_pct = 100.0 * delta_ms / nc.avg_ms();
    println!("delta     {:+.1} ms  ({:+.1}% wall-clock)", delta_ms, delta_pct);

    // Record both runs into the §40 perf DB so future runs can
    // detect regressions.  A failure here doesn't abort the
    // bench — the DB is a convenience, not a correctness
    // requirement.
    if let Err(e) = record_perfdb(
        &nc,
        &pk,
        &args.no_cache,
        &args.past_kv,
        args.max_tokens,
        &model_dir,
    ) {
        eprintln!("perfdb record failed (non-fatal): {e:#}");
    }

    ExitCode::SUCCESS
}

/// Persist both bench runs into
/// `cognition_llm::perfdb::open_default()` — `$HOME/.cognition/perf.json`.
/// One record per (engine, path) pair; `configuration` carries the
/// prompt + max-tokens + runs shape so future queries can filter
/// on shape-comparable rows.
fn record_perfdb(
    nc: &BenchStats,
    pk: &BenchStats,
    no_cache_path: &PathBuf,
    past_kv_path: &PathBuf,
    max_tokens: u32,
    model_dir: &PathBuf,
) -> Result<()> {
    let db = perfdb::open_default().context("open perfdb")?;
    let device = format!(
        "{}-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    let cognition_t5_pkg = env!("CARGO_PKG_VERSION").to_string();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .ok();
    let model_artifact = model_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    let cfg = format!("max_tokens={max_tokens}");

    // Both engines are wasm components loaded through the same
    // wasmtime satisfier — treat them as distinct "engine
    // versions" by the wasm path so runs stay separable.
    for (engine_name, stats, path) in [
        ("cognition.t5.no-cache", nc, no_cache_path),
        ("cognition.t5.past-kv", pk, past_kv_path),
    ] {
        let version = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();
        let avg_secs = stats.avg.as_secs_f64();
        let tps = if avg_secs > 0.0 {
            Some(max_tokens as f64 / avg_secs)
        } else {
            None
        };
        db.insert(PerfRecord {
            key: PerfKey {
                engine: engine_name.into(),
                engine_version: version,
                model_artifact: model_artifact.clone(),
                device_fingerprint: device.clone(),
                runtime_version: cognition_t5_pkg.clone(),
                configuration: cfg.clone(),
            },
            measurement: PerfMeasurement {
                decode_tokens_per_sec: tps,
                first_token_latency_ns: Some(
                    stats.avg.as_nanos() as u64
                ),
                ..PerfMeasurement::empty()
            },
            stamp_ns: stamp,
        });
    }
    Ok(())
}
