//! ADR-0035 GCP remote provider.
//!
//! One Compute Engine instance per lease (brief §8/§31). acquire
//! issues `POST /compute/v1/projects/{p}/zones/{z}/instances`;
//! release issues `DELETE` on the same. Protocol frames flow
//! over an operator-provided tunnel (IAP TCP forward or similar)
//! to the build-agent inside the instance.
//!
//! **State: honest-limits D2.** Real Compute Engine API calls
//! wired. The OAuth2 token is operator-supplied via config —
//! this crate does not implement token refresh; a deployment
//! sets up Application Default Credentials or a service-account
//! key externally and feeds the token in.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

pub mod instances;

#[derive(Debug, Clone)]
pub struct GcpConfig {
    /// GCP project id (operator-facing name field renamed later;
    /// `project_or_account` kept for backward compat).
    pub project_or_account: String,
    /// OAuth2 Bearer token with compute.instances scope. Refresh
    /// is the operator's responsibility.
    pub api_token: String,
    /// Zone (not region). Compute Engine instances are zonal.
    pub region: String,
    pub worker_image: String,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub max_lease_ttl: Duration,
    /// GCE machine type name (`n2-standard-8`, …). If empty, we
    /// derive from cpu_count — `n2-standard-<cpus>`.
    pub machine_type: String,
    /// Boot disk size in GiB. 50 is enough for the rust-builder
    /// image + a build tree.
    pub disk_size_gb: u32,
    /// Image-source project — defaults to the config's project.
    pub image_project: String,
    /// Image family (not specific image name). The build-agent
    /// image build publishes to a family so new builds replace
    /// old ones without updating this config.
    pub image_family: String,
}

impl GcpConfig {
    pub fn minimal(project: impl Into<String>, api_token: impl Into<String>) -> Self {
        let project: String = project.into();
        Self {
            project_or_account: project.clone(),
            api_token: api_token.into(),
            region: String::new(),
            worker_image: "wasmos-build-agent".into(),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            max_lease_ttl: Duration::from_secs(60 * 60),
            machine_type: String::new(),
            disk_size_gb: 50,
            image_project: project,
            image_family: "wasmos-build-agent".into(),
        }
    }

    fn resolved_machine_type(&self) -> String {
        if self.machine_type.is_empty() {
            format!("n2-standard-{}", self.cpu_count)
        } else {
            self.machine_type.clone()
        }
    }
}

pub struct GcpProvider {
    config: GcpConfig,
    name: Arc<str>,
    http: reqwest::Client,
    /// D2: per-lease instance state so release() has the name to
    /// DELETE without re-querying.
    instances: tokio::sync::Mutex<HashMap<LeaseId, String>>,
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
            instances: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    fn zone(&self) -> &str {
        &self.config.region
    }

    fn instances_url(&self) -> String {
        format!(
            "https://compute.googleapis.com/compute/v1/projects/{}/zones/{}/instances",
            self.config.project_or_account,
            self.zone(),
        )
    }

    fn instance_url(&self, name: &str) -> String {
        format!("{}/{name}", self.instances_url())
    }

    /// D2: POST instances.insert. Returns the operation; D2
    /// scaffold doesn't track the operation to completion — the
    /// poll_until_running loop watches instances.get instead,
    /// which is coarser but doesn't require a second URL template.
    async fn create_instance(
        &self,
        name: &str,
        capability_token_hex: &str,
    ) -> Result<(), BrokerError> {
        let body = instances::build_insert_request(
            name,
            &instances::machine_type_url(self.zone(), &self.config.resolved_machine_type()),
            &instances::source_image_url(&self.config.image_project, &self.config.image_family),
            self.config.disk_size_gb,
            capability_token_hex,
        );
        let resp = self
            .http
            .post(self.instances_url())
            .bearer_auth(&self.config.api_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("gce instances.insert: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("gce instances.insert: HTTP {status}: {text}"),
            });
        }
        Ok(())
    }

    /// D2: poll GET instances/{name} until status == RUNNING or
    /// budget expires.
    async fn poll_until_running(
        &self,
        name: &str,
        budget: Duration,
    ) -> Result<instances::Instance, BrokerError> {
        let start = std::time::Instant::now();
        loop {
            let resp = self
                .http
                .get(self.instance_url(name))
                .bearer_auth(&self.config.api_token)
                .send()
                .await
                .map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("gce instances.get {name}: {e}"),
                })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("gce instances.get {name}: HTTP {status}: {text}"),
                });
            }
            let inst: instances::Instance =
                resp.json().await.map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("gce instance body decode: {e}"),
                })?;
            if inst.status == "RUNNING" {
                return Ok(inst);
            }
            if start.elapsed() >= budget {
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "gce instance {name} did not reach RUNNING within {:?} (last status: {})",
                        budget, inst.status
                    ),
                });
            }
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
    }
}

