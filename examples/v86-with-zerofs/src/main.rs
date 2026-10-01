//! Example CLI: compose a zerofs-guest with a wasi:filesystem
//! consumer, then run the composition through wasmos-runtime-api
//! with an in-memory object store backing the ZeroFS.
//!
//! ```sh
//! v86-with-zerofs --zerofs-guest ./guest.wasm --consumer ./consumer.wasm
//! ```
//!
//! Both wasm files must be wasip2 components.

use std::path::PathBuf;

use anyhow::{Context, Result};

#[derive(Debug, Default)]
struct Args {
    zerofs_guest: Option<PathBuf>,
    consumer: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut out = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--zerofs-guest" => {
                let p = it
                    .next()
                    .context("--zerofs-guest requires a PATH argument")?;
                out.zerofs_guest = Some(PathBuf::from(p));
            }
            "--consumer" => {
                let p = it.next().context("--consumer requires a PATH argument")?;
                out.consumer = Some(PathBuf::from(p));
            }
            "--help" | "-h" => {
                eprintln!("usage: v86-with-zerofs --zerofs-guest PATH --consumer PATH");
                eprintln!();
                eprintln!("Compose the two wasm components (zerofs guest provides");
                eprintln!("wasi:filesystem; consumer uses it), register an in-memory");
                eprintln!("object store, and run the composition through");
                eprintln!("wasmos-runtime-wasmtime-v48. Exits with the guest's");
                eprintln!("exit code.");
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument {other:?}"),
        }
    }
    Ok(out)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let zerofs_path = args
        .zerofs_guest
        .context("--zerofs-guest PATH is required")?;
    let consumer_path = args.consumer.context("--consumer PATH is required")?;

    let zerofs_bytes = std::fs::read(&zerofs_path)
        .with_context(|| format!("reading {}", zerofs_path.display()))?;
    let consumer_bytes = std::fs::read(&consumer_path)
        .with_context(|| format!("reading {}", consumer_path.display()))?;

    eprintln!(
        "[v86-with-zerofs] composing zerofs-guest ({} bytes) + consumer ({} bytes)",
        zerofs_bytes.len(),
        consumer_bytes.len(),
    );
    let composed = v86_with_zerofs::compose_zerofs_with_consumer(&zerofs_bytes, &consumer_bytes)?;
    eprintln!(
        "[v86-with-zerofs] composed component: {} bytes",
        composed.len()
    );

    let (exit, store) = v86_with_zerofs::run_composed_component(composed).await?;
    eprintln!(
        "[v86-with-zerofs] guest exited {exit}; object store observed {} row(s)",
        store.len()
    );

    if exit != 0 {
        std::process::exit(exit);
    }
    Ok(())
}
