//! Piper-on-Girder Phase 1 bench harness.
//!
//! Runs one warm + N synthesize iterations against a
//! `warm-session-actor` spawned via the Piper-on-Girder driver.
//! Measures:
//!
//! * cold-warm elapsed (one-shot; the ~800 ms we're trying to
//!   amortise per the #794 baseline).
//! * per-synthesize elapsed (steady-state; should be << warm if
//!   the actor is correctly caching the ORT Session).
//!
//! Usage:
//!
//! ```text
//! cargo run --release -p piper-actor-driver --bin piper-actor-bench -- \
//!     --wasm crates/warm-session-actor/target/wasm32-wasip1/release/warm_session_actor.wasm \
//!     --model /path/to/piper/en_US-libritts-high/model.onnx \
//!     --iterations 10
//! ```
//!
//! Emits a summary line matching the #794 baseline format so the
//! two runs are directly comparable.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use cognition_perfdb::{self as perfdb, PerfDatabase, PerfKey, PerfMeasurement, PerfRecord};
use piper_actor_driver::{Driver, Pool};

struct Args {
    wasm: PathBuf,
    model: PathBuf,
    iterations: usize,
    concurrency: usize,
    /// Optional Piper voice config.json (`{voice}.onnx.json`).
    /// When set + `--phonemes` is present, the bench runs real
    /// phonemes_to_ids on the voice's `phoneme_id_map` instead
    /// of the dummy 0..40 sequence.
    voice_config: Option<PathBuf>,
    /// Optional IPA phoneme string to feed the model.  Ignored
    /// unless `--voice-config` is also set.
    phonemes: Option<String>,
    /// When set, use the multi-voice `Pool` API instead of the
    /// single-actor `Driver`.  Demonstrates the pool code path
    /// end-to-end; without a 2nd voice fixture on disk it runs
    /// single-voice (which still exercises the pool ensure/route
    /// paths).  Voice name defaults to "default".
    use_pool: bool,
    /// Second voice model — activates cross-voice Pool bench.
    /// Requires --use-pool.  Bench alternates between voice 1 and
    /// voice 2 per wave; measures whether the per-session Mutex
    /// pattern releases cross-voice parallelism inside ORT.
    model2: Option<PathBuf>,
    /// Voice name for the second voice.  Defaults to "voice2" if
    /// --model2 is set and this isn't.
    voice2_name: Option<String>,
    /// Pipe-separated phoneme fragments.  When set, the bench
    /// streams: splits on `|`, phonemizes each fragment against
    /// the voice's phoneme_id_map, dispatches N synthesize
    /// requests, reports per-chunk time so a caller can measure
    /// time-to-first-audio-chunk (streaming latency) vs
    /// time-to-final-chunk.  Overrides --phonemes when set.
    stream_chunks: Option<String>,
}

fn parse_args() -> Result<Args> {
    let mut wasm: Option<PathBuf> = None;
    let mut model: Option<PathBuf> = None;
    let mut iterations: usize = 10;
    let mut concurrency: usize = 1;
    let mut voice_config: Option<PathBuf> = None;
    let mut phonemes: Option<String> = None;
    let mut use_pool = false;
    let mut model2: Option<PathBuf> = None;
    let mut voice2_name: Option<String> = None;
    let mut stream_chunks: Option<String> = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--wasm" => wasm = Some(it.next().context("--wasm needs a value")?.into()),
            "--model" => model = Some(it.next().context("--model needs a value")?.into()),
            "--iterations" => {
                iterations = it
                    .next()
                    .context("--iterations needs a value")?
                    .parse()
                    .context("--iterations must be usize")?;
            }
            "--concurrency" => {
                concurrency = it
                    .next()
                    .context("--concurrency needs a value")?
                    .parse()
                    .context("--concurrency must be usize")?;
                if concurrency == 0 {
                    anyhow::bail!("--concurrency must be >= 1");
                }
            }
            "--voice-config" => {
                voice_config = Some(
                    it.next().context("--voice-config needs a value")?.into(),
                );
            }
            "--phonemes" => {
                phonemes = Some(it.next().context("--phonemes needs a value")?);
            }
            "--use-pool" => {
                use_pool = true;
            }
            "--model2" => {
                model2 = Some(it.next().context("--model2 needs a value")?.into());
            }
            "--voice2-name" => {
                voice2_name = Some(it.next().context("--voice2-name needs a value")?);
            }
            "--stream-chunks" => {
                stream_chunks = Some(
                    it.next().context("--stream-chunks needs a value")?,
                );
            }
            other => anyhow::bail!("unknown arg: {other}"),
        }
    }
    Ok(Args {
        wasm: wasm.context("--wasm is required")?,
        model: model.context("--model is required")?,
        iterations,
        concurrency,
        voice_config,
        phonemes,
        use_pool,
        model2,
        voice2_name,
        stream_chunks,
    })
}