/// D2: deterministic instance name derived from lease id. GCE
/// instance names are RFC-1035-shaped (lowercase + digits + `-`,
/// starts with a letter, ≤63 chars).
fn instance_name_for_lease(lease: &LeaseId) -> String {
    let uuid = lease.as_uuid().simple().to_string();
    format!("wasmos-{}", &uuid[..uuid.len().min(12)])
}

/// D2: capability-token stand-in. 32 bytes from a time-mixed hash.
/// A real deployment pulls from OsRng; the OsRng helper is in the
/// firecracker provider and will be hoisted into a shared crate
/// in a follow-up slice.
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
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        if self.config.api_token.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "gcp OAuth2 token is empty — set GOOGLE_APPLICATION_CREDENTIALS or inject a token into GcpConfig".into(),
            });
        }
        if self.config.region.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "gcp zone is empty — set GcpConfig.region to a GCE zone like us-central1-a".into(),
            });
        }

        let lease_id = LeaseId::new();
        let name = instance_name_for_lease(&lease_id);
        let token_hex = fresh_capability_token_hex();

        tracing::info!(
            provider = &*self.name,
            project = %self.config.project_or_account,
            zone = %self.zone(),
            machine_type = %self.config.resolved_machine_type(),
            instance_name = %name,
            "D2: creating GCE instance"
        );
        self.create_instance(&name, &token_hex).await?;
        let budget = req
            .ttl
            .min(Duration::from_secs(120))
            .min(self.config.max_lease_ttl);
        let inst = self.poll_until_running(&name, budget).await?;
        let ip = inst
            .network_interfaces
            .first()
            .and_then(|n| n.network_ip.clone())
            .unwrap_or_default();
        tracing::info!(
            provider = &*self.name,
            instance_name = %inst.name,
            internal_ip = %ip,
            "D2: GCE instance RUNNING"
        );

        let now = SystemTime::now();
        let ttl = req.ttl.min(self.config.max_lease_ttl);
        let lease = WorkerLease {
            lease_id,
            provider: self.name.as_ref().into(),
            worker_id: format!("gce:{}:{}", self.zone(), inst.name),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(bytes::Bytes::copy_from_slice(
                token_hex.as_bytes(),
            )),
        };
        self.instances.lock().await.insert(lease.lease_id, inst.name);
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let g = self.instances.lock().await;
        let instance_name = g.get(&lease.lease_id).cloned();
        let display = instance_name.as_deref().unwrap_or("<unknown>");
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: format!(
                "gce instance {display} in {} is up, but no Tunnel is attached — bind a wasmos-exec-tunnel::Tunnel using IAP TCP forwarding or a VPC bastion and plug it in via the provider extension (follow-up slice)",
                self.zone(),
            ),
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let Some(name) = self.instances.lock().await.remove(&lease.lease_id) else {
            return Err(BrokerError::UnknownLease {
                lease: lease.lease_id,
            });
        };
        tracing::info!(
            provider = &*self.name,
            instance_name = %name,
            lease = %lease.lease_id,
            "D2: deleting GCE instance"
        );
        let resp = self
            .http
            .delete(self.instance_url(&name))
            .bearer_auth(&self.config.api_token)
            .send()
            .await
            .map_err(|e| BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("gce instances.delete {name}: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("gce instances.delete {name}: HTTP {status}: {text}"),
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
    async fn empty_token_refuses_cleanly() {
        let p = GcpProvider::new(GcpConfig::minimal("my-project", "")).unwrap();
        let mut config = p.config.clone();
        config.region = "us-central1-a".into();
        let p = GcpProvider {
            config,
            name: Arc::from("gcp"),
            http: p.http.clone(),
            instances: tokio::sync::Mutex::new(HashMap::new()),
        };
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        assert!(matches!(err, BrokerError::WorkerBootFailed { .. }));
        assert!(err.to_string().to_lowercase().contains("token"));
    }

    #[tokio::test]
    async fn empty_zone_refuses_cleanly() {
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
        assert!(err.to_string().to_lowercase().contains("zone"));
    }

    #[test]
    fn provider_name_is_short() {
        let p = GcpProvider::new(GcpConfig::minimal("p", "t")).unwrap();
        assert_eq!(p.name(), "gcp");
    }

    #[test]
    fn machine_type_derives_from_cpu_count() {
        let c = GcpConfig::minimal("p", "t");
        // Default is 8 cpus; derived machine_type is n2-standard-8.
        assert_eq!(c.resolved_machine_type(), "n2-standard-8");
    }

    #[test]
    fn explicit_machine_type_wins() {
        let mut c = GcpConfig::minimal("p", "t");
        c.machine_type = "c3-standard-22".into();
        assert_eq!(c.resolved_machine_type(), "c3-standard-22");
    }
}
