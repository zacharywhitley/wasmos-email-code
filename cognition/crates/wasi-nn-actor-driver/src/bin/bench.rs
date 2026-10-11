//! wasi-nn warmup pool Phase 1 bench harness.
//!
//! Three modes selected by args:
//!
//! * **single-model**: one model, N classify iterations,
//!   `--concurrency C` fires C in parallel per wave.
//!   Measures single-actor mailbox throughput + tail latency
//!   (same shape as `piper-actor-bench`).
//!
//! * **multi-model**: two models, N iterations each,
//!   `--concurrency C` fires C in parallel per wave interleaving
//!   both.  Proves cross-graph parallelism — Girder routes
//!   different keys to different actors, so two concurrent
//!   requests against different models run truly in parallel
//!   under one ORT satisfier.
//!
//! Usage:
//!
//! ```text
//! cargo run --release -p wasi-nn-actor-driver --bin wasi-nn-actor-bench -- \
//!     --wasm crates/warm-classify-actor/target/wasm32-wasip1/release/warm_classify_actor.wasm \
//!     --model /Users/.../mobilenetv2.onnx \
//!     --image ../onnxruntime-wasm/tests/fixtures/mobilenet_v2_sample.jpg \
//!     --iterations 10 --concurrency 4
//! ```
//!
//! Second-model form:
//!
//! ```text
//! ... --model /path/to/other.onnx  --model2 /path/to/first.onnx \
//!     --image /path/to/img.jpg  --image2 /path/to/img.jpg
//! ```

use std::path::PathBuf;

use anyhow::{Context, Result};
use wasi_nn_actor_driver::{preprocess_imagenet, Driver, PoolKey};

struct Args {
    wasm: PathBuf,
    model: PathBuf,
    image: PathBuf,
    model2: Option<PathBuf>,
    image2: Option<PathBuf>,
    /// Lane 3 (triple cross-engine).  All three of --model3,
    /// --image3, --wasm3 must be set to activate; otherwise the
    /// bench ignores it.
    model3: Option<PathBuf>,
    image3: Option<PathBuf>,
    wasm3: Option<PathBuf>,
    model3_nhwc: bool,
    /// Lane 4 (quadruple cross-engine).  All three of --model4,
    /// --image4, --wasm4 must be set to activate.  Runs after
    /// the triple pass (which itself requires lane 3).
    model4: Option<PathBuf>,
    image4: Option<PathBuf>,
    wasm4: Option<PathBuf>,
    model4_nhwc: bool,
    iterations: usize,
    concurrency: usize,
    top_k: u32,
    input_w: u32,
    input_h: u32,
    /// `nhwc` for models like EfficientNet-Lite4 that declare
    /// input shape `[1, H, W, 3]` instead of the torchvision
    /// default `[1, 3, H, W]`.
    model_nhwc: bool,
    model2_nhwc: bool,
    /// Pool LRU cap.  0 (default) = unbounded.  Set to 1 with the
    /// multi-model bench to force thrash (evict on every model
    /// switch); throughput drops correspondingly.
    pool_cap: usize,
    /// Optional per-lane actor wasm override for lane 2.  When
    /// set, lane 2's actor is spawned from this wasm instead of
    /// `--wasm` — enables the cross-engine bench (e.g. ORT actor
    /// on lane 1, LiteRT actor on lane 2 under one Runtime).
    wasm2: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut wasm: Option<PathBuf> = None;
    let mut model: Option<PathBuf> = None;
    let mut image: Option<PathBuf> = None;
    let mut model2: Option<PathBuf> = None;
    let mut model3: Option<PathBuf> = None;
    let mut image3: Option<PathBuf> = None;
    let mut wasm3: Option<PathBuf> = None;
    let mut model3_nhwc = false;
    let mut model4: Option<PathBuf> = None;
    let mut image4: Option<PathBuf> = None;
    let mut wasm4: Option<PathBuf> = None;
    let mut model4_nhwc = false;
    let mut image2: Option<PathBuf> = None;
    let mut iterations: usize = 10;
    let mut concurrency: usize = 1;
    let mut top_k: u32 = 5;
    let mut input_w: u32 = 224;
    let mut input_h: u32 = 224;
    let mut model_nhwc = false;
    let mut model2_nhwc = false;
    let mut pool_cap: usize = 0;
    let mut wasm2: Option<PathBuf> = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--wasm" => wasm = Some(it.next().context("--wasm needs a value")?.into()),
            "--model" => model = Some(it.next().context("--model needs a value")?.into()),
            "--image" => image = Some(it.next().context("--image needs a value")?.into()),
            "--model2" => model2 = Some(it.next().context("--model2 needs a value")?.into()),
            "--image2" => image2 = Some(it.next().context("--image2 needs a value")?.into()),
            "--iterations" => {
                iterations = it
                    .next()
                    .context("--iterations")?
                    .parse()
                    .context("--iterations usize")?;
            }
            "--concurrency" => {
                concurrency = it
                    .next()
                    .context("--concurrency")?
                    .parse()
                    .context("--concurrency usize")?;
                if concurrency == 0 {
                    anyhow::bail!("--concurrency must be >= 1");
                }
            }
            "--top-k" => {
                top_k = it.next().context("--top-k")?.parse().context("--top-k u32")?;
            }
            "--input-w" => {
                input_w = it.next().context("--input-w")?.parse().context("--input-w u32")?;
            }
            "--input-h" => {
                input_h = it.next().context("--input-h")?.parse().context("--input-h u32")?;
            }
            "--model-nhwc" => {
                model_nhwc = true;
            }
            "--model2-nhwc" => {
                model2_nhwc = true;
            }
            "--pool-cap" => {
                pool_cap = it
                    .next()
                    .context("--pool-cap")?
                    .parse()
                    .context("--pool-cap usize")?;
            }
            "--wasm2" => {
                wasm2 = Some(it.next().context("--wasm2 needs a value")?.into());
            }
            "--model3" => model3 = Some(it.next().context("--model3 needs a value")?.into()),
            "--image3" => image3 = Some(it.next().context("--image3 needs a value")?.into()),
            "--wasm3" => wasm3 = Some(it.next().context("--wasm3 needs a value")?.into()),
            "--model3-nhwc" => model3_nhwc = true,
            "--model4" => model4 = Some(it.next().context("--model4 needs a value")?.into()),
            "--image4" => image4 = Some(it.next().context("--image4 needs a value")?.into()),
            "--wasm4" => wasm4 = Some(it.next().context("--wasm4 needs a value")?.into()),
            "--model4-nhwc" => model4_nhwc = true,
            other => anyhow::bail!("unknown arg: {other}"),
        }
    }
    Ok(Args {
        wasm: wasm.context("--wasm required")?,
        model: model.context("--model required")?,
        image: image.context("--image required")?,
        model2,
        image2,
        model3,
        image3,
        wasm3,
        model3_nhwc,
        model4,
        image4,
        wasm4,
        model4_nhwc,
        iterations,
        concurrency,
        top_k,
        input_w,
        input_h,
        model_nhwc,
        model2_nhwc,
        pool_cap,
        wasm2,
    })
}

