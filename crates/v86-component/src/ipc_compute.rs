//! I1.2 — Compute-backed IPC: local channel backed by compute invocation.
//!
//! Connects the IPC arc (I1) to the compute arc (S5):
//!   - Guest opens a local IPC endpoint
//!   - Request bytes enter the IPC surface
//!   - The IPC provider translates to a compute invocation
//!   - The compute component processes and returns a response
//!   - Response bytes return through the IPC session
//!
//! Interface contract: "wasmmachine:ipc/handler"
//!   Operation: "handle"
//!   Input: raw request bytes
//!   Output: raw response bytes
//!
//! Doctrine:
//!   - IPC is the local-channel surface; compute is the execution substrate
//!   - Compute failures map explicitly to IPC-visible errors
//!   - Trust policy governs which components can back IPC endpoints
//!   - The guest sees a local channel, not a compute invocation

use std::collections::BTreeMap;
use crate::invoke::*;
use crate::ipc::*;
use crate::ipc_realize::*;

// ----------------------------------------------------------------
// Interface contract
// ----------------------------------------------------------------

/// The interface a wasm component must expose to back an IPC endpoint.
pub const IPC_HANDLER_INTERFACE: &str = "wasmmachine:ipc/handler";

/// The default operation name.
pub const IPC_HANDLE_OPERATION: &str = "handle";

// ----------------------------------------------------------------
// Compute IPC provider
// ----------------------------------------------------------------

/// A compute-backed IPC provider that translates IPC requests
/// into compute invocations.
///
/// In production, this dispatches to an actual wasm runtime.
/// For testing, it operates with an in-memory handler function.
#[derive(Debug, Clone)]
pub struct ComputeIpcProvider {
    /// Compute attachment name.
    pub attachment: String,
    /// Endpoint identifier.
    pub endpoint: String,
    /// Component identity.
    pub component: String,
    /// Handler: maps request bytes to response bytes.
    /// In production this would be a compute invocation dispatch.
    #[allow(clippy::type_complexity)]
    handler: Option<fn(&[u8]) -> Result<Vec<u8>, String>>,
}

impl ComputeIpcProvider {
    pub fn new(attachment: &str, endpoint: &str, component: &str) -> Self {
        Self {
            attachment: attachment.into(),
            endpoint: endpoint.into(),
            component: component.into(),
            handler: None,
        }
    }

    /// Set a handler function for testing.
    pub fn with_handler(mut self, handler: fn(&[u8]) -> Result<Vec<u8>, String>) -> Self {
        self.handler = Some(handler);
        self
    }

    /// Build the invocation spec for a request.
    pub fn build_invocation(&self, request: &[u8]) -> ComputeInvocationSpec {
        ComputeInvocationSpec {
            attachment: self.attachment.clone(),
            interface: IPC_HANDLER_INTERFACE.into(),
            operation: IPC_HANDLE_OPERATION.into(),
            input: request.to_vec(),
            config: BTreeMap::new(),
            transport: InvocationTransport::DirectEndpoint,
        }
    }

    /// Invoke the compute provider with a request.
    pub fn invoke(&self, request: &[u8]) -> ComputeInvocationOutcome {
        let t0 = std::time::Instant::now();

        if let Some(handler) = self.handler {
            match handler(request) {
                Ok(response) => {
                    let duration = t0.elapsed().as_millis() as u64;
                    ComputeInvocationOutcome::success(response, duration)
                }
                Err(msg) => {
                    let duration = t0.elapsed().as_millis() as u64;
                    ComputeInvocationOutcome::failure(
                        InvocationStatus::ExecutionError, &msg, duration,
                    )
                }
            }
        } else {
            ComputeInvocationOutcome::failure(
                InvocationStatus::Unreachable,
                "no handler configured",
                0,
            )
        }
    }
}

// ----------------------------------------------------------------
// IPC error from compute failure
// ----------------------------------------------------------------

/// Map a compute invocation outcome to an IPC-visible error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcComputeError {
    /// Compute endpoint unreachable.
    Unreachable,
    /// Invocation timed out.
    Timeout,
    /// Component execution error.
    ExecutionError(String),
    /// Interface/contract violation.
    ContractError(String),
    /// Trust failure (unauthorized, untrusted, verification failed).
    TrustDenied(String),
    /// Transport failure.
    TransportError,
}

