//! WasmMachine daemon — Campaign II milestone 1 slice 3.
//!
//! Library surface: wire types + daemon client + runtime trait.
//! The binary (`src/bin/wasmos-machine-daemon.rs`) is a thin
//! `#[tokio::main]` wrapper over `run_daemon`.

pub mod client;
pub mod manager;
pub mod runtime;
pub mod server;
pub mod wire;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::manager::Manager;
use crate::runtime::MachineRuntime;
use crate::server::{router, ServerState};

#[derive(Debug, thiserror::Error)]
pub enum DaemonBootError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("already running: pid {pid} holds {sock}")]
    AlreadyRunning { pid: i32, sock: String },
    #[error("other: {0}")]
    Other(String),
}

/// Run the daemon for a given state root. Blocks until the
/// process is signaled.
pub async fn run_daemon(state_root: PathBuf) -> Result<(), DaemonBootError> {
    tokio::fs::create_dir_all(&state_root).await?;

    let sock = client::sock_path(&state_root);
    let pid_path = client::pid_path(&state_root);

    // If something else holds the socket and is answering, bail
    // out with a clear error. If the socket file is stale (no
    // listener), unlink it and continue.
    if sock.exists() {
        let test = client::DaemonClient::new(sock.clone());
        match test.meta().await {
            Ok(meta) => {
                return Err(DaemonBootError::AlreadyRunning {
                    pid: meta.daemon_pid,
                    sock: sock.display().to_string(),
                });
            }
            Err(_) => {
                // Stale socket file. Remove it.
                let _ = tokio::fs::remove_file(&sock).await;
            }
        }
    }

    // Pick a runtime by platform. Explicit override via env var.
    let runtime: Arc<dyn MachineRuntime> =
        match std::env::var("WASMOS_MACHINE_RUNTIME").as_deref() {
            Ok("wasmtime") => Arc::new(runtime::wasmtime_child::WasmtimeChildRuntime::new()),
            Ok("firecracker") => {
                #[cfg(target_os = "linux")]
                {
                    Arc::new(runtime::firecracker::FirecrackerRuntime::new())
                }
                #[cfg(not(target_os = "linux"))]
                {
                    return Err(DaemonBootError::Other(
                        "firecracker runtime is linux-only".into(),
                    ));
                }
            }
            _ => default_runtime(),
        };

    tracing::info!("runtime provider: {}", runtime.name());

    let capability_runtimes = runtime::default_capability_registry();
    let session_provider = Arc::from(runtime::default_session_provider());
    let manager = Arc::new(Manager::new(
        state_root.clone(),
        runtime,
        capability_runtimes,
        session_provider,
    ));
    let started_at = now_unix();
    let daemon_pid = std::process::id() as i32;

    let state = Arc::new(ServerState {
        manager,
        daemon_pid,
        state_root_display: state_root.display().to_string(),
        started_at_unix: started_at,
    });

    let app = router(state.clone());

    tokio::fs::write(&pid_path, daemon_pid.to_string().as_bytes()).await?;

    let listener = tokio::net::UnixListener::bind(&sock)?;
    tracing::info!("listening on {}", sock.display());

    // Watchdog — on macOS the realization is a modeled container,
    // not a real one, so machine death is only noticed when
    // something probes. A short-interval sweep catches it so that
    // sessions whose owning realization has died terminate within
    // a bounded window.
    let watchdog_manager = state.manager.clone();
    tokio::spawn(async move {
        let interval = std::time::Duration::from_millis(500);
        loop {
            tokio::time::sleep(interval).await;
            watchdog_manager.watchdog_sweep().await;
        }
    });

    let serve_result = axum::serve(listener, app).await;

    // Best-effort cleanup. If we crashed, the next daemon invocation
    // will unlink stale files; see run_daemon's startup block.
    let _ = tokio::fs::remove_file(&sock).await;
    let _ = tokio::fs::remove_file(&pid_path).await;

    serve_result.map_err(DaemonBootError::from)
}

fn default_runtime() -> Arc<dyn MachineRuntime> {
    #[cfg(target_os = "linux")]
    {
        // On Linux Firecracker is the eventual default, but
        // slice 3 lands the scaffold only — fall back to the
        // cross-platform wasmtime child until slice 3b lands.
        Arc::new(runtime::wasmtime_child::WasmtimeChildRuntime::new())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Arc::new(runtime::wasmtime_child::WasmtimeChildRuntime::new())
    }
}

/// Resolve the state root using the same precedence wasmmachine
/// uses: explicit env override → XDG → $HOME.
pub fn resolve_state_root() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("WASMMACHINE_STATE_DIR") {
        if !explicit.is_empty() {
            return Ok(PathBuf::from(explicit));
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
        if !xdg.is_empty() {
            return Ok(PathBuf::from(xdg).join("wasmmachine"));
        }
    }
    let home = std::env::var_os("HOME").ok_or_else(|| {
        "cannot determine machine state directory: $HOME is unset.\n\
         Set $WASMMACHINE_STATE_DIR or $HOME to continue."
            .to_string()
    })?;
    Ok(PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("wasmmachine"))
}

/// Resolve the path to a sibling-installed daemon binary. Called
/// by wasmmachine's autostart path. First tries
/// `<current_exe>/../wasmos-machine-daemon`; falls back to
/// `wasmos-machine-daemon` on PATH.
pub fn find_daemon_binary() -> Result<PathBuf, String> {
    if let Ok(cur) = std::env::current_exe() {
        if let Some(parent) = cur.parent() {
            let sibling = parent.join("wasmos-machine-daemon");
            if sibling.exists() {
                return Ok(sibling);
            }
        }
    }
    which("wasmos-machine-daemon")
        .ok_or_else(|| "wasmos-machine-daemon not found on PATH".to_string())
}

fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(bin);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// Keep std::path::Path in scope so unused-import lints don't
// trip when the compiler reorders imports.
#[allow(dead_code)]
fn _keep_path_in_scope(_: &Path) {}
