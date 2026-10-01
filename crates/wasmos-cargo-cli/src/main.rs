//! ADR-0035 Phase-1 agent stand-in.
//!
//! Running `wasmos-cargo <cargo-args…>` on a developer machine
//! exercises the full capability chain:
//!
//!   this binary
//!     ↓  CargoCapability::invoke
//!   wasmos-capability-cargo
//!     ↓  Broker::acquire + execute
//!   wasmos-exec-broker
//!     ↓  can_satisfy + acquire + execute + release
//!   wasmos-exec-provider-local
//!     ↓  tokio::process::Command
//!   host cargo
//!
//! which is the same shape the agent will later use via a Mohabi
//! command-resolver interception or a WDP wire call. The only
//! layer that will change over time is the provider.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::signal;

use wasmos_capability_cargo::{CargoCapability, CargoError};
use wasmos_exec_broker::{Broker, ExecutionEvent, Invocation, StdinMode};
use wasmos_exec_provider_local::LocalProvider;

fn install_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_env("WASMOS_CARGO_LOG")
        .unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = fmt().with_env_filter(filter).with_target(false).try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    install_tracing();

    // argv convention: `wasmos-cargo build --release` →
    // the capability sees argv = ["cargo", "build", "--release"].
    // We *do not* require the user to pass "cargo" themselves —
    // this binary IS the cargo surface.
    let mut argv: Vec<String> = env::args().skip(1).collect();
    argv.insert(0, "cargo".into());

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    // Pre-populate env from the host — the capability doesn't want
    // to care about this, and the local provider will do a selective
    // pass-through anyway. We hand through whatever the user has set.
    let env: HashMap<String, String> =
        env::vars().collect();

    let invocation = Invocation {
        argv,
        cwd,
        env,
        stdin: StdinMode::InheritHost,
        timeout: Some(Duration::from_secs(60 * 60)),
    };

    // Wire the chain.
    let mut broker = Broker::new();
    broker.register(Arc::new(LocalProvider::new()));
    let capability = CargoCapability::new(Arc::new(broker));

    let mut run = match capability.invoke(invocation).await {
        Ok(r) => r,
        Err(CargoError::NotCargo(s)) => {
            eprintln!("wasmos-cargo: argv[0] was not cargo: {s}");
            return ExitCode::from(2);
        }
        Err(CargoError::EmptyArgv) => {
            eprintln!("wasmos-cargo: empty argv");
            return ExitCode::from(2);
        }
        Err(CargoError::Broker(e)) => {
            eprintln!("wasmos-cargo: broker error: {e}");
            return ExitCode::from(70); // sysexits EX_SOFTWARE
        }
    };

    // Pump the event stream to real stdio. Cancellation on ^C maps
    // to Execution::cancel.
    let mut cancel = Some(std::mem::replace(
        &mut run.execution.cancel,
        tokio::sync::oneshot::channel::<()>().0,
    ));

    let mut exit_code: Option<i32> = None;
    let mut failed_reason: Option<String> = None;

    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();

    loop {
        tokio::select! {
            evt = run.execution.events.recv() => {
                let Some(evt) = evt else { break; };
                match evt {
                    ExecutionEvent::Started => {
                        tracing::debug!("process started");
                    }
                    ExecutionEvent::Stdout(bytes) => {
                        let _ = stdout.write_all(&bytes).await;
                        let _ = stdout.flush().await;
                    }
                    ExecutionEvent::Stderr(bytes) => {
                        let _ = stderr.write_all(&bytes).await;
                        let _ = stderr.flush().await;
                    }
                    ExecutionEvent::Exited { code } => {
                        exit_code = code;
                        break;
                    }
                    ExecutionEvent::Failed(reason) => {
                        failed_reason = Some(reason);
                        break;
                    }
                }
            }
            _ = signal::ctrl_c() => {
                if let Some(c) = cancel.take() {
                    let _ = c.send(());
                    eprintln!("wasmos-cargo: cancellation requested");
                }
                // Keep reading events until the terminal event.
            }
        }
    }

    // Explicit release so the broker's bookkeeping tracks correctly.
    if let Err(e) = run.release().await {
        eprintln!("wasmos-cargo: lease release failed: {e}");
    }

    if let Some(reason) = failed_reason {
        eprintln!("wasmos-cargo: {reason}");
        return ExitCode::from(70);
    }

    match exit_code {
        Some(code) if (0..=255).contains(&code) => ExitCode::from(code as u8),
        Some(_) => ExitCode::from(1),
        // Signalled / cancelled — mirror shell convention.
        None => ExitCode::from(130),
    }
}
