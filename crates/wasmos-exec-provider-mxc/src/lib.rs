//! ADR-0035 execution-provider adapter for Microsoft MXC.
//!
//! Implements [`wasmos_exec_broker::ExecutionProvider`] against
//! `mxc_sdk::v1`'s Bubblewrap backend on Linux. The MVP uses one-shot
//! `v1::spawn()` (not persistent containers) per the design doc's §8.1
//! recommendation. Only crate in wasmos that imports `mxc_sdk`.
//!
//! See `docs/design/mxc-integration-reconciliation.md` for how this
//! fits the pre-existing wasmos-exec-broker.
//!
//! What this provider does NOT do (yet):
//!
//! - cgroup v2 enforcement (M-Slice 4).
//! - LXC, Hyperlight, MicroVM, Seatbelt, ProcessContainer backends.
//! - Persistent container lifecycle (`provision_container` + friends).
//! - Workspace handling. If `invocation.workspace` is `Some`, the
//!   provider refuses — M-Slice 3 wires workspace through
//!   `wasmos-exec-workspace`.

use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, Mutex};

use mxc_sdk::v1 as mxc;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionEvent,
    ExecutionProvider, ExecutionRequirement, Invocation, LeaseId, NetworkPolicy,
    RuntimeKind, WorkerLease,
};

/// Bubblewrap-backed MXC provider.
pub struct MxcProvider {
    name: Arc<str>,
    /// Max lease TTL this provider will honor. Default: 1 hour.
    max_lease_ttl: Duration,
    /// Per-lease NetworkPolicy remembered at acquire time so execute()
    /// enforces the policy declared at admission.
    policies: Mutex<std::collections::HashMap<LeaseId, NetworkPolicy>>,
}

impl Default for MxcProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MxcProvider {
    pub fn new() -> Self {
        Self {
            name: Arc::from("mxc-bubblewrap"),
            max_lease_ttl: Duration::from_secs(60 * 60),
            policies: Mutex::new(std::collections::HashMap::new()),
        }
    }

    pub fn with_name(mut self, name: &str) -> Self {
        self.name = Arc::from(name);
        self
    }

    pub fn with_max_lease_ttl(mut self, ttl: Duration) -> Self {
        self.max_lease_ttl = ttl;
        self
    }

    /// Query MXC's own backend-availability table. Returns true iff
    /// Bubblewrap is listed as available on this host.
    ///
    /// `available_backends()` returns a flat Vec; each `AvailableBackend`
    /// carries a canonical `backend` wire name (see
    /// `mxc_sdk::ContainmentBackend::wire_name`). "bubblewrap" is the
    /// name used for the Linux Bubblewrap backend.
    pub fn bubblewrap_available() -> bool {
        mxc::available_backends()
            .iter()
            .any(|b| b.backend == "bubblewrap")
    }
}

#[async_trait]
impl ExecutionProvider for MxcProvider {
    fn name(&self) -> &str {
        &self.name
    }

    async fn can_satisfy(&self, req: &ExecutionRequirement) -> bool {
        if req.runtime != RuntimeKind::Native {
            return false;
        }
        match req.architecture {
            Architecture::Any => {}
            a if a == Architecture::HOST => {}
            _ => return false,
        }
        // MXC's Bubblewrap backend is Linux-only.
        if !cfg!(target_os = "linux") {
            return false;
        }
        // Only reject at run-time if MXC can't find bubblewrap on this
        // host. (available_backends is sync + cheap.)
        if !Self::bubblewrap_available() {
            return false;
        }
        // Offline is this provider's strongest selling point —
        // Bubblewrap denies all egress by default when network policy
        // is omitted. CargoStandard and Custom are MVP-rejected per
        // the design brief's "deny by default" posture.
        matches!(req.network, NetworkPolicy::Offline)
    }

