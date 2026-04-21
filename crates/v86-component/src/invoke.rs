//! S5.1 — Compute invocation, contract surface, and audited execution.
//!
//! A compute attachment becomes useful only when WasmMachine can invoke
//! a defined capability on it through an explicit interface contract.
//!
//! Invocation must be:
//!   - explicit (no ambient invocation)
//!   - contract-bound (interface + operation)
//!   - inspectable (explain output)
//!   - failure-classified (not collapsed into generic "error")
//!   - independent from process illusion
//!
//! Doctrine: restore replays the realization plan, not remote execution
//! state. Invocation is stateless request/response, not process management.

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Invocation status
// ----------------------------------------------------------------

/// Classified invocation outcome — failures are never collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InvocationStatus {
    /// Invocation succeeded and produced a result.
    Success,
    /// Endpoint could not be contacted.
    Unreachable,
    /// Endpoint contacted but invocation exceeded allowed time.
    Timeout,
    /// Component ran and returned an execution failure.
    ExecutionError,
    /// Interface/operation/payload mismatch.
    ContractViolation,
    /// Channel failure during request/response exchange.
    TransportError,
    /// Caller is not authorized to invoke this endpoint.
    Unauthorized,
    /// Endpoint or component failed trust evaluation.
    Untrusted,
    /// Component integrity verification failed (digest/signature mismatch).
    VerificationFailed,
}

impl InvocationStatus {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::ExecutionError => "execution-error",
            Self::ContractViolation => "contract-violation",
            Self::TransportError => "transport-error",
            Self::Unauthorized => "unauthorized",
            Self::Untrusted => "untrusted",
            Self::VerificationFailed => "verification-failed",
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success)
    }

    /// Which layer owns this failure class.
    pub fn failure_layer(&self) -> &'static str {
        match self {
            Self::Success => "none",
            Self::Unreachable => "transport",
            Self::Timeout => "transport",
            Self::ExecutionError => "execution",
            Self::ContractViolation => "contract",
            Self::TransportError => "transport",
            Self::Unauthorized => "trust",
            Self::Untrusted => "trust",
            Self::VerificationFailed => "trust",
        }
    }
}

// ----------------------------------------------------------------
// Invocation lifecycle
// ----------------------------------------------------------------

/// Lifecycle state of a single invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InvocationState {
    Created,
    Dispatched,
    Running,
    Completed,
    Failed,
    TimedOut,
}

// ----------------------------------------------------------------
// Transport
// ----------------------------------------------------------------

/// How the invocation reaches the compute endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InvocationTransport {
    /// WasmMachine talks to the endpoint through a runtime-specific path.
    DirectEndpoint,
    /// Invocation routed through the projection machinery.
    ProjectedChannel,
}

// ----------------------------------------------------------------
// Invocation spec
// ----------------------------------------------------------------

/// What to invoke — the request side of a compute invocation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputeInvocationSpec {
    /// Logical name of the compute attachment.
    pub attachment: String,
    /// Interface contract (e.g., "wasi:http/handler").
    pub interface: String,
    /// Operation / entrypoint within the contract.
    pub operation: String,
    /// Opaque input payload.
    #[serde(default)]
    pub input: Vec<u8>,
    /// Effective configuration for this invocation.
    #[serde(default)]
    pub config: BTreeMap<String, String>,
    /// Transport to use.
    pub transport: InvocationTransport,
}

impl ComputeInvocationSpec {
    /// Validate the spec before dispatch.
    pub fn validate(&self) -> Result<(), InvocationValidationError> {
        if self.attachment.is_empty() {
            return Err(InvocationValidationError::MissingAttachment);
        }
        if self.interface.is_empty() {
            return Err(InvocationValidationError::MissingInterface);
        }
        if self.operation.is_empty() {
            return Err(InvocationValidationError::MissingOperation);
        }
        Ok(())
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Pre-dispatch validation errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvocationValidationError {
    MissingAttachment,
    MissingInterface,
    MissingOperation,
}

impl std::fmt::Display for InvocationValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingAttachment => write!(f, "compute attachment name is required"),
            Self::MissingInterface => write!(f, "interface contract is required for invocation"),
            Self::MissingOperation => write!(f, "operation/entrypoint is required for invocation"),
        }
    }
}

// ----------------------------------------------------------------
// Invocation outcome
// ----------------------------------------------------------------

/// The result of a compute invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ComputeInvocationOutcome {
    /// Classified status.
    pub status: InvocationStatus,
    /// Output payload (if success).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Vec<u8>>,
    /// Structured error detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

impl ComputeInvocationOutcome {
    pub fn success(output: Vec<u8>, duration_ms: u64) -> Self {
        Self { status: InvocationStatus::Success, output: Some(output), error: None, duration_ms }
    }

    pub fn failure(status: InvocationStatus, error: &str, duration_ms: u64) -> Self {
        Self { status, output: None, error: Some(error.into()), duration_ms }
    }
}

// ----------------------------------------------------------------
// Invocation record (audit artifact)
// ----------------------------------------------------------------

/// Serializable audit record for a completed invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ComputeInvocationRecord {
    /// Attachment logical name.
    pub attachment: String,
    /// Resolved endpoint.
    pub endpoint: String,
    /// Resolved component.
    pub component: String,
    /// Interface contract.
    pub interface: String,
    /// Operation invoked.
    pub operation: String,
    /// Transport used.
    pub transport: InvocationTransport,
    /// Effective config.
    pub config: BTreeMap<String, String>,
    /// Outcome status.
    pub status: InvocationStatus,
    /// Error detail (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Timestamp.
    pub timestamp: String,
}

