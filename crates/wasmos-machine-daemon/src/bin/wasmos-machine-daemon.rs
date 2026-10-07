//! Daemon binary entrypoint. Thin tokio wrapper over
//! `wasmos_machine_daemon::run_daemon`.

use std::path::PathBuf;
use std::process::ExitCode;

use wasmos_machine_daemon::{resolve_state_root, run_daemon};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    // Minimal arg parse: `--state-root <path>`. If absent, use the
    // same resolution wasmmachine does.
    let mut args = std::env::args().skip(1);
    let mut state_root: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--state-root" => match args.next() {
                Some(p) => state_root = Some(PathBuf::from(p)),
                None => {
                    eprintln!("wasmos-machine-daemon: --state-root needs a path");
                    return ExitCode::from(2);
                }
            },
            "-h" | "--help" => {
                print!("{}", HELP);
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("wasmos-machine-daemon: unknown argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let state_root = match state_root {
        Some(p) => p,
        None => match resolve_state_root() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("wasmos-machine-daemon: {e}");
                return ExitCode::from(1);
            }
        },
    };

    match run_daemon(state_root).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wasmos-machine-daemon: {e}");
            ExitCode::from(1)
        }
    }
}

const HELP: &str = "\
wasmos-machine-daemon — WasmMachine control plane

USAGE:
    wasmos-machine-daemon [--state-root <dir>]

Normally autostarted by `wasmmachine start`. Owns runtime
realizations and exposes them over a UDS at <state-root>/daemon.sock.
See docs/research/campaign-ii-product-spine.md.
";
