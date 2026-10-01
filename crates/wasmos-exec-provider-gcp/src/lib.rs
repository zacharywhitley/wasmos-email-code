//! ADR-0035 Phase-8 Gcp remote provider.
//!
//! One worker per lease (brief §8/§31). acquire creates the
//! compute resource (https://compute.googleapis.com or Cloud Run Jobs); release destroys it. Protocol frames
//! flow over mTLS to the build-agent inside the worker.
//!
//! **State:** scaffold. Config + trait wiring + diagnostics ship;
//! the Gcp REST calls are TODO (acquire returns
//! WorkerBootFailed with a clear "Phase-8 scaffold" message).

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

#[derive(Debug, Clone)]
pub struct GcpConfig {
    pub project_or_account: String,
    pub api_token: String,
    pub region: String,
    pub worker_image: String,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub max_lease_ttl: Duration,
}

impl GcpConfig {
    pub fn minimal(project: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            project_or_account: project.into(),
            api_token: api_token.into(),
            region: String::new(),
            worker_image: "wasmos-build-agent:latest".into(),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            max_lease_ttl: Duration::from_secs(60 * 60),
        }
    }
}

pub struct GcpProvider {
    config: GcpConfig,
    name: Arc<str>,
    http: reqwest::Client,
}

impl GcpProvider {
    pub fn new(config: GcpConfig) -> Result<Self, BrokerError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| BrokerError::Provider(format!("reqwest build: {e}")))?;
        Ok(Self {
            config,
            name: Arc::from("gcp"),
            http,
        })
    }
}

#[async_trait]
impl ExecutionProvider for GcpProvider {
    fn name(&self) -> &str {
        &self.name
    }

    async fn can_satisfy(&self, req: &ExecutionRequirement) -> bool {
        if req.runtime != RuntimeKind::Native {
            return false;
        }
        if !matches!(
            req.architecture,
            Architecture::Any | Architecture::X86_64 | Architecture::Aarch64
        ) {
            return false;
        }
        if req.resources.memory_min_mib > self.config.memory_mib {
            return false;
        }
        matches!(
            req.network,
            NetworkPolicy::Offline | NetworkPolicy::CargoStandard | NetworkPolicy::Custom(_)
        )
    }

    async fn acquire(
        &self,
        _req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        tracing::warn!(
            provider = &*self.name,
            project = %self.config.project_or_account,
            region = %self.config.region,
            "Phase-8 scaffold: Gcp worker creation not yet implemented"
        );
        let _ = self.http.clone();
        Err(BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: "wasmos-exec-provider-gcp: Phase-8 scaffold — Gcp worker creation API call pending in follow-up slice".into(),
        })
    }

    async fn execute(
        &self,
        _lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: "wasmos-exec-provider-gcp: Phase-8 scaffold — build-agent tunnel pending".into(),
        })
    }

    async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
        tracing::debug!(provider = &*self.name, "scaffold release — no-op");
        Ok(())
    }
}

#[allow(dead_code)]
fn template_lease(provider: &str, worker_id: String, ttl: Duration) -> WorkerLease {
    let now = SystemTime::now();
    WorkerLease {
        lease_id: LeaseId::new(),
        provider: provider.into(),
        worker_id,
        issued_at: now,
        expires_at: now + ttl,
        execution_capability: ExecutionCapability(bytes_capability_token()),
    }
}

fn bytes_capability_token() -> bytes::Bytes {
    let n = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u128;
    bytes::Bytes::copy_from_slice(&n.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_exec_broker::{EnvironmentReq, Resources};

    #[test]
    fn config_minimal_round_trip() {
        let c = GcpConfig::minimal("my-project", "tok");
        assert_eq!(c.project_or_account, "my-project");
    }

    #[tokio::test]
    async fn can_satisfy_native_only() {
        let p = GcpProvider::new(GcpConfig::minimal("my-project", "tok")).unwrap();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        assert!(p.can_satisfy(&req).await);
        let req_wasm = ExecutionRequirement {
            runtime: RuntimeKind::Wasm,
            ..req
        };
        assert!(!p.can_satisfy(&req_wasm).await);
    }

    #[tokio::test]
    async fn acquire_returns_phase8_scaffold_diagnostic() {
        let p = GcpProvider::new(GcpConfig::minimal("my-project", "tok")).unwrap();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        let diag = err.to_string();
        assert!(diag.contains("Phase-8"), "scaffold marker: {diag}");
    }

    #[test]
    fn provider_name_is_short() {
        let p = GcpProvider::new(GcpConfig::minimal("p", "t")).unwrap();
        assert_eq!(p.name(), "gcp");
    }
}