impl ComputeInvocationRecord {
    /// Build from spec + resolved binding + outcome.
    pub fn from_invocation(
        spec: &ComputeInvocationSpec,
        endpoint: &str,
        component: &str,
        outcome: &ComputeInvocationOutcome,
    ) -> Self {
        Self {
            attachment: spec.attachment.clone(),
            endpoint: endpoint.into(),
            component: component.into(),
            interface: spec.interface.clone(),
            operation: spec.operation.clone(),
            transport: spec.transport,
            config: spec.config.clone(),
            status: outcome.status,
            error: outcome.error.clone(),
            duration_ms: outcome.duration_ms,
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| format!("{}ms", d.as_millis()))
                .unwrap_or_default(),
        }
    }

    /// Human-readable explain output.
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("invocation: {} → {}", self.attachment, self.endpoint));
        lines.push(format!("  component:  {}", self.component));
        lines.push(format!("  interface:  {}", self.interface));
        lines.push(format!("  operation:  {}", self.operation));
        lines.push(format!("  transport:  {:?}", self.transport));
        lines.push(format!("  status:     {} ({})", self.status.name(), self.status.failure_layer()));
        lines.push(format!("  duration:   {}ms", self.duration_ms));
        if let Some(ref e) = self.error {
            lines.push(format!("  error:      {}", e));
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_spec(attachment: &str, interface: &str, operation: &str) -> ComputeInvocationSpec {
        ComputeInvocationSpec {
            attachment: attachment.into(),
            interface: interface.into(),
            operation: operation.into(),
            input: Vec::new(),
            config: BTreeMap::new(),
            transport: InvocationTransport::DirectEndpoint,
        }
    }

    #[test]
    fn valid_spec_passes_validation() {
        let spec = test_spec("compute.analytics", "wasi:http/handler", "handle");
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn missing_attachment_rejected() {
        let spec = test_spec("", "wasi:http/handler", "handle");
        assert_eq!(spec.validate().unwrap_err(), InvocationValidationError::MissingAttachment);
    }

    #[test]
    fn missing_interface_rejected() {
        let spec = test_spec("compute.db", "", "query");
        assert_eq!(spec.validate().unwrap_err(), InvocationValidationError::MissingInterface);
    }

    #[test]
    fn missing_operation_rejected() {
        let spec = test_spec("compute.db", "component:sql/query", "");
        assert_eq!(spec.validate().unwrap_err(), InvocationValidationError::MissingOperation);
    }

    #[test]
    fn success_outcome() {
        let outcome = ComputeInvocationOutcome::success(b"result".to_vec(), 42);
        assert!(outcome.status.is_success());
        assert_eq!(outcome.output.as_deref(), Some(b"result".as_ref()));
        assert_eq!(outcome.duration_ms, 42);
    }

    #[test]
    fn failure_outcomes_classified() {
        let unreachable = ComputeInvocationOutcome::failure(
            InvocationStatus::Unreachable, "connection refused", 100,
        );
        assert_eq!(unreachable.status.failure_layer(), "transport");

        let timeout = ComputeInvocationOutcome::failure(
            InvocationStatus::Timeout, "30s exceeded", 30000,
        );
        assert_eq!(timeout.status.failure_layer(), "transport");

        let exec_err = ComputeInvocationOutcome::failure(
            InvocationStatus::ExecutionError, "component panicked", 5,
        );
        assert_eq!(exec_err.status.failure_layer(), "execution");

        let contract = ComputeInvocationOutcome::failure(
            InvocationStatus::ContractViolation, "unknown operation 'foo'", 0,
        );
        assert_eq!(contract.status.failure_layer(), "contract");

        let unauthorized = ComputeInvocationOutcome::failure(
            InvocationStatus::Unauthorized, "caller not authorized", 0,
        );
        assert_eq!(unauthorized.status.failure_layer(), "trust");

        let untrusted = ComputeInvocationOutcome::failure(
            InvocationStatus::Untrusted, "endpoint untrusted", 0,
        );
        assert_eq!(untrusted.status.failure_layer(), "trust");

        let verify_failed = ComputeInvocationOutcome::failure(
            InvocationStatus::VerificationFailed, "digest mismatch", 0,
        );
        assert_eq!(verify_failed.status.failure_layer(), "trust");
    }

    #[test]
    fn audit_record_from_invocation() {
        let spec = test_spec("compute.analytics", "wasi:http/handler", "handle");
        let outcome = ComputeInvocationOutcome::success(b"ok".to_vec(), 15);
        let record = ComputeInvocationRecord::from_invocation(
            &spec, "node-a/runtime-1", "sha256:abc", &outcome,
        );
        assert_eq!(record.status, InvocationStatus::Success);
        assert_eq!(record.operation, "handle");
        assert_eq!(record.endpoint, "node-a/runtime-1");
        assert!(!record.timestamp.is_empty());
    }

    #[test]
    fn explain_output_readable() {
        let spec = test_spec("compute.db", "component:sql/query", "execute");
        let outcome = ComputeInvocationOutcome::failure(
            InvocationStatus::Timeout, "query exceeded 30s", 30000,
        );
        let record = ComputeInvocationRecord::from_invocation(
            &spec, "cluster/primary", "sha256:xyz", &outcome,
        );
        let explain = record.explain();
        assert!(explain.contains("compute.db"));
        assert!(explain.contains("component:sql/query"));
        assert!(explain.contains("execute"));
        assert!(explain.contains("timeout"));
        assert!(explain.contains("30000ms"));
        assert!(explain.contains("query exceeded 30s"));
    }
}
