//! ADR-0035 AWS remote provider.
//!
//! One ECS Fargate task per lease (brief §8/§31). acquire issues
//! `RunTask`; release issues `StopTask`. Protocol frames flow
//! over an operator-provided tunnel to the build-agent inside the
//! task.
//!
//! **State: honest-limits D3.** Real ECS Fargate shapes wired.
//! sigv4 signing is operator-plugged via the Signer trait so this
//! crate stays dep-light — plug in an aws-sigv4-backed Signer at
//! construction time via `AwsProvider::with_signer`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

use wasmos_exec_broker::{
    Architecture, BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, NetworkPolicy, RuntimeKind,
    WorkerLease,
};

pub mod ecs;
pub mod signer;

pub use signer::{Signer, SignerHandle, UnconfiguredSigner};

#[derive(Debug, Clone)]
pub struct AwsConfig {
    /// AWS account id (project_or_account kept for backward compat
    /// with the Phase-8 scaffold API).
    pub project_or_account: String,
    /// Only used as a human-readable label — real AWS creds flow
    /// through the sigv4 Signer, NOT this field.
    pub api_token: String,
    /// AWS region ("us-east-1", "eu-west-2", …).
    pub region: String,
    pub worker_image: String,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub max_lease_ttl: Duration,
    /// ECS cluster name. Operator pre-creates; provider never
    /// creates one.
    pub cluster: String,
    /// Task-definition family + revision (e.g.
    /// "wasmos-build-agent:7"). Operator registers once.
    pub task_definition: String,
    /// Container name INSIDE the task definition that will receive
    /// the WASMOS_LEASE_TOKEN env override.
    pub container_name: String,
    /// VPC subnet ids the task's ENI will attach to.
    pub subnets: Vec<String>,
    /// Security group ids applied to the ENI.
    pub security_groups: Vec<String>,
}

impl AwsConfig {
    pub fn minimal(project: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            project_or_account: project.into(),
            api_token: api_token.into(),
            region: String::new(),
            worker_image: "wasmos-build-agent:latest".into(),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            max_lease_ttl: Duration::from_secs(60 * 60),
            cluster: "wasmos-cluster".into(),
            task_definition: "wasmos-build-agent".into(),
            container_name: "wasmos-build-agent".into(),
            subnets: Vec::new(),
            security_groups: Vec::new(),
        }
    }
}

pub struct AwsProvider {
    config: AwsConfig,
    name: Arc<str>,
    http: reqwest::Client,
    signer: SignerHandle,
    /// D3: per-lease task ARN so release has what to StopTask.
    tasks: tokio::sync::Mutex<HashMap<LeaseId, String>>,
}

