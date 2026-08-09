//! Standalone binary front-end for [`browser_webgpu_host`].
//!
//! Loads a `.wasm` component from disk, links `browser:webgpu@0.8.0`
//! + WASI, and runs its `wasi:cli/run` export. Exit codes:
//!
//! - `0` — guest's `run()` returned `Ok(())`
//! - `1` — host error during load / link / instantiate / invoke, or
//!         guest returned `Err(())` from `run()`
//! - `2` — bad CLI usage (missing / extra arguments, `--help`)

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use wasmtime::{Config, Engine};

const USAGE: &str = "\
usage: browser-webgpu-host <path/to/component.wasm>
       browser-webgpu-host --help

Loads a wasm component that imports browser:webgpu@0.8.0 and
exports wasi:cli/run. Links WASI + browser:webgpu against a
wgpu-backed host and runs the component's `run()` export to
completion. The host process exits with the guest's status.
";

enum Args {
    Run(PathBuf),
    Help,
}

fn main() -> ExitCode {
    match parse_args() {
        Err(err) => {
            eprintln!("browser-webgpu-host: {err}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Ok(Args::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Args::Run(path)) => match run(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("browser-webgpu-host: {err:#}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run(path: &PathBuf) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("component file does not exist: {path:?}");
    }
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg)
        .map_err(anyhow::Error::from)
        .context("creating wasmtime engine")?;
    browser_webgpu_host::run_component(&engine, path)
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else {
        anyhow::bail!("missing required argument: <path/to/component.wasm>");
    };
    if first == "--help" || first == "-h" {
        return Ok(Args::Help);
    }
    if let Some(extra) = args.next() {
        anyhow::bail!(
            "unexpected extra argument: {:?}",
            std::path::Path::new(&extra)
        );
    }
    Ok(Args::Run(PathBuf::from(first)))
}
