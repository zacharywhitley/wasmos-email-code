//! `v86-fs-host` — launcher for a v86 (or other) wasm-command
//! component with host preopens + host wasi:http.
//!
//! # History
//!
//! Previously this crate embedded wasmtime 47 directly and hosted a
//! CUSTOM wasi:filesystem backed by NATIVE ZeroFS, using wasmtime's
//! `bindgen! with:` mechanism to share stream-resource identity
//! across wasi:filesystem / wasi:io / wasi:http (the workaround for
//! `wac` composition's per-interface resource-identity limitation).
//!
//! On 2026-09-16 the crate migrated onto `wasmos-runtime-api` per
//! `docs/design/wasm-machine-follow-on.md`. In the wasmos runtime
//! seam wasi:filesystem, wasi:io, and wasi:http all come from the
//! same wasmtime-wasi crate the adapter installs — the shared-
//! resource-identity comes for free, so the custom filesystem +
//! bindgen `with:` workaround is unnecessary. Filesystem access
//! now flows through host preopens declared on `WasiEnvironment`.
//!
//! ZeroFS-backed filesystems are a future add — they would need a
//! `WasiFilesystemProvider` primitive on runtime-api; see the
//! follow-on doc's § D for the design.
//!
//! # CLI
//!
//! ```text
//! v86-fs-host <consumer.wasm> [--preopen HOST:GUEST[:ro]] […]
//!                             [--network]
//!                             [--env KEY=VAL] […]
//! ```
//!
//! The launcher instantiates the component as a `wasi:cli/run`
//! command and drives it to completion. Exit code mirrors the
//! guest's exit-code shape: 0 on `Ok(())`, 1 on `Err(())`, -1 on
//! a runtime trap.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use bytes::Bytes;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, ExecutionContext, Preopen, Runtime, WasiEnvironment,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

// ─── CLI parsing ──────────────────────────────────────────────────

/// One preopen entry parsed from `--preopen HOST:GUEST[:ro]`.
#[derive(Debug, Clone)]
struct PreopenArg {
    host: PathBuf,
    guest: String,
    read_only: bool,
}

#[derive(Debug, Default)]
struct Args {
    wasm_path: Option<PathBuf>,
    preopens: Vec<PreopenArg>,
    envs: Vec<(String, String)>,
    network: bool,
    inherit_stdio: bool,
}

fn parse_args() -> Result<Args> {
    let mut out = Args {
        // Legacy default: v86 needed inherit-stdio for its console.
        inherit_stdio: true,
        ..Default::default()
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--network" => out.network = true,
            "--no-stdio" => out.inherit_stdio = false,
            "--preopen" => {
                let spec = it
                    .next()
                    .context("--preopen requires HOST:GUEST[:ro] argument")?;
                out.preopens.push(parse_preopen(&spec)?);
            }
            "--env" => {
                let kv = it.next().context("--env requires KEY=VAL argument")?;
                let (k, v) = kv
                    .split_once('=')
                    .with_context(|| format!("--env {kv:?} must be KEY=VAL"))?;
                out.envs.push((k.into(), v.into()));
            }
            "--help" | "-h" => {
                eprintln!("usage: v86-fs-host <consumer.wasm> [OPTIONS]");
                eprintln!();
                eprintln!("options:");
                eprintln!("  --preopen HOST:GUEST[:ro]  mount HOST directory at GUEST inside the component");
                eprintln!("  --env KEY=VAL              add environment variable to the component");
                eprintln!("  --network                  grant wasi:sockets + wasi:http access");
                eprintln!("  --no-stdio                 don't inherit host stdio into the component");
                std::process::exit(0);
            }
            other if out.wasm_path.is_none() && !other.starts_with('-') => {
                out.wasm_path = Some(PathBuf::from(other));
            }
            other => anyhow::bail!("unknown argument {other:?}"),
        }
    }
    if out.wasm_path.is_none() {
        anyhow::bail!("usage: v86-fs-host <consumer.wasm> [OPTIONS]");
    }
    Ok(out)
}

fn parse_preopen(spec: &str) -> Result<PreopenArg> {
    // HOST:GUEST[:ro]
    let mut parts = spec.splitn(3, ':');
    let host = parts
        .next()
        .filter(|s| !s.is_empty())
        .context("--preopen HOST empty")?;
    let guest = parts
        .next()
        .filter(|s| !s.is_empty())
        .context("--preopen GUEST empty")?;
    let mode = parts.next().unwrap_or("rw");
    let read_only = match mode {
        "ro" => true,
        "rw" => false,
        other => anyhow::bail!("--preopen mode {other:?} must be `ro` or `rw`"),
    };
    Ok(PreopenArg {
        host: PathBuf::from(host),
        guest: guest.to_string(),
        read_only,
    })
}

// ─── Environment assembly ─────────────────────────────────────────

fn build_env(args: &Args) -> WasiEnvironment {
    let mut env = WasiEnvironment::sandboxed().with_args(["v86-fs-host"]);

    for (k, v) in &args.envs {
        env = env.with_env(k, v);
    }

    for p in &args.preopens {
        let preopen = if p.read_only {
            Preopen::read_only(p.host.clone(), p.guest.clone())
        } else {
            Preopen::read_write(p.host.clone(), p.guest.clone())
        };
        env = env.with_preopen(preopen);
    }

    if args.network {
        env = env.with_network();
    }

    // Stdio inheritance: mirrors the previous default so v86's
    // console output continues to reach the operator's terminal.
    if args.inherit_stdio {
        env.inherit_stdin = true;
        env.inherit_stdout = true;
        env.inherit_stderr = true;
    }

    env
}

