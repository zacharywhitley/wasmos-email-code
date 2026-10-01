//! ADR-0035 Phase-9 go capability.

use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;

use wasmos_exec_broker::{
    Architecture, Broker, BrokerError, EnvironmentReq, Execution,
    ExecutionRequirement, Invocation, NetworkPolicy, Resources, RuntimeKind,
    WorkerLease,
};

pub struct GoCapability {
    broker: Arc<Broker>,
}

impl GoCapability {
    pub fn new(broker: Arc<Broker>) -> Self {
        Self { broker }
    }

    pub async fn invoke(&self, invocation: Invocation) -> Result<GoRun, GoError> {
        let resolution_start = Instant::now();
        validate_argv(&invocation.argv)?;
        let requirement = Self::requirement_for(&invocation);
        tracing::info!(
            stage = "command_resolution",
            elapsed_ms = resolution_start.elapsed().as_millis() as u64,
            subcommand = ?invocation.argv.get(1),
            "go capability: argv resolved to requirement",
        );

        let lease = self.broker.acquire(&requirement).await?;
        let execution = self.broker.execute(&lease, invocation).await?;

        Ok(GoRun {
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
                family: "go".into(),
                toolchain: "stable".into(),
            },
            resources: Resources::CARGO_DEFAULT,
            network: infer_network_policy(&invocation.argv),
            ttl: Duration::from_secs(15 * 60),
        }
    }
}

pub struct GoRun {
    broker: Arc<Broker>,
    lease: Option<WorkerLease>,
    pub execution: Execution,
    execution_started_at: Instant,
}

impl GoRun {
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
            "go execution complete",
        );
    }
    pub async fn release(mut self) -> Result<(), GoError> {
        if let Some(lease) = self.lease.take() {
            self.broker.release(lease).await?;
        }
        Ok(())
    }
}

impl Drop for GoRun {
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
pub enum GoError {
    #[error("go capability: argv[0] must be \"go\" (got {0:?})")]
    NotGo(String),
    #[error("go capability: argv is empty")]
    EmptyArgv,
    #[error(transparent)]
    Broker(#[from] BrokerError),
}

fn validate_argv(argv: &[String]) -> Result<(), GoError> {
    let first = argv.first().ok_or(GoError::EmptyArgv)?;
    let basename = std::path::Path::new(first)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| first.clone());
    if basename != "go" {
        return Err(GoError::NotGo(first.clone()));
    }
    Ok(())
}

/// `go` subcommands that genuinely never touch the network:
/// `go version`, `go env`, `go fmt`, `go vet` (vet reads
/// local .go only). Everything else may fetch modules unless
/// `GOFLAGS=-mod=vendor` or similar is set — we don't try to
/// infer those; default to CargoStandard so builds work.
fn infer_network_policy(argv: &[String]) -> NetworkPolicy {
    if let Some(sub) = argv.get(1).map(|s| s.as_str()) {
        if matches!(sub, "version" | "env" | "fmt" | "vet") {
            return NetworkPolicy::Offline;
        }
    }
    NetworkPolicy::CargoStandard
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn accepts_go() {
        validate_argv(&argv(&["go", "build"])).unwrap();
    }
    #[test]
    fn rejects_gofmt_bare() {
        let e = validate_argv(&argv(&["gofmt"])).unwrap_err();
        assert!(matches!(e, GoError::NotGo(_)));
    }
    #[test]
    fn version_defaults_offline() {
        assert!(matches!(
            infer_network_policy(&argv(&["go", "version"])),
            NetworkPolicy::Offline
        ));
    }
    #[test]
    fn build_defaults_standard() {
        assert!(matches!(
            infer_network_policy(&argv(&["go", "build", "./..."])),
            NetworkPolicy::CargoStandard
        ));
    }
}
