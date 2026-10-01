//! ADR-0035 Phase-8 Fly.io remote provider.
//!
//! One Fly machine per lease (brief §8/§31). acquire issues a
//! `POST /v1/apps/{app}/machines`; release issues
//! `DELETE /v1/apps/{app}/machines/{id}`. Protocol frames flow
//! over an mTLS-tunneled HTTP/2 connection to the build-agent
//! inside the machine's rootfs.
//!
//! **State:** scaffold. Config + trait wiring + diagnostics ship.
//! The Fly.io REST calls are TODO (acquire returns
//! WorkerBootFailed with a clear "Phase-8 scaffold" message). The
//! follow-up slice fills in machine creation, status polling,
//! vsock-tunnel establishment, and tear-down.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

#[derive(Debug, Clone)]
pub struct FlyioConfig {
    /// Fly app that owns the ephemeral build machines. The agent
    /// has NO authority over which app this is — the broker
    /// operator sets it per deployment.
    pub app: String,
    /// `FLY_API_TOKEN`-shaped Fly.io token. Read from env or a
    /// secret file by the broker; never from the agent.
    pub api_token: String,
    /// Fly region. `""` lets Fly pick.
    pub region: String,
    pub machine_image: String,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub max_lease_ttl: Duration,
}

impl FlyioConfig {
    pub fn minimal(app: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            api_token: api_token.into(),
            region: String::new(),
            machine_image: "registry.fly.io/wasmos-build-agent:latest".into(),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            max_lease_ttl: Duration::from_secs(60 * 60),
        }
    }
}

pub struct FlyioProvider {
    config: FlyioConfig,
    name: Arc<str>,
    http: reqwest::Client,
}

impl FlyioProvider {
    pub fn new(config: FlyioConfig) -> Result<Self, BrokerError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| BrokerError::Provider(format!("reqwest build: {e}")))?;
        Ok(Self {
            config,
            name: Arc::from("flyio"),
            http,
        })
    }

    #[allow(dead_code)]
    fn machines_url(&self) -> String {
        format!("https://api.machines.dev/v1/apps/{}/machines", self.config.app)
    }
}

#[async_trait]
impl ExecutionProvider for FlyioProvider {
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
            NetworkPolicy::Offline
                | NetworkPolicy::CargoStandard
                | NetworkPolicy::Custom(_)
        )
    }

    async fn acquire(
        &self,
        _req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        // Phase-8 scaffold: real `POST /v1/apps/{app}/machines`
        // call pending. Returning a structured error so a broker
        // doesn't silently fall through to another provider that
        // might not want this traffic.
        tracing::warn!(
            provider = &*self.name,
            app = %self.config.app,
            region = %self.config.region,
            "Phase-8 scaffold: Fly.io machine creation not yet implemented"
        );
        let _ = self.http.clone(); // keeps the http field live
        Err(BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: "wasmos-exec-provider-flyio: Phase-8 scaffold — Fly.io machine creation API call pending in follow-up slice".into(),
        })
    }

    async fn execute(
        &self,
        _lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: "wasmos-exec-provider-flyio: Phase-8 scaffold — build-agent tunnel pending".into(),
        })
    }

    async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
        // No real VM to release yet. A real impl `DELETE`s the
        // machine; here we just note.
        tracing::debug!(provider = &*self.name, "scaffold release — no-op");
        Ok(())
    }
}

/// Build the sort of lease a successful acquire WOULD return.
/// Kept here so the follow-up slice has a template to swap in.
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
        let c = FlyioConfig::minimal("my-app", "tok");
        assert_eq!(c.app, "my-app");
        assert_eq!(c.cpu_count, 8);
    }

    #[tokio::test]
    async fn can_satisfy_native_only() {
        let p = FlyioProvider::new(FlyioConfig::minimal("my-app", "tok")).unwrap();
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
        let p = FlyioProvider::new(FlyioConfig::minimal("my-app", "tok")).unwrap();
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
        assert!(diag.contains("Phase-8"), "expected scaffold marker: {diag}");
        assert!(diag.to_lowercase().contains("fly"), "expected provider identity: {diag}");
    }
}
