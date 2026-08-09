//! Standalone binary front-end for [`browser_webgpu_host`].
//!
//! Loads a `.wasm` component from disk, links `browser:webgpu@0.8.0`
//! + WASI, and runs its `wasi:cli/run` export. Exit codes:
//!
//! - `0` — guest's `run()` returned `Ok(())`
//! - `1` — host error during load / link / instantiate / invoke, or
//!         guest returned `Err(())` from `run()`
//! - `2` — bad CLI usage (missing / extra arguments, `--help`)
//!
//! # CLI options
//!
//! - `--dir HOST[:GUEST]` — expose a host directory as a WASI preopen.
//!   May be repeated. If `GUEST` is omitted, defaults to
//!   `basename(HOST)`. Read-only permissions (M18.9-A only reads
//!   model files; writable preopens will be needed for a future
//!   milestone).
//! - `--env K=V` — set an environment variable visible to the guest.
//!   May be repeated. If `--env` is omitted entirely, the host process
//!   inherits its own env into the guest (backward-compatible default
//!   for one-shot runs).
//! - `--repeat N` — invoke the guest's `wasi:cli/run.run()` `N` times
//!   in one host process, caching `Engine + Linker + Component` across
//!   iterations. Reinstantiates a fresh `Store + HostState + Instance`
//!   per iteration. Emits `TIMING:` lines on stderr for per-phase
//!   cost measurement. Introduced by M18.10 to separate reclaimable
//!   subprocess-per-invocation overhead from the structural
//!   component-model per-invocation cost.
//!
//! Any non-flag argument is the wasm path; subsequent positional
//! arguments are forwarded as `argv[1..]` to the guest.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use wasmtime::{Config, Engine};

const USAGE: &str = "\
usage: browser-webgpu-host [OPTIONS] <path/to/component.wasm> [ARGS...]
       browser-webgpu-host --help

Loads a wasm component that imports browser:webgpu@0.8.0 and
exports wasi:cli/run. Links WASI + browser:webgpu against a
wgpu-backed host and runs the component's `run()` export to
completion. The host process exits with the guest's status.

Options:
  --dir HOST[:GUEST]   Expose a host directory as a WASI preopen.
                       May be repeated. If :GUEST is omitted, the
                       guest sees the directory at basename(HOST).
  --env K=V            Set an environment variable visible to the
                       guest. May be repeated. If no --env flags are
                       given, the host process's environment is
                       inherited into the guest.
  --repeat N           Invoke the guest's run() N times in one host
                       process. Engine + Linker + Component are
                       cached across iterations; Store + Instance
                       are fresh per iteration. Emits `TIMING:` lines
                       on stderr. Default: 1 (single-shot behavior
                       unchanged for existing callers).
  --help, -h           Show this help.
";

/// Parsed CLI shape. See [`parse_args`] for the grammar.
enum Args {
    Run {
        path: PathBuf,
        argv: Vec<String>,
        dirs: Vec<(PathBuf, String)>,
        envs: Option<Vec<(String, String)>>,
        repeat: usize,
    },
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
        Ok(Args::Run {
            path,
            argv,
            dirs,
            envs,
            repeat,
        }) => match run(&path, argv, dirs, envs, repeat) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("browser-webgpu-host: {err:#}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run(
    path: &PathBuf,
    argv: Vec<String>,
    dirs: Vec<(PathBuf, String)>,
    envs: Option<Vec<(String, String)>>,
    repeat: usize,
) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("component file does not exist: {path:?}");
    }
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg)
        .map_err(anyhow::Error::from)
        .context("creating wasmtime engine")?;
    if repeat > 1 {
        // Timed cache-reuse path; emits `TIMING:` lines on stderr.
        browser_webgpu_host::run_component_repeat(
            &engine,
            path,
            &argv,
            &dirs,
            envs.as_deref(),
            repeat,
        )
    } else {
        // Historical single-shot path, silent (no TIMING lines) so
        // existing bench/test scripts see no stderr shape change.
        browser_webgpu_host::run_component_with_wasi_config(
            &engine,
            path,
            &argv,
            &dirs,
            envs.as_deref(),
        )
    }
}

/// Grammar:
///
///   [--dir HOST[:GUEST]]... [--env K=V]... <path> [args...]
///   --help | -h
///
/// Flags consumed by the host stop at the first positional. The path
/// is required; anything after it is guest argv.
fn parse_args() -> Result<Args> {
    let mut args = std::env::args_os().skip(1);
    let mut dirs: Vec<(PathBuf, String)> = Vec::new();
    let mut envs: Option<Vec<(String, String)>> = None;
    let mut path: Option<PathBuf> = None;
    let mut argv: Vec<String> = Vec::new();
    let mut repeat: usize = 1;

    while let Some(a) = args.next() {
        if path.is_some() {
            // Any subsequent tokens are guest argv.
            argv.push(
                a.into_string()
                    .map_err(|s| anyhow::anyhow!("non-UTF-8 argv token: {s:?}"))?,
            );
            continue;
        }

        let s = a
            .clone()
            .into_string()
            .map_err(|s| anyhow::anyhow!("non-UTF-8 argument: {s:?}"))?;

        match s.as_str() {
            "--help" | "-h" => return Ok(Args::Help),
            "--dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--dir requires an argument"))?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("--dir value must be UTF-8"))?;
                dirs.push(parse_dir_arg(&val)?);
            }
            "--env" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--env requires K=V"))?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("--env value must be UTF-8"))?;
                let (k, v) = val
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("--env expects K=V, got {val:?}"))?;
                envs.get_or_insert_with(Vec::new)
                    .push((k.to_string(), v.to_string()));
            }
            "--repeat" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--repeat requires an integer argument"))?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("--repeat value must be UTF-8"))?;
                repeat = parse_repeat(&val)?;
            }
            _ if s.starts_with("--dir=") => {
                dirs.push(parse_dir_arg(&s["--dir=".len()..])?);
            }
            _ if s.starts_with("--env=") => {
                let val = &s["--env=".len()..];
                let (k, v) = val
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("--env expects K=V, got {val:?}"))?;
                envs.get_or_insert_with(Vec::new)
                    .push((k.to_string(), v.to_string()));
            }
            _ if s.starts_with("--repeat=") => {
                repeat = parse_repeat(&s["--repeat=".len()..])?;
            }
            _ if s.starts_with("--") => {
                anyhow::bail!("unknown option: {s:?}");
            }
            _ => {
                path = Some(PathBuf::from(a));
            }
        }
    }

    let path = path.ok_or_else(|| {
        anyhow::anyhow!("missing required argument: <path/to/component.wasm>")
    })?;
    Ok(Args::Run { path, argv, dirs, envs, repeat })
}

fn parse_repeat(s: &str) -> Result<usize> {
    let n: usize = s
        .parse()
        .map_err(|_| anyhow::anyhow!("--repeat expects a positive integer, got {s:?}"))?;
    if n == 0 {
        anyhow::bail!("--repeat N: N must be >= 1 (got 0)");
    }
    Ok(n)
}

fn parse_dir_arg(s: &str) -> Result<(PathBuf, String)> {
    let (host, guest) = match s.split_once(':') {
        Some((h, g)) => (h, g.to_string()),
        None => {
            let p = PathBuf::from(s);
            let g = p
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("--dir {s:?}: cannot derive guest path from basename")
                })?
                .to_string();
            return Ok((p, g));
        }
    };
    Ok((PathBuf::from(host), guest))
}
