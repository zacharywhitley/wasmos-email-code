//! ADR-0035 Phase-9 clang CLI stand-in. Mirrors wasmos-cargo-cli;
//! argv[0] is inserted as "clang" so the clang capability's
//! validation accepts.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::signal;

use wasmos_capability_clang::{ClangCapability, ClangError};
use wasmos_exec_broker::{Broker, ExecutionEvent, Invocation, StdinMode};
use wasmos_exec_provider_local::LocalProvider;

fn install_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_env("WASMOS_CLANG_LOG")
        .unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = fmt().with_env_filter(filter).with_target(false).try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    install_tracing();
    let total_start = std::time::Instant::now();

    // `wasmos-clang -c foo.c` → argv = ["clang", "-c", "foo.c"].
    let mut argv: Vec<String> = env::args().skip(1).collect();
    argv.insert(0, "clang".into());

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let env: HashMap<String, String> = env::vars().collect();

    let invocation = Invocation {
        argv,
        cwd,
        env,
        stdin: StdinMode::InheritHost,
        timeout: Some(Duration::from_secs(60 * 60)),
        workspace: None,
    };

    let mut broker = Broker::new();
    broker.register(Arc::new(LocalProvider::new()));
    let capability = ClangCapability::new(Arc::new(broker));

    let mut run = match capability.invoke(invocation).await {
        Ok(r) => r,
        Err(ClangError::NotClang(s)) => {
            eprintln!("wasmos-clang: argv[0] was not a clang-family tool: {s}");
            return ExitCode::from(2);
        }
        Err(ClangError::EmptyArgv) => {
            eprintln!("wasmos-clang: empty argv");
            return ExitCode::from(2);
        }
        Err(ClangError::Broker(e)) => {
            eprintln!("clang: {}", e.agent_diagnostic());
            tracing::debug!(error = %e, "broker returned error");
            return ExitCode::from(70);
        }
    };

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
                    ExecutionEvent::Started => tracing::debug!("process started"),
                    ExecutionEvent::Stdout(bytes) => {
                        let _ = stdout.write_all(&bytes).await;
                        let _ = stdout.flush().await;
                    }
                    ExecutionEvent::Stderr(bytes) => {
                        let _ = stderr.write_all(&bytes).await;
                        let _ = stderr.flush().await;
                    }
                    ExecutionEvent::Exited { code } => { exit_code = code; break; }
                    ExecutionEvent::Failed(reason) => { failed_reason = Some(reason); break; }
                }
            }
            _ = signal::ctrl_c() => {
                if let Some(c) = cancel.take() {
                    let _ = c.send(());
                    eprintln!("wasmos-clang: cancellation requested");
                }
            }
        }
    }

    run.mark_execution_finished(exit_code);
    if let Err(e) = run.release().await {
        eprintln!("wasmos-clang: lease release failed: {e}");
    }
    tracing::info!(
        stage = "total",
        elapsed_ms = total_start.elapsed().as_millis() as u64,
        exit_code = ?exit_code,
        "wasmos-clang total elapsed",
    );

    if let Some(reason) = failed_reason {
        eprintln!("clang: {reason}");
        return ExitCode::from(70);
    }

    match exit_code {
        Some(code) if (0..=255).contains(&code) => ExitCode::from(code as u8),
        Some(_) => ExitCode::from(1),
        None => ExitCode::from(130),
    }
}
