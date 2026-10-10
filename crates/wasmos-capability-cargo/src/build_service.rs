//! E-full — host-side `BuildService` trait that bridges the WIT
//! `tegmentum:cargo@0.1.0` surface to the existing `CargoCapability`.
//!
//! A WIT-driven consumer (component model guest, future HTTP server,
//! or a bindings-aware CLI) can submit a `BuildRequest` through this
//! trait; the implementation translates it to an argv-shaped
//! `Invocation` and runs it through the broker, same as a direct
//! `CargoCapability::invoke` call would. The job_id round-trips to
//! the WIT `BuildResult`.
//!
//! Deliberately NOT WIT host bindings via `wasmtime::component::
//! bindgen!` yet — that path binds a component to the trait at
//! runtime and belongs in whichever outer crate hosts the actual
//! component. This trait + impl is the Rust-level shim; a host that
//! uses wasmtime wires `wasmtime::component::bindgen!` on top.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use wasmos_exec_broker::{Invocation, StdinMode};

use crate::wit_bindings::tegmentum::cargo::build::{
    BuildError, BuildRequest, BuildResult, Operation,
};
use crate::{CargoCapability, CargoError};

/// Narrow service trait a WIT guest (or any BuildRequest producer)
/// calls into. Implemented by [`CargoBuildBridge`] below.
#[async_trait]
pub trait BuildService: Send + Sync {
    async fn submit(&self, request: BuildRequest) -> Result<BuildResult, BuildError>;
    async fn cancel(&self, job_id: String) -> Result<(), BuildError>;
}

/// Host-side bridge that implements [`BuildService`] on top of
/// `CargoCapability`. Keeps a job_id → tokio::JoinHandle map so
/// `cancel` can abort an in-flight invocation.
pub struct CargoBuildBridge {
    capability: Arc<CargoCapability>,
    jobs: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
}

impl CargoBuildBridge {
    pub fn new(capability: Arc<CargoCapability>) -> Self {
        Self {
            capability,
            jobs: Mutex::new(HashMap::new()),
        }
    }

    /// Translate a WIT `BuildRequest` into the argv the broker's
    /// Invocation needs. Deliberately mirrors
    /// `wasmos_cargo_staging::request::BuildRequest::argv` — same
    /// `--locked --offline` baseline, release/target/features
    /// appends. The two types stay in sync via the WIT contract.
    pub fn request_argv(req: &BuildRequest) -> Vec<String> {
        let mut argv = vec![
            "cargo".to_string(),
            match req.operation {
                Operation::Build => "build".to_string(),
                Operation::Check => "check".to_string(),
                Operation::Test => "test".to_string(),
            },
            "--locked".to_string(),
            "--offline".to_string(),
        ];
        if req.release {
            argv.push("--release".to_string());
        }
        if let Some(t) = &req.target {
            argv.push("--target".to_string());
            argv.push(t.clone());
        }
        for f in &req.features {
            argv.push("--features".to_string());
            argv.push(f.clone());
        }
        argv
    }

    /// Resolve the WIT `workspace` identifier to a host path. The
    /// bridge delegates to a resolver callback — tests supply a
    /// no-op; a real host supplies a FortuneCookie-authorized
    /// capability resolver.
    pub fn default_workspace_resolver(workspace: &str) -> Result<PathBuf, BuildError> {
        if workspace.is_empty() {
            return Err(BuildError::InvalidWorkspace);
        }
        if workspace.contains("..") {
            return Err(BuildError::InvalidWorkspace);
        }
        if workspace.starts_with('/') {
            Ok(PathBuf::from(workspace))
        } else {
            // Caller supplied a logical workspace handle; the real
            // bridge would look it up via FortuneCookie. For the
            // default resolver, treat as a relative path under cwd.
            Ok(std::env::current_dir()
                .map_err(|e| BuildError::InternalError(format!("cwd: {e}")))?
                .join(workspace))
        }
    }
}

#[async_trait]
impl BuildService for CargoBuildBridge {
    async fn submit(&self, request: BuildRequest) -> Result<BuildResult, BuildError> {
        let cwd = Self::default_workspace_resolver(&request.workspace)?;
        let argv = Self::request_argv(&request);
        let job_id = format!("job-{}", uuid::Uuid::new_v4().simple());

        let inv = Invocation {
            argv,
            cwd,
            env: HashMap::new(),
            stdin: StdinMode::Null,
            timeout: Some(std::time::Duration::from_secs(60 * 60)),
            workspace: None,
        };

        // Spawn in the background so cancel can abort via the task
        // handle. The capability's invoke returns a stream — we drop
        // it here; a richer impl would surface the events through
        // a separate status/output-stream interface (per the WIT
        // comment in build.wit).
        let capability = self.capability.clone();
        let jid = job_id.clone();
        let handle = tokio::spawn(async move {
            if let Err(e) = capability.invoke(inv).await {
                tracing::warn!(job_id = %jid, error = ?e, "cargo invoke failed");
            }
        });
        self.jobs.lock().await.insert(job_id.clone(), handle);
        Ok(BuildResult { job_id })
    }