impl IpcComputeError {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::ExecutionError(_) => "execution-error",
            Self::ContractError(_) => "contract-error",
            Self::TrustDenied(_) => "trust-denied",
            Self::TransportError => "transport-error",
        }
    }
}

impl std::fmt::Display for IpcComputeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable => write!(f, "compute endpoint unreachable"),
            Self::Timeout => write!(f, "compute invocation timed out"),
            Self::ExecutionError(d) => write!(f, "compute execution error: {}", d),
            Self::ContractError(d) => write!(f, "compute contract error: {}", d),
            Self::TrustDenied(d) => write!(f, "compute trust denied: {}", d),
            Self::TransportError => write!(f, "compute transport error"),
        }
    }
}

/// Map invocation status to IPC compute error.
pub fn map_invocation_to_ipc_error(
    status: InvocationStatus,
    detail: Option<&str>,
) -> Option<IpcComputeError> {
    match status {
        InvocationStatus::Success => None,
        InvocationStatus::Unreachable => Some(IpcComputeError::Unreachable),
        InvocationStatus::Timeout => Some(IpcComputeError::Timeout),
        InvocationStatus::ExecutionError => Some(IpcComputeError::ExecutionError(
            detail.unwrap_or("execution error").into(),
        )),
        InvocationStatus::ContractViolation => Some(IpcComputeError::ContractError(
            detail.unwrap_or("contract violation").into(),
        )),
        InvocationStatus::TransportError => Some(IpcComputeError::TransportError),
        InvocationStatus::Unauthorized => Some(IpcComputeError::TrustDenied(
            "unauthorized".into(),
        )),
        InvocationStatus::Untrusted => Some(IpcComputeError::TrustDenied(
            "untrusted endpoint".into(),
        )),
        InvocationStatus::VerificationFailed => Some(IpcComputeError::TrustDenied(
            "verification failed".into(),
        )),
    }
}

// ----------------------------------------------------------------
// Compute-backed exchange
// ----------------------------------------------------------------

/// Perform a request/response exchange via compute invocation.
///
/// This is the bridge between IPC session semantics and compute
/// invocation semantics.
pub fn compute_ipc_exchange(
    provider: &ComputeIpcProvider,
    request: &[u8],
) -> Result<Vec<u8>, IpcComputeError> {
    let outcome = provider.invoke(request);

    if let Some(err) = map_invocation_to_ipc_error(
        outcome.status,
        outcome.error.as_deref(),
    ) {
        return Err(err);
    }

    outcome.output.ok_or(IpcComputeError::ExecutionError(
        "success but no output".into(),
    ))
}

/// Perform an exchange on a session using a compute provider.
pub fn session_compute_exchange(
    session: &mut IpcSession,
    provider: &ComputeIpcProvider,
    request: &[u8],
) -> Result<Vec<u8>, IpcComputeError> {
    if session.state != SessionState::Connected {
        return Err(IpcComputeError::ExecutionError(
            format!("session {} not connected", session.session_id),
        ));
    }

    session.messages_sent += 1;
    session.bytes_sent += request.len() as u64;

    match compute_ipc_exchange(provider, request) {
        Ok(response) => {
            session.messages_received += 1;
            session.bytes_received += response.len() as u64;
            Ok(response)
        }
        Err(e) => {
            session.state = SessionState::Error;
            session.error = Some(e.to_string());
            Err(e)
        }
    }
}

// ----------------------------------------------------------------
// Invocation record for audit
// ----------------------------------------------------------------

