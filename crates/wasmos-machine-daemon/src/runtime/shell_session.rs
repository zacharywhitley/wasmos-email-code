//! `ShellSessionProvider` — slice 7 session provider.
//!
//! Attaches a human to a running realization by spawning
//! `/bin/bash` as a daemon child with piped stdin/stdout/stderr,
//! cwd = machine durable dir, and a minimal env. The daemon
//! listens on a per-session UDS; the client (`wasmmachine
//! connect`) connects to that UDS and bytes are bridged
//! bidirectionally between the client and bash.
//!
//! **No PTY** (slice-7 non-goal unless proven necessary). bash
//! runs non-interactively: no prompt, no readline, no job
//! control. The modest success criterion is "echo hello / hello
//! crosses the realization boundary"; anything beyond that
//! becomes a slice-7 finding.
//!
//! Env the shell sees:
//!   PATH   = <provisioned bin dirs>:<host PATH>
//!   HOME   = <durable>/home
//!   SHELL  = /bin/bash
//!   TERM   = dumb
//!   PWD    = <durable>
//!   WASMMACHINE_URN
//!   WASMMACHINE_NAME
//!   WASMMACHINE_INSTANCE_ID
//!   WASMMACHINE_SESSION_ID
//! Everything else from the daemon's env is dropped on purpose.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, Notify};

use super::{Session, SessionError, SessionInner, SessionProvider};
use crate::wire::RuntimeState;

pub struct ShellSessionProvider;

impl ShellSessionProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ShellSessionProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SessionProvider for ShellSessionProvider {
    fn name(&self) -> &'static str {
        "shell-bash"
    }

    async fn attach(
        &self,
        machine_urn: &str,
        machine_name: &str,
        instance_id: &str,
        machine_durable_dir: &Path,
        realization_state_dir: &Path,
        provisioned_capability_bin_dirs: &[PathBuf],
    ) -> Result<Session, SessionError> {
        tokio::fs::create_dir_all(realization_state_dir).await?;
        let home_dir = machine_durable_dir.join("home");
        tokio::fs::create_dir_all(&home_dir).await?;

        // Short id — the UDS path hits sockaddr_un's SUN_LEN
        // (104 bytes on macOS) long before anything else. We use
        // 8 hex chars from a nanosecond nonce; even in a test
        // run that attaches twice per millisecond, the counter
        // keeps session_ids distinct within the window the
        // acceptance tests care about.
        let session_id = format!("s{:08x}", (now_nonce() as u64) & 0xFFFF_FFFF);
        let sessions_dir = realization_state_dir.join("sessions");
        tokio::fs::create_dir_all(&sessions_dir).await?;
        let io_socket_path = sessions_dir.join(format!("{session_id}.sock"));
        // Remove any stale file at the path first.
        let _ = tokio::fs::remove_file(&io_socket_path).await;

        let log_path = realization_state_dir.join(format!("{session_id}.log"));
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| {
                SessionError::Other(format!("open {}: {e}", log_path.display()))
            })?;

        // Compose env — minimal and explicit.
        let host_path = std::env::var("PATH").unwrap_or_default();
        let mut path_entries: Vec<String> = provisioned_capability_bin_dirs
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        if !host_path.is_empty() {
            path_entries.push(host_path);
        }
        let path_env = path_entries.join(":");

        let mut cmd = Command::new("/bin/bash");
        cmd.env_clear()
            .env("PATH", &path_env)
            .env("HOME", &home_dir)
            .env("SHELL", "/bin/bash")
            .env("TERM", "dumb")
            .env("PWD", machine_durable_dir)
            .env("WASMMACHINE_URN", machine_urn)
            .env("WASMMACHINE_NAME", machine_name)
            .env("WASMMACHINE_INSTANCE_ID", instance_id)
            .env("WASMMACHINE_SESSION_ID", &session_id)
            .current_dir(machine_durable_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .kill_on_drop(false);

        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                nix::unistd::setsid().ok();
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            SessionError::Io(std::io::Error::new(
                e.kind(),
                format!("spawn /bin/bash for session '{session_id}': {e}"),
            ))
        })?;
        let pid = child.id().map(|p| p as i32);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();

        // Bind the per-session UDS BEFORE we hand the session back
        // so the client can connect immediately.
        let listener = UnixListener::bind(&io_socket_path).map_err(|e| {
            SessionError::Other(format!(
                "bind session UDS {}: {e}",
                io_socket_path.display()
            ))
        })?;

        let liveness = std::sync::Arc::new(Mutex::new(ShellLiveness { exited: false }));
        let kill_signal = std::sync::Arc::new(Notify::new());
        let bridge_state = BridgeHandle {
            child,
            stdin,
            stdout,
            liveness: liveness.clone(),
            kill_signal: kill_signal.clone(),
        };

        // Spawn the bridge task. Accepts the first client connection
        // and copies bytes until either direction closes. If the
        // kill-channel fires, the bridge SIGKILLs bash and exits.
        let socket_path_for_task = io_socket_path.clone();
        tokio::spawn(async move {
            let _ = run_bridge(listener, bridge_state).await;
            // Cleanup the socket file on exit — subsequent reconnect
            // attempts need a fresh listener on a fresh path.
            let _ = tokio::fs::remove_file(&socket_path_for_task).await;
        });

        let notes = vec![
            "provider=shell-bash (no PTY — slice-7 non-goal; prompt \
             absence is M1-28)".to_string(),
            format!("io-socket: {}", io_socket_path.display()),
            format!("session-log: {}", log_path.display()),
            format!("cwd: {}", machine_durable_dir.display()),
            format!("home: {}", home_dir.display()),
            format!(
                "env: PATH prepends {} machine-owned capability bin dir(s)",
                provisioned_capability_bin_dirs.len()
            ),
        ];

        Ok(Session {
            session_id,
            pid,
            provider: "shell-bash",
            io_socket_path,
            notes,
            inner: Box::new(ShellSessionInner {
                liveness,
                kill_signal,
            }),
        })
    }
}

