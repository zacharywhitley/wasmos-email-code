//! ADR-0035 Azure remote provider.
//!
//! One Container Instance per lease (brief §8/§31). acquire PUTs
//! a container-groups resource via the ARM REST API; release
//! DELETEs the same. Protocol frames flow over an operator-
//! provided tunnel (or the public IP ACI assigns when
//! ip_address.type = "Public") to the build-agent on port 1024.
//!
//! **State: honest-limits D5.** Real ACI calls wired. Azure AD
//! Bearer token is operator-supplied; this crate does not
//! implement token refresh.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

pub mod container_groups;

const ACI_API_VERSION: &str = "2023-05-01";

#[derive(Debug, Clone)]
pub struct AzureConfig {
    /// Subscription GUID (project_or_account kept for backward
    /// compat with the Phase-8 scaffold API).
    pub project_or_account: String,
    /// Azure AD Bearer token with Microsoft.ContainerInstance
    /// RBAC. Refresh is the operator's responsibility.
    pub api_token: String,
    /// Azure region ("eastus", "westeurope", …).
    pub region: String,
    pub worker_image: String,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub max_lease_ttl: Duration,
    /// Resource group — the operator pre-creates this once; the
    /// provider never creates one.
    pub resource_group: String,
}

impl AzureConfig {
    pub fn minimal(project: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            project_or_account: project.into(),
            api_token: api_token.into(),
            region: String::new(),
            worker_image: "wasmos-build-agent:latest".into(),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            max_lease_ttl: Duration::from_secs(60 * 60),
            resource_group: "wasmos-workers".into(),
        }
    }
}

pub struct AzureProvider {
    config: AzureConfig,
    name: Arc<str>,
    http: reqwest::Client,
    /// D5: per-lease container-group name so release has the
    /// resource to DELETE.
    groups: tokio::sync::Mutex<HashMap<LeaseId, String>>,
}

impl AzureProvider {
    pub fn new(config: AzureConfig) -> Result<Self, BrokerError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| BrokerError::Provider(format!("reqwest build: {e}")))?;
        Ok(Self {
            config,
            name: Arc::from("azure"),
            http,
            groups: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    fn container_group_url(&self, name: &str) -> String {
        format!(
            "https://management.azure.com/subscriptions/{}/resourceGroups/{}/providers/Microsoft.ContainerInstance/containerGroups/{}?api-version={}",
            self.config.project_or_account,
            self.config.resource_group,
            name,
            ACI_API_VERSION,
        )
    }

    /// D5: PUT the container-group resource. ARM uses PUT, not
    /// POST, for resource creation — the URL already contains the
    /// resource name.
    async fn create_container_group(
        &self,
        name: &str,
        capability_token_hex: &str,
    ) -> Result<container_groups::ContainerGroup, BrokerError> {
        let cpu = self.config.cpu_count as f32;
        let memory_gb = (self.config.memory_mib as f32) / 1024.0;
        let body = container_groups::build_create_body(
            &self.config.region,
            &self.config.worker_image,
            cpu,
            memory_gb,
            capability_token_hex,
        );
        let resp = self
            .http
            .put(self.container_group_url(name))
            .bearer_auth(&self.config.api_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("Azure PUT containerGroups/{name}: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("Azure PUT containerGroups/{name}: HTTP {status}: {text}"),
            });
        }
        resp.json::<container_groups::ContainerGroup>()
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("Azure containerGroup decode: {e}"),
            })
    }

    /// D5: poll GET until provisioningState == "Succeeded" OR a
    /// terminal error state ("Failed", "Canceled") is reached.
    async fn poll_until_succeeded(
        &self,
        name: &str,
        budget: Duration,
    ) -> Result<container_groups::ContainerGroup, BrokerError> {
        let start = std::time::Instant::now();
        loop {
            let resp = self
                .http
                .get(self.container_group_url(name))
                .bearer_auth(&self.config.api_token)
                .send()
                .await
                .map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("Azure GET containerGroups/{name}: {e}"),
                })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "Azure GET containerGroups/{name}: HTTP {status}: {text}"
                    ),
                });
            }
            let g: container_groups::ContainerGroup =
                resp.json().await.map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("Azure containerGroup poll decode: {e}"),
                })?;
            let state = g.properties.provisioning_state.as_deref().unwrap_or("<unknown>");
            match state {
                "Succeeded" => return Ok(g),
                "Failed" | "Canceled" => {
                    return Err(BrokerError::WorkerBootFailed {
                        provider: self.name.as_ref().into(),
                        reason: format!(
                            "Azure containerGroup {name} entered terminal state '{state}'"
                        ),
                    });
                }
                _ => {}
            }
            if start.elapsed() >= budget {
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "Azure containerGroup {name} did not reach 'Succeeded' within {:?} (last state: {state})",
                        budget
                    ),
                });
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }
}

