//! `ClaudeExecCapabilityRuntime` — slice 6 capability runtime.
//!
//! Launches the machine-owned `claude` artifact as a native child
//! of the daemon. The exec is honest about what it is: on macOS
//! the capability process is a sibling of the machine realization
//! (both are daemon children); the ownership relationship is
//! modeled in the daemon's `Realization.capabilities` map but
//! not enforced by any process-containment mechanism. On
//! Firecracker (slice 3b) this becomes real containment inside
//! the guest.
//!
//! No TTY, no PTY, no credentials wiring (slice-6 non-goals).
//! stdin is a kept-open pipe held by the daemon — the capability
//! blocks on it the same way the sentinel does. cwd is the
//! machine's durable dir so the capability's working directory
//! IS its machine state root.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};

use super::{
    CapabilityInstance, CapabilityInstanceInner, CapabilityRuntime,
    CapabilityRuntimeError,
};
use crate::wire::RuntimeState;

pub struct ClaudeExecCapabilityRuntime;

impl ClaudeExecCapabilityRuntime {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ClaudeExecCapabilityRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl CapabilityRuntime for ClaudeExecCapabilityRuntime {
    fn name(&self) -> &'static str {
        "claude-exec"
    }

    fn can_run(&self, capability_id: &str) -> bool {
        capability_id == "claude"
    }

    async fn start(
        &self,
        _machine_urn: &str,
        capability_id: &str,
        artifact_path: &Path,
        machine_durable_dir: &Path,
        realization_state_dir: &Path,
    ) -> Result<CapabilityInstance, CapabilityRuntimeError> {
        if !tokio::fs::try_exists(artifact_path).await.unwrap_or(false) {
            return Err(CapabilityRuntimeError::ArtifactMissing(
                artifact_path.display().to_string(),
            ));
        }

        tokio::fs::create_dir_all(realization_state_dir).await?;
        let log_path =
            realization_state_dir.join(format!("capability-{capability_id}.log"));
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| {
                CapabilityRuntimeError::Other(format!(
                    "open {}: {e}",
                    log_path.display()
                ))
            })?;
        let log_err = log.try_clone().map_err(|e| {
            CapabilityRuntimeError::Other(format!("clone log fd: {e}"))
        })?;

        let mut cmd = Command::new(artifact_path);
        cmd.current_dir(machine_durable_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err))
            .kill_on_drop(false);

        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                // Detach so the capability survives this daemon's
                // process group changes. The daemon still holds the
                // Child; teardown is explicit via that handle.
                nix::unistd::setsid().ok();
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            CapabilityRuntimeError::Spawn(std::io::Error::new(
                e.kind(),
                format!(
                    "spawn `{}` as capability '{}': {e}",
                    artifact_path.display(),
                    capability_id
                ),
            ))
        })?;
        let pid = child.id().map(|p| p as i32);
        let stdin = child.stdin.take();

        let instance_id = format!(
            "claude-exec-{}-{}",
            pid.unwrap_or(0),
            now_unix()
        );

        let notes = vec![
            format!("artifact: {}", artifact_path.display()),
            format!("cwd: {}", machine_durable_dir.display()),
            format!("capability-log: {}", log_path.display()),
            "note: slice-6 macOS exec is modeled containment, not sandboxed; \
             real isolation lands on Firecracker"
                .to_string(),
        ];

        Ok(CapabilityInstance {
            capability_id: capability_id.to_string(),
            instance_id,
            pid,
            provider: "claude-exec",
            notes,
            inner: Box::new(ClaudeExecInner {
                child: Some(child),
                _stdin: stdin,
            }),
        })
    }
}

struct ClaudeExecInner {
    child: Option<Child>,
    _stdin: Option<ChildStdin>,
}

#[async_trait]
impl CapabilityInstanceInner for ClaudeExecInner {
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
            // Try graceful first via the pipe close above; if the
            // child still exists after a brief wait, SIGKILL.
            let waited = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                child.wait(),
            )
            .await;
            if waited.is_err() {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
    }
}

#[allow(dead_code)]
fn _keep_pathbuf_in_scope(_: PathBuf) {}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