impl AwsProvider {
    pub fn new(config: AwsConfig) -> Result<Self, BrokerError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| BrokerError::Provider(format!("reqwest build: {e}")))?;
        Ok(Self {
            config,
            name: Arc::from("aws"),
            http,
            signer: Arc::new(UnconfiguredSigner),
            tasks: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    /// D3: plug in a Signer. Default is UnconfiguredSigner which
    /// refuses every acquire with a clear "signer not configured"
    /// diagnostic. A deployment wraps `aws-sigv4` or similar and
    /// hands it in here.
    pub fn with_signer(mut self, signer: SignerHandle) -> Self {
        self.signer = signer;
        self
    }

    fn ecs_host(&self) -> String {
        format!("ecs.{}.amazonaws.com", self.config.region)
    }

    fn ecs_url(&self) -> String {
        format!("https://{}/", self.ecs_host())
    }

    /// D3: sign a request and attach the headers. Each AWS call
    /// goes through here.
    async fn signed_post(
        &self,
        action: &str,
        body: Vec<u8>,
    ) -> Result<reqwest::Response, BrokerError> {
        let host = self.ecs_host();
        let target = ecs::target_for(action);
        let unsigned = ecs::UnsignedRequest {
            method: "POST",
            region: &self.config.region,
            service: "ecs",
            host: &host,
            target: &target,
            body_json: &body,
        };
        let signed = self.signer.sign(unsigned).await.map_err(|e| {
            BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("aws signer: {e}"),
            }
        })?;

        let mut req = self
            .http
            .post(self.ecs_url())
            .header("Content-Type", "application/x-amz-json-1.1")
            .header("X-Amz-Target", &target)
            .header("Host", &host)
            .body(body);
        for (k, v) in &signed.0 {
            req = req.header(k, v);
        }
        req.send().await.map_err(|e| BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: format!("aws POST {action}: {e}"),
        })
    }

    /// D3: RunTask + parse response.
    async fn run_task(
        &self,
        capability_token_hex: &str,
    ) -> Result<ecs::Task, BrokerError> {
        let body = ecs::build_run_task_body(
            &self.config.cluster,
            &self.config.task_definition,
            &self.config.container_name,
            self.config.subnets.clone(),
            self.config.security_groups.clone(),
            capability_token_hex,
        );
        let body_bytes = serde_json::to_vec(&body).map_err(|e| {
            BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("aws RunTask json: {e}"),
            }
        })?;
        let resp = self.signed_post("RunTask", body_bytes).await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("aws RunTask: HTTP {status}: {text}"),
            });
        }
        let decoded: ecs::TasksResponse =
            resp.json().await.map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("aws RunTask decode: {e}"),
            })?;
        if let Some(fail) = decoded.failures.first() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!(
                    "aws RunTask reported failure arn={:?} reason={:?}",
                    fail.arn, fail.reason
                ),
            });
        }
        decoded
            .tasks
            .into_iter()
            .next()
            .ok_or_else(|| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "aws RunTask: no task in response".into(),
            })
    }

    /// D3: poll DescribeTasks until lastStatus == RUNNING or
    /// budget expires.
    async fn poll_until_running(
        &self,
        task_arn: &str,
        budget: Duration,
    ) -> Result<ecs::Task, BrokerError> {
        let start = std::time::Instant::now();
        loop {
            let body = ecs::DescribeTasksRequest {
                cluster: self.config.cluster.clone(),
                tasks: vec![task_arn.to_string()],
            };
            let bytes =
                serde_json::to_vec(&body).map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("aws DescribeTasks json: {e}"),
                })?;
            let resp = self.signed_post("DescribeTasks", bytes).await?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("aws DescribeTasks: HTTP {status}: {text}"),
                });
            }
            let decoded: ecs::TasksResponse = resp
                .json()
                .await
                .map_err(|e| BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("aws DescribeTasks decode: {e}"),
                })?;
            if let Some(task) = decoded.tasks.into_iter().next() {
                if task.last_status.as_deref() == Some("RUNNING") {
                    return Ok(task);
                }
                if task.last_status.as_deref() == Some("STOPPED") {
                    return Err(BrokerError::WorkerBootFailed {
                        provider: self.name.as_ref().into(),
                        reason: format!("aws task {task_arn} stopped before reaching RUNNING"),
                    });
                }
            }
            if start.elapsed() >= budget {
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.as_ref().into(),
                    reason: format!("aws task {task_arn} did not reach RUNNING within {:?}", budget),
                });
            }
            tokio::time::sleep(Duration::from_millis(2000)).await;
        }
    }
}

