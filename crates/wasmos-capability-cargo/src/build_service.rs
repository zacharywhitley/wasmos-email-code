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
