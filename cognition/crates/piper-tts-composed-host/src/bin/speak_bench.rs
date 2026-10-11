//! #794 slice 3 — benchmark driver for the persistent-Instance
//! decision.  Loops N synth calls through
//! `ComposedPiperSynthesizer` (the path that has the cache) and
//! prints the per-call timing breakdown the library emits when
//! `PIPER_COMPOSED_TIMING=1` is set.
//!
//! Usage — run TWO passes and compare:
//!
//! ```text
//! # Baseline: per-call fresh Store + Instance (default path)
//! PIPER_COMPOSED_TIMING=1 \
//!   ./target/release/speak-bench --iterations 10
//!
//! # Persistent-Instance path (this session's #794 slice 2)
//! PIPER_COMPOSED_TIMING=1 PIPER_COMPOSED_PERSISTENT_INSTANCE=1 \
//!   ./target/release/speak-bench --iterations 10
//! ```
//!
//! The library-side probe writes one line per call to stderr:
//!
//! ```text
//! piper-composed-host timing: state=X.XXms instantiate=Y.YYms guest=Z.ZZms total=W.WWms
//! ```
//!
//! Under persistent-Instance mode, `state` + `instantiate`
//! should drop to ~0 after the first call (the CachedSession
//! is reused).  If `guest` also drops meaningfully — because
//! the ORT session table persists across calls — the
//! wasmos-host-primitives-w48 investigation earlier this arc
//! is confirmed.  If `guest` stays flat, the guest is
//! re-triggering `inf::load` every call and the follow-on
//! guest-side change is what actually matters.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Parser;
use cognition_audio::{SpeechOptions, SpeechSynthesizer};

use piper_tts_composed_host::ComposedPiperSynthesizer;

#[derive(Parser, Debug)]
#[command(name = "speak-bench", about = "Persistent-Instance benchmark for the composed Piper embedder")]
struct Args {
    /// Path to the composed Piper wasm.  Default matches the
    /// main CLI: `dist/piper.static-table.wasm`.
    #[arg(long)]
    component: Option<PathBuf>,

    /// Directory containing per-model bundles.  Same
    /// convention as the main CLI.  Default `~/git/cognition-models`.
    #[arg(long)]
    model_dir: Option<PathBuf>,

    /// Text to synthesize.  Kept short so per-call guest work
    /// stays small enough to see host-side amortization.
    #[arg(long, default_value = "The quick brown fox jumps over the lazy dog.")]
    text: String,

    /// Number of back-to-back synth calls to make.  10 is
    /// enough to see the trend without waiting too long; bump
    /// for statistical smoothness.
    #[arg(long, default_value_t = 10)]
    iterations: usize,

    /// Include the first call in the aggregate mean (default
    /// off — the first call bears full cold-start cost even
    /// under persistent-Instance because the cache is empty).
    #[arg(long)]
    include_first: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let component = args
        .component
        .clone()
        .unwrap_or_else(|| PathBuf::from("dist/piper.static-table.wasm"));
    let model_dir = args.model_dir.clone().unwrap_or_else(|| {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("git/cognition-models"))
            .unwrap_or_else(|| PathBuf::from("cognition-models"))
    });

    let mode = if std::env::var_os("PIPER_COMPOSED_PERSISTENT_INSTANCE").is_some() {
        "persistent-Instance (opt-in cache)"
    } else {
        "per-call fresh Store (default)"
    };
    println!("== speak-bench (#794 timing) ==");
    println!("mode:          {mode}");
    println!("component:     {}", component.display());
    println!("model-dir:     {}", model_dir.display());
    println!("text:          {:?}", args.text);
    println!("iterations:    {}", args.iterations);
    println!();

    let synth = ComposedPiperSynthesizer::new(component, model_dir)
        .context("build ComposedPiperSynthesizer")?;
    let opts = SpeechOptions {
        model: "piper".into(),
        voice: "piper-voice".into(),
        response_format: "wav".into(),
        speed: 1.0,
    };

    let mut wall_times_ms = Vec::with_capacity(args.iterations);
    for i in 0..args.iterations {
        let t0 = Instant::now();
        let audio = synth
            .synthesize(&args.text, &opts)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("iteration {i} synthesize"))?;
        let wall = t0.elapsed().as_secs_f64() * 1000.0;
        wall_times_ms.push(wall);
        println!(
            "iter {i:>3}: wall={wall:>7.2}ms  bytes={} mime={}",
            audio.bytes.len(),
            audio.content_type,
        );
    }

    println!();
    let (start_idx, label) = if args.include_first {
        (0, "all iterations")
    } else {
        (1, "after warmup (first iter excluded)")
    };
    if start_idx < wall_times_ms.len() {
        let slice = &wall_times_ms[start_idx..];
        let n = slice.len() as f64;
        let mean = slice.iter().sum::<f64>() / n;
        let min = slice.iter().copied().fold(f64::INFINITY, f64::min);
        let max = slice.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        println!("== summary ({label}) ==");
        println!("iterations:    {}", slice.len());
        println!("mean wall:     {mean:>7.2}ms");
        println!("min wall:      {min:>7.2}ms");
        println!("max wall:      {max:>7.2}ms");
    }
    Ok(())
}
