//! Compose text-generation-llm-adapter + llama-cpp-llm-
//! runtime-component into
//! `dist/text-generation.via-llama-cpp.composed.wasm` via
//! `wasmos_compose::compose`.
//!
//! Fourth compose harness in the family:
//!   compose-via-mock            (pure-wasm mock echo)
//!   compose-via-scripted        (pure-wasm fixed script)
//!   compose-via-openai-remote   (wasi:http remote)
//!   compose-via-llama-cpp       (host:llama-runtime local)
//!
//! Prerequisites:
//!
//!     cargo component build --release --target wasm32-wasip2 \\
//!       -p text-generation-llm-adapter \\
//!       -p llama-cpp-llm-runtime-component
//!
//! Then:
//!
//!     cargo run -p text-generation-runner --bin compose-via-llama-cpp --release
//!
//! The composed binary imports `host:llama-runtime` on top
//! of `wasi:cli/io/filesystem` — a host that satisfies
//! `host:llama-runtime` via
//! `cognition_llama_runtime_host::LlamaRuntimeHost::new().install_on(HostImports::new())`
//! (ADR-0029 abstraction path) can host it and drive
//! `tegmentum:ai/text-generation.generate` against a real
//! local GGUF model.  Host-side wiring in
//! `text-generation-runner::host::add_to_linker_composed`
//! registers the llama-runtime satisfier behind the
//! `llama-runtime` feature (`cargo test --features
//! llama-runtime` or `--features composed-guest,llama-runtime`
//! on the openai-server).  Without that feature the composed
//! guest still LOADS + INSTANTIATES but any `.generate()` call
//! traps at first llama-runtime resource use — matches the
//! sibling detect/embed lanes where the ORT satisfier is
//! also feature-gated.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

fn main() -> Result<()> {
    let workspace_root = env_workspace_root()?;
    let release_dir = workspace_root
        .join("target")
        .join("wasm32-wasip1")
        .join("release");

    let adapter_path = release_dir.join("text_generation_llm_adapter.wasm");
    let satisfier_path = release_dir.join("llama_cpp_llm_runtime_component.wasm");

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
            let out_path = dist_dir.join("text-generation.via-llama-cpp.composed.wasm");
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
                eprintln!("The llama-cpp satisfier's outer-import type graph");
                eprintln!("(host:llama-runtime resource + wasi:filesystem's");
                eprintln!("descriptor resource) is a natural trigger for the");
                eprintln!("slice-2b pass-4 wrapper regression that also blocks");
                eprintln!("openai-remote — see");
                eprintln!("  crates/openai-remote-llm-runtime-component/SLICE-2B-DIAGNOSIS.md");
                eprintln!("for the diagnosis + upstream fix shape.");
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
