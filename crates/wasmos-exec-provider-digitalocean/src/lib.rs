//! ADR-0035 DigitalOcean remote provider.
//!
//! One Droplet per lease (brief §8/§31). acquire creates via
//! `POST /v2/droplets`; release destroys via `DELETE
//! /v2/droplets/{id}`. Protocol frames flow over an operator-
//! provided tunnel to the build-agent inside the Droplet.
//!
//! **State: honest-limits D4.** Real DO v2 Droplets API calls
//! wired. Bearer-token auth (same shape as Fly D1).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

pub mod droplets;

#[derive(Debug, Clone)]
pub struct DoConfig {
    pub project_or_account: String,
    pub api_token: String,
    /// DO region slug (`nyc3`, `fra1`, `sfo3`, …).
    pub region: String,
    /// DO image slug or snapshot id — the C2 rust-builder image
    /// is published as a snapshot under this account.
    pub worker_image: String,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub max_lease_ttl: Duration,
    /// DO droplet size slug. If empty, we derive one from
    /// cpu_count + memory. Operators typically pin this.
    pub size_slug: String,
}

impl DoConfig {
    pub fn minimal(project: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            project_or_account: project.into(),
            api_token: api_token.into(),
            region: String::new(),
            worker_image: "wasmos-build-agent".into(),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            max_lease_ttl: Duration::from_secs(60 * 60),
            size_slug: String::new(),
        }
    }

    fn resolved_size_slug(&self) -> String {
        if !self.size_slug.is_empty() {
            return self.size_slug.clone();
        }
        // Reasonable default based on cpu + memory: pick the
        // closest "basic" slug the DO API exposes. Operators
        // override via config.
        let gb = (self.memory_mib / 1024).max(1);
        format!("s-{}vcpu-{}gb", self.cpu_count, gb)
    }
}

pub struct DoProvider {
    config: DoConfig,
    name: Arc<str>,
    http: reqwest::Client,
    /// D4: per-lease droplet id so release() has the id to DELETE.
    droplets: tokio::sync::Mutex<HashMap<LeaseId, u64>>,
}

impl DoProvider {
    pub fn new(config: DoConfig) -> Result<Self, BrokerError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| BrokerError::Provider(format!("reqwest build: {e}")))?;
        Ok(Self {
            config,
            name: Arc::from("do"),
            http,
            droplets: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    const BASE: &'static str = "https://api.digitalocean.com/v2";

    fn droplets_url(&self) -> String {
        format!("{}/droplets", Self::BASE)
    }

    fn droplet_url(&self, id: u64) -> String {
        format!("{}/droplets/{id}", Self::BASE)
    }

    /// D4: POST /v2/droplets. Returns the droplet record.
    async fn create_droplet(
        &self,
        name: &str,
        capability_token_hex: &str,
    ) -> Result<droplets::Droplet, BrokerError> {
        let body = droplets::build_create_request(
            name,
            &self.config.region,
            &self.config.resolved_size_slug(),
            &self.config.worker_image,
            capability_token_hex,
        );
        let resp = self
            .http
            .post(self.droplets_url())
            .bearer_auth(&self.config.api_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("DO POST /droplets: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("DO POST /droplets: HTTP {status}: {text}"),
            });
        }
        let env: droplets::DropletEnvelope =
            resp.json().await.map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("DO droplet envelope decode: {e}"),
            })?;
        Ok(env.droplet)
    }

    /// D4: poll /v2/droplets/{id} until status == "active" or
    /// budget expires. DO's create returns a droplet in "new"
    /// state typically — we need "active" before we can tunnel.
    async fn poll_until_active(
        &self,
        id: u64,
        budget: Duration,
    ) -> Result<droplets::Droplet, BrokerError> {
        let start = std::time::Instant::now();
        loop {
            let resp = self
                .http
                .get(self.droplet_url(id))
                .bearer_auth(&self.config.api_token)
                .send()
                .await
                .map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("DO GET /droplets/{id}: {e}"),
                })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("DO GET /droplets/{id}: HTTP {status}: {text}"),
                });
            }
            let env: droplets::DropletEnvelope =
                resp.json().await.map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("DO droplet poll decode: {e}"),
                })?;
            if env.droplet.status == "active" {
                return Ok(env.droplet);
            }
            if start.elapsed() >= budget {
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "DO droplet {id} did not reach 'active' within {:?} (last status: {})",
                        budget, env.droplet.status
                    ),
                });
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }
}

