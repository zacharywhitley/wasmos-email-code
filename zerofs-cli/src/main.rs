//! `zerofs` -- consolidated CLI over the ZeroFS wasip2 component.

use anyhow::Result;
use clap::{Parser, Subcommand};

mod bench;
mod demo;
mod stdfs;

#[derive(Parser)]
#[command(
    name = "zerofs",
    about = "Drive the ZeroFS wasip2 component under wasmtime.",
    version
)]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Mount the guest, exercise the path + wasi:filesystem APIs, and prove
    /// durability with a run-counter that climbs across process restarts.
    Demo(demo::Args),
    /// Write/sync/read/re-read N files, printing per-phase wall time plus
    /// object-store call counts and the max-in-flight high-water mark.
    Bench(bench::Args),
    /// Run a `wasi:cli/run` component composed onto ZeroFS, then optionally
    /// verify persistence via a second plain-guest instance.
    Stdfs(stdfs::Args),
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Demo(args) => demo::run(args).await,
        Command::Bench(args) => bench::run(args).await,
        Command::Stdfs(args) => stdfs::run(args).await,
    }
}
