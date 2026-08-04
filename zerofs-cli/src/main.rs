//! `zerofs` -- consolidated CLI over the ZeroFS wasip2 component.

use anyhow::Result;
use clap::{Parser, Subcommand};

mod bench;
mod demo;
mod mount_config;
mod stdfs;

#[derive(Parser)]
#[command(
    name = "zerofs",
    about = "Drive the ZeroFS wasip2 component under wasmtime.",
    version
)]
struct Cli {
    /// Register a wasi preopen. Repeatable. Format: `<kind>:<mount>:<uri>`.
    ///
    /// Kinds:
    ///   * `zerofs` -- LSM-over-object-store, read/write. Backed by the
    ///     zerofs guest.
    ///   * `s3ro` (aliases: `s3-ro`, `readonly`) -- read-only mirror of an
    ///     `object_store::parse_url`-compatible URL. Writes trap. Wasi
    ///     preopen materialization is currently deferred; the CLI still
    ///     parses and validates the spec.
    ///
    /// If omitted, falls back to a single Zerofs preopen at `/` wired to the
    /// historical `ZEROFS_S3_*` / `AWS_*` env vars (preserves pre-multi-
    /// backend invocations).
    #[arg(long, global = true, value_name = "SPEC")]
    preopen: Vec<String>,

    /// When multiple preopens are registered, pick which one demo/bench
    /// operates against by its mount path. Defaults to the first.
    #[arg(long, global = true, value_name = "MOUNT")]
    preopen_name: Option<String>,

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
    let mounts = mount_config::resolve(&cli.preopen)?;
    mount_config::print_summary("[zerofs]", &mounts);
    match cli.cmd {
        Command::Demo(args) => demo::run(args, &mounts, cli.preopen_name.as_deref()).await,
        Command::Bench(args) => bench::run(args, &mounts, cli.preopen_name.as_deref()).await,
        Command::Stdfs(args) => stdfs::run(args, &mounts, cli.preopen_name.as_deref()).await,
    }
}