/// Deterministic container-group name. ARM container-group names
/// are lowercase + digits + `-` (≤63 chars) — same shape as GCE.
fn container_group_name_for_lease(lease: &LeaseId) -> String {
    let uuid = lease.as_uuid().simple().to_string();
    format!("wasmos-{}", &uuid[..uuid.len().min(12)])
}

/// D5: capability-token stand-in (same shape as the other
/// providers — hoisted to a shared crate in a follow-up).
fn fresh_capability_token_hex() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut out = String::with_capacity(64);
    for byte in n.to_le_bytes() {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

#[async_trait]
impl ExecutionProvider for AzureProvider {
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
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        if self.config.api_token.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "Azure AD Bearer token is empty — inject a token refreshed from your tenant into AzureConfig".into(),
            });
        }
        if self.config.region.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "Azure region is empty — set AzureConfig.region to a region slug like eastus".into(),
            });
        }
        if self.config.resource_group.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "Azure resource_group is empty — the operator must pre-create a resource group and set AzureConfig.resource_group".into(),
            });
        }

        let lease_id = LeaseId::new();
        let name = container_group_name_for_lease(&lease_id);
        let token_hex = fresh_capability_token_hex();

        tracing::info!(
            provider = &*self.name,
            subscription = %self.config.project_or_account,
            resource_group = %self.config.resource_group,
            region = %self.config.region,
            container_group = %name,
            "D5: creating Azure container group"
        );
        self.create_container_group(&name, &token_hex).await?;
        let budget = req
            .ttl
            .min(Duration::from_secs(180))
            .min(self.config.max_lease_ttl);
        let g = self.poll_until_succeeded(&name, budget).await?;
        let ip = g
            .properties
            .ip_address
            .as_ref()
            .and_then(|a| a.ip.clone())
            .unwrap_or_default();
        tracing::info!(
            provider = &*self.name,
            container_group = %g.name,
            public_ip = %ip,
            "D5: Azure container group Succeeded"
        );

        let now = SystemTime::now();
        let ttl = req.ttl.min(self.config.max_lease_ttl);
        let lease = WorkerLease {
            lease_id,
            provider: self.name.as_ref().into(),
            worker_id: format!("aci:{}:{}", self.config.resource_group, g.name),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(bytes::Bytes::copy_from_slice(
                token_hex.as_bytes(),
            )),
        };
        self.groups.lock().await.insert(lease.lease_id, g.name);
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let g = self.groups.lock().await;
        let name = g.get(&lease.lease_id).cloned().unwrap_or_default();
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: format!(
                "aci {name} Succeeded; the container group's public IP is reachable on TCP:1024 — plug a wasmos-exec-tunnel::Tunnel pointing at it to run the build-agent protocol (follow-up slice)"
            ),
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let Some(name) = self.groups.lock().await.remove(&lease.lease_id) else {
            return Err(BrokerError::UnknownLease {
                lease: lease.lease_id,
            });
        };
        tracing::info!(
            provider = &*self.name,
            container_group = %name,
            lease = %lease.lease_id,
            "D5: deleting Azure container group"
        );
        let resp = self
            .http
            .delete(self.container_group_url(&name))
            .bearer_auth(&self.config.api_token)
            .send()
            .await
            .map_err(|e| BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("Azure DELETE containerGroups/{name}: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!(
                    "Azure DELETE containerGroups/{name}: HTTP {status}: {text}"
                ),
            });
        }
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
        let c = AzureConfig::minimal("my-project", "tok");
        assert_eq!(c.project_or_account, "my-project");
    }

    #[tokio::test]
    async fn can_satisfy_native_only() {
        let p = AzureProvider::new(AzureConfig::minimal("my-project", "tok")).unwrap();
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
    async fn empty_token_refuses_cleanly() {
        let mut c = AzureConfig::minimal("sub-guid", "");
        c.region = "eastus".into();
        let p = AzureProvider::new(c).unwrap();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        assert!(err.to_string().to_lowercase().contains("token"));
    }

    #[tokio::test]
    async fn empty_region_refuses_cleanly() {
        let p = AzureProvider::new(AzureConfig::minimal("sub", "tok")).unwrap();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        assert!(err.to_string().to_lowercase().contains("region"));
    }

    #[test]
    fn provider_name_is_short() {
        let p = AzureProvider::new(AzureConfig::minimal("p", "t")).unwrap();
        assert_eq!(p.name(), "azure");
    }

    #[test]
    fn container_group_url_includes_api_version() {
        let p = AzureProvider::new(AzureConfig::minimal("my-sub", "tok")).unwrap();
        let url = p.container_group_url("wasmos-abc");
        assert!(url.contains("subscriptions/my-sub"));
        assert!(url.contains("containerGroups/wasmos-abc"));
        assert!(url.contains("api-version=2023-05-01"));
    }
}