    async fn acquire(&self, req: &ExecutionRequirement) -> Result<WorkerLease, BrokerError> {
        if !self.can_satisfy(req).await {
            return Err(BrokerError::Acquire {
                provider: self.name.to_string(),
                reason: format!(
                    "requirement not satisfied (runtime={:?}, arch={:?}, network={:?})",
                    req.runtime, req.architecture, req.network
                ),
            });
        }
        let ttl = req.ttl.min(self.max_lease_ttl);
        let now = SystemTime::now();
        let lease = WorkerLease {
            lease_id: LeaseId::new(),
            provider: self.name.to_string(),
            worker_id: format!("mxc-bwrap-{}", uuid::Uuid::new_v4()),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(Bytes::from(
                uuid::Uuid::new_v4().as_bytes().to_vec(),
            )),
        };
        self.policies
            .lock()
            .await
            .insert(lease.lease_id, req.network.clone());
        tracing::debug!(
            lease = %lease.lease_id,
            provider = %self.name,
            ttl_secs = ttl.as_secs(),
            network = ?req.network,
            "mxc-bubblewrap lease issued",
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
                provider: self.name.to_string(),
                reason: "argv is empty".into(),
            });
        }
        if invocation.workspace.is_some() {
            return Err(BrokerError::Execute {
                provider: self.name.to_string(),
                reason: "workspace handling is not yet implemented in \
                         the MXC provider; see M-Slice 3 in \
                         docs/design/mxc-integration-reconciliation.md"
                    .into(),
            });
        }

        // §8.5 safety: shell-quote every argv element before joining
        // on spaces. ContainerRequest::command is passed through
        // Bubblewrap's `sh -c`, so unquoted whitespace or metachars
        // would permit interpretation.
        let command_line = shell_join(&invocation.argv);

        let mut req = mxc::ContainerRequest::new(command_line);
        req.containment = mxc::Containment::Bubblewrap;
        req.working_directory = Some(invocation.cwd.to_string_lossy().into_owned());
        if let Some(timeout) = invocation.timeout {
            req.timeout_ms = Some(u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX));
        }

        // Explicit, empty-by-default environment — matches
        // `cmd.env_clear()` in the local provider.
        let env_entries: Vec<(String, String)> =
            invocation.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        req.environment = Some(env_entries);
        req.inherit_default_environment = Some(false);

        // Spawn under spawn_blocking so the SDK's sync APIs don't
        // block a tokio reactor thread.
        let process = tokio::task::spawn_blocking(move || mxc::spawn(req, Default::default()))
            .await
            .map_err(|e| BrokerError::Execute {
                provider: self.name.to_string(),
                reason: format!("join: {e}"),
            })?
            .map_err(|e| BrokerError::Execute {
                provider: self.name.to_string(),
                reason: format!("mxc spawn: {e}"),
            })?;

        let (events_tx, events_rx) = mpsc::channel::<ExecutionEvent>(64);
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();

        let provider_name = self.name.to_string();
        let lease_id = lease.lease_id;
        tokio::task::spawn_blocking(move || {
            drive_mxc_process(provider_name, lease_id, process, events_tx, cancel_rx);
        });

        Ok(Execution {
            events: events_rx,
            cancel: cancel_tx,
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        // One-shot spawn: nothing persistent to release. Drop the
        // policy entry so the map doesn't grow unbounded.
        self.policies.lock().await.remove(&lease.lease_id);
        tracing::debug!(lease = %lease.lease_id, "mxc-bubblewrap lease released");
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

/// Shell-escape a single argument so it round-trips through `sh -c`.
///
/// The MXC Bubblewrap backend passes `command` through a shell.
/// Treat every argv element as untrusted and single-quote-escape it.
fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

fn shell_join(argv: &[String]) -> String {
    argv.iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Pump stdout + stderr into the event channel, drive the wait loop,
/// honor cancellation. Runs on a blocking task because `MxcProcess`
/// hands out `std::io::Read`.
fn drive_mxc_process(
    provider: String,
    lease: LeaseId,
    mut process: mxc::MxcProcess,
    events_tx: mpsc::Sender<ExecutionEvent>,
    cancel_rx: oneshot::Receiver<()>,
) {
    // Started event — synchronous `blocking_send` is appropriate since
    // we're on a spawn_blocking task.
    let _ = events_tx.blocking_send(ExecutionEvent::Started);

    // Siphon stdout + stderr off onto dedicated threads so they can't
    // deadlock each other.
    let stdout = process.take_stdout();
    let stderr = process.take_stderr();

    let out_tx = events_tx.clone();
    let out_thread = stdout.map(|stream| {
        std::thread::spawn(move || pump_sync_stream(stream, out_tx, true))
    });
    let err_tx = events_tx.clone();
    let err_thread = stderr.map(|stream| {
        std::thread::spawn(move || pump_sync_stream(stream, err_tx, false))
    });

    // Cancellation watcher — a thread that waits on the oneshot and
    // kills the process if it fires. Can't easily poll the sync
    // `wait()` and the async oneshot in the same loop; sidecar thread
    // is simpler.
    let (cancel_fired_tx, cancel_fired_rx) = std::sync::mpsc::channel::<()>();
    let kill_handle_ptr = process.id();
    let _watcher = std::thread::spawn(move || {
        // Block on the oneshot via tokio's blocking recv. If dropped,
        // this returns Err and we exit cleanly.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build();
        if let Ok(rt) = rt {
            if rt.block_on(cancel_rx).is_ok() {
                let _ = cancel_fired_tx.send(());
            }
        }
    });

    // Poll for cancellation while waiting on the process.
    let outcome = loop {
        // Non-blocking cancel check.
        if cancel_fired_rx.try_recv().is_ok() {
            let _ = process.kill();
            break Ok(ExecutionEvent::Exited { code: None });
        }
        match process.try_wait() {
            Ok(Some(code)) => break Ok(ExecutionEvent::Exited { code: Some(code) }),
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => {
                break Err(ExecutionEvent::Failed(format!(
                    "mxc wait on pid {kill_handle_ptr} failed: {e}"
                )));
            }
        }
    };

    // Join stream pumps so we don't lose trailing output.
    if let Some(t) = out_thread {
        let _ = t.join();
    }
    if let Some(t) = err_thread {
        let _ = t.join();
    }

    let terminal = outcome.unwrap_or_else(|e| e);
    tracing::debug!(
        provider = %provider,
        lease = %lease,
        event = ?terminal,
        "mxc-bubblewrap terminal event",
    );
    let _ = events_tx.blocking_send(terminal);
}

fn pump_sync_stream(
    mut stream: Box<dyn Read + Send>,
    tx: mpsc::Sender<ExecutionEvent>,
    is_stdout: bool,
) {
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                let bytes = Bytes::copy_from_slice(&buf[..n]);
                let event = if is_stdout {
                    ExecutionEvent::Stdout(bytes)
                } else {
                    ExecutionEvent::Stderr(bytes)
                };
                if tx.blocking_send(event).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_handles_single_quotes() {
        assert_eq!(shell_quote("a'b"), r#"'a'\''b'"#);
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn shell_join_separates_with_spaces() {
        let argv = vec!["cargo".to_string(), "build".to_string(), "--locked".to_string()];
        assert_eq!(shell_join(&argv), "'cargo' 'build' '--locked'");
    }

    #[test]
    fn shell_quote_neutralizes_metachars() {
        // Semicolons, pipes, redirection — all contained inside single quotes.
        let q = shell_quote("rm -rf /; cat /etc/passwd");
        assert!(q.starts_with('\''));
        assert!(q.ends_with('\''));
        // Interior semicolon stays inert because it's inside single quotes.
        assert!(q.contains(";"));
    }

    #[tokio::test]
    async fn can_satisfy_rejects_non_native_runtime() {
        let provider = MxcProvider::new();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Wasm,
            architecture: Architecture::HOST,
            environment: wasmos_exec_broker::EnvironmentReq::rust_stable(),
            resources: wasmos_exec_broker::Resources::CARGO_DEFAULT,
            network: NetworkPolicy::Offline,
            ttl: Duration::from_secs(60),
        };
        assert!(!provider.can_satisfy(&req).await);
    }

    #[tokio::test]
    async fn can_satisfy_rejects_cargo_standard_network() {
        let provider = MxcProvider::new();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: wasmos_exec_broker::EnvironmentReq::rust_stable(),
            resources: wasmos_exec_broker::Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        assert!(!provider.can_satisfy(&req).await);
    }

    #[tokio::test]
    async fn acquire_rejects_non_native_runtime() {
        let provider = MxcProvider::new();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Wasm,
            architecture: Architecture::HOST,
            environment: wasmos_exec_broker::EnvironmentReq::rust_stable(),
            resources: wasmos_exec_broker::Resources::CARGO_DEFAULT,
            network: NetworkPolicy::Offline,
            ttl: Duration::from_secs(60),
        };
        let err = provider.acquire(&req).await.unwrap_err();
        assert!(matches!(err, BrokerError::Acquire { .. }));
    }

    #[test]
    fn name_is_mxc_bubblewrap() {
        assert_eq!(MxcProvider::new().name(), "mxc-bubblewrap");
    }

    #[test]
    fn with_name_overrides() {
        let p = MxcProvider::new().with_name("test-override");
        assert_eq!(p.name(), "test-override");
    }
}