/// Deterministic Droplet name derived from lease id. DO names are
/// RFC-1123 style — same shape as GCE.
fn droplet_name_for_lease(lease: &LeaseId) -> String {
    let uuid = lease.as_uuid().simple().to_string();
    format!("wasmos-{}", &uuid[..uuid.len().min(12)])
}

/// D4: capability-token stand-in (same shape as D1/D2 — hoisted to
/// a shared crate in a follow-up).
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
impl ExecutionProvider for DoProvider {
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
                reason: "DO API token is empty — set DIGITALOCEAN_API_TOKEN or inject one into DoConfig".into(),
            });
        }
        if self.config.region.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "DO region is empty — set DoConfig.region to a slug like nyc3 or fra1".into(),
            });
        }

        let lease_id = LeaseId::new();
        let name = droplet_name_for_lease(&lease_id);
        let token_hex = fresh_capability_token_hex();

        tracing::info!(
            provider = &*self.name,
            region = %self.config.region,
            size = %self.config.resolved_size_slug(),
            name = %name,
            "D4: creating DO droplet"
        );
        let d = self.create_droplet(&name, &token_hex).await?;
        let budget = req
            .ttl
            .min(Duration::from_secs(180))
            .min(self.config.max_lease_ttl);
        let d = self.poll_until_active(d.id, budget).await?;
        tracing::info!(
            provider = &*self.name,
            droplet_id = d.id,
            public_v4 = ?droplets::public_v4(&d),
            "D4: DO droplet active"
        );

        let now = SystemTime::now();
        let ttl = req.ttl.min(self.config.max_lease_ttl);
        let lease = WorkerLease {
            lease_id,
            provider: self.name.as_ref().into(),
            worker_id: format!("do:{}:{}", self.config.region, d.id),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(bytes::Bytes::copy_from_slice(
                token_hex.as_bytes(),
            )),
        };
        self.droplets.lock().await.insert(lease.lease_id, d.id);
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let g = self.droplets.lock().await;
        let id = g.get(&lease.lease_id).copied();
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: format!(
                "DO droplet {id:?} is active, but no Tunnel is attached — plug in a wasmos-exec-tunnel::Tunnel reaching the droplet's public_v4 or a VPC-internal route (follow-up slice)"
            ),
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let Some(id) = self.droplets.lock().await.remove(&lease.lease_id) else {
            return Err(BrokerError::UnknownLease {
                lease: lease.lease_id,
            });
        };
        tracing::info!(
            provider = &*self.name,
            droplet_id = id,
            lease = %lease.lease_id,
            "D4: deleting DO droplet"
        );
        let resp = self
            .http
            .delete(self.droplet_url(id))
            .bearer_auth(&self.config.api_token)
            .send()
            .await
            .map_err(|e| BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("DO DELETE /droplets/{id}: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("DO DELETE /droplets/{id}: HTTP {status}: {text}"),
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
        let c = DoConfig::minimal("my-project", "tok");
        assert_eq!(c.project_or_account, "my-project");
    }

    #[tokio::test]
    async fn can_satisfy_native_only() {
        let p = DoProvider::new(DoConfig::minimal("my-project", "tok")).unwrap();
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
        let p = DoProvider::new(DoConfig::minimal("my-project", "")).unwrap();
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
    async fn empty_region_refuses_cleanly() {
        let p = DoProvider::new(DoConfig::minimal("my-project", "tok")).unwrap();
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
    fn size_slug_derived_from_cpu_memory() {
        let c = DoConfig::minimal("p", "t");
        // 8 cpu * 16 GiB -> s-8vcpu-16gb
        assert_eq!(c.resolved_size_slug(), "s-8vcpu-16gb");
    }

    #[test]
    fn explicit_size_slug_wins() {
        let mut c = DoConfig::minimal("p", "t");
        c.size_slug = "c-16-32gb".into();
        assert_eq!(c.resolved_size_slug(), "c-16-32gb");
    }

    #[test]
    fn provider_name_is_short() {
        let p = DoProvider::new(DoConfig::minimal("p", "t")).unwrap();
        assert_eq!(p.name(), "do");
    }
}
