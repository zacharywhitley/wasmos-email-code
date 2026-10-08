//! `WasmtimeChildRuntime` — cross-platform runtime that satisfies
//! the Slice 3 lifetime falsifier by owning a `wasmtime run`
//! subprocess with a kept-open stdin pipe.
//!
//! The sentinel guest (`sentinel.wat`) blocks in `fd_read(0)`
//! for the entire lifetime of its stdin. The daemon holds the
//! write end of the pipe and never writes to it, so the child
//! blocks forever. When the daemon dies (or chooses to close
//! the pipe), the child reads EOF, exits 0, and cleans up.
//!
//! This is explicitly NOT a VM. It proves one thing only: the
//! daemon can own a realization whose lifetime is independent
//! of the invoking CLI process, and expose observation of that
//! realization through an HTTP boundary. Everything else about
//! "a machine" — isolation, authority enforcement, persistent
//! filesystem — is deferred to `FirecrackerRuntime` and later
//! slices. Output surfaces this clearly: `provider = "wasmtime"`
//! with a `not-a-vm` note.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};

use super::{MachineRuntime, Realization, RealizationInner, RealizeError};
use crate::wire::RuntimeState;

const SENTINEL_WAT: &str = include_str!("../sentinel.wat");

pub struct WasmtimeChildRuntime {
    /// Path to the `wasmtime` binary. If unset, falls back to
    /// looking it up on $PATH at realize time.
    pub wasmtime_bin: Option<PathBuf>,
}

impl WasmtimeChildRuntime {
    pub fn new() -> Self {
        Self { wasmtime_bin: None }
    }
}

impl Default for WasmtimeChildRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MachineRuntime for WasmtimeChildRuntime {
    fn name(&self) -> &'static str {
        "wasmtime"
    }

    async fn realize(
        &self,
        machine_urn: &str,
        state_dir: &Path,
        machine_durable_dir: Option<&Path>,
    ) -> Result<Realization, RealizeError> {
        tokio::fs::create_dir_all(state_dir).await?;

        let sentinel_path = state_dir.join("sentinel.wat");
        tokio::fs::write(&sentinel_path, SENTINEL_WAT).await?;

        let bin = self
            .wasmtime_bin
            .clone()
            .unwrap_or_else(|| PathBuf::from("wasmtime"));

        let log_path = state_dir.join("runtime.log");
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| {
                RealizeError::Other(format!("open {}: {e}", log_path.display()))
            })?;
        let log_err = log.try_clone().map_err(|e| {
            RealizeError::Other(format!("clone log fd: {e}"))
        })?;

        let mut cmd = Command::new(&bin);
        cmd.arg("run");

        // Slice 4 M1-01 PARTIAL seam: ONE hard-wired preopen.
        // `--dir host::guest` lands at WASI fd 3 inside the guest.
        // The guest's sentinel path_opens "marker" relative to it.
        if let Some(durable) = machine_durable_dir {
            cmd.arg("--dir").arg(format!("{}::/machine", durable.display()));
        }

        cmd.arg(&sentinel_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err))
            .kill_on_drop(false);

        // Escape the daemon's process group so the child outlives
        // any CLI client that was spawning the daemon — but still
        // dies with the daemon when the stdin pipe closes. On
        // non-unix this is a compile-time no-op.
        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                nix::unistd::setsid().ok();
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            RealizeError::Spawn(std::io::Error::new(
                e.kind(),
                format!(
                    "spawn `{} run {}`: {e} \
                     (is wasmtime installed and on PATH?)",
                    bin.display(),
                    sentinel_path.display()
                ),
            ))
        })?;

        let pid = child.id().map(|p| p as i32);

        // Hold the write end of stdin inside the realization. Dropping
        // it closes the pipe; the sentinel then observes EOF and exits.
        let stdin = child.stdin.take();

        let instance_id = format!(
            "wasmtime-{}-{}",
            pid.unwrap_or(0),
            now_unix()
        );

        let mut notes = vec![
            "provider=wasmtime (not-a-vm; proves daemon shape only)".to_string(),
            format!("sentinel-wat: {}", sentinel_path.display()),
            format!("runtime-log: {}", log_path.display()),
        ];
        if let Some(d) = machine_durable_dir {
            notes.push(format!(
                "machine-durable preopen: host {} -> guest /machine",
                d.display()
            ));
        }

        Ok(Realization {
            instance_id,
            pid,
            provider: "wasmtime",
            machine_durable_dir: machine_durable_dir.map(PathBuf::from),
            realization_state_dir: state_dir.to_path_buf(),
            notes,
            inner: Box::new(WasmtimeInner {
                _machine_urn: machine_urn.to_string(),
                child: Some(child),
                _stdin: stdin,
                sentinel_path,
            }),
            capabilities: std::collections::HashMap::new(),
            sessions: std::collections::HashMap::new(),
        })
    }
}

struct WasmtimeInner {
    _machine_urn: String,
    child: Option<Child>,
    _stdin: Option<ChildStdin>,
    sentinel_path: PathBuf,
}

#[async_trait]
impl RealizationInner for WasmtimeInner {
    async fn probe(&mut self) -> RuntimeState {
        match self.child.as_mut() {
            None => RuntimeState::Dead,
            Some(child) => match child.try_wait() {
                Ok(None) => RuntimeState::Running,
                Ok(Some(_)) => RuntimeState::Dead,
                Err(_) => RuntimeState::Dead,
            },
        }
    }

    async fn teardown(&mut self) {
        if let Some(mut stdin) = self._stdin.take() {
            let _ = stdin.shutdown().await;
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.wait().await;
        }
        let _ = tokio::fs::remove_file(&self.sentinel_path).await;
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