/// A pre-phonemized token sequence roughly matching "quick brown
/// fox".  Fallback when `--voice-config` + `--phonemes` aren't set;
/// closes the "77 ms was on dummy inputs" caveat by giving the
/// bench a real-token option, not by making dummy IDs realistic.
fn dummy_input_ids() -> Vec<i64> {
    (0..40i64).collect()
}

/// Real phonemes_to_ids using the voice's own `phoneme_id_map`.
/// Emits [BOS, PAD, (phoneme_ids PAD)*, EOS] — same shape the
/// reference Piper pipeline (`cognition-piper::phonemes_to_ids`)
/// produces.  Multi-codepoint phonemes and combining marks are
/// looked up one codepoint at a time; unknown codepoints are
/// silently skipped.
fn phonemes_to_ids(
    phonemes: &str,
    map: &std::collections::HashMap<String, Vec<i64>>,
) -> Result<Vec<i64>> {
    let bos = map.get("^").context("phoneme_id_map missing '^' (BOS)")?.clone();
    let eos = map.get("$").context("phoneme_id_map missing '$' (EOS)")?.clone();
    let pad = map.get("_").context("phoneme_id_map missing '_' (PAD)")?.clone();
    let mut out: Vec<i64> = Vec::with_capacity(phonemes.chars().count() * 2 + 4);
    out.extend_from_slice(&bos);
    out.extend_from_slice(&pad);
    for ch in phonemes.chars() {
        let mut buf = [0u8; 4];
        let key = ch.encode_utf8(&mut buf);
        if let Some(ids) = map.get(key.as_ref() as &str) {
            out.extend_from_slice(ids);
            out.extend_from_slice(&pad);
        }
    }
    out.extend_from_slice(&eos);
    Ok(out)
}

/// Parse the voice's `phoneme_id_map` out of `voice.onnx.json`.
fn load_phoneme_id_map(
    path: &std::path::Path,
) -> Result<std::collections::HashMap<String, Vec<i64>>> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("read {}", path.display()))?;
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).with_context(|| "parse voice config json")?;
    let map = json
        .get("phoneme_id_map")
        .context("voice config missing phoneme_id_map")?
        .as_object()
        .context("phoneme_id_map is not an object")?;
    let mut out = std::collections::HashMap::with_capacity(map.len());
    for (k, v) in map {
        let ids: Vec<i64> = v
            .as_array()
            .context("phoneme_id_map entry not an array")?
            .iter()
            .filter_map(|x| x.as_i64())
            .collect();
        out.insert(k.clone(), ids);
    }
    Ok(out)
}

