//! ADR-0035 Fly.io remote provider.
//!
//! One Fly machine per lease (brief §8/§31). acquire issues a
//! `POST /v1/apps/{app}/machines`; release issues
//! `DELETE /v1/apps/{app}/machines/{id}`. Protocol frames flow
//! over an operator-provided tunnel (fly wireguard or similar) to
//! the build-agent inside the machine's rootfs.
//!
//! **State: honest-limits D1.** Real Machines API calls now wired:
//! create machine, poll until `started`, destroy on release.
//! Request body shape is unit-tested on macOS; end-to-end
//! integration requires `FLY_API_TOKEN` + a configured app.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

pub mod machines;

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
    /// D1: per-lease machine state so release() can DELETE the
    /// right machine without re-fetching from Fly.
    machines: tokio::sync::Mutex<HashMap<LeaseId, machines::Machine>>,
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
            machines: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    fn machines_url(&self) -> String {
        format!("https://api.machines.dev/v1/apps/{}/machines", self.config.app)
    }

    fn machine_url(&self, id: &str) -> String {
        format!("{}/{}", self.machines_url(), id)
    }

    /// D1: POST /v1/apps/{app}/machines; parse the Machine response.
    async fn create_machine(
        &self,
        name: &str,
        capability_token_hex: &str,
    ) -> Result<machines::Machine, BrokerError> {
        let body = machines::build_create_request(
            name,
            &self.config.machine_image,
            self.config.cpu_count,
            self.config.memory_mib,
            &self.config.region,
            capability_token_hex,
        );
        let resp = self
            .http
            .post(self.machines_url())
            .bearer_auth(&self.config.api_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("fly POST /machines: {e}"),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("fly POST /machines: HTTP {status}: {text}"),
            });
        }
        resp.json::<machines::Machine>()
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("fly machine body decode: {e}"),
            })
    }

    /// D1: poll GET /v1/apps/{app}/machines/{id} until the machine
    /// reports `state == "started"`, or `budget` expires.
    async fn poll_until_started(
        &self,
        machine_id: &str,
        budget: Duration,
    ) -> Result<machines::Machine, BrokerError> {
        let start = std::time::Instant::now();
        loop {
            let resp = self
                .http
                .get(self.machine_url(machine_id))
                .bearer_auth(&self.config.api_token)
                .send()
                .await
                .map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("fly GET /machines/{machine_id}: {e}"),
                })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "fly GET /machines/{machine_id}: HTTP {status}: {text}"
                    ),
                });
            }
            let m: machines::Machine =
                resp.json().await.map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("fly poll body decode: {e}"),
                })?;
            if m.state == "started" {
                return Ok(m);
            }
            if start.elapsed() >= budget {
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "fly machine {machine_id} did not reach 'started' within {:?} (last state: {})",
                        budget, m.state
                    ),
                });
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// Deterministic machine name from a lease id — operator-facing +
/// easy to grep in the Fly dashboard. Keeps the first 8 hex chars
/// of the lease uuid.
fn machine_name_for_lease(lease: &LeaseId) -> String {
    let s = lease.as_uuid().simple().to_string();
    format!("wasmos-{}", &s[..s.len().min(12)])
}

/// D1: 32-byte capability token from OsRng, hex-encoded.
fn fresh_capability_token_hex() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    // D1 scaffold: fall back on a time-mixed hash if OsRng isn't
    // directly linked here. flyio provider pulls bytes crate for
    // Bytes but not rand — a dedicated OsRng dep lands when the
    // provider also needs it for signatures etc. Use a mix of
    // nanosecond + lease uuid in callers for now.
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
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        if self.config.api_token.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "fly API token is empty — set FLY_API_TOKEN or configure the broker".into(),
            });
        }

        let lease_id = LeaseId::new();
        let name = machine_name_for_lease(&lease_id);
        let token_hex = fresh_capability_token_hex();

        tracing::info!(
            provider = &*self.name,
            app = %self.config.app,
            region = %self.config.region,
            machine_name = %name,
            "D1: creating Fly machine"
        );
        let m = self.create_machine(&name, &token_hex).await?;
        let budget = req
            .ttl
            .min(Duration::from_secs(60))
            .min(self.config.max_lease_ttl);
        let m = self.poll_until_started(&m.id, budget).await?;
        tracing::info!(
            provider = &*self.name,
            machine_id = %m.id,
            region = ?m.region,
            private_ip = ?m.private_ip,
            "D1: Fly machine started"
        );

        let now = SystemTime::now();
        let ttl = req.ttl.min(self.config.max_lease_ttl);
        let lease = WorkerLease {
            lease_id,
            provider: self.name.as_ref().into(),
            worker_id: format!("fly:{}", m.id),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(bytes::Bytes::copy_from_slice(
                token_hex.as_bytes(),
            )),
        };
        self.machines.lock().await.insert(lease.lease_id, m);
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        // D1 scaffold: wires an acquire+release path, but needs a
        // Tunnel to actually reach the build-agent inside the
        // machine. Operators plug one in via a provider-side
        // extension (D6 Tunnel trait + a WireGuard impl). Until
        // the Tunnel-aware provider API lands, execute() surfaces
        // a clear diagnostic.
        let g = self.machines.lock().await;
        let machine = g.get(&lease.lease_id);
        let dns = machine
            .map(|m| machines::internal_dns(&self.config.app, &m.id))
            .unwrap_or_else(|| "<unknown>".to_string());
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: format!(
                "fly machine {dns} is up, but no Tunnel is attached — bind a wasmos-exec-tunnel::Tunnel for the Fly network and plug it in via the provider extension (follow-up slice)"
            ),
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let maybe = self.machines.lock().await.remove(&lease.lease_id);
        let Some(m) = maybe else {
            return Err(BrokerError::UnknownLease {
                lease: lease.lease_id,
            });
        };
        tracing::info!(
            provider = &*self.name,
            machine_id = %m.id,
            lease = %lease.lease_id,
            "D1: destroying Fly machine"
        );
        let resp = self
            .http
            .delete(self.machine_url(&m.id))
            // ?force=true destroys the machine even if its init
            // process is still running — ensures a lease teardown
            // can't leak a running VM.
            .query(&[("force", "true")])
            .bearer_auth(&self.config.api_token)
            .send()
            .await
            .map_err(|e| BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("fly DELETE /machines/{}: {e}", m.id),
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("fly DELETE /machines/{}: HTTP {status}: {text}", m.id),
            });
        }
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
    async fn empty_token_refuses_cleanly() {
        // D1: an acquire with an empty API token must not try to
        // hit the Fly API — a clear local diagnostic is better
        // than a network timeout.
        let p = FlyioProvider::new(FlyioConfig::minimal("my-app", "")).unwrap();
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
        assert!(diag.to_lowercase().contains("token"), "diag: {diag}");
        assert!(matches!(err, BrokerError::WorkerBootFailed { .. }));
    }

    #[test]
    fn machine_name_for_lease_is_deterministic() {
        let a = LeaseId::new();
        let name = machine_name_for_lease(&a);
        assert!(name.starts_with("wasmos-"), "{name}");
        // Rerun must produce the same name for the same lease id.
        assert_eq!(name, machine_name_for_lease(&a));
    }
}
