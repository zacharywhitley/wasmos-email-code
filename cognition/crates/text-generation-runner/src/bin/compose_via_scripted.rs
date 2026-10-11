//! Compose text-generation-llm-adapter + scripted-llm-runtime-
//! component into `dist/text-generation.via-scripted.composed.wasm`.
//!
//! Sibling to `compose-via-mock` — swaps the mock satisfier
//! for the scripted one.  Proves the LLM-engine slot's
//! substitutability: same adapter, different satisfier, same
//! composed shape, different observable output at
//! `tegmentum:ai/text-generation.generate`.
//!
//! Prerequisites:
//!
//!     cargo component build --release --target wasm32-wasip2 \\
//!       -p text-generation-llm-adapter \\
//!       -p scripted-llm-runtime-component
//!
//! Then:
//!
//!     cargo run -p text-generation-runner --bin compose-via-scripted --release

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

fn main() -> Result<()> {
    let workspace_root = env_workspace_root()?;
    let release_dir = workspace_root
        .join("target")
        .join("wasm32-wasip1")
        .join("release");

    let adapter_path = release_dir.join("text_generation_llm_adapter.component.wasm");
    let satisfier_path = release_dir.join("scripted_llm_runtime_component.component.wasm");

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
    let out_path = dist_dir.join("text-generation.via-scripted.composed.wasm");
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
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .context("CARGO_MANIFEST_DIR not set (must run under cargo)")?;
    let mut p = PathBuf::from(manifest_dir);
    p.pop();
    p.pop();
    Ok(p)
}
