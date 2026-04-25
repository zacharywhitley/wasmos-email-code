//! H1.1 — Host admission: authenticate, verify, check, allocate.
//!
//! The admission pipeline processes a StartRequest into either
//! an admitted StartPlan or a typed denial.
//!
//! Pipeline:
//!   request → validate → authenticate → verify artifacts
//!     → check resource policy → check egress policy
//!     → check trust policy → allocate → admit

use super::request::*;

// ================================================================
// Admission outcome
// ================================================================

/// Result of the admission pipeline.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdmissionOutcome {
    /// Whether the request was admitted.
    pub status: AdmissionStatus,
    /// Machine identity (if resolved).
    pub machine_id: String,
    /// Decisions made during admission.
    pub decisions: Vec<AdmissionDecision>,
    /// Start plan (if admitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<StartPlan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdmissionStatus {
    Admitted,
    Denied,
    Queued,
}

/// A single admission decision.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdmissionDecision {
    pub check: String,
    pub result: DecisionResult,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecisionResult {
    Pass,
    Deny,
    Warn,
}

/// Plan for starting an admitted machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartPlan {
    /// Resolved machine identity.
    pub machine_id: String,
    /// Resolved artifact digests.
    pub artifact_digests: Vec<String>,
    /// Allocated resources.
    pub allocated: AllocatedResources,
    /// Realized attachments.
    pub attachments: Vec<RealizedHostAttachment>,
    /// Execution configuration.
    pub execution: ExecutionConfig,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AllocatedResources {
    pub cpu_cores: u32,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
    pub network_mode: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RealizedHostAttachment {
    pub name: String,
    pub kind: String,
    pub binding: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecutionConfig {
    pub runtime: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

// ================================================================
// Host policy
// ================================================================

/// Host-level policy governing what can be admitted.
#[derive(Debug, Clone)]
pub struct HostPolicy {
    /// Maximum CPU cores per instance.
    pub max_cpu: u32,
    /// Maximum memory per instance (bytes).
    pub max_memory_bytes: u64,
    /// Maximum disk per instance (bytes).
    pub max_disk_bytes: u64,
    /// Allowed egress hosts (empty = none allowed).
    pub allowed_egress: Vec<String>,
    /// Allowed trust levels.
    pub allowed_trust: Vec<String>,
    /// Maximum instance duration in seconds.
    pub max_duration_secs: u64,
    /// Available capacity.
    pub available_cpu: u32,
    pub available_memory_bytes: u64,
}

impl HostPolicy {
    pub fn local_dev() -> Self {
        Self {
            max_cpu: 4,
            max_memory_bytes: 4 * 1024 * 1024 * 1024,
            max_disk_bytes: 50 * 1024 * 1024 * 1024,
            allowed_egress: vec!["*".into()], // all allowed in dev
            allowed_trust: vec!["strict".into(), "standard".into(), "development".into()],
            max_duration_secs: 86400,
            available_cpu: 4,
            available_memory_bytes: 4 * 1024 * 1024 * 1024,
        }
    }

    pub fn production(egress: Vec<String>) -> Self {
        Self {
            max_cpu: 8,
            max_memory_bytes: 16 * 1024 * 1024 * 1024,
            max_disk_bytes: 100 * 1024 * 1024 * 1024,
            allowed_egress: egress,
            allowed_trust: vec!["strict".into()],
            max_duration_secs: 7200,
            available_cpu: 8,
            available_memory_bytes: 16 * 1024 * 1024 * 1024,
        }
    }
}

// ================================================================
// Admission pipeline
// ================================================================

/// Run the full admission pipeline.
pub fn admit(
    request: &StartRequest,
    policy: &HostPolicy,
    machine_resolver: &dyn Fn(&str) -> Option<String>, // image -> machine_id
) -> AdmissionOutcome {
    let mut decisions = Vec::new();
    let mut denied = false;

    // Step 1: Validate request
    let validation = request.validate();
    if !validation.valid {
        for err in &validation.errors {
            decisions.push(AdmissionDecision {
                check: "request_valid".into(),
                result: DecisionResult::Deny,
                detail: err.clone(),
            });
        }
        return AdmissionOutcome {
            status: AdmissionStatus::Denied,
            machine_id: String::new(),
            decisions,
            plan: None,
        };
    }
    decisions.push(AdmissionDecision {
        check: "request_valid".into(),
        result: DecisionResult::Pass,
        detail: "request schema valid".into(),
    });

    // Step 2: Resolve machine
    let machine_id = match machine_resolver(&request.machine.image) {
        Some(id) => {
            decisions.push(AdmissionDecision {
                check: "machine_resolved".into(),
                result: DecisionResult::Pass,
                detail: format!("resolved to {}", id),
            });
            id
        }
        None => {
            decisions.push(AdmissionDecision {
                check: "machine_resolved".into(),
                result: DecisionResult::Deny,
                detail: format!("machine not found: {}", request.machine.image),
            });
            return AdmissionOutcome {
                status: AdmissionStatus::Denied,
                machine_id: String::new(),
                decisions,
                plan: None,
            };
        }
    };

    // Step 3: Check trust policy
    if !policy.allowed_trust.contains(&request.policy.trust) {
        decisions.push(AdmissionDecision {
            check: "trust_policy".into(),
            result: DecisionResult::Deny,
            detail: format!("trust level '{}' not allowed", request.policy.trust),
        });
        denied = true;
    } else {
        decisions.push(AdmissionDecision {
            check: "trust_policy".into(),
            result: DecisionResult::Pass,
            detail: format!("trust level '{}' allowed", request.policy.trust),
        });
    }

    // Step 4: Check resource limits
    let mem_bytes = parse_size(&request.resources.memory).unwrap_or(0);
    if mem_bytes > policy.max_memory_bytes {
        decisions.push(AdmissionDecision {
            check: "memory_limit".into(),
            result: DecisionResult::Deny,
            detail: format!("requested {} > max {}", mem_bytes, policy.max_memory_bytes),
        });
        denied = true;
    } else {
        decisions.push(AdmissionDecision {
            check: "memory_limit".into(),
            result: DecisionResult::Pass,
            detail: format!("memory {} within limit", request.resources.memory),
        });
    }

    let cpu: u32 = request.resources.cpu.parse().unwrap_or(0);
    if cpu > policy.max_cpu {
        decisions.push(AdmissionDecision {
            check: "cpu_limit".into(),
            result: DecisionResult::Deny,
            detail: format!("requested {} > max {}", cpu, policy.max_cpu),
        });
        denied = true;
    } else {
        decisions.push(AdmissionDecision {
            check: "cpu_limit".into(),
            result: DecisionResult::Pass,
            detail: format!("cpu {} within limit", cpu),
        });
    }

    // Step 5: Check egress policy
    for host in &request.policy.egress {
        if !policy.allowed_egress.contains(&"*".to_string())
            && !policy.allowed_egress.contains(host)
        {
            decisions.push(AdmissionDecision {
                check: "egress_policy".into(),
                result: DecisionResult::Deny,
                detail: format!("egress to '{}' not allowed", host),
            });
            denied = true;
        }
    }
    if !request.policy.egress.is_empty()
        && (policy.allowed_egress.contains(&"*".to_string())
            || request.policy.egress.iter().all(|h| policy.allowed_egress.contains(h)))
    {
        decisions.push(AdmissionDecision {
            check: "egress_policy".into(),
            result: DecisionResult::Pass,
            detail: "egress hosts allowed".into(),
        });
    }

    // Step 6: Check duration
    let duration_secs = parse_duration(&request.policy.duration).unwrap_or(0);
    if duration_secs > policy.max_duration_secs {
        decisions.push(AdmissionDecision {
            check: "duration_limit".into(),
            result: DecisionResult::Deny,
            detail: format!("requested {}s > max {}s", duration_secs, policy.max_duration_secs),
        });
        denied = true;
    } else {
        decisions.push(AdmissionDecision {
            check: "duration_limit".into(),
            result: DecisionResult::Pass,
            detail: format!("duration {}s within limit", duration_secs),
        });
    }

    // Step 7: Check capacity
    if !denied {
        if cpu > policy.available_cpu || mem_bytes > policy.available_memory_bytes {
            return AdmissionOutcome {
                status: AdmissionStatus::Queued,
                machine_id: machine_id.clone(),
                decisions,
                plan: None,
            };
        }
    }

    if denied {
        return AdmissionOutcome {
            status: AdmissionStatus::Denied,
            machine_id,
            decisions,
            plan: None,
        };
    }

    // Step 8: Build start plan
    let disk_bytes = parse_size(&request.resources.disk).unwrap_or(0);
    let plan = StartPlan {
        machine_id: machine_id.clone(),
        artifact_digests: Vec::new(), // filled by materialization phase
        allocated: AllocatedResources {
            cpu_cores: cpu,
            memory_bytes: mem_bytes,
            disk_bytes,
            network_mode: request.resources.network.clone(),
        },
        attachments: Vec::new(), // filled by attachment realization
        execution: ExecutionConfig {
            runtime: "wasmtime".into(),
            args: vec!["run".into()],
            env: vec![
                ("WASMMACHINE_ID".into(), machine_id.clone()),
            ],
        },
    };

    AdmissionOutcome {
        status: AdmissionStatus::Admitted,
        machine_id,
        decisions,
        plan: Some(plan),
    }
}

fn parse_duration(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(h) = s.strip_suffix('h') {
        h.parse::<u64>().ok().map(|v| v * 3600)
    } else if let Some(m) = s.strip_suffix('m') {
        m.parse::<u64>().ok().map(|v| v * 60)
    } else if let Some(sec) = s.strip_suffix('s') {
        sec.parse::<u64>().ok()
    } else {
        s.parse::<u64>().ok()
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_ok(image: &str) -> Option<String> {
        Some(format!("blake3:resolved_{}", image.replace('/', "_")))
    }

    fn resolve_fail(_image: &str) -> Option<String> {
        None
    }

    // ---- Admission ----

    #[test]
    fn minimal_request_admitted() {
        let req = minimal_request("wasmmachine://machines/hello");
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_ok);

        assert_eq!(outcome.status, AdmissionStatus::Admitted);
        assert!(!outcome.machine_id.is_empty());
        assert!(outcome.plan.is_some());
    }

    #[test]
    fn developer_request_admitted() {
        let req = developer_request(
            "wasmmachine://machines/claude-code",
            vec!["api.anthropic.com".into()],
        );
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_ok);

        assert_eq!(outcome.status, AdmissionStatus::Admitted);
    }

    #[test]
    fn unresolvable_machine_denied() {
        let req = minimal_request("wasmmachine://machines/ghost");
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_fail);

        assert_eq!(outcome.status, AdmissionStatus::Denied);
        assert!(outcome.decisions.iter().any(|d|
            d.check == "machine_resolved" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn invalid_request_denied() {
        let req = StartRequest {
            machine: MachineRef {
                image: String::new(),
                snapshot: None,
                target: "x86-linux".into(),
            },
            resources: ResourceRequest {
                cpu: "1".into(),
                memory: "128MiB".into(),
                disk: "1GiB".into(),
                network: "none".into(),
            },
            attachments: AttachmentRequest::default(),
            policy: PolicyRequest {
                trust: "strict".into(),
                duration: "1h".into(),
                egress: Vec::new(),
                snapshot_on_exit: false,
            },
        };
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_ok);

        assert_eq!(outcome.status, AdmissionStatus::Denied);
    }

    // ---- Resource checks ----

    #[test]
    fn excessive_memory_denied() {
        let mut req = minimal_request("test");
        req.resources.memory = "100GiB".into();
        let policy = HostPolicy::local_dev(); // max 4GiB

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Denied);
        assert!(outcome.decisions.iter().any(|d|
            d.check == "memory_limit" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn excessive_cpu_denied() {
        let mut req = minimal_request("test");
        req.resources.cpu = "16".into();
        let policy = HostPolicy::local_dev(); // max 4

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Denied);
    }

    // ---- Trust policy ----

    #[test]
    fn wrong_trust_level_denied() {
        let mut req = minimal_request("test");
        req.policy.trust = "development".into();
        let policy = HostPolicy::production(vec![]); // only strict

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Denied);
        assert!(outcome.decisions.iter().any(|d|
            d.check == "trust_policy" && d.result == DecisionResult::Deny));
    }

    // ---- Egress policy ----

    #[test]
    fn disallowed_egress_denied() {
        let req = developer_request("test", vec!["evil.com".into()]);
        let policy = HostPolicy::production(vec!["api.anthropic.com".into()]);

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Denied);
        assert!(outcome.decisions.iter().any(|d|
            d.check == "egress_policy" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn allowed_egress_admitted() {
        let req = developer_request("test", vec!["api.anthropic.com".into()]);
        let policy = HostPolicy::production(vec!["api.anthropic.com".into()]);

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Admitted);
    }

    // ---- Duration ----

    #[test]
    fn excessive_duration_denied() {
        let mut req = minimal_request("test");
        req.policy.duration = "100h".into();
        let policy = HostPolicy::local_dev(); // max 24h

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Denied);
    }

    // ---- Capacity ----

    #[test]
    fn insufficient_capacity_queued() {
        let req = minimal_request("test");
        let mut policy = HostPolicy::local_dev();
        policy.available_cpu = 0; // no capacity

        let outcome = admit(&req, &policy, &resolve_ok);
        assert_eq!(outcome.status, AdmissionStatus::Queued);
    }

    // ---- Plan contents ----

    #[test]
    fn admitted_plan_has_machine_id() {
        let req = minimal_request("wasmmachine://machines/hello");
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_ok);

        let plan = outcome.plan.unwrap();
        assert_eq!(plan.machine_id, outcome.machine_id);
        assert_eq!(plan.execution.runtime, "wasmtime");
    }

    #[test]
    fn admitted_plan_has_allocated_resources() {
        let req = developer_request("test", vec![]);
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_ok);

        let plan = outcome.plan.unwrap();
        assert_eq!(plan.allocated.cpu_cores, 2);
        assert_eq!(plan.allocated.memory_bytes, 2 * 1024 * 1024 * 1024);
    }

    // ---- Duration parsing ----

    #[test]
    fn parse_durations() {
        assert_eq!(parse_duration("2h"), Some(7200));
        assert_eq!(parse_duration("30m"), Some(1800));
        assert_eq!(parse_duration("60s"), Some(60));
        assert_eq!(parse_duration("3600"), Some(3600));
    }

    // ---- JSON roundtrip ----

    #[test]
    fn outcome_json_roundtrip() {
        let req = minimal_request("test");
        let policy = HostPolicy::local_dev();
        let outcome = admit(&req, &policy, &resolve_ok);

        let json = serde_json::to_string_pretty(&outcome).unwrap();
        let parsed: AdmissionOutcome = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.status, AdmissionStatus::Admitted);
        assert!(parsed.plan.is_some());
    }

    // ---- Deterministic ----

    #[test]
    fn admission_deterministic() {
        let req = minimal_request("test");
        let policy = HostPolicy::local_dev();

        let o1 = admit(&req, &policy, &resolve_ok);
        let o2 = admit(&req, &policy, &resolve_ok);

        let j1 = serde_json::to_string(&o1).unwrap();
        let j2 = serde_json::to_string(&o2).unwrap();
        assert_eq!(j1, j2);
    }
}