/// Convert an NCHW-packed [C * H * W] fp32 tensor to NHWC
/// [H * W * C].  In-place-avoiding; caller passes it once at
/// setup time.
fn nchw_to_nhwc(nchw: &[f32], h: u32, w: u32) -> Vec<f32> {
    let h = h as usize;
    let w = w as usize;
    let c = 3usize;
    let n = h * w;
    let mut out = vec![0.0f32; c * n];
    for ci in 0..c {
        for i in 0..n {
            let src = ci * n + i;
            let dst = i * c + ci;
            out[dst] = nchw[src];
        }
    }
    out
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let n = sorted.len();
    let rank = ((p / 100.0) * (n as f64)).ceil() as usize;
    sorted[rank.saturating_sub(1).min(n - 1)]
}

struct RunStats {
    label: String,
    samples: Vec<f64>,
    total_wall: f64,
}

fn print_stats(stats: &RunStats, warm_ms: Option<f64>) {
    let mut sorted = stats.samples.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    let mean = sorted.iter().sum::<f64>() / n as f64;
    let min = *sorted.first().unwrap_or(&0.0);
    let max = *sorted.last().unwrap_or(&0.0);
    let p50 = percentile(&sorted, 50.0);
    let p95 = percentile(&sorted, 95.0);
    let p99 = percentile(&sorted, 99.0);
    let throughput = n as f64 / stats.total_wall;
    println!("  ── {} ────────────────────", stats.label);
    if let Some(w) = warm_ms {
        println!("  warm       : {:>7.2} ms", w);
    }
    println!("  reqs       : {}   wall: {:>7.2} s   throughput: {:>6.2} req/s", n, stats.total_wall, throughput);
    println!("  per-call ms: mean {:>7.2}  min {:>7.2}  max {:>7.2}", mean, min, max);
    println!("  per-call ms: p50  {:>7.2}  p95  {:>7.2}  p99  {:>7.2}", p50, p95, p99);
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    println!(
        "wasi-nn-actor-bench: wasm={}\n  model={}\n  image={}\n  iterations={}  concurrency={}  top_k={}",
        args.wasm.display(),
        args.model.display(),
        args.image.display(),
        args.iterations,
        args.concurrency,
        args.top_k,
    );
    if let (Some(m2), Some(i2)) = (&args.model2, &args.image2) {
        println!("  model2={}\n  image2={}", m2.display(), i2.display());
    }

    let driver = std::sync::Arc::new(
        Driver::with_capacity(&args.wasm, args.pool_cap).context("Driver::with_capacity")?,
    );
    if args.pool_cap > 0 {
        println!("  pool cap   : {}", args.pool_cap);
    }

    let key1 = PoolKey::new(args.model.clone(), 0);
    let tensor1_nchw = preprocess_imagenet(&args.image, args.input_w, args.input_h)?;
    let (tensor1, shape) = if args.model_nhwc {
        let nhwc = nchw_to_nhwc(&tensor1_nchw, args.input_h, args.input_w);
        (
            std::sync::Arc::new(nhwc),
            std::sync::Arc::new(vec![1u32, args.input_h, args.input_w, 3]),
        )
    } else {
        (
            std::sync::Arc::new(tensor1_nchw),
            std::sync::Arc::new(vec![1u32, 3, args.input_h, args.input_w]),
        )
    };

    // Force-warm the first actor so its cost isn't rolled into
    // the timed section.  ensure() spawns + calls warm.
    let warm_start = std::time::Instant::now();
    let _ = driver.ensure(&key1).await?;
    let warm1_ms = warm_start.elapsed().as_secs_f64() * 1000.0;
    println!("  model warm : {:>7.2} ms", warm1_ms);

    // === SINGLE-MODEL PASS ===
    let mut single = RunStats {
        label: format!("single-model  c={}", args.concurrency),
        samples: Vec::with_capacity(args.iterations * args.concurrency),
        total_wall: 0.0,
    };
    let single_start = std::time::Instant::now();
    for wave in 0..args.iterations {
        let ws = std::time::Instant::now();
        let mut handles = Vec::with_capacity(args.concurrency);
        for _ in 0..args.concurrency {
            let d = driver.clone();
            let k = key1.clone();
            let t = tensor1.clone();
            let s = shape.clone();
            let tk = args.top_k;
            handles.push(tokio::spawn(async move { d.classify(&k, &t, &s, tk).await }));
        }
        for (i, h) in handles.into_iter().enumerate() {
            let (_top, el) = h
                .await
                .with_context(|| format!("wave {wave} slot {i} join"))?
                .with_context(|| format!("wave {wave} slot {i} classify"))?;
            single.samples.push(el.as_secs_f64() * 1000.0);
        }
        println!("  wave {:>2} single: wall {:>7.2} ms ({} req)",
            wave, ws.elapsed().as_secs_f64() * 1000.0, args.concurrency);
    }
    single.total_wall = single_start.elapsed().as_secs_f64();

    // Show a sanity check on top-1 label id from the LAST call of the
    // single-model pass — proves classify is meaningful, not garbage.
    let (top, _) = driver.classify(&key1, &tensor1, &shape, args.top_k).await?;
    println!(
        "  top-1 model : label_id={:>4}  score={:.4}",
        top[0].0, top[0].1
    );

    print_stats(&single, Some(warm1_ms));

    // === MULTI-MODEL PASS (optional) ===
    if let (Some(m2), Some(i2)) = (&args.model2, &args.image2) {
        // If --wasm2 is set we spawn lane 2 through a different
        // actor wasm — that's the cross-engine mode.  Encoding
        // stays 0 in the key since we don't reuse it for routing;
        // the wasm_path field is what determines which satisfier
        // interface the actor imports.
        let key2 = if let Some(w2) = &args.wasm2 {
            PoolKey::with_wasm(m2.clone(), 1, w2.clone())
        } else {
            PoolKey::new(m2.clone(), 0)
        };
        let tensor2_nchw = preprocess_imagenet(i2, args.input_w, args.input_h)?;
        let (tensor2, shape2) = if args.model2_nhwc {
            let nhwc = nchw_to_nhwc(&tensor2_nchw, args.input_h, args.input_w);
            let s = std::sync::Arc::new(vec![1u32, args.input_h, args.input_w, 3]);
            (std::sync::Arc::new(nhwc), s)
        } else {
            (
                std::sync::Arc::new(tensor2_nchw),
                std::sync::Arc::new(vec![1u32, 3, args.input_h, args.input_w]),
            )
        };
        let warm2_start = std::time::Instant::now();
        let _ = driver.ensure(&key2).await?;
        let warm2_ms = warm2_start.elapsed().as_secs_f64() * 1000.0;
        println!("  model2 warm: {:>7.2} ms", warm2_ms);

        let mut multi = RunStats {
            label: format!("multi-model  c={} (interleaved)", args.concurrency),
            samples: Vec::with_capacity(args.iterations * args.concurrency),
            total_wall: 0.0,
        };
        let multi_start = std::time::Instant::now();
        for wave in 0..args.iterations {
            let ws = std::time::Instant::now();
            let mut handles = Vec::with_capacity(args.concurrency);
            for slot in 0..args.concurrency {
                let d = driver.clone();
                let tk = args.top_k;
                let (k, t, s) = if slot % 2 == 0 {
                    (key1.clone(), tensor1.clone(), shape.clone())
                } else {
                    (key2.clone(), tensor2.clone(), shape2.clone())
                };
                handles.push(tokio::spawn(async move { d.classify(&k, &t, &s, tk).await }));
            }
            for (i, h) in handles.into_iter().enumerate() {
                let (_top, el) = h
                    .await
                    .with_context(|| format!("multi wave {wave} slot {i} join"))?
                    .with_context(|| format!("multi wave {wave} slot {i} classify"))?;
                multi.samples.push(el.as_secs_f64() * 1000.0);
            }
            println!("  wave {:>2} multi : wall {:>7.2} ms ({} req)",
                wave, ws.elapsed().as_secs_f64() * 1000.0, args.concurrency);
        }
        multi.total_wall = multi_start.elapsed().as_secs_f64();

        let (top2, _) = driver.classify(&key2, &tensor2, &shape2, args.top_k).await?;
        println!(
            "  top-1 model2: label_id={:>4}  score={:.4}",
            top2[0].0, top2[0].1
        );

        print_stats(&multi, None);

        // === TRIPLE CROSS-ENGINE PASS (optional) ===
        //
        // If lane 3 is also configured, run a fresh interleaved
        // wave-round with slot % 3 rotating through {key1, key2,
        // key3}.  Concurrency values that aren't multiples of 3
        // still work; the last slot just picks whichever key its
        // (slot % 3) hits.  Requires the target Runtime to have
        // all three lane satisfiers registered (build with
        // --features litert,executorch).
        if let (Some(m3), Some(i3), Some(w3)) = (&args.model3, &args.image3, &args.wasm3) {
            let key3 = PoolKey::with_wasm(m3.clone(), 2, w3.clone());
            let tensor3_nchw = preprocess_imagenet(i3, args.input_w, args.input_h)?;
            let (tensor3, shape3) = if args.model3_nhwc {
                let nhwc = nchw_to_nhwc(&tensor3_nchw, args.input_h, args.input_w);
                let s = std::sync::Arc::new(vec![1u32, args.input_h, args.input_w, 3]);
                (std::sync::Arc::new(nhwc), s)
            } else {
                (
                    std::sync::Arc::new(tensor3_nchw),
                    std::sync::Arc::new(vec![1u32, 3, args.input_h, args.input_w]),
                )
            };
            let warm3_start = std::time::Instant::now();
            let _ = driver.ensure(&key3).await?;
            let warm3_ms = warm3_start.elapsed().as_secs_f64() * 1000.0;
            println!("  model3 warm: {:>7.2} ms", warm3_ms);

            let mut triple = RunStats {
                label: format!(
                    "triple cross-engine c={} (interleaved 3 lanes)",
                    args.concurrency
                ),
                samples: Vec::with_capacity(args.iterations * args.concurrency),
                total_wall: 0.0,
            };
            let triple_start = std::time::Instant::now();
            for wave in 0..args.iterations {
                let ws = std::time::Instant::now();
                let mut handles = Vec::with_capacity(args.concurrency);
                for slot in 0..args.concurrency {
                    let d = driver.clone();
                    let tk = args.top_k;
                    let (k, t, s) = match slot % 3 {
                        0 => (key1.clone(), tensor1.clone(), shape.clone()),
                        1 => (key2.clone(), tensor2.clone(), shape2.clone()),
                        _ => (key3.clone(), tensor3.clone(), shape3.clone()),
                    };
                    handles.push(tokio::spawn(async move {
                        d.classify(&k, &t, &s, tk).await
                    }));
                }
                for (i, h) in handles.into_iter().enumerate() {
                    let (_top, el) = h
                        .await
                        .with_context(|| format!("triple wave {wave} slot {i} join"))?
                        .with_context(|| {
                            format!("triple wave {wave} slot {i} classify")
                        })?;
                    triple.samples.push(el.as_secs_f64() * 1000.0);
                }
                println!(
                    "  wave {:>2} triple: wall {:>7.2} ms ({} req)",
                    wave,
                    ws.elapsed().as_secs_f64() * 1000.0,
                    args.concurrency
                );
            }
            triple.total_wall = triple_start.elapsed().as_secs_f64();

            let (top3, _) = driver.classify(&key3, &tensor3, &shape3, args.top_k).await?;
            println!(
                "  top-1 model3: label_id={:>4}  score={:.4}",
                top3[0].0, top3[0].1
            );

            print_stats(&triple, None);

            // === QUADRUPLE CROSS-ENGINE PASS (optional) ===
            //
            // If lane 4 is also configured, run a fresh interleaved
            // wave-round with slot % 4 rotating through {key1..4}.
            // Requires all four lane satisfiers registered on the
            // Runtime (build with --features litert,executorch,openvino).
            if let (Some(m4), Some(i4), Some(w4)) = (&args.model4, &args.image4, &args.wasm4)
            {
                let key4 = PoolKey::with_wasm(m4.clone(), 3, w4.clone());
                let tensor4_nchw =
                    preprocess_imagenet(i4, args.input_w, args.input_h)?;
                let (tensor4, shape4) = if args.model4_nhwc {
                    let nhwc = nchw_to_nhwc(&tensor4_nchw, args.input_h, args.input_w);
                    let s = std::sync::Arc::new(vec![
                        1u32,
                        args.input_h,
                        args.input_w,
                        3,
                    ]);
                    (std::sync::Arc::new(nhwc), s)
                } else {
                    (
                        std::sync::Arc::new(tensor4_nchw),
                        std::sync::Arc::new(vec![
                            1u32,
                            3,
                            args.input_h,
                            args.input_w,
                        ]),
                    )
                };
                let warm4_start = std::time::Instant::now();
                let _ = driver.ensure(&key4).await?;
                let warm4_ms = warm4_start.elapsed().as_secs_f64() * 1000.0;
                println!("  model4 warm: {:>7.2} ms", warm4_ms);

                let mut quad = RunStats {
                    label: format!(
                        "quad cross-engine c={} (interleaved 4 lanes)",
                        args.concurrency
                    ),
                    samples: Vec::with_capacity(args.iterations * args.concurrency),
                    total_wall: 0.0,
                };
                let quad_start = std::time::Instant::now();
                for wave in 0..args.iterations {
                    let ws = std::time::Instant::now();
                    let mut handles = Vec::with_capacity(args.concurrency);
                    for slot in 0..args.concurrency {
                        let d = driver.clone();
                        let tk = args.top_k;
                        let (k, t, s) = match slot % 4 {
                            0 => (key1.clone(), tensor1.clone(), shape.clone()),
                            1 => (key2.clone(), tensor2.clone(), shape2.clone()),
                            2 => (key3.clone(), tensor3.clone(), shape3.clone()),
                            _ => (key4.clone(), tensor4.clone(), shape4.clone()),
                        };
                        handles.push(tokio::spawn(async move {
                            d.classify(&k, &t, &s, tk).await
                        }));
                    }
                    for (i, h) in handles.into_iter().enumerate() {
                        let (_top, el) = h
                            .await
                            .with_context(|| format!("quad wave {wave} slot {i} join"))?
                            .with_context(|| {
                                format!("quad wave {wave} slot {i} classify")
                            })?;
                        quad.samples.push(el.as_secs_f64() * 1000.0);
                    }
                    println!(
                        "  wave {:>2} quad  : wall {:>7.2} ms ({} req)",
                        wave,
                        ws.elapsed().as_secs_f64() * 1000.0,
                        args.concurrency
                    );
                }
                quad.total_wall = quad_start.elapsed().as_secs_f64();

                let (top4, _) =
                    driver.classify(&key4, &tensor4, &shape4, args.top_k).await?;
                println!(
                    "  top-1 model4: label_id={:>4}  score={:.4}",
                    top4[0].0, top4[0].1
                );

                print_stats(&quad, None);
            }
        }
    }

    println!("  final pool size: {}", driver.pool_size());
    Ok(())
}
