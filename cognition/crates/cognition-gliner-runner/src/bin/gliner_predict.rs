//! `cognition-gliner-predict` — thin CLI over [`cognition_gliner_runner::Runner`].
//!
//! # Usage
//!
//! ```text
//! cognition-gliner-predict \
//!     --wasm dist/gliner.composed.wasm \
//!     --model-dir /path/to/gliner_medium-v2.1 \
//!     --text "Bill Gates founded Microsoft in Albuquerque in 1975." \
//!     --labels person,organization,location,date \
//!     [--threshold 0.5] [--max-spans 8]
//! ```
//!
//! Prints one line per detected span, tab-separated:
//! `<start>\t<end>\t<label>\t<score>\t<text-slice>`.
//!
//! Non-zero exit on:
//!   * Missing / unreadable wasm (2)
//!   * Model dir missing model.onnx or tokenizer.json (2)
//!   * predict_entities() returning Err (3) — with the guest's
//!     own error message printed to stderr.
//!
//! Same conventions as the T5 compose bin: labels can't contain
//! commas (would silently split into two through the guest's
//! CSV-encoded request-json field).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};

use cognition_gliner_runner::{Runner, Span};

struct Args {
    wasm: PathBuf,
    model_dir: PathBuf,
    model_name: Option<String>,
    text: String,
    labels: Vec<String>,
    threshold: Option<f32>,
    max_spans: Option<u32>,
    /// ORT execution provider: cpu / coreml / webgpu / web-gpu.
    /// Routes through INFERENCE_PROVIDER_ORT_EP + ORT_EP env
    /// vars.  Same shape whisper-composed-host +
    /// ocr-pipeline-composed-host use.
    execution_provider: String,
}

fn usage() -> &'static str {
    "cognition-gliner-predict — run one predict_entities() call\n\n\
     USAGE:\n  \
       cognition-gliner-predict --wasm PATH --model-dir DIR --text TEXT --labels LABEL,LABEL,... \\\n                              \
                              [--model-name NAME] [--threshold F32] [--max-spans N]\n\n\
     REQUIRED:\n  \
       --wasm PATH        gliner.composed.wasm (see scripts/compose.sh)\n  \
       --model-dir DIR    dir containing model.onnx + tokenizer.json\n  \
       --text TEXT        input sentence to run NER on\n  \
       --labels A,B,...   comma-separated label list (labels themselves\n                     \
                          may not contain commas)\n\n\
     OPTIONAL:\n  \
       --model-name NAME  model-name segment the guest walks\n                     \
                          (default: gliner_medium-v2.1 — matches the\n                     \
                          MODEL_NAME baked into cognition/crates/\n                     \
                          gliner-component/src/wasm.rs).  Override\n                     \
                          for a downstream gliner variant.\n  \
       --threshold F32    score cutoff (default = guest-side default)\n  \
       --max-spans N      cap on returned spans (default = unbounded)\n  \
       -h, --help         show this help\n"
}

fn parse_args() -> Result<Args> {
    let mut wasm: Option<PathBuf> = None;
    let mut model_dir: Option<PathBuf> = None;
    let mut model_name: Option<String> = None;
    let mut text: Option<String> = None;
    let mut labels_csv: Option<String> = None;
    let mut threshold: Option<f32> = None;
    let mut max_spans: Option<u32> = None;
    let mut execution_provider: Option<String> = None;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--wasm" => wasm = Some(PathBuf::from(it.next().context("--wasm needs a value")?)),
            "--model-dir" => {
                model_dir = Some(PathBuf::from(
                    it.next().context("--model-dir needs a value")?,
                ))
            }
            "--model-name" => model_name = Some(it.next().context("--model-name needs a value")?),
            "--text" => text = Some(it.next().context("--text needs a value")?),
            "--labels" => labels_csv = Some(it.next().context("--labels needs a value")?),
            "--threshold" => {
                let s = it.next().context("--threshold needs a value")?;
                threshold = Some(s.parse().with_context(|| format!("parse --threshold {s:?}"))?);
            }
            "--max-spans" => {
                let s = it.next().context("--max-spans needs a value")?;
                max_spans = Some(s.parse().with_context(|| format!("parse --max-spans {s:?}"))?);
            }
            "--execution-provider" => {
                execution_provider =
                    Some(it.next().context("--execution-provider needs a value")?);
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown flag {other}\n{}", usage()),
        }
    }
    let wasm = wasm.context(format!("--wasm is required\n{}", usage()))?;
    let model_dir = model_dir.context(format!("--model-dir is required\n{}", usage()))?;
    let text = text.context(format!("--text is required\n{}", usage()))?;
    let labels_csv = labels_csv.context(format!("--labels is required\n{}", usage()))?;
    let labels: Vec<String> = labels_csv
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if labels.is_empty() {
        anyhow::bail!("--labels produced an empty list");
    }
    if labels.iter().any(|l| l.contains(',')) {
        anyhow::bail!("labels must not contain `,`");
    }
    Ok(Args {
        wasm,
        model_dir,
        model_name,
        text,
        labels,
        threshold,
        max_spans,
        execution_provider: execution_provider.unwrap_or_else(|| "cpu".to_string()),
    })
}

