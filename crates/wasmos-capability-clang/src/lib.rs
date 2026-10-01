//! ADR-0035 Phase-9 clang capability.
//!
//! Mirror of `wasmos-capability-cargo`, differing only in the
//! `EnvironmentReq.family` field (`"clang"`) and the accepted set
//! of argv[0] basenames.

use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;

use wasmos_exec_broker::{
    Architecture, Broker, BrokerError, EnvironmentReq, Execution,
    ExecutionRequirement, Invocation, NetworkPolicy, Resources, RuntimeKind,
    WorkerLease,
};

/// Accepts bare `clang`, `clang++`, `cc`, `c++`, or any absolute
/// path with that basename.
const ACCEPTED_BASENAMES: &[&str] = &["clang", "clang++", "cc", "c++", "gcc", "g++"];

pub struct ClangCapability {
    broker: Arc<Broker>,
}

impl ClangCapability {
    pub fn new(broker: Arc<Broker>) -> Self {
        Self { broker }
    }

    pub async fn invoke(&self, invocation: Invocation) -> Result<ClangRun, ClangError> {
        let resolution_start = Instant::now();
        validate_argv(&invocation.argv)?;
        let requirement = Self::requirement_for(&invocation);
        tracing::info!(
            stage = "command_resolution",
            elapsed_ms = resolution_start.elapsed().as_millis() as u64,
            program = ?invocation.argv.first(),
            "clang capability: argv resolved to requirement",
        );

        let lease = self.broker.acquire(&requirement).await?;
        let execution = self.broker.execute(&lease, invocation).await?;

        Ok(ClangRun {
            broker: Arc::clone(&self.broker),
            lease: Some(lease),
            execution,
            execution_started_at: Instant::now(),
        })
    }

    pub fn requirement_for(invocation: &Invocation) -> ExecutionRequirement {
        ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq {
                family: "clang".into(),
                toolchain: "default".into(),
            },
            resources: Resources::CARGO_DEFAULT,
            network: infer_network_policy(&invocation.argv),
            ttl: Duration::from_secs(15 * 60),
        }
    }
}

pub struct ClangRun {
    broker: Arc<Broker>,
    lease: Option<WorkerLease>,
    pub execution: Execution,
    execution_started_at: Instant,
}

impl ClangRun {
    pub fn lease(&self) -> Option<&WorkerLease> {
        self.lease.as_ref()
    }

    pub fn mark_execution_finished(&self, exit_code: Option<i32>) {
        let elapsed_ms = self.execution_started_at.elapsed().as_millis() as u64;
        let (lease_display, provider) = match &self.lease {
            Some(l) => (l.lease_id.to_string(), l.provider.clone()),
            None => ("<released>".into(), "<released>".into()),
        };
        tracing::info!(
            stage = "execution",
            elapsed_ms,
            provider = %provider,
            lease = %lease_display,
            exit_code = ?exit_code,
            "clang execution complete",
        );
    }

    pub async fn release(mut self) -> Result<(), ClangError> {
        if let Some(lease) = self.lease.take() {
            self.broker.release(lease).await?;
        }
        Ok(())
    }
}

impl Drop for ClangRun {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let broker = Arc::clone(&self.broker);
                handle.spawn(async move {
                    let _ = broker.release(lease).await;
                });
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum ClangError {
    #[error("clang capability: argv[0] must be one of {ACCEPTED_BASENAMES:?} (got {0:?})")]
    NotClang(String),
    #[error("clang capability: argv is empty")]
    EmptyArgv,
    #[error(transparent)]
    Broker(#[from] BrokerError),
}

fn validate_argv(argv: &[String]) -> Result<(), ClangError> {
    let first = argv.first().ok_or(ClangError::EmptyArgv)?;
    let basename = std::path::Path::new(first)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| first.clone());
    if !ACCEPTED_BASENAMES.contains(&basename.as_str()) {
        return Err(ClangError::NotClang(first.clone()));
    }
    Ok(())
}

/// clang almost never needs network. Default Offline, upgraded when
/// the user passes an unknown destination (we don't try to parse
/// `-I /nonstandard/url` cases — out of scope).
fn infer_network_policy(_argv: &[String]) -> NetworkPolicy {
    // No fetch step in a plain clang invocation. The host provider's
    // Phase-1 Offline semantics (warn-only) make this safe.
    NetworkPolicy::Offline
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn accepts_clang() {
        validate_argv(&argv(&["clang", "-c", "foo.c"])).unwrap();
    }

    #[test]
    fn accepts_clang_plus_plus() {
        validate_argv(&argv(&["clang++", "-std=c++20"])).unwrap();
    }

    #[test]
    fn accepts_absolute_path() {
        validate_argv(&argv(&["/opt/homebrew/bin/clang", "--version"])).unwrap();
    }

    #[test]
    fn rejects_random_tool() {
        let e = validate_argv(&argv(&["cargo", "build"])).unwrap_err();
        assert!(matches!(e, ClangError::NotClang(_)));
    }

    #[test]
    fn clang_defaults_offline() {
        assert!(matches!(
            infer_network_policy(&argv(&["clang", "-c", "f.c"])),
            NetworkPolicy::Offline
        ));
    }
}