/// D3: capability-token stand-in — same shape as the other
/// providers.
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
impl ExecutionProvider for AwsProvider {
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
        if self.config.region.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "aws region is empty — set AwsConfig.region to e.g. us-east-1".into(),
            });
        }
        if self.config.subnets.is_empty() {
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: "aws subnets list is empty — Fargate tasks require at least one subnet id".into(),
            });
        }

        let lease_id = LeaseId::new();
        let token_hex = fresh_capability_token_hex();

        tracing::info!(
            provider = &*self.name,
            cluster = %self.config.cluster,
            task_definition = %self.config.task_definition,
            region = %self.config.region,
            "D3: RunTask on ECS Fargate"
        );
        let task = self.run_task(&token_hex).await?;
        let budget = req
            .ttl
            .min(Duration::from_secs(300))
            .min(self.config.max_lease_ttl);
        let task = self.poll_until_running(&task.task_arn, budget).await?;
        tracing::info!(
            provider = &*self.name,
            task_arn = %task.task_arn,
            internal_ip = ?ecs::public_ip(&task),
            "D3: ECS task RUNNING"
        );

        let now = SystemTime::now();
        let ttl = req.ttl.min(self.config.max_lease_ttl);
        let lease = WorkerLease {
            lease_id,
            provider: self.name.as_ref().into(),
            worker_id: format!("ecs:{}:{}", self.config.region, task.task_arn),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(bytes::Bytes::copy_from_slice(
                token_hex.as_bytes(),
            )),
        };
        self.tasks.lock().await.insert(lease.lease_id, task.task_arn);
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        _invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let g = self.tasks.lock().await;
        let arn = g.get(&lease.lease_id).cloned().unwrap_or_default();
        Err(BrokerError::Execute {
            provider: self.name.as_ref().into(),
            reason: format!(
                "ecs task {arn} RUNNING — plug a wasmos-exec-tunnel::Tunnel targeting its ENI (ECS Exec StartSession or a VPC-internal route) to run the build-agent protocol (follow-up slice)"
            ),
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let Some(arn) = self.tasks.lock().await.remove(&lease.lease_id) else {
            return Err(BrokerError::UnknownLease {
                lease: lease.lease_id,
            });
        };
        tracing::info!(
            provider = &*self.name,
            task_arn = %arn,
            lease = %lease.lease_id,
            "D3: StopTask"
        );
        let body = ecs::StopTaskRequest {
            cluster: self.config.cluster.clone(),
            task: arn.clone(),
            reason: "wasmos lease released".into(),
        };
        let bytes = serde_json::to_vec(&body).map_err(|e| BrokerError::Release {
            provider: self.name.as_ref().into(),
            reason: format!("aws StopTask json: {e}"),
        })?;
        let resp = self.signed_post("StopTask", bytes).await.map_err(|e| {
            // signed_post returns WorkerBootFailed; remap to Release
            // for the release path.
            BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("aws StopTask: {e}"),
            }
        })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BrokerError::Release {
                provider: self.name.as_ref().into(),
                reason: format!("aws StopTask {arn}: HTTP {status}: {text}"),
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
        let c = AwsConfig::minimal("my-project", "tok");
        assert_eq!(c.project_or_account, "my-project");
    }

    #[tokio::test]
    async fn can_satisfy_native_only() {
        let p = AwsProvider::new(AwsConfig::minimal("my-project", "tok")).unwrap();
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
    async fn empty_region_refuses_cleanly() {
        let p = AwsProvider::new(AwsConfig::minimal("my-account", "tok")).unwrap();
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

    #[tokio::test]
    async fn empty_subnets_refuses_cleanly() {
        let mut c = AwsConfig::minimal("my-account", "tok");
        c.region = "us-east-1".into();
        // c.subnets left empty.
        let p = AwsProvider::new(c).unwrap();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        assert!(err.to_string().to_lowercase().contains("subnet"));
    }

    #[tokio::test]
    async fn unconfigured_signer_rejects() {
        // D3: without a plugged-in Signer, acquire() hits the
        // UnconfiguredSigner default and surfaces a clear
        // diagnostic rather than silently sending unsigned bytes.
        let mut c = AwsConfig::minimal("my-account", "tok");
        c.region = "us-east-1".into();
        c.subnets = vec!["subnet-aaa".into()];
        let p = AwsProvider::new(c).unwrap();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        let diag = err.to_string().to_lowercase();
        assert!(diag.contains("signer"), "{diag}");
    }

    #[test]
    fn provider_name_is_short() {
        let p = AwsProvider::new(AwsConfig::minimal("p", "t")).unwrap();
        assert_eq!(p.name(), "aws");
    }

    #[test]
    fn ecs_host_includes_region() {
        let mut c = AwsConfig::minimal("acc", "tok");
        c.region = "eu-west-2".into();
        let p = AwsProvider::new(c).unwrap();
        assert_eq!(p.ecs_host(), "ecs.eu-west-2.amazonaws.com");
    }
}
