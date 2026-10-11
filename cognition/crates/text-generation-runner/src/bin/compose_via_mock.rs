//! Read the pre-built adapter + mock satisfier wasm bytes,
//! compose them via `wasmos_compose::compose`, and write the
//! result to `dist/text-generation.via-mock.composed.wasm`.
//!
//! Build the two inputs first:
//!
//!     cargo component build --release --target wasm32-wasip2 \
//!       -p text-generation-llm-adapter \
//!       -p mock-llm-runtime-component
//!
//! Then run this binary:
//!
//!     cargo run -p text-generation-runner --bin compose-via-mock

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

fn main() -> Result<()> {
    // Resolve target/wasm32-wasip1/release/ relative to the
    // workspace root (this crate lives at crates/text-
    // generation-runner/).
    let workspace_root = env_workspace_root()?;
    let release_dir = workspace_root
        .join("target")
        .join("wasm32-wasip1")
        .join("release");

    // Component-form artifacts (wasip1 core + 46.0.1 adapter wrapped by
    // `wasm-tools component new --adapt`).  Build steps:
    //   cargo build --release --target wasm32-wasip1 -p text-generation-llm-adapter -p mock-llm-runtime-component
    //   wasm-tools component new target/wasm32-wasip1/release/text_generation_llm_adapter.wasm \
    //       --adapt wasi_snapshot_preview1=<46.0.1 adapter> \
    //       -o target/wasm32-wasip1/release/text_generation_llm_adapter.component.wasm
    //   (same for mock_llm_runtime_component)
    let adapter_path = release_dir.join("text_generation_llm_adapter.component.wasm");
    let satisfier_path = release_dir.join("mock_llm_runtime_component.component.wasm");

    let adapter_wasm = fs::read(&adapter_path)
        .with_context(|| format!("read adapter wasm at {}", adapter_path.display()))?;
    let satisfier_wasm = fs::read(&satisfier_path)
        .with_context(|| format!("read satisfier wasm at {}", satisfier_path.display()))?;

    println!(
        "compose inputs:\n  adapter    = {} ({} bytes)\n  satisfier  = {} ({} bytes)",
        adapter_path.display(),
        adapter_wasm.len(),
        satisfier_path.display(),
        satisfier_wasm.len(),
    );

    let composed =
        text_generation_runner::compose_llm_stack(&adapter_wasm, &satisfier_wasm)?;

    let dist_dir = workspace_root.join("dist");
    fs::create_dir_all(&dist_dir).with_context(|| format!("create {}", dist_dir.display()))?;
    let out_path = dist_dir.join("text-generation.via-mock.composed.wasm");
    fs::write(&out_path, &composed)
        .with_context(|| format!("write {}", out_path.display()))?;

    println!(
        "composed:\n  path       = {}\n  size       = {} bytes",
        out_path.display(),
        composed.len(),
    );

    Ok(())
}

fn env_workspace_root() -> Result<PathBuf> {
    // CARGO_MANIFEST_DIR = crates/text-generation-runner/
    // → parent's parent = workspace root.
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .context("CARGO_MANIFEST_DIR not set (must run under cargo)")?;
    let mut p = PathBuf::from(manifest_dir);
    p.pop(); // → crates/
    p.pop(); // → workspace root
    Ok(p)
}