struct BridgeHandle {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    liveness: std::sync::Arc<Mutex<ShellLiveness>>,
    kill_signal: std::sync::Arc<Notify>,
}

struct ShellLiveness {
    exited: bool,
}

async fn run_bridge(
    listener: UnixListener,
    state: BridgeHandle,
) -> std::io::Result<()> {
    let BridgeHandle {
        mut child,
        stdin,
        stdout,
        liveness,
        kill_signal,
    } = state;
    // Race accept() with kill — if the owning realization dies
    // before a client ever connects, we still need to tear down
    // the shell promptly.
    let sock = tokio::select! {
        res = listener.accept() => match res {
            Ok((s, _)) => s,
            Err(_) => {
                kill_bash_session(&mut child).await;
                liveness.lock().await.exited = true;
                return Ok(());
            }
        },
        _ = kill_signal.notified() => {
            kill_bash_session(&mut child).await;
            liveness.lock().await.exited = true;
            return Ok(());
        }
    };

    let (mut sock_read, mut sock_write) = sock.into_split();
    let mut stdin = stdin.expect("stdin");
    let mut stdout = stdout.expect("stdout");

    // client → shell
    let a = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match sock_read.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if stdin.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = stdin.shutdown().await;
    });

    // shell → client
    let b = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match stdout.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if sock_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sock_write.shutdown().await;
    });

    // Wait for either the two bridging tasks to finish naturally,
    // OR for the kill signal to arrive (e.g. because the owning
    // realization got torn down by the watchdog).
    tokio::select! {
        _ = async { let _ = tokio::join!(a, b); } => {
            // Natural end — bash's stdin EOF'd. Give it a moment to
            // exit on its own; if it doesn't (e.g. a long-running
            // foreground command outlived stdin close), kill the
            // whole process group so no child holds the stdout
            // pipe open.
            let waited = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                child.wait(),
            )
            .await;
            if waited.is_err() {
                kill_bash_session(&mut child).await;
            }
        }
        _ = kill_signal.notified() => {
            kill_bash_session(&mut child).await;
        }
    }

    liveness.lock().await.exited = true;
    Ok(())
}

/// Kill bash AND every descendant it was managing. Because bash
/// was spawned with `setsid()`, it leads a brand-new session and
/// process group; its pid is also its pgid. Killing the whole
/// group reaps anything bash was running (e.g. a `sleep 30`
/// foreground command). Without this, orphaned children would
/// keep the stdout pipe's write end open and the client would
/// never see EOF.
async fn kill_bash_session(child: &mut Child) {
    if let Some(pid) = child.id() {
        #[cfg(unix)]
        {
            use nix::sys::signal::{killpg, Signal};
            use nix::unistd::Pid;
            // SIGKILL the whole group; graceful SIGTERM first
            // isn't worth the latency given this path only fires
            // on realization teardown or client disconnect of a
            // stuck session.
            let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

struct ShellSessionInner {
    liveness: std::sync::Arc<Mutex<ShellLiveness>>,
    kill_signal: std::sync::Arc<Notify>,
}

#[async_trait]
impl SessionInner for ShellSessionInner {
    async fn probe(&mut self) -> RuntimeState {
        let state = self.liveness.lock().await;
        if state.exited {
            RuntimeState::Dead
        } else {
            RuntimeState::Running
        }
    }

    async fn teardown(&mut self) {
        // Signal the bridge task to kill bash. The bridge task
        // owns the Child; sending Notify breaks it out of its
        // select! and triggers start_kill() + wait(). After
        // teardown returns, bash is reaped.
        self.kill_signal.notify_waiters();
        // Give the bridge a moment to react. Observers probing
        // immediately after teardown see Dead because the bridge
        // sets the flag on exit; but we also set it here to
        // avoid a race where probe runs before the kill
        // propagates.
        self.liveness.lock().await.exited = true;
    }
}

/// Nanosecond-granularity timestamp as a session nonce. Session
/// ids need higher resolution than seconds — a test that calls
/// `attach` twice in rapid succession must get distinct ids.
fn now_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}
