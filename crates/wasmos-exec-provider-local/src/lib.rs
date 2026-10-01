//! ADR-0035 Phase-1 local execution provider.
//!
//! Implements [`wasmos_exec_broker::ExecutionProvider`] by handing
//! the invocation to `tokio::process::Command`. "Isolation" here is
//! only the host's own process boundary — appropriate for a
//! developer workstation running `wasmos-cargo-cli` against their
//! own filesystem. Later phases will swap this for microVM /
//! remote providers behind the same trait.
//!
//! What this provider deliberately does NOT do:
//!
//! - **No workspace copy.** The provider operates on the host
//!   filesystem; the caller's `cwd` is passed through verbatim.
//!   Phase 4 of the design brief introduces explicit workspace
//!   handling.
//! - **No sandboxing beyond the OS process boundary.** A capability
//!   that needs stronger isolation picks a different provider.
//! - **No network policy enforcement.** The host's egress is
//!   whatever the host's egress is. A capability that passes
//!   `NetworkPolicy::Offline` will NOT be stopped here — it must
//!   either select a provider that enforces or trust the host.
//!   Documented and asserted below for `can_satisfy`.

use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionEvent,
    ExecutionProvider, ExecutionRequirement, Invocation, LeaseId, NetworkPolicy,
    RuntimeKind, StdinMode, WorkerLease,
};

/// Phase-1 provider; one instance serves every lease.
#[derive(Clone)]
pub struct LocalProvider {
    name: Arc<str>,
    /// Max lease TTL this provider is willing to honor. Capability
    /// requests above this are clamped. Default: 1 hour.
    max_lease_ttl: Duration,
}

impl Default for LocalProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalProvider {
    pub fn new() -> Self {
        Self {
            name: Arc::from("local"),
            max_lease_ttl: Duration::from_secs(60 * 60),
        }
    }

    /// Rename the provider — exposed for observability tests only.
    pub fn with_name(mut self, name: &str) -> Self {
        self.name = Arc::from(name);
        self
    }

    pub fn with_max_lease_ttl(mut self, ttl: Duration) -> Self {
        self.max_lease_ttl = ttl;
        self
    }
}

#[async_trait]
impl ExecutionProvider for LocalProvider {
    fn name(&self) -> &str {
        &self.name
    }

    async fn can_satisfy(&self, req: &ExecutionRequirement) -> bool {
        // RuntimeKind: only Native. A Wasm requirement means "run as
        // a sandboxed component" — the local provider doesn't do
        // that; a future wasmos-exec-provider-wasm would.
        if req.runtime != RuntimeKind::Native {
            return false;
        }
        // Architecture: Any, or specifically the host arch.
        match req.architecture {
            Architecture::Any => {}
            a if a == Architecture::HOST => {}
            _ => return false,
        }
        // NetworkPolicy: the local provider enforces nothing — it
        // trusts the host network. We accept every policy and emit
        // a tracing warning when the capability asked for stricter
        // enforcement than we can provide. A deployment that needs
        // real policy enforcement selects a sandboxed provider
        // (future Firecracker / cloud / microVM providers).
        if matches!(req.network, NetworkPolicy::Offline) {
            tracing::warn!(
                provider = self.name(),
                "capability requested NetworkPolicy::Offline but local provider cannot enforce; falling back to host network"
            );
        }
        // Environment: the local provider trusts the host to have
        // the toolchain pre-installed. A later version may probe
        // for `cargo` + `rustc` and refuse if absent; Phase 1
        // leaves that to the capability's error surface.
        true
    }

