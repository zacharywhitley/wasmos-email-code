//! S5.2 — Projection / compute composition.
//!
//! Guest-visible projected services can be backed by compute
//! attachments. This module defines how the two compose:
//!
//!   guest → projection → compute attachment → invocation → result → guest
//!
//! Doctrine:
//!   A projection may target either:
//!     (a) an external host service (direct TCP forwarding), or
//!     (b) a compute attachment interface (mediated invocation)
//!   The two cases must be explicit and inspectable.
//!
//! Failure mapping:
//!   Compute failures map deterministically to projection-visible
//!   behavior — never silently or ambiguously.

use std::collections::BTreeMap;
use crate::invoke::*;
use crate::trust_compute::TrustEvaluation;

// ----------------------------------------------------------------
// Projection target
// ----------------------------------------------------------------

/// What backs a projected service.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ProjectionTarget {
    /// Direct TCP forwarding to a host endpoint.
    HostService {
        host_endpoint: String,
    },
    /// Mediated invocation through a compute attachment.
    ComputeAttachment {
        /// Logical name of the compute attachment.
        attachment: String,
        /// Interface contract to invoke.
        interface: String,
        /// Default operation (may be overridden per-request).
        default_operation: String,
    },
}

impl ProjectionTarget {
    pub fn summary(&self) -> String {
        match self {
            Self::HostService { host_endpoint } =>
                format!("host:{}", host_endpoint),
            Self::ComputeAttachment { attachment, interface, default_operation } =>
                format!("compute:{} ({}/{})", attachment, interface, default_operation),
        }
    }

    pub fn is_compute_backed(&self) -> bool {
        matches!(self, Self::ComputeAttachment { .. })
    }
}

// ----------------------------------------------------------------
// Composed projection
// ----------------------------------------------------------------

/// A projection with its resolved target — the full composed path.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ComposedProjection {
    /// Guest-visible address.
    pub guest_addr: String,
    /// Guest-visible port.
    pub guest_port: u16,
    /// Protocol hint.
    pub protocol: String,
    /// What backs this projection.
    pub target: ProjectionTarget,
}

impl ComposedProjection {
    pub fn explain(&self) -> String {
        format!(
            "{}:{} ({}) → {}",
            self.guest_addr, self.guest_port, self.protocol,
            self.target.summary(),
        )
    }
}

// ----------------------------------------------------------------
// Failure mapping
// ----------------------------------------------------------------

/// How a compute invocation failure appears to the guest through projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectionFailure {
    /// Service appears unavailable (TCP RST or connection refused).
    ServiceUnavailable,
    /// Connection established but response timed out.
    Timeout,
    /// Backend returned an error response (HTTP 500, etc.).
    BackendError,
    /// Configuration/contract mismatch — should be caught at bind time.
    ConfigurationError,
    /// Transport channel failure.
    TransportFailure,
    /// Caller not authorized to invoke the endpoint.
    Unauthorized,
    /// Endpoint or component failed trust evaluation.
    Untrusted,
    /// Component integrity check failed (digest or signature mismatch).
    VerificationFailed,
}

impl ProjectionFailure {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ServiceUnavailable => "service-unavailable",
            Self::Timeout => "timeout",
            Self::BackendError => "backend-error",
            Self::ConfigurationError => "configuration-error",
            Self::TransportFailure => "transport-failure",
            Self::Unauthorized => "unauthorized",
            Self::Untrusted => "untrusted",
            Self::VerificationFailed => "verification-failed",
        }
    }
}

/// Map compute invocation status to projection-visible failure.
pub fn map_compute_failure(status: InvocationStatus) -> Option<ProjectionFailure> {
    match status {
        InvocationStatus::Success => None,
        InvocationStatus::Unreachable => Some(ProjectionFailure::ServiceUnavailable),
        InvocationStatus::Timeout => Some(ProjectionFailure::Timeout),
        InvocationStatus::ExecutionError => Some(ProjectionFailure::BackendError),
        InvocationStatus::ContractViolation => Some(ProjectionFailure::ConfigurationError),
        InvocationStatus::TransportError => Some(ProjectionFailure::TransportFailure),
        InvocationStatus::Unauthorized => Some(ProjectionFailure::Unauthorized),
        InvocationStatus::Untrusted => Some(ProjectionFailure::Untrusted),
        InvocationStatus::VerificationFailed => Some(ProjectionFailure::VerificationFailed),
    }
}

// ----------------------------------------------------------------
// Composed invocation record
// ----------------------------------------------------------------

/// Audit artifact linking projection event to compute invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ComposedInvocationRecord {
    /// The projection path.
    pub projection: ComposedProjection,
    /// The compute invocation record.
    pub invocation: ComputeInvocationRecord,
    /// How the failure appeared to the guest (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_failure: Option<ProjectionFailure>,
    /// Correlation ID linking projection and invocation.
    pub correlation_id: String,
    /// Trust evaluation result (if trust was evaluated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<TrustEvaluation>,
}

