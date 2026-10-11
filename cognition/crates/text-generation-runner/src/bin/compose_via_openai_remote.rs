//! Compose text-generation-llm-adapter + openai-remote-llm-
//! runtime-component into
//! `dist/text-generation.via-openai-remote.composed.wasm`.
//!
//! Prerequisites:
//!
//!     cargo component build --release --target wasm32-wasip2 \\
//!       -p text-generation-llm-adapter \\
//!       -p openai-remote-llm-runtime-component
//!
//! Then:
//!
//!     cargo run -p text-generation-runner \\
//!       --bin compose-via-openai-remote --release
//!
//! The composed binary imports wasi:http on top of wasi:cli/io/
//! filesystem — a host that satisfies wasi:http (via
//! wasmtime-wasi-http) can host it and drive
//! `tegmentum:ai/text-generation.generate` against a real
//! OpenAI-compatible endpoint.  Config comes via env vars —
//! `OPENAI_API_BASE`, `OPENAI_API_KEY`, `OPENAI_MODEL`.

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
    let satisfier_path = release_dir.join("openai_remote_llm_runtime_component.component.wasm");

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

    match text_generation_runner::compose_llm_stack(&adapter_wasm, &satisfier_wasm) {
        Ok(composed) => {
            let dist_dir = workspace_root.join("dist");
            fs::create_dir_all(&dist_dir)
                .with_context(|| format!("create {}", dist_dir.display()))?;
            let out_path = dist_dir
                .join("text-generation.via-openai-remote.composed.wasm");
            fs::write(&out_path, &composed)
                .with_context(|| format!("write {}", out_path.display()))?;
            println!(
                "composed:\n  path       = {}\n  size       = {} bytes",
                out_path.display(),
                composed.len(),
            );
            Ok(())
        }
        Err(e) => {
            let s = e.to_string();
            if s.contains("slice 2b") || s.contains("pass-4 wrapper") {
                eprintln!();
                eprintln!("compose failed with a known wasmos-compose bug:");
                eprintln!("  {s}");
                eprintln!();
                eprintln!("This is the slice-2b pass-4 wrapper regression that");
                eprintln!("hits any satisfier importing the wasi:http resource-rich");
                eprintln!("surface.  See");
                eprintln!("  crates/openai-remote-llm-runtime-component/COMPOSITION-STATUS.md");
                eprintln!("for full context.  Both wasm inputs pass");
                eprintln!("`wasm-tools validate` — the failure is in");
                eprintln!("wasmos_compose::compose's native_v2 emitter, not in");
                eprintln!("the components themselves.");
                eprintln!();
                eprintln!("The mock + scripted satisfiers compose fine and are ready");
                eprintln!("for use today; this compose step will succeed on its own");
                eprintln!("once the wasmos-compose slice-2b fix lands.");
                std::process::exit(1);
            }
            Err(e)
        }
    }
}

fn env_workspace_root() -> Result<PathBuf> {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .context("CARGO_MANIFEST_DIR not set (must run under cargo)")?;
    let mut p = PathBuf::from(manifest_dir);
    p.pop();
    p.pop();
    Ok(p)
}