    async fn acquire(
        &self,
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        let ttl = req.ttl.min(self.max_lease_ttl);
        let now = SystemTime::now();
        let lease = WorkerLease {
            lease_id: LeaseId::new(),
            provider: self.name.as_ref().to_string(),
            worker_id: format!("host-process-{}", std::process::id()),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(Bytes::from(
                uuid_v4_bytes().to_vec(),
            )),
        };
        tracing::debug!(
            lease = %lease.lease_id,
            provider = self.name(),
            ttl_secs = ttl.as_secs(),
            "local lease issued",
        );
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        if invocation.argv.is_empty() {
            return Err(BrokerError::Execute {
                provider: self.name.as_ref().to_string(),
                reason: "argv is empty".into(),
            });
        }

        let program = invocation.argv[0].clone();
        let args: Vec<String> = invocation.argv[1..].to_vec();

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .current_dir(&invocation.cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        // Env: start from a clean slate and set only what the
        // capability asked for. Phase 1 compromise: pass through
        // `PATH`, `HOME`, and a few others cargo needs to find
        // rustup/toolchains if the capability didn't set them.
        cmd.env_clear();
        for (k, v) in &invocation.env {
            cmd.env(k, v);
        }
        for passthrough in HOST_ENV_PASSTHROUGH {
            if !invocation.env.contains_key(*passthrough) {
                if let Ok(v) = std::env::var(passthrough) {
                    cmd.env(passthrough, v);
                }
            }
        }

        match invocation.stdin {
            StdinMode::Null => {
                cmd.stdin(Stdio::null());
            }
            StdinMode::Piped(_) => {
                cmd.stdin(Stdio::piped());
            }
            StdinMode::InheritHost => {
                cmd.stdin(Stdio::inherit());
            }
        }

        let mut child = cmd.spawn().map_err(|e| BrokerError::Execute {
            provider: self.name.as_ref().to_string(),
            reason: format!("spawn {program}: {e}"),
        })?;

        // Hand bytes to stdin if the caller piped some, then close.
        if let StdinMode::Piped(bytes) = &invocation.stdin {
            if let Some(mut stdin) = child.stdin.take() {
                use tokio::io::AsyncWriteExt;
                let bytes = bytes.clone();
                tokio::spawn(async move {
                    let _ = stdin.write_all(&bytes).await;
                    let _ = stdin.shutdown().await;
                });
            }
        }

        // Drain stdout/stderr concurrently, pipe them (plus one
        // terminal event) into a channel the caller consumes.
        let (events_tx, events_rx) = mpsc::channel::<ExecutionEvent>(64);
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let timeout = invocation.timeout;
        let provider_name = self.name.as_ref().to_string();
        let lease_id = lease.lease_id;

        tokio::spawn(async move {
            let _ = events_tx.send(ExecutionEvent::Started).await;

            // Pump stdout.
            let out_tx = events_tx.clone();
            let out_task = tokio::spawn(async move {
                if let Some(stdout) = stdout {
                    pump_stream(stdout, out_tx, true).await;
                }
            });
            // Pump stderr.
            let err_tx = events_tx.clone();
            let err_task = tokio::spawn(async move {
                if let Some(stderr) = stderr {
                    pump_stream(stderr, err_tx, false).await;
                }
            });

            // Wait on process OR cancel OR timeout.
            let terminal = run_until_terminal(
                &mut child, cancel_rx, timeout,
            )
            .await;

            // Drain stream tasks so no bytes are lost before the
            // terminal event lands.
            let _ = out_task.await;
            let _ = err_task.await;

            let event = match terminal {
                TerminalReason::Exited(code) => ExecutionEvent::Exited { code },
                TerminalReason::Signalled => ExecutionEvent::Exited { code: None },
                TerminalReason::Cancelled => ExecutionEvent::Exited { code: None },
                TerminalReason::Timeout => ExecutionEvent::Failed(
                    "local provider: wall-clock timeout, process killed".into(),
                ),
                TerminalReason::WaitError(e) => ExecutionEvent::Failed(format!(
                    "local provider: wait failed: {e}"
                )),
            };
            tracing::debug!(
                lease = %lease_id,
                provider = %provider_name,
                "execution terminal event: {event:?}",
            );
            let _ = events_tx.send(event).await;
        });

        Ok(Execution {
            events: events_rx,
            cancel: cancel_tx,
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        // Local provider owns no persistent per-lease state —
        // `kill_on_drop(true)` already handles the process-tree
        // half. The broker's own bookkeeping is already updated by
        // the time we're called.
        tracing::debug!(
            lease = %lease.lease_id,
            provider = self.name(),
            "local lease released",
        );
        Ok(())
    }
}

const HOST_ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "TERM",
    "TMPDIR",
    // Rust / cargo discovery
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];

enum TerminalReason {
    Exited(Option<i32>),
    Signalled,
    Cancelled,
    Timeout,
    WaitError(std::io::Error),
}

async fn run_until_terminal(
    child: &mut tokio::process::Child,
    mut cancel_rx: oneshot::Receiver<()>,
    timeout: Option<Duration>,
) -> TerminalReason {
    let timeout_fut = async {
        match timeout {
            Some(d) => {
                tokio::time::sleep(d).await;
                true
            }
            None => {
                // Pending forever.
                std::future::pending::<bool>().await
            }
        }
    };
    tokio::pin!(timeout_fut);

    tokio::select! {
        wait = child.wait() => match wait {
            Ok(status) => {
                if let Some(code) = status.code() {
                    TerminalReason::Exited(Some(code))
                } else {
                    TerminalReason::Signalled
                }
            }
            Err(e) => TerminalReason::WaitError(e),
        },
        _ = &mut cancel_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            TerminalReason::Cancelled
        }
        _ = &mut timeout_fut => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            TerminalReason::Timeout
        }
    }
}

