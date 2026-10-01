//! ADR-0035 Phase-9 node + npm-family capability.
//!
//! Accepts `node`, `npm`, `pnpm`, `yarn`, `npx` as argv[0]. Routes
//! them to the broker with `EnvironmentReq.family = "node"`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;

use wasmos_exec_broker::{
    Architecture, Broker, BrokerError, EnvironmentReq, Execution,
    ExecutionRequirement, Invocation, NetworkPolicy, Resources, RuntimeKind,
    WorkerLease,
};

const ACCEPTED: &[&str] = &["node", "npm", "pnpm", "yarn", "npx"];

pub struct NodeCapability {
    broker: Arc<Broker>,
}

impl NodeCapability {
    pub fn new(broker: Arc<Broker>) -> Self {
        Self { broker }
    }

    pub async fn invoke(&self, invocation: Invocation) -> Result<NodeRun, NodeError> {
        let resolution_start = Instant::now();
        validate_argv(&invocation.argv)?;
        let requirement = Self::requirement_for(&invocation);
        tracing::info!(
            stage = "command_resolution",
            elapsed_ms = resolution_start.elapsed().as_millis() as u64,
            program = ?invocation.argv.first(),
            subcommand = ?invocation.argv.get(1),
            "node capability: argv resolved to requirement",
        );

        let lease = self.broker.acquire(&requirement).await?;
        let execution = self.broker.execute(&lease, invocation).await?;

        Ok(NodeRun {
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
                family: "node".into(),
                toolchain: "lts".into(),
            },
            resources: Resources::CARGO_DEFAULT,
            network: infer_network_policy(&invocation.argv),
            ttl: Duration::from_secs(15 * 60),
        }
    }
}

pub struct NodeRun {
    broker: Arc<Broker>,
    lease: Option<WorkerLease>,
    pub execution: Execution,
    execution_started_at: Instant,
}

impl NodeRun {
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
            "node execution complete",
        );
    }
    pub async fn release(mut self) -> Result<(), NodeError> {
        if let Some(lease) = self.lease.take() {
            self.broker.release(lease).await?;
        }
        Ok(())
    }
}

impl Drop for NodeRun {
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
pub enum NodeError {
    #[error("node capability: argv[0] must be one of {ACCEPTED:?} (got {0:?})")]
    NotNode(String),
    #[error("node capability: argv is empty")]
    EmptyArgv,
    #[error(transparent)]
    Broker(#[from] BrokerError),
}

fn validate_argv(argv: &[String]) -> Result<(), NodeError> {
    let first = argv.first().ok_or(NodeError::EmptyArgv)?;
    let basename = std::path::Path::new(first)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| first.clone());
    if !ACCEPTED.contains(&basename.as_str()) {
        return Err(NodeError::NotNode(first.clone()));
    }
    Ok(())
}

/// npm/pnpm/yarn install family almost always fetches. Node itself
/// without the package managers does not. Conservative default:
/// CargoStandard; Offline when node runs a local script with no
/// package-manager-shaped subcommand.
fn infer_network_policy(argv: &[String]) -> NetworkPolicy {
    let first = argv.first().map(|s| s.as_str()).unwrap_or("");
    let basename = std::path::Path::new(first)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if basename == "node" {
        return NetworkPolicy::Offline;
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
    fn accepts_each() {
        for name in ACCEPTED {
            validate_argv(&argv(&[name, "--version"])).unwrap();
        }
    }
    #[test]
    fn rejects_bun() {
        let e = validate_argv(&argv(&["bun", "install"])).unwrap_err();
        assert!(matches!(e, NodeError::NotNode(_)));
    }
    #[test]
    fn node_defaults_offline() {
        assert!(matches!(
            infer_network_policy(&argv(&["node", "script.js"])),
            NetworkPolicy::Offline
        ));
    }
    #[test]
    fn npm_install_defaults_standard() {
        assert!(matches!(
            infer_network_policy(&argv(&["npm", "install"])),
            NetworkPolicy::CargoStandard
        ));
    }
}