// ─── Main ─────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let wasm_path = args.wasm_path.clone().unwrap();

    let bytes =
        std::fs::read(&wasm_path).with_context(|| format!("reading {}", wasm_path.display()))?;

    let runtime = WasmtimeV48Runtime::new(Default::default())
        .map_err(|e| anyhow::anyhow!("building wasmos runtime: {e}"))?;
    let runtime: Arc<dyn Runtime> = Arc::new(runtime);

    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: Bytes::from(bytes),
                name: wasm_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::to_string),
            },
            CompileOptions::default(),
        )
        .await
        .with_context(|| format!("compiling {}", wasm_path.display()))?;

    let env = build_env(&args);
    let ctx = ExecutionContext::new().with_wasi(env);

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .with_context(|| format!("instantiating {}", wasm_path.display()))?;

    eprintln!(
        "[v86-fs-host] instantiated OK: wasi:filesystem + wasi:http coexist through wasmos-runtime-api"
    );

    let exit = match instance.call_wasi_command().await {
        Ok(Ok(())) => 0,
        Ok(Err(())) => 1,
        Err(e) => {
            eprintln!("[v86-fs-host] runtime error: {e:#}");
            -1
        }
    };

    if exit != 0 {
        std::process::exit(exit);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── parse_preopen ──────────────────────────────────────────

    #[test]
    fn parse_preopen_rw_default() {
        let p = parse_preopen("/tmp/host:/guest").unwrap();
        assert_eq!(p.host, PathBuf::from("/tmp/host"));
        assert_eq!(p.guest, "/guest");
        assert!(!p.read_only);
    }

    #[test]
    fn parse_preopen_ro_mode() {
        let p = parse_preopen("/tmp/host:/guest:ro").unwrap();
        assert!(p.read_only);
    }

    #[test]
    fn parse_preopen_explicit_rw_mode() {
        let p = parse_preopen("/tmp/host:/guest:rw").unwrap();
        assert!(!p.read_only);
    }

    #[test]
    fn parse_preopen_rejects_empty_host() {
        assert!(parse_preopen(":/guest").is_err());
    }

    #[test]
    fn parse_preopen_rejects_empty_guest() {
        assert!(parse_preopen("/host:").is_err());
    }

    #[test]
    fn parse_preopen_rejects_bogus_mode() {
        let err = parse_preopen("/host:/guest:maybe").unwrap_err().to_string();
        assert!(err.contains("maybe"), "expected mode-name in error: {err}");
    }

    // ── build_env ──────────────────────────────────────────────

    fn args_with(preopens: Vec<PreopenArg>, network: bool, inherit_stdio: bool) -> Args {
        Args {
            wasm_path: Some(PathBuf::from("dummy.wasm")),
            preopens,
            envs: Vec::new(),
            network,
            inherit_stdio,
        }
    }

    #[test]
    fn build_env_sandbox_default_has_no_network_no_preopens() {
        let args = args_with(Vec::new(), false, false);
        let env = build_env(&args);
        assert!(!env.allow_network);
        assert!(env.preopens.is_empty());
        // Stdio flags all false when inherit_stdio == false.
        assert!(!env.inherit_stdin);
        assert!(!env.inherit_stdout);
        assert!(!env.inherit_stderr);
    }

    #[test]
    fn build_env_network_flag_toggles_allow_network() {
        let args = args_with(Vec::new(), true, false);
        let env = build_env(&args);
        assert!(env.allow_network);
    }

    #[test]
    fn build_env_inherit_stdio_true_flips_all_three_flags() {
        let args = args_with(Vec::new(), false, true);
        let env = build_env(&args);
        assert!(env.inherit_stdin);
        assert!(env.inherit_stdout);
        assert!(env.inherit_stderr);
    }

    #[test]
    fn build_env_preopens_land_on_wasi_environment() {
        let args = args_with(
            vec![
                PreopenArg {
                    host: PathBuf::from("/host1"),
                    guest: "/guest1".into(),
                    read_only: false,
                },
                PreopenArg {
                    host: PathBuf::from("/host2"),
                    guest: "/guest2".into(),
                    read_only: true,
                },
            ],
            false,
            false,
        );
        let env = build_env(&args);
        assert_eq!(env.preopens.len(), 2);
        assert_eq!(env.preopens[0].guest_path, "/guest1");
        assert!(!env.preopens[0].read_only);
        assert_eq!(env.preopens[1].guest_path, "/guest2");
        assert!(env.preopens[1].read_only);
    }

    #[test]
    fn build_env_env_vars_land_on_wasi_environment() {
        let mut args = args_with(Vec::new(), false, false);
        args.envs = vec![
            ("KEY".into(), "VAL".into()),
            ("OTHER".into(), "".into()),
        ];
        let env = build_env(&args);
        assert!(env.env.contains(&("KEY".into(), "VAL".into())));
        assert!(env.env.contains(&("OTHER".into(), "".into())));
    }

    #[test]
    fn build_env_argv0_is_v86_fs_host() {
        let args = args_with(Vec::new(), false, false);
        let env = build_env(&args);
        assert_eq!(env.args, vec!["v86-fs-host".to_string()]);
    }
}