    async fn cancel(&self, job_id: String) -> Result<(), BuildError> {
        let mut jobs = self.jobs.lock().await;
        match jobs.remove(&job_id) {
            Some(handle) => {
                handle.abort();
                Ok(())
            }
            None => Err(BuildError::InternalError(format!(
                "unknown job_id {job_id}"
            ))),
        }
    }
}

/// Map a `CargoError` into the agent-facing `BuildError`. Used by
/// bridge implementations that surface the error on the sync path.
pub fn map_cargo_error(e: &CargoError) -> BuildError {
    match e {
        CargoError::NotCargo(_) => BuildError::InvalidWorkspace,
        CargoError::Broker(_) => BuildError::ServiceUnavailable,
        // Fallback for any CargoError variant not explicitly mapped;
        // keeps compile stable if more variants land upstream.
        _ => BuildError::InternalError(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, SystemTime};

    use tokio::sync::{mpsc, oneshot};

    use wasmos_exec_broker::{
        Broker, BrokerError, Execution, ExecutionCapability, ExecutionEvent,
        ExecutionProvider, ExecutionRequirement, LeaseId, LeaseState,
        RetryPolicy, WorkerLease,
    };

    // ---- E-full smoke infrastructure ----
    //
    // In-crate ExecutionProvider that accepts any requirement and
    // emits a single `Exited { code: Some(0) }` event. Replaces the
    // live MxcProvider for the end-to-end submit smoke test — the
    // bindings path shouldn't need bubblewrap/cgroup to prove it
    // routes through CargoCapability correctly.
    struct NullProvider {
        invocations: AtomicU32,
    }

    #[async_trait]
    impl ExecutionProvider for NullProvider {
        fn name(&self) -> &str {
            "null-test"
        }
        async fn can_satisfy(&self, _req: &ExecutionRequirement) -> bool {
            true
        }
        async fn acquire(
            &self,
            _req: &ExecutionRequirement,
        ) -> Result<WorkerLease, BrokerError> {
            let now = SystemTime::now();
            Ok(WorkerLease {
                lease_id: LeaseId::new(),
                provider: "null-test".into(),
                worker_id: "w1".into(),
                issued_at: now,
                expires_at: now + Duration::from_secs(60),
                execution_capability: ExecutionCapability(bytes::Bytes::new()),
            })
        }
        async fn execute(
            &self,
            _lease: &WorkerLease,
            _invocation: wasmos_exec_broker::Invocation,
        ) -> Result<Execution, BrokerError> {
            let _ = self.invocations.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel::<ExecutionEvent>(4);
            let (cancel_tx, _cancel_rx) = oneshot::channel::<()>();
            // Emit Started + Exited(0) synchronously; the capability
            // code never requires an async yield between them.
            let _ = tx.try_send(ExecutionEvent::Started);
            let _ = tx.try_send(ExecutionEvent::Exited { code: Some(0) });
            Ok(Execution {
                events: rx,
                cancel: cancel_tx,
            })
        }
        async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
        async fn renew(
            &self,
            lease: &WorkerLease,
            extra: Duration,
        ) -> Result<SystemTime, BrokerError> {
            Ok(lease.expires_at + extra)
        }
        async fn cancel(&self, _lease: &WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
        async fn inspect(
            &self,
            lease: &WorkerLease,
        ) -> Result<wasmos_exec_broker::LeaseInfo, BrokerError> {
            Ok(wasmos_exec_broker::LeaseInfo {
                lease_id: lease.lease_id,
                provider: lease.provider.clone(),
                worker_id: lease.worker_id.clone(),
                issued_at: lease.issued_at,
                expires_at: lease.expires_at,
                state: LeaseState::Ready,
            })
        }
    }

    fn test_bridge() -> CargoBuildBridge {
        let provider = Arc::new(NullProvider {
            invocations: AtomicU32::new(0),
        });
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(provider);
        let capability = Arc::new(CargoCapability::new(Arc::new(broker)));
        CargoBuildBridge::new(capability)
    }

    #[tokio::test]
    async fn submit_through_wit_types_returns_job_id() {
        let bridge = test_bridge();
        // Construct the request using exactly the wit-bindgen types
        // — if a generated field name drifts, this won't compile.
        let request = BuildRequest {
            workspace: "/tmp".into(),
            operation: Operation::Check,
            release: false,
            target: None,
            features: vec![],
        };
        let result = BuildService::submit(&bridge, request)
            .await
            .expect("submit returned Err");
        assert!(
            result.job_id.starts_with("job-"),
            "unexpected job_id shape: {}",
            result.job_id
        );
        // Give the spawned task a short beat to run through
        // acquire → execute → release in-process. 100ms is
        // generous — the NullProvider returns immediately.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    async fn submit_then_cancel_removes_job() {
        let bridge = test_bridge();
        let request = BuildRequest {
            workspace: "/tmp".into(),
            operation: Operation::Build,
            release: true,
            target: Some("wasm32-wasip2".into()),
            features: vec!["offline".into()],
        };
        let result = BuildService::submit(&bridge, request)
            .await
            .expect("submit");
        BuildService::cancel(&bridge, result.job_id.clone())
            .await
            .expect("cancel");
        // Second cancel for same id should fail-cleanly.
        let err = BuildService::cancel(&bridge, result.job_id).await.unwrap_err();
        assert!(matches!(err, BuildError::InternalError(_)));
    }

    #[tokio::test]
    async fn submit_rejects_invalid_workspace() {
        let bridge = test_bridge();
        let request = BuildRequest {
            workspace: "../escape".into(),
            operation: Operation::Build,
            release: false,
            target: None,
            features: vec![],
        };
        let err = BuildService::submit(&bridge, request).await.unwrap_err();
        assert!(matches!(err, BuildError::InvalidWorkspace));
    }

    #[tokio::test]
    async fn each_submit_mints_a_unique_job_id() {
        let bridge = test_bridge();
        let request = || BuildRequest {
            workspace: "/tmp".into(),
            operation: Operation::Check,
            release: false,
            target: None,
            features: vec![],
        };
        let r1 = BuildService::submit(&bridge, request()).await.unwrap();
        let r2 = BuildService::submit(&bridge, request()).await.unwrap();
        assert_ne!(r1.job_id, r2.job_id, "job ids collided: {r1:?} {r2:?}");
    }

    // ---- Static-shape tests for the generated bindings ----

    #[test]
    fn request_argv_includes_locked_offline() {
        let r = BuildRequest {
            workspace: "ws/foo".into(),
            operation: Operation::Build,
            release: false,
            target: None,
            features: vec![],
        };
        let argv = CargoBuildBridge::request_argv(&r);
        assert!(argv.contains(&"--locked".to_string()), "{argv:?}");
        assert!(argv.contains(&"--offline".to_string()), "{argv:?}");
    }

    #[test]
    fn request_argv_maps_operation() {
        for (op, expected) in [
            (Operation::Build, "build"),
            (Operation::Check, "check"),
            (Operation::Test, "test"),
        ] {
            let r = BuildRequest {
                workspace: "ws".into(),
                operation: op,
                release: false,
                target: None,
                features: vec![],
            };
            let argv = CargoBuildBridge::request_argv(&r);
            assert_eq!(argv[1], expected);
        }
    }

    #[test]
    fn request_argv_appends_release_target_features() {
        let r = BuildRequest {
            workspace: "ws".into(),
            operation: Operation::Test,
            release: true,
            target: Some("wasm32-wasip2".into()),
            features: vec!["alpha".into(), "beta".into()],
        };
        let argv = CargoBuildBridge::request_argv(&r);
        assert!(argv.contains(&"--release".to_string()), "{argv:?}");
        let ti = argv.iter().position(|s| s == "--target").unwrap();
        assert_eq!(argv[ti + 1], "wasm32-wasip2");
        let fcount = argv.iter().filter(|s| *s == "--features").count();
        assert_eq!(fcount, 2);
        assert!(argv.contains(&"alpha".to_string()));
        assert!(argv.contains(&"beta".to_string()));
    }

    #[test]
    fn workspace_resolver_rejects_empty_and_dotdot() {
        assert!(matches!(
            CargoBuildBridge::default_workspace_resolver(""),
            Err(BuildError::InvalidWorkspace)
        ));
        assert!(matches!(
            CargoBuildBridge::default_workspace_resolver("../escape"),
            Err(BuildError::InvalidWorkspace)
        ));
    }

    #[test]
    fn workspace_resolver_passes_absolute_through() {
        let p = CargoBuildBridge::default_workspace_resolver("/tmp/foo").unwrap();
        assert_eq!(p, PathBuf::from("/tmp/foo"));
    }

    #[test]
    fn map_cargo_error_covers_variants() {
        assert!(matches!(
            map_cargo_error(&CargoError::NotCargo("x".into())),
            BuildError::InvalidWorkspace
        ));
    }
}
