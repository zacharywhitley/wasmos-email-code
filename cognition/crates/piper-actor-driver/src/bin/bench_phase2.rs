//! Piper-on-Girder Phase 2 bench harness.
//!
//! Runs N iterations of the five-actor pipeline against a real
//! voice fixture + reports per-iteration wall-clock for both
//! serial ([`Phase2Pipeline::synthesize`]) and parallel
//! ([`Phase2Pipeline::synthesize_parallel`]) dispatch. Compares
//! means so a user can see the wall-clock win the parallel
//! path delivers at a given pool size.
//!
//! # Usage
//!
//! ```text
//! cargo run --release -p piper-actor-driver --bin piper-actor-bench-phase2 -- \
//!     --model-dir /path/to/piper/voice \
//!     --iterations 5 \
//!     --pool-size 2 \
//!     --text "Hello world. This is Phase 2. Faster with a bigger pool."
//! ```
//!
//! Requires the four Phase 2 actor .wasm files built via
//! `cargo component build -p <actor>` in each standalone crate
//! (phonemize-actor, id-build-actor, warm-session-actor,
//! stitcher-actor, driver-actor) — the bench walks the
//! `crates/<actor>/target/wasm32-wasip1/release/` directories
//! to find them. Missing wasm → clean exit with a "build
//! these first" message.
//!
//! # Metrics reported per mode
//!
//!   * mean / min / max / p50 / p95 / p99 (ms)
//!   * total wall-clock across all iterations
//!   * effective iterations/second
//!
//! Plus a final speedup line: `parallel/serial = mean_ratio`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};

use piper_actor_driver::phase2::{
    Phase2ActorPaths, Phase2Config, Phase2Pipeline,
};

struct Args {
    model_dir: PathBuf,
    iterations: usize,
    pool_size: u32,
    text: String,
    load_map_from_config: bool,
}

fn parse_args() -> Result<Args> {
    let mut model_dir: Option<PathBuf> = None;
    let mut iterations: usize = 5;
    let mut pool_size: u32 = 2;
    let mut text: Option<String> = None;
    let mut load_map_from_config = true;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--model-dir" => {
                model_dir = Some(it.next().context("--model-dir needs a value")?.into());
            }
            "--iterations" => {
                iterations = it
                    .next()
                    .context("--iterations needs a value")?
                    .parse()
                    .context("--iterations must be usize")?;
                if iterations == 0 {
                    bail!("--iterations must be >= 1");
                }
            }
            "--pool-size" => {
                pool_size = it
                    .next()
                    .context("--pool-size needs a value")?
                    .parse()
                    .context("--pool-size must be u32")?;
                if pool_size == 0 {
                    bail!("--pool-size must be >= 1");
                }
            }
            "--text" => {
                text = Some(it.next().context("--text needs a value")?);
            }
            "--no-config-map" => {
                // Fall back to id-build byte-cast stub — useful
                // when the voice directory has no config.json OR
                // to isolate the stub-vs-real-map perf delta.
                load_map_from_config = false;
            }
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => bail!("unknown arg: {other}"),
        }
    }
    Ok(Args {
        model_dir: model_dir.context("--model-dir is required")?,
        iterations,
        pool_size,
        text: text.unwrap_or_else(|| {
            "Hello world. This is Phase 2. Faster with a bigger pool.".into()
        }),
        load_map_from_config,
    })
}

fn print_usage() {
    eprintln!(
        "\
usage: piper-actor-bench-phase2 --model-dir DIR [options]

required:
  --model-dir DIR       Directory holding Piper voice model.onnx +
                        config.json (config.json only needed when
                        --no-config-map is NOT set).

optional:
  --iterations N        Iterations per mode (serial + parallel).
                        Default: 5.
  --pool-size N         Warm-session pool slots. Default: 2.
  --text \"...\"          Text to synthesise per iteration.
                        Default: 3-sentence bench string.
  --no-config-map       Skip config.json phoneme_id_map wiring +
                        fall back to id-build byte-cast stub.
  --help, -h            Show this help.

Phase 2 actor wasm bundles are expected at:
  crates/<name>-actor/target/wasm32-wasip1/release/<name>_actor.wasm
Build each with `cargo component build` in the actor's standalone
workspace before running this bench.
"
    );
}

