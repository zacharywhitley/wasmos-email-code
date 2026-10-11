// CLI for the Path A wasmos-linked Embed-e5 embedder. Argument
// shape inherited from the retired `embed-e5-component-wasmos-host`;
// this crate loads the FULL composed artifact
// (`embed-e5.composed.wasm`) rather than the plain semantic component.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use embed_e5_component_wasmos_linked::{
    parse_provider_manifest, parse_task, run_embed, write_json_to, EmbedRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "embed-e5-component-wasmos-linked",
    about = "Wasmos-runtime-driven embedder for the composed Embed-e5 component (Path A)"
)]
struct Args {
    /// Path to the composed Embed-e5 wasm. Default is
    /// target/wasm32-wasip1/release/embed-e5.composed.wasm — the full
    /// composition scripts/compose.sh produces.
    #[arg(long)]
    component: Option<PathBuf>,

    /// Directory containing model.onnx and tokenizer.json for
    /// intfloat/e5-small-v2.
    #[arg(long)]
    model_dir: PathBuf,

    /// The text to embed. UTF-8; the component prepends the task
    /// prefix and tokenizes via the plugged tegmentum:tokenizer/tokenizer-source provider.
    #[arg(long)]
    text: String,

    /// E5 task prefix. One of: document, query, classification,
    /// clustering. Defaults to `query` to match the M12 reference
    /// input (the reference fixture at
    /// crates/embed-e5-component/tests/fixtures/reference_embedding.json
    /// was generated with `query: ` prefix). Passing
    /// `classification` or `clustering` returns
    /// `Err(EmbedError::Unsupported)` — e5-small-v2 was not trained
    /// on those tasks; see wit/embed.wit + docs/milestone-12-plan.md
    /// §5 for the reject-at-boundary rationale.
    #[arg(long, default_value = "query")]
    task: String,

    /// Target dimension. E5-small-v2 is not a matryoshka model, so
    /// only `None` and `Some(384)` are accepted; any other value
    /// returns `Err(EmbedError::InvalidInput)`. Left unset returns
    /// the full 384-dim vector.
    #[arg(long)]
    target_dim: Option<u32>,

    /// Write the vector list to this JSON file. Optional — if
    /// omitted the run only prints a summary to stdout.
    #[arg(long)]
    output: Option<PathBuf>,

    /// ORT execution provider (cpu / coreml / webgpu / web-gpu).
    /// Routes through `ORT_EP` + `INFERENCE_PROVIDER_ORT_EP`
    /// env-vars.  The abstracted `wasmos-host-primitives` gained
    /// EP-selection support on 2026-09-26 (ported from the
    /// wasmtime-tied `-w48` sibling) so CoreML + WebGPU actually
    /// fire.  On macOS WebGPU also requires
    /// `--features webgpu-macos` at build time.
    #[arg(long, default_value = "cpu")]
    execution_provider: String,
}

fn main() -> Result<()> {
    let args = Args::parse();

    if args.execution_provider != "cpu" {
        std::env::set_var("ORT_EP", &args.execution_provider);
        std::env::set_var("INFERENCE_PROVIDER_ORT_EP", &args.execution_provider);
    }

    let task = parse_task(&args.task).map_err(|e| anyhow::anyhow!("--task: {e}"))?;

    let default_component = PathBuf::from("target/wasm32-wasip1/release/embed-e5.composed.wasm");
    let component = args.component.clone().unwrap_or(default_component);

    println!("mode:        composed (wasmos-linked)");
    println!("component:   {}", component.display());
    println!("model-dir:   {}", args.model_dir.display());
    println!("text:        {:?}", args.text);
    println!("task:        {}", args.task);
    println!("target-dim:  {:?}", args.target_dim);

    // Fire the resolver-side manifest-parse smoke test on the
    // composed artifact — proves wasmos-runtime can read our
    // `wasmos-provider-manifest` custom section even though we
    // don't route through `resolve_from_wasms` at runtime.
    match std::fs::read(&component) {
        Ok(bytes) => match parse_provider_manifest(&bytes) {
            Ok(m) => println!(
                "manifest:    provider='{}' provides={:?} requires={:?} priority={}",
                m.name, m.provides, m.requires, m.priority
            ),
            Err(e) => println!("manifest:    (not present or unparseable — {e})"),
        },
        Err(e) => println!("manifest:    (couldn't read component bytes — {e})"),
    }

    let request = EmbedRequest {
        component_wasm: component,
        model_dir: args.model_dir.clone(),
        text: args.text.clone(),
        task,
        target_dim: args.target_dim,
    };

    let result = run_embed(&request).context("run_embed")?;

    // `inference: <secs>s` line matches the grep pattern
    // `scripts/bench-ort-ep-cooled.sh` uses so this runner can be
    // driven by the cooled bench helper with `WORKLOAD=embed-e5`.
    println!("inference:   {:.3}s ({} dims)", result.inference_seconds, result.dim);
    // Print the first eight components so a user can eyeball the
    // output without dumping 384 floats.
    let n = result.vector.len().min(8);
    let preview: Vec<String> = result.vector[..n]
        .iter()
        .map(|x| format!("{x:.6}"))
        .collect();
    println!("first {n}: [{}, ...]", preview.join(", "));
    // Sanity: unit norm.
    let norm: f32 = result
        .vector
        .iter()
        .map(|x| x * x)
        .sum::<f32>()
        .sqrt();
    println!("L2 norm: {norm:.6} (expected ~1.0)");

    if let Some(out) = args.output.as_ref() {
        write_json_to(out, &result)?;
        println!("Wrote {}", out.display());
    }

    // Slice B.2 shutdown-order workaround (see sibling
    // embed-component-wasmos-linked for the full rationale).
    if args.execution_provider.eq_ignore_ascii_case("web-gpu")
        || args.execution_provider.eq_ignore_ascii_case("webgpu")
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        // SAFETY: no I/O in flight; buffers flushed above.
        unsafe {
            libc::_exit(0);
        }
    }
    Ok(())
}