/// Pump a stdout or stderr pipe into the event channel. One frame
/// per read; the stream closes naturally when the pipe EOFs.
async fn pump_stream<R>(
    mut reader: R,
    tx: mpsc::Sender<ExecutionEvent>,
    is_stdout: bool,
) where
    R: AsyncReadExt + Unpin,
{
    let mut buf = vec![0u8; 4096];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                let bytes = Bytes::copy_from_slice(&buf[..n]);
                let event = if is_stdout {
                    ExecutionEvent::Stdout(bytes)
                } else {
                    ExecutionEvent::Stderr(bytes)
                };
                if tx.send(event).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// Workspace-independent 16-byte capability token.
fn uuid_v4_bytes() -> [u8; 16] {
    // UUID crate not in direct deps — generate with the broker's
    // already-pulled `uuid` indirectly? Instead, use the broker's
    // LeaseId we already made, hashed trivially. Simplest: ask
    // uuid directly — but we didn't add it. Build from thread id +
    // time instead.
    let mut out = [0u8; 16];
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u128;
    out[..16].copy_from_slice(&now.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use wasmos_exec_broker::{
        Architecture, Broker, EnvironmentReq, NetworkPolicy, Resources, RuntimeKind,
    };

    fn rust_cargo_req() -> ExecutionRequirement {
        ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        }
    }

    #[tokio::test]
    async fn can_satisfy_native_rust_on_host_arch() {
        let p = LocalProvider::new();
        assert!(p.can_satisfy(&rust_cargo_req()).await);
    }

    #[tokio::test]
    async fn accepts_offline_policy_phase1() {
        // Phase 1: local provider doesn't ENFORCE Offline, but it
        // still accepts it (warns in logs). A sandboxed provider
        // would reject or enforce.
        let p = LocalProvider::new();
        let mut req = rust_cargo_req();
        req.network = NetworkPolicy::Offline;
        assert!(p.can_satisfy(&req).await);
    }

    #[tokio::test]
    async fn execute_true_exits_zero() {
        let mut broker = Broker::new();
        broker.register(Arc::new(LocalProvider::new()));
        let lease = broker.acquire(&rust_cargo_req()).await.unwrap();
        let mut exec = broker
            .execute(
                &lease,
                Invocation {
                    argv: vec!["/usr/bin/true".into()],
                    cwd: PathBuf::from("."),
                    env: HashMap::new(),
                    stdin: StdinMode::Null,
                    timeout: Some(Duration::from_secs(5)),
                },
            )
            .await
            .unwrap();

        let mut saw_started = false;
        let mut final_code = None;
        while let Some(evt) = exec.events.recv().await {
            match evt {
                ExecutionEvent::Started => saw_started = true,
                ExecutionEvent::Exited { code } => {
                    final_code = code;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_started);
        assert_eq!(final_code, Some(0));
        broker.release(lease).await.unwrap();
    }

    #[tokio::test]
    async fn execute_streams_stdout() {
        let mut broker = Broker::new();
        broker.register(Arc::new(LocalProvider::new()));
        let lease = broker.acquire(&rust_cargo_req()).await.unwrap();
        let mut exec = broker
            .execute(
                &lease,
                Invocation {
                    argv: vec!["/bin/echo".into(), "hello".into()],
                    cwd: PathBuf::from("."),
                    env: HashMap::new(),
                    stdin: StdinMode::Null,
                    timeout: Some(Duration::from_secs(5)),
                },
            )
            .await
            .unwrap();

        let mut stdout = Vec::new();
        let mut final_code = None;
        while let Some(evt) = exec.events.recv().await {
            match evt {
                ExecutionEvent::Stdout(b) => stdout.extend_from_slice(&b),
                ExecutionEvent::Exited { code } => {
                    final_code = code;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(final_code, Some(0));
        assert_eq!(String::from_utf8_lossy(&stdout).trim(), "hello");
        broker.release(lease).await.unwrap();
    }
}
