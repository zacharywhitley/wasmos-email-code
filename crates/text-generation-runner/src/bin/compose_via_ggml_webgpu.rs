//! Compose text-generation-llm-adapter + ggml-webgpu-consumer
//! into
//! `dist/text-generation.via-ggml-webgpu.composed.wasm` via
//! `wasmos_compose::compose`.
//!
//! Fifth compose harness in the family:
//!   compose-via-mock            (pure-wasm mock echo)
//!   compose-via-scripted        (pure-wasm fixed script)
//!   compose-via-openai-remote   (wasi:http remote)
//!   compose-via-llama-cpp       (host:llama-runtime local)
//!   compose-via-ggml-webgpu     (this — ggml-webgpu-consumer)
//!
//! ## Positioning
//!
//! `ggml-webgpu-consumer` is a self-contained llm-engine
//! satisfier that ships llama.cpp + ggml linked INTO the wasm
//! (no `host:llama-runtime` linker addition needed).  It
//! stages GGUFs through `wasi:filesystem/preopens` and runs
//! inference entirely inside the wasm sandbox — CPU-only in
//! native mode, WebGPU-accelerated when composed with the
//! Path D shim.
//!
//! Prerequisites:
//!
//!     LLAMA_LIB_DIR=/tmp/llama_link_dir_plain \
//!         cargo build --target wasm32-wasip2 --release \
//!         -p ggml-webgpu-consumer
//!     cargo component build --release --target wasm32-wasip2 \
//!         -p text-generation-llm-adapter
//!
//! Then:
//!
//!     cargo run -p text-generation-runner \
//!         --bin compose-via-ggml-webgpu --release
//!
//! ## Verify
//!
//! Once composed, the openai-server's composed-guest routing
//! path can host this component:
//!
//!     let composed_wasm = fs::read(
//!         "dist/text-generation.via-ggml-webgpu.composed.wasm",
//!     )?;
//!     let composed_guest_state =
//!         via_composed_guest::ComposedGuestChatState::from_bytes(
//!             composed_wasm,
//!         )?;
//!     ServerState::default()
//!         .with_composed_guest(composed_guest_state)
//!         .router();
//!
//! And the resulting server responds to
//! `POST /v1/chat/completions` with real ggml-webgpu-consumer
//! inference — a tokenizer + KV-cache-persistent chat backend
//! that runs entirely inside one composed wasm.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

fn main() -> Result<()> {
    let workspace_root = env_workspace_root()?;

    // Both inputs built for wasm32-wasip2 to match the
    // consumer's shape (component v13 magic bytes).  The
    // adapter's wasip1 build produces a MODULE (magic v1)
    // while the wasip2 build produces a COMPONENT (magic
    // v13) — using both-components avoids the wasmos-compose
    // pass-4 wrapper's kind-mismatch bug where a source
    // labeled as component is embedded with module bytes.
    let adapter_path = workspace_root
        .join("target")
        .join("wasm32-wasip2")
        .join("release")
        .join("text_generation_llm_adapter.wasm");
    let satisfier_path = workspace_root
        .join("target")
        .join("wasm32-wasip2")
        .join("release")
        .join("ggml_webgpu_consumer.wasm");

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
            let out_path = dist_dir.join("text-generation.via-ggml-webgpu.composed.wasm");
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
            eprintln!();
            eprintln!("compose failed:");
            eprintln!("  {s}");
            eprintln!();
            eprintln!("ggml-webgpu-consumer's outer-import type graph");
            eprintln!("includes wasi:filesystem (for GGUF staging) — if the");
            eprintln!("failure mentions slice 2b / pass-4 wrapper, this is");
            eprintln!("the same wasmos-compose regression that blocks");
            eprintln!("openai-remote + llama-cpp.  See");
            eprintln!("  crates/openai-remote-llm-runtime-component/SLICE-2B-DIAGNOSIS.md");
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
