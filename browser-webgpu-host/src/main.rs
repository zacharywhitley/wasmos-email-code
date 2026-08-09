//! Standalone binary front-end for [`browser_webgpu_host`].
//!
//! Loads a `.wasm` component from disk, links `browser:webgpu@0.8.0`
//! + WASI, and runs its `wasi:cli/run` export. At scaffold time this
//! only parses the CLI and constructs an engine — the real run path
//! is stubbed in the library (`run_component`) and lands in M18.7.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use wasmtime::{Config, Engine};

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("browser-webgpu-host: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<()> {
    let path = parse_args()?;
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg)
        .map_err(|e| anyhow::anyhow!("creating wasmtime engine: {e}"))?;
    browser_webgpu_host::run_component(&engine, path)
}

fn parse_args() -> Result<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    let Some(path) = args.next() else {
        anyhow::bail!(
            "usage: browser-webgpu-host <path/to/component.wasm>\n\n\
             Loads the component, links browser:webgpu@0.8.0 + WASI,\n\
             and runs its wasi:cli/run export to completion."
        );
    };
    Ok(PathBuf::from(path))
}
