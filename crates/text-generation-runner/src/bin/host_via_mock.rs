//! Host the composed text-generation guest through
//! [`text_generation_runner::host::ComposedGuestHost`], invoke
//! `tegmentum:ai/text-generation.generate("hello world foo")`,
//! and print each streamed event.
//!
//! Prerequisites:
//!
//!     cargo component build --release --target wasm32-wasip2 \\
//!       -p text-generation-llm-adapter -p mock-llm-runtime-component
//!     cargo run -p text-generation-runner --bin compose-via-mock --release
//!
//! Then:
//!
//!     cargo run -p text-generation-runner --bin host-via-mock --release
//!
//! Expected output (mock backend echoes each user-turn word
//! back as a `token(...)` event, terminating in
//! `done(stop-token)`):
//!
//!     event 1: token("hello")
//!     event 2: token("world")
//!     event 3: token("foo")
//!     event 4: done(stop-token)

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

use text_generation_runner::host::{ComposedGuestHost, Event, SamplingOptions, StopReason};

fn main() -> Result<()> {
    let workspace_root = env_workspace_root()?;
    let composed_path = workspace_root
        .join("dist")
        .join("text-generation.via-mock.composed.wasm");
    let composed_wasm = fs::read(&composed_path)
        .with_context(|| format!("read {}", composed_path.display()))?;
    println!(
        "hosting composed guest:\n  path = {}\n  size = {} bytes",
        composed_path.display(),
        composed_wasm.len()
    );

    let host = ComposedGuestHost::new(&composed_wasm)?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("tokio runtime")?;

    rt.block_on(async {
        let prompt = "hello world foo";
        let events = host
            .generate(
                prompt,
                &SamplingOptions {
                    max_tokens: None,
                    temperature: None,
                    top_p: None,
                    top_k: None,
                    seed: None,
                    stop_sequences: None,
                },
            )
            .await?;

        println!(
            "generate({prompt:?}) → {} event{}:",
            events.len(),
            if events.len() == 1 { "" } else { "s" }
        );
        for (i, ev) in events.iter().enumerate() {
            println!("  event {}: {}", i + 1, describe_event(ev));
        }

        anyhow::Ok(())
    })
}

fn describe_event(ev: &Event) -> String {
    match ev {
        Event::Token(s) => format!("token({s:?})"),
        Event::Done(r) => format!(
            "done({})",
            match r {
                StopReason::StopToken => "stop-token",
                StopReason::MaxTokens => "max-tokens",
                StopReason::Cancelled => "cancelled",
                StopReason::OutOfCache => "out-of-cache",
            }
        ),
        Event::Error(m) => format!("error({m:?})"),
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