impl ComposedInvocationRecord {
    /// Build from projection + invocation record.
    pub fn from_parts(
        projection: ComposedProjection,
        invocation: ComputeInvocationRecord,
        correlation_id: &str,
    ) -> Self {
        let guest_failure = map_compute_failure(invocation.status);
        Self {
            projection,
            invocation,
            guest_failure,
            correlation_id: correlation_id.into(),
            trust: None,
        }
    }

    /// Build from projection + invocation + trust evaluation.
    pub fn from_parts_with_trust(
        projection: ComposedProjection,
        invocation: ComputeInvocationRecord,
        correlation_id: &str,
        trust: TrustEvaluation,
    ) -> Self {
        let guest_failure = map_compute_failure(invocation.status);
        Self {
            projection,
            invocation,
            guest_failure,
            correlation_id: correlation_id.into(),
            trust: Some(trust),
        }
    }

    /// Full explain output showing the composed chain.
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push("=== Composed Invocation ===".into());
        lines.push(format!("correlation: {}", self.correlation_id));
        lines.push(format!("projection: {}", self.projection.explain()));
        lines.push(String::new());
        lines.push(self.invocation.explain());
        if let Some(ref trust_eval) = self.trust {
            lines.push(String::new());
            lines.push(trust_eval.explain());
        }
        if let Some(ref failure) = self.guest_failure {
            lines.push(String::new());
            lines.push(format!("guest sees: {}", failure.name()));
        } else {
            lines.push(String::new());
            lines.push("guest sees: success".into());
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Correlation ID generator
// ----------------------------------------------------------------

static CORRELATION_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

pub fn generate_correlation_id() -> String {
    let seq = CORRELATION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seed = format!("corr:{}:{}", seq,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis()).unwrap_or(0));
    format!("cor-{}", &blake3::hash(seed.as_bytes()).to_hex()[..12])
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_host_projection() -> ComposedProjection {
        ComposedProjection {
            guest_addr: "192.168.100.1".into(),
            guest_port: 5432,
            protocol: "postgres".into(),
            target: ProjectionTarget::HostService {
                host_endpoint: "127.0.0.1:5432".into(),
            },
        }
    }

    fn test_compute_projection() -> ComposedProjection {
        ComposedProjection {
            guest_addr: "192.168.100.2".into(),
            guest_port: 8080,
            protocol: "http".into(),
            target: ProjectionTarget::ComputeAttachment {
                attachment: "compute.analytics".into(),
                interface: "wasi:http/handler".into(),
                default_operation: "handle".into(),
            },
        }
    }

    fn test_invocation_record(status: InvocationStatus) -> ComputeInvocationRecord {
        let spec = ComputeInvocationSpec {
            attachment: "compute.analytics".into(),
            interface: "wasi:http/handler".into(),
            operation: "handle".into(),
            input: Vec::new(),
            config: BTreeMap::new(),
            transport: InvocationTransport::DirectEndpoint,
        };
        let outcome = if status == InvocationStatus::Success {
            ComputeInvocationOutcome::success(b"HTTP 200 OK".to_vec(), 15)
        } else {
            ComputeInvocationOutcome::failure(status, "test error", 100)
        };
        ComputeInvocationRecord::from_invocation(
            &spec, "node-a/runtime-1", "sha256:abc", &outcome,
        )
    }

    #[test]
    fn projection_target_summary() {
        let host = ProjectionTarget::HostService { host_endpoint: "127.0.0.1:5432".into() };
        assert!(host.summary().contains("host:"));
        assert!(!host.is_compute_backed());

        let compute = ProjectionTarget::ComputeAttachment {
            attachment: "compute.db".into(),
            interface: "component:sql/query".into(),
            default_operation: "execute".into(),
        };
        assert!(compute.summary().contains("compute:"));
        assert!(compute.is_compute_backed());
    }

    #[test]
    fn failure_mapping_complete() {
        assert_eq!(map_compute_failure(InvocationStatus::Success), None);
        assert_eq!(map_compute_failure(InvocationStatus::Unreachable), Some(ProjectionFailure::ServiceUnavailable));
        assert_eq!(map_compute_failure(InvocationStatus::Timeout), Some(ProjectionFailure::Timeout));
        assert_eq!(map_compute_failure(InvocationStatus::ExecutionError), Some(ProjectionFailure::BackendError));
        assert_eq!(map_compute_failure(InvocationStatus::ContractViolation), Some(ProjectionFailure::ConfigurationError));
        assert_eq!(map_compute_failure(InvocationStatus::TransportError), Some(ProjectionFailure::TransportFailure));
        assert_eq!(map_compute_failure(InvocationStatus::Unauthorized), Some(ProjectionFailure::Unauthorized));
        assert_eq!(map_compute_failure(InvocationStatus::Untrusted), Some(ProjectionFailure::Untrusted));
        assert_eq!(map_compute_failure(InvocationStatus::VerificationFailed), Some(ProjectionFailure::VerificationFailed));
    }

    #[test]
    fn composed_record_success() {
        let proj = test_compute_projection();
        let inv = test_invocation_record(InvocationStatus::Success);
        let record = ComposedInvocationRecord::from_parts(proj, inv, "cor-test-001");
        assert!(record.guest_failure.is_none());
        assert_eq!(record.correlation_id, "cor-test-001");
    }

    #[test]
    fn composed_record_failure_mapped() {
        let proj = test_compute_projection();
        let inv = test_invocation_record(InvocationStatus::Timeout);
        let record = ComposedInvocationRecord::from_parts(proj, inv, "cor-test-002");
        assert_eq!(record.guest_failure, Some(ProjectionFailure::Timeout));
    }

    #[test]
    fn explain_shows_full_chain() {
        let proj = test_compute_projection();
        let inv = test_invocation_record(InvocationStatus::Success);
        let record = ComposedInvocationRecord::from_parts(proj, inv, "cor-test-003");
        let explain = record.explain();
        assert!(explain.contains("Composed Invocation"));
        assert!(explain.contains("192.168.100.2:8080"));
        assert!(explain.contains("compute.analytics"));
        assert!(explain.contains("wasi:http/handler"));
        assert!(explain.contains("handle"));
        assert!(explain.contains("guest sees: success"));
    }

    #[test]
    fn explain_shows_failure_chain() {
        let proj = test_compute_projection();
        let inv = test_invocation_record(InvocationStatus::ExecutionError);
        let record = ComposedInvocationRecord::from_parts(proj, inv, "cor-test-004");
        let explain = record.explain();
        assert!(explain.contains("execution-error"));
        assert!(explain.contains("guest sees: backend-error"));
    }

    #[test]
    fn host_projection_is_not_compute_backed() {
        let proj = test_host_projection();
        assert!(!proj.target.is_compute_backed());
    }

    #[test]
    fn correlation_ids_unique() {
        let id1 = generate_correlation_id();
        let id2 = generate_correlation_id();
        assert_ne!(id1, id2);
        assert!(id1.starts_with("cor-"));
    }

    #[test]
    fn trust_failure_maps_to_distinct_projections() {
        // Each trust failure status maps to a distinct projection failure
        let unauthorized = map_compute_failure(InvocationStatus::Unauthorized);
        let untrusted = map_compute_failure(InvocationStatus::Untrusted);
        let verify_failed = map_compute_failure(InvocationStatus::VerificationFailed);

        assert_eq!(unauthorized, Some(ProjectionFailure::Unauthorized));
        assert_eq!(untrusted, Some(ProjectionFailure::Untrusted));
        assert_eq!(verify_failed, Some(ProjectionFailure::VerificationFailed));

        // All three are distinct from each other
        assert_ne!(unauthorized, untrusted);
        assert_ne!(untrusted, verify_failed);
        assert_ne!(unauthorized, verify_failed);
    }

    #[test]
    fn composed_record_with_trust() {
        use crate::trust_compute::*;

        let proj = test_compute_projection();
        let inv = test_invocation_record(InvocationStatus::Success);
        let trust_eval = TrustEvaluation {
            decision: TrustDecision::Allow,
            policy: TrustPolicy::Strict,
            reason: "fully verified".into(),
            endpoint: Some(EndpointIdentity::verified("node-a", "abcdef123456", "ca-root")),
            component: Some(ComponentIntegrity::fully_verified("sha256:abc", "signer-1", "sig")),
        };
        let record = ComposedInvocationRecord::from_parts_with_trust(
            proj, inv, "cor-trust-001", trust_eval,
        );
        assert!(record.trust.is_some());
        assert!(record.trust.as_ref().unwrap().decision.is_allowed());
        assert!(record.guest_failure.is_none());
    }

    #[test]
    fn explain_includes_trust_provenance() {
        use crate::trust_compute::*;

        let proj = test_compute_projection();
        let inv = test_invocation_record(InvocationStatus::Untrusted);
        let trust_eval = TrustEvaluation {
            decision: TrustDecision::Deny,
            policy: TrustPolicy::Strict,
            reason: "endpoint has no verified identity".into(),
            endpoint: Some(EndpointIdentity::unverified("cluster/primary")),
            component: Some(ComponentIntegrity::unverified("sha256:abc")),
        };
        let record = ComposedInvocationRecord::from_parts_with_trust(
            proj, inv, "cor-trust-002", trust_eval,
        );
        let explain = record.explain();
        assert!(explain.contains("trust: deny"));
        assert!(explain.contains("policy=strict"));
        assert!(explain.contains("no verified identity"));
        assert!(explain.contains("guest sees: untrusted"));
    }
}