/// Audit record linking an IPC exchange to its compute invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IpcInvocationRecord {
    /// IPC session ID.
    pub session_id: String,
    /// IPC endpoint.
    pub endpoint: String,
    /// Compute attachment name.
    pub attachment: String,
    /// Compute component identity.
    pub component: String,
    /// Invocation status.
    pub status: InvocationStatus,
    /// Request size (bytes).
    pub request_bytes: usize,
    /// Response size (bytes).
    pub response_bytes: usize,
    /// Duration (ms).
    pub duration_ms: u64,
    /// Error detail if failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcInvocationRecord {
    pub fn from_exchange(
        session: &IpcSession,
        provider: &ComputeIpcProvider,
        outcome: &ComputeInvocationOutcome,
        request_len: usize,
    ) -> Self {
        Self {
            session_id: session.session_id.clone(),
            endpoint: session.endpoint.clone(),
            attachment: provider.attachment.clone(),
            component: provider.component.clone(),
            status: outcome.status,
            request_bytes: request_len,
            response_bytes: outcome.output.as_ref().map(|o| o.len()).unwrap_or(0),
            duration_ms: outcome.duration_ms,
            error: outcome.error.clone(),
        }
    }

    pub fn explain(&self) -> String {
        format!(
            "ipc-invoke: {} → {} ({}) req={}B resp={}B {}ms [{}]",
            self.session_id, self.attachment, self.component,
            self.request_bytes, self.response_bytes, self.duration_ms,
            self.status.name(),
        )
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::*;
    use crate::ipc_realize::*;

    fn echo_handler(request: &[u8]) -> Result<Vec<u8>, String> {
        Ok(request.to_vec())
    }

    fn uppercase_handler(request: &[u8]) -> Result<Vec<u8>, String> {
        let s = std::str::from_utf8(request).map_err(|e| e.to_string())?;
        Ok(s.to_uppercase().into_bytes())
    }

    fn failing_handler(_request: &[u8]) -> Result<Vec<u8>, String> {
        Err("component panicked".into())
    }

    fn test_provider() -> ComputeIpcProvider {
        ComputeIpcProvider::new(
            "compute.service",
            "node-a/runtime-1",
            "sha256:ipc-component",
        ).with_handler(echo_handler)
    }

    // -- Invocation spec --

    #[test]
    fn builds_valid_invocation_spec() {
        let provider = test_provider();
        let spec = provider.build_invocation(b"hello");

        assert_eq!(spec.attachment, "compute.service");
        assert_eq!(spec.interface, IPC_HANDLER_INTERFACE);
        assert_eq!(spec.operation, IPC_HANDLE_OPERATION);
        assert_eq!(spec.input, b"hello");
        assert!(spec.validate().is_ok());
    }

    // -- Direct invocation --

    #[test]
    fn invoke_echo_succeeds() {
        let provider = test_provider();
        let outcome = provider.invoke(b"test data");

        assert!(outcome.status.is_success());
        assert_eq!(outcome.output.as_deref(), Some(b"test data".as_ref()));
    }

    #[test]
    fn invoke_uppercase_handler() {
        let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x")
            .with_handler(uppercase_handler);
        let outcome = provider.invoke(b"hello");

        assert!(outcome.status.is_success());
        assert_eq!(outcome.output.as_deref(), Some(b"HELLO".as_ref()));
    }

    #[test]
    fn invoke_failing_handler() {
        let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x")
            .with_handler(failing_handler);
        let outcome = provider.invoke(b"anything");

        assert_eq!(outcome.status, InvocationStatus::ExecutionError);
        assert!(outcome.error.as_deref().unwrap().contains("panicked"));
    }

    #[test]
    fn invoke_no_handler_unreachable() {
        let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x");
        let outcome = provider.invoke(b"anything");

        assert_eq!(outcome.status, InvocationStatus::Unreachable);
    }

    // -- Error mapping --

    #[test]
    fn error_mapping_complete() {
        assert!(map_invocation_to_ipc_error(InvocationStatus::Success, None).is_none());
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::Unreachable, None).unwrap().name(),
            "unreachable",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::Timeout, None).unwrap().name(),
            "timeout",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::ExecutionError, Some("oops")).unwrap().name(),
            "execution-error",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::ContractViolation, None).unwrap().name(),
            "contract-error",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::TransportError, None).unwrap().name(),
            "transport-error",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::Unauthorized, None).unwrap().name(),
            "trust-denied",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::Untrusted, None).unwrap().name(),
            "trust-denied",
        );
        assert_eq!(
            map_invocation_to_ipc_error(InvocationStatus::VerificationFailed, None).unwrap().name(),
            "trust-denied",
        );
    }

    // -- Compute IPC exchange --

    #[test]
    fn compute_exchange_success() {
        let provider = test_provider();
        let response = compute_ipc_exchange(&provider, b"ping").unwrap();
        assert_eq!(response, b"ping"); // echo
    }

    #[test]
    fn compute_exchange_failure() {
        let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x")
            .with_handler(failing_handler);
        let result = compute_ipc_exchange(&provider, b"anything");
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().name(), "execution-error");
    }

    // -- Session compute exchange --

    #[test]
    fn session_compute_round_trip() {
        let provider = test_provider();
        let manifest = compute_bridge("svc", "/run/svc.sock", "compute.service");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");

        let response = session_compute_exchange(&mut session, &provider, b"hello compute").unwrap();
        assert_eq!(response, b"hello compute");
        assert_eq!(session.messages_sent, 1);
        assert_eq!(session.messages_received, 1);
        assert_eq!(session.bytes_sent, 13);
        assert_eq!(session.bytes_received, 13);
    }

    #[test]
    fn session_compute_failure_sets_error_state() {
        let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x")
            .with_handler(failing_handler);
        let manifest = compute_bridge("svc", "/run/svc.sock", "svc");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");

        let result = session_compute_exchange(&mut session, &provider, b"request");
        assert!(result.is_err());
        assert_eq!(session.state, SessionState::Error);
        assert!(session.error.is_some());
    }

    #[test]
    fn session_compute_closed_session_fails() {
        let provider = test_provider();
        let manifest = compute_bridge("svc", "/run/svc.sock", "compute.service");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");
        close_session(&mut session, &mut endpoint);

        let result = session_compute_exchange(&mut session, &provider, b"late request");
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().name(), "execution-error");
    }

    // -- Audit record --

    #[test]
    fn invocation_record_from_success() {
        let provider = test_provider();
        let outcome = provider.invoke(b"data");
        let session = IpcSession::new("sess-001", "/run/svc.sock");

        let record = IpcInvocationRecord::from_exchange(&session, &provider, &outcome, 4);
        assert_eq!(record.attachment, "compute.service");
        assert_eq!(record.status, InvocationStatus::Success);
        assert_eq!(record.request_bytes, 4);
        assert!(record.response_bytes > 0);
    }

    #[test]
    fn invocation_record_from_failure() {
        let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x")
            .with_handler(failing_handler);
        let outcome = provider.invoke(b"bad");
        let session = IpcSession::new("sess-002", "/run/svc.sock");

        let record = IpcInvocationRecord::from_exchange(&session, &provider, &outcome, 3);
        assert_eq!(record.status, InvocationStatus::ExecutionError);
        assert!(record.error.is_some());
    }

    #[test]
    fn invocation_record_explain_readable() {
        let provider = test_provider();
        let outcome = provider.invoke(b"test");
        let session = IpcSession::new("sess-001", "/run/svc.sock");

        let record = IpcInvocationRecord::from_exchange(&session, &provider, &outcome, 4);
        let explain = record.explain();
        assert!(explain.contains("sess-001"));
        assert!(explain.contains("compute.service"));
        assert!(explain.contains("sha256:ipc-component"));
        assert!(explain.contains("success"));
    }

    // -- Restore with compute --

    #[test]
    fn restore_compute_backed_endpoint() {
        let manifest = compute_bridge("svc", "/run/svc.sock", "compute.service");
        let endpoint = restore_ipc(&manifest).unwrap();

        assert!(endpoint.active);
        assert_eq!(endpoint.target, IpcTarget::ComputeBacked);
        assert_eq!(endpoint.session_count, 0);
    }

    // -- Guest exposure with compute --

    #[test]
    fn compute_backed_appears_in_guest() {
        let manifest = compute_bridge("svc", "/run/compute.sock", "compute.service");
        let endpoint = realize_ipc(&manifest).unwrap();
        let files = prepare_ipc_for_guest(&endpoint);

        assert!(files.contains_key("/run/compute.sock"));
        assert!(files.contains_key("/run/compute.sock.meta"));

        let marker = std::str::from_utf8(&files["/run/compute.sock"]).unwrap();
        assert!(marker.contains("compute-backed"));
    }

    // -- Full pipeline explain --

    #[test]
    fn full_pipeline_explain() {
        let provider = ComputeIpcProvider::new("compute.db", "node-a", "sha256:db")
            .with_handler(uppercase_handler);
        let manifest = compute_bridge("db", "/run/db.sock", "compute.db");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");

        let response = session_compute_exchange(&mut session, &provider, b"query").unwrap();
        assert_eq!(response, b"QUERY");

        let explain = explain_ipc_pipeline(&manifest, &endpoint, &[session]);
        assert!(explain.contains("/run/db.sock"));
        assert!(explain.contains("compute-backed"));
        assert!(explain.contains("compute.db"));
        assert!(explain.contains("sessions (1)"));
    }
}