fn wasm_paths() -> Result<Phase2ActorPaths> {
    let root: PathBuf = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(|q| q.to_path_buf()))
        .and_then(|p| p.parent().map(|q| q.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let crates = root.join("crates");
    let paths = Phase2ActorPaths {
        driver_wasm: crates
            .join("driver-actor/target/wasm32-wasip1/release/driver_actor.wasm"),
        phonemize_wasm: crates
            .join("phonemize-actor/target/wasm32-wasip1/release/phonemize_actor.wasm"),
        id_build_wasm: crates
            .join("id-build-actor/target/wasm32-wasip1/release/id_build_actor.wasm"),
        warm_session_wasm: crates
            .join("warm-session-actor/target/wasm32-wasip1/release/warm_session_actor.wasm"),
        stitcher_wasm: crates
            .join("stitcher-actor/target/wasm32-wasip1/release/stitcher_actor.wasm"),
    };
    for (name, p) in [
        ("driver", &paths.driver_wasm),
        ("phonemize", &paths.phonemize_wasm),
        ("id-build", &paths.id_build_wasm),
        ("warm-session", &paths.warm_session_wasm),
        ("stitcher", &paths.stitcher_wasm),
    ] {
        if !p.is_file() {
            bail!(
                "{name}-actor wasm missing at {}\n  \
                 build it with: cargo component build --release \
                 in crates/{name}-actor/",
                p.display()
            );
        }
    }
    Ok(paths)
}

fn percentile(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let n = sorted_ms.len();
    let rank = ((p / 100.0) * (n as f64)).ceil() as usize;
    sorted_ms[rank.saturating_sub(1).min(n - 1)]
}

struct Stats {
    mean_ms: f64,
    min_ms: f64,
    max_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    total_ms: f64,
    per_sec: f64,
}

fn summarize(label: &str, samples: &[f64]) -> Stats {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let total: f64 = samples.iter().sum();
    let mean = total / samples.len() as f64;
    let min = *sorted.first().unwrap_or(&0.0);
    let max = *sorted.last().unwrap_or(&0.0);
    let p50 = percentile(&sorted, 50.0);
    let p95 = percentile(&sorted, 95.0);
    let p99 = percentile(&sorted, 99.0);
    let per_sec = if total > 0.0 {
        (samples.len() as f64) * 1000.0 / total
    } else {
        0.0
    };
    println!(
        "  {label:8} mean={mean:.1} min={min:.1} max={max:.1} \
         p50={p50:.1} p95={p95:.1} p99={p99:.1}  \
         total={total:.1}ms  {per_sec:.2} req/s",
    );
    Stats {
        mean_ms: mean,
        min_ms: min,
        max_ms: max,
        p50_ms: p50,
        p95_ms: p95,
        p99_ms: p99,
        total_ms: total,
        per_sec,
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let model_path = args.model_dir.join("model.onnx");
    if !model_path.is_file() {
        bail!("model.onnx missing at {}", model_path.display());
    }

    let paths = wasm_paths()?;

    println!(
        "piper-actor-bench-phase2:\n  \
         model-dir  = {}\n  \
         iterations = {}\n  \
         pool-size  = {}\n  \
         text       = {:?}\n  \
         config-map = {}",
        args.model_dir.display(),
        args.iterations,
        args.pool_size,
        args.text,
        if args.load_map_from_config { "enabled" } else { "disabled (byte-cast stub)" },
    );

    let mut config = Phase2Config::en_us_lessac_medium(&args.model_dir, &model_path);
    config.warm_session_pool_size = args.pool_size;
    if args.load_map_from_config {
        config = config
            .with_phoneme_id_map_from_config()
            .context("loading phoneme_id_map from config.json")?;
    }

    let pipeline = Phase2Pipeline::spawn(paths, config).await?;
    println!("  spawn        done");
    let t0 = Instant::now();
    pipeline.warm().await?;
    println!("  warm all     done in {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);

    // ── serial ──────────────────────────────────────────
    println!("\n[serial]");
    let mut serial_ms = Vec::with_capacity(args.iterations);
    for i in 0..args.iterations {
        let t0 = Instant::now();
        let chunks = pipeline.synthesize(&args.text).await?;
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        serial_ms.push(ms);
        println!(
            "  iter {:>3}   {:.1} ms  chunks={}  total_samples={}",
            i,
            ms,
            chunks.len(),
            chunks.iter().map(|(_, p)| p.len()).sum::<usize>(),
        );
    }
    let serial = summarize("serial", &serial_ms);

    // ── parallel ────────────────────────────────────────
    println!("\n[parallel]");
    let mut parallel_ms = Vec::with_capacity(args.iterations);
    for i in 0..args.iterations {
        let t0 = Instant::now();
        let chunks = pipeline.synthesize_parallel(&args.text).await?;
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        parallel_ms.push(ms);
        println!(
            "  iter {:>3}   {:.1} ms  chunks={}  total_samples={}",
            i,
            ms,
            chunks.len(),
            chunks.iter().map(|(_, p)| p.len()).sum::<usize>(),
        );
    }
    let parallel = summarize("parallel", &parallel_ms);

    // ── comparison ──────────────────────────────────────
    println!("\n[compare]");
    if parallel.mean_ms > 0.0 {
        let mean_speedup = serial.mean_ms / parallel.mean_ms;
        let p50_speedup = serial.p50_ms / parallel.p50_ms.max(f64::EPSILON);
        let p95_speedup = serial.p95_ms / parallel.p95_ms.max(f64::EPSILON);
        let mean_delta = serial.mean_ms - parallel.mean_ms;
        let total_delta = serial.total_ms - parallel.total_ms;
        println!(
            "  mean-speedup   = {mean_speedup:.2}x  \
             (parallel saved {mean_delta:+.1} ms/iter)"
        );
        println!("  p50-speedup    = {p50_speedup:.2}x");
        println!("  p95-speedup    = {p95_speedup:.2}x");
        println!(
            "  p99            = serial {:.1} ms  vs parallel {:.1} ms",
            serial.p99_ms, parallel.p99_ms
        );
        println!(
            "  wall-clock     = serial {:.1} ms  vs parallel {:.1} ms  \
             (saved {total_delta:+.1} ms across {} iters)",
            serial.total_ms, parallel.total_ms, args.iterations
        );
        println!(
            "  throughput     = {:.2}x  ({:.2} vs {:.2} req/s)",
            parallel.per_sec / serial.per_sec.max(f64::EPSILON),
            parallel.per_sec,
            serial.per_sec
        );
        println!(
            "  best-iter min  = serial {:.1} ms  vs parallel {:.1} ms",
            serial.min_ms, parallel.min_ms
        );
        println!(
            "  worst-iter max = serial {:.1} ms  vs parallel {:.1} ms",
            serial.max_ms, parallel.max_ms
        );
    }

    pipeline.release_all().await;
    Ok(())
}

// Small silence-the-warning guard — `Path` is only used inside
// helpers, but a doc-example above references it and clippy
// grumbles otherwise.
#[allow(dead_code)]
fn _touch_path_type(_: &Path) {}