/// Persist one run's aggregate into `cognition_llm::perfdb`'s
/// default per-user store (`$HOME/.cognition/perf.json`). Piper's
/// wall-clock synth cost maps onto the perfdb schema as:
///
/// - `decode_tokens_per_sec` — synth calls/sec (throughput_rps).
/// - `first_token_latency_ns` — mean per-call latency in ns.
/// - `load_time_ns` — warm elapsed (cold spawn + graph load).
///
/// Not a semantic perfect fit (piper doesn't decode tokens) but
/// the numeric slots are honest wall-clock aggregates the §38
/// planner can consult for engine ranking.  Non-fatal on failure.
fn record_perfdb(
    args: &Args,
    warm_ms: f64,
    mean_call_ms: f64,
    p50_call_ms: f64,
    p95_call_ms: f64,
    throughput_rps: f64,
) -> Result<()> {
    let _ = p50_call_ms;
    let _ = p95_call_ms;
    let db = perfdb::open_default().context("open perfdb")?;
    let device = format!(
        "{}-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .ok();
    let model_artifact = args
        .model
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    let cfg = format!(
        "iterations={}, concurrency={}",
        args.iterations, args.concurrency
    );
    db.insert(PerfRecord {
        key: PerfKey {
            engine: "cognition.piper-on-girder".into(),
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            model_artifact,
            device_fingerprint: device,
            runtime_version: String::new(),
            configuration: cfg,
        },
        measurement: PerfMeasurement {
            load_time_ns: Some((warm_ms * 1_000_000.0) as u64),
            decode_tokens_per_sec: Some(throughput_rps),
            first_token_latency_ns: Some((mean_call_ms * 1_000_000.0) as u64),
            ..PerfMeasurement::empty()
        },
        stamp_ns: stamp,
    });
    Ok(())
}

/// p-th percentile (0-100) via nearest-rank on a sorted samples
/// slice.  Small enough that a proper crate isn't warranted for
/// the pilot.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let n = sorted.len();
    let rank = ((p / 100.0) * (n as f64)).ceil() as usize;
    let idx = rank.saturating_sub(1).min(n - 1);
    sorted[idx]
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    println!(
        "piper-actor-bench: wasm={}  model={}  iterations={}  concurrency={}",
        args.wasm.display(),
        args.model.display(),
        args.iterations,
        args.concurrency,
    );

    // Either single-actor Driver (default) or multi-voice Pool
    // (--use-pool).  Pool runs single-voice too — same code path
    // the multi-voice serving would take, just with n=1 today.
    enum Mode {
        Driver(std::sync::Arc<Driver>),
        Pool(std::sync::Arc<Pool>, String, PathBuf),
    }
    let (mode, warm_ms) = if args.use_pool {
        let pool = std::sync::Arc::new(Pool::new(&args.wasm).context("Pool::new")?);
        let voice = "default".to_string();
        let t0 = std::time::Instant::now();
        let _ = pool.ensure(&voice, &args.model).await?;
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("  pool voices: {}  (ensure+warm elapsed {:.2} ms)", pool.voice_count(), ms);
        (Mode::Pool(pool, voice, args.model.clone()), ms)
    } else {
        let driver = std::sync::Arc::new(
            Driver::spawn("piper-actor-bench", &args.wasm, &args.model)
                .await
                .context("Driver::spawn")?,
        );
        println!("  spawn OK");
        let warm = driver.warm().await.context("warm")?;
        let ms = warm.as_secs_f64() * 1000.0;
        (Mode::Driver(driver), ms)
    };
    println!("  warm elapsed: {:>8.2} ms", warm_ms);

    // Real phonemization when both --voice-config + --phonemes are
    // set; otherwise the pilot's original dummy-id sequence.  Closes
    // the "77 ms was on dummy inputs" caveat from Phase 1 by giving
    // deployments an on-ramp to real inputs without changing the
    // actor wire format.
    let raw_ids = match (&args.voice_config, &args.phonemes) {
        (Some(config), Some(phon)) => {
            let map = load_phoneme_id_map(config)
                .context("load voice phoneme_id_map")?;
            let ids = phonemes_to_ids(phon, &map)
                .context("phonemes_to_ids on voice map")?;
            println!(
                "  phoneme mode: {} ids from {} chars of IPA",
                ids.len(),
                phon.chars().count()
            );
            ids
        }
        _ => {
            println!("  phoneme mode: dummy 0..40 (pass --voice-config + --phonemes for real ids)");
            dummy_input_ids()
        }
    };
    let input_ids = std::sync::Arc::new(raw_ids);
    let input_lengths = std::sync::Arc::new(vec![input_ids.len() as i64]);
    let scales = std::sync::Arc::new(vec![0.667f32, 1.0, 0.8]);

    // The bench runs in "waves": each wave fires `concurrency`
    // synthesize requests via tokio::spawn, then awaits them all
    // before starting the next wave.  `iterations` = wave count.
    // With --concurrency 1 this reduces to the pre-existing
    // sequential loop.  Under higher concurrency, Girder's mailbox
    // is the point being exercised: it serialises turns on the
    // actor, so throughput is capped at 1/latency for a single
    // actor, but the driver's tokio side never blocks.
    let mut all_samples: Vec<f64> = Vec::with_capacity(args.iterations * args.concurrency);
    let mut last_pcm_len = 0usize;
    let total_start = std::time::Instant::now();

    for wave in 0..args.iterations {
        let wave_start = std::time::Instant::now();
        let mut handles = Vec::with_capacity(args.concurrency);
        for _ in 0..args.concurrency {
            let ids = input_ids.clone();
            let lens = input_lengths.clone();
            let sc = scales.clone();
            let m_ref: Box<dyn Fn() -> tokio::task::JoinHandle<_> + Send> = match &mode {
                Mode::Driver(d) => {
                    let d = d.clone();
                    let ids = ids.clone();
                    let lens = lens.clone();
                    let sc = sc.clone();
                    Box::new(move || {
                        let d = d.clone();
                        let ids = ids.clone();
                        let lens = lens.clone();
                        let sc = sc.clone();
                        tokio::spawn(async move { d.synthesize(&ids, &lens, &sc).await })
                    })
                }
                Mode::Pool(p, voice, model_path) => {
                    let p = p.clone();
                    let voice = voice.clone();
                    let model_path = model_path.clone();
                    let ids = ids.clone();
                    let lens = lens.clone();
                    let sc = sc.clone();
                    Box::new(move || {
                        let p = p.clone();
                        let voice = voice.clone();
                        let model_path = model_path.clone();
                        let ids = ids.clone();
                        let lens = lens.clone();
                        let sc = sc.clone();
                        tokio::spawn(async move {
                            p.synthesize(&voice, &model_path, &ids, &lens, &sc).await
                        })
                    })
                }
            };
            handles.push(m_ref());
        }
        for (i, h) in handles.into_iter().enumerate() {
            let (pcm, elapsed) =
                h.await
                    .with_context(|| format!("wave {wave} slot {i} join"))?
                    .with_context(|| format!("wave {wave} slot {i} synthesize"))?;
            last_pcm_len = pcm.len();
            all_samples.push(elapsed.as_secs_f64() * 1000.0);
        }
        let wave_elapsed = wave_start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "  wave {:>2}: wall {:>7.2} ms  ({} req)",
            wave, wave_elapsed, args.concurrency
        );
    }

    let total_wall = total_start.elapsed().as_secs_f64();

    // Per-call latency stats over every synth request that ran.
    // Under concurrency > 1 each per-call elapsed measures
    // (call_started → reply) — includes time spent waiting on the
    // mailbox behind earlier same-wave requests.  That's what we
    // want to see: p95/p99 tell the tail-latency story mailbox
    // serialisation imposes.
    let mut sorted = all_samples.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len() as f64;
    let mean = sorted.iter().sum::<f64>() / n;
    let min = *sorted.first().unwrap();
    let max = *sorted.last().unwrap();
    let p50 = percentile(&sorted, 50.0);
    let p95 = percentile(&sorted, 95.0);
    let p99 = percentile(&sorted, 99.0);

    let total_reqs = all_samples.len();
    let throughput_rps = total_reqs as f64 / total_wall;

    println!();
    println!("  ── summary ────────────────────────────────");
    println!("  warm       : {:>7.2} ms", warm_ms);
    println!(
        "  waves      : {}   concurrency: {}   total reqs: {}",
        args.iterations, args.concurrency, total_reqs
    );
    println!("  wall       : {:>7.2} s   throughput: {:>6.2} req/s", total_wall, throughput_rps);
    println!(
        "  per-call ms: mean {:>7.2}  min {:>7.2}  max {:>7.2}",
        mean, min, max
    );
    println!(
        "  per-call ms: p50  {:>7.2}  p95  {:>7.2}  p99  {:>7.2}",
        p50, p95, p99
    );
    println!("  pcm        : {} samples/req (last)", last_pcm_len);

    // Record into §40 perf DB so future runs surface regressions.
    // Non-fatal — a DB failure prints a diagnostic and moves on.
    if let Err(e) = record_perfdb(&args, warm_ms, mean, p50, p95, throughput_rps) {
        eprintln!("perfdb record failed (non-fatal): {e:#}");
    }

    // === CROSS-VOICE PASS (optional) ===
    //
    // If --use-pool + --model2, spawn a 2nd voice actor and run
    // an interleaved wave.  Uses the same IDs / lengths / scales
    // for both voices so we're measuring the pool + satisfier's
    // cross-voice parallelism, not per-voice model variation.
    if let (Mode::Pool(pool, _, model_path), Some(m2)) = (&mode, &args.model2) {
        let voice2 = args.voice2_name.clone().unwrap_or_else(|| "voice2".to_string());
        let warm2_start = std::time::Instant::now();
        let _ = pool.ensure(&voice2, m2).await?;
        let warm2_ms = warm2_start.elapsed().as_secs_f64() * 1000.0;
        println!();
        println!("  === cross-voice ===");
        println!("  voice2 ensure+warm: {:>7.2} ms", warm2_ms);
        println!("  pool voice count  : {}", pool.voice_count());

        let mut cross_samples: Vec<f64> = Vec::with_capacity(args.iterations * 2);
        let cross_start = std::time::Instant::now();
        for wave in 0..args.iterations {
            let ws = std::time::Instant::now();
            let v1 = "default".to_string();
            let ids1 = input_ids.clone();
            let lens1 = input_lengths.clone();
            let sc1 = scales.clone();
            let mp1 = model_path.clone();
            let p1 = pool.clone();
            let h1 = tokio::spawn(async move {
                p1.synthesize(&v1, &mp1, &ids1, &lens1, &sc1).await
            });
            let v2 = voice2.clone();
            let ids2 = input_ids.clone();
            let lens2 = input_lengths.clone();
            let sc2 = scales.clone();
            let mp2 = m2.clone();
            let p2 = pool.clone();
            let h2 = tokio::spawn(async move {
                p2.synthesize(&v2, &mp2, &ids2, &lens2, &sc2).await
            });
            let (r1, r2) = tokio::join!(h1, h2);
            let (_p1, e1) = r1.context("cross wave join 1")?.context("cross wave 1")?;
            let (_p2, e2) = r2.context("cross wave join 2")?.context("cross wave 2")?;
            cross_samples.push(e1.as_secs_f64() * 1000.0);
            cross_samples.push(e2.as_secs_f64() * 1000.0);
            println!(
                "  wave {:>2} cross: wall {:>7.2} ms (2 req across 2 voices)",
                wave,
                ws.elapsed().as_secs_f64() * 1000.0
            );
        }
        let cross_wall = cross_start.elapsed().as_secs_f64();
        let mut sorted = cross_samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = sorted.len();
        let mean = sorted.iter().sum::<f64>() / n as f64;
        let min = *sorted.first().unwrap();
        let max = *sorted.last().unwrap();
        let p50 = percentile(&sorted, 50.0);
        let p95 = percentile(&sorted, 95.0);
        println!();
        println!("  ── cross-voice summary ────────────────");
        println!("  reqs       : {}   wall: {:>7.2} s", n, cross_wall);
        println!("  throughput : {:>7.2} req/s", n as f64 / cross_wall);
        println!("  per-call ms: mean {:>7.2}  min {:>7.2}  max {:>7.2}", mean, min, max);
        println!("  per-call ms: p50  {:>7.2}  p95  {:>7.2}", p50, p95);
    }

    // === STREAMING PASS (optional) ===
    //
    // Client-side sentence-level streaming: split the phoneme
    // input on `|` and dispatch one synthesize per fragment.
    // Piper's VITS decoder doesn't emit partial audio mid-decode
    // (single forward pass per input), so true model-level
    // streaming isn't available — but sentence-level streaming
    // is what real Piper deployments use anyway (composed lane's
    // synthesize_chunks uses the same pattern).  Measures
    // time-to-first-chunk (perceived latency) vs
    // time-to-final-chunk.
    if let Some(chunks_arg) = &args.stream_chunks {
        let (Some(config), Mode::Pool(pool, voice, model_path)) =
            (&args.voice_config, &mode)
        else {
            anyhow::bail!(
                "--stream-chunks requires --use-pool + --voice-config"
            );
        };
        let map = load_phoneme_id_map(config)?;
        let fragments: Vec<&str> = chunks_arg.split('|').map(str::trim).collect();
        println!();
        println!("  === streaming synth ===");
        println!("  {} fragments", fragments.len());
        let stream_start = std::time::Instant::now();
        let mut per_chunk_ms: Vec<f64> = Vec::with_capacity(fragments.len());
        let mut per_chunk_pcm: Vec<usize> = Vec::with_capacity(fragments.len());
        for (i, frag) in fragments.iter().enumerate() {
            let ids = phonemes_to_ids(frag, &map)?;
            let lens = vec![ids.len() as i64];
            let sc = vec![0.667f32, 1.0, 0.8];
            let (pcm, el) = pool
                .synthesize(voice, model_path, &ids, &lens, &sc)
                .await
                .with_context(|| format!("stream chunk {i}: {frag:?}"))?;
            let since_start = stream_start.elapsed().as_secs_f64() * 1000.0;
            per_chunk_ms.push(el.as_secs_f64() * 1000.0);
            per_chunk_pcm.push(pcm.len());
            println!(
                "  chunk {:>2}: {:>7.2} ms  (t+{:>7.2} ms)  {} pcm samples  [{:?}]",
                i,
                el.as_secs_f64() * 1000.0,
                since_start,
                pcm.len(),
                frag,
            );
        }
        let total = stream_start.elapsed().as_secs_f64() * 1000.0;
        let tot_pcm: usize = per_chunk_pcm.iter().sum();
        println!();
        println!("  ── streaming summary ────────────────");
        println!("  chunks       : {}", per_chunk_ms.len());
        println!("  total wall   : {:>7.2} ms  (all chunks)", total);
        println!("  first chunk  : {:>7.2} ms  (perceived latency)", per_chunk_ms.first().copied().unwrap_or(0.0));
        println!("  total pcm    : {} samples = {:.2}s audio at 22050 Hz",
            tot_pcm, tot_pcm as f64 / 22050.0);
    }

    Ok(())
}