fn run(args: Args) -> Result<Vec<Span>> {
    if !args.wasm.is_file() {
        anyhow::bail!("--wasm not a file: {}", args.wasm.display());
    }
    // Bundle-layout tolerance (2026-09-26): every other cognition
    // model bundle is flat (model.onnx + tokenizer.json at the same
    // level) but gliner_medium-v2.1 ships tokenizer.json inside an
    // `onnx/` subdirectory alongside a duplicate model.onnx.  Walk
    // one level deeper when the flat lookup fails so callers don't
    // have to know which convention this particular bundle uses.
    let resolved_model_dir = {
        let flat = &args.model_dir;
        let flat_ok = flat.join("model.onnx").is_file() && flat.join("tokenizer.json").is_file();
        if flat_ok {
            flat.clone()
        } else {
            let nested = flat.join("onnx");
            if nested.join("model.onnx").is_file() && nested.join("tokenizer.json").is_file() {
                nested
            } else {
                // Neither layout matches — surface the failure at the
                // flat path (canonical convention) for readability.
                for name in ["model.onnx", "tokenizer.json"] {
                    let p = flat.join(name);
                    if !p.is_file() {
                        anyhow::bail!("{name} missing at {}", p.display());
                    }
                }
                flat.clone()
            }
        }
    };
    let mut runner = Runner::from_file(&args.wasm)
        .with_context(|| format!("load {}", args.wasm.display()))?
        .with_model_dir(&resolved_model_dir);
    if let Some(name) = args.model_name.as_ref() {
        runner = runner.with_model_name(name);
    }
    let labels_ref: Vec<&str> = args.labels.iter().map(|s| s.as_str()).collect();
    runner
        .predict_entities(&args.text, &labels_ref, args.threshold, args.max_spans)
        .context("predict_entities")
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(2);
        }
    };
    // Route the caller's EP selection into the two env vars the
    // stack reads.  Same shape as whisper/ocr composed-hosts.
    // The wasmos-host-primitives-w48 satisfier + composed guest's
    // inference-provider-ort both read these and route to the
    // configured ORT execution provider at SessionBuilder time.
    if args.execution_provider != "cpu" {
        std::env::set_var("ORT_EP", &args.execution_provider);
        std::env::set_var(
            "INFERENCE_PROVIDER_ORT_EP",
            &args.execution_provider,
        );
    }
    let ep = args.execution_provider.clone();
    // Snapshot the source text so we can print each span's slice
    // alongside its offsets.
    let text = args.text.clone();
    let started = std::time::Instant::now();
    let outcome = run(args);
    let elapsed = started.elapsed().as_secs_f64();
    let mut ok_flag = false;
    let code = match outcome {
        Ok(spans) => {
            ok_flag = true;
            // `inference: <secs>s` line matches the grep pattern
            // scripts/bench-ort-ep-cooled.sh uses so this binary
            // can be driven by the cooled bench helper with
            // `WORKLOAD=gliner`.  Prints regardless of whether any
            // spans were detected — bench cares about timing, not
            // recall.
            println!("inference:   {:.3}s ({} spans)", elapsed, spans.len());
            if spans.is_empty() {
                eprintln!("no spans detected");
            }
            for span in &spans {
                let slice = text
                    .get(span.start as usize..span.end as usize)
                    .unwrap_or("<out-of-range>");
                println!(
                    "{}\t{}\t{}\t{:.4}\t{}",
                    span.start, span.end, span.label, span.score, slice
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("predict failed: {e:#}");
            ExitCode::from(3)
        }
    };
    // Slice B.2 shutdown-order workaround (same as
    // whisper-composed-host + ocr-pipeline-composed-host).  On
    // `--execution-provider web-gpu`, bypass Rust Drop + C++
    // static destructors via `libc::_exit(N)` so the Dawn+ORT
    // teardown mutex-lock doesn't fire.  Output flushed above.
    if ep.eq_ignore_ascii_case("web-gpu") || ep.eq_ignore_ascii_case("webgpu") {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        let ec: i32 = if ok_flag { 0 } else { 3 };
        // SAFETY: no I/O in flight; buffers flushed above.
        unsafe {
            libc::_exit(ec);
        }
    }
    code
}
