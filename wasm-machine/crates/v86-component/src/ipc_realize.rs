//! I1.1 — IPC realization, synthetic provider, and guest exposure proof.
//!
//! Proves that an IPC manifest can be realized into a guest-visible
//! local endpoint with working request/response semantics.
//!
//! Pipeline:
//!   IpcManifest → realization → provider binding → session → exchange
//!
//! The first proof target is:
//!   - Synthetic target
//!   - Stream kind
//!   - RequestResponse mode
//!   - SyntheticSocket or InjectedStub exposure
//!
//! Doctrine:
//!   - IPC realization creates the endpoint, not the connection
//!   - Connection state is session-scoped, not attachment-scoped
//!   - Restore recreates the endpoint but not live sessions

use std::collections::BTreeMap;
use crate::ipc::*;

// ----------------------------------------------------------------
// Synthetic IPC services
// ----------------------------------------------------------------

/// Built-in synthetic services for IPC endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticService {
    /// Echo: returns whatever was sent.
    Echo,
    /// Status: returns system status summary.
    Status,
    /// Ping: returns "pong".
    Ping,
    /// Control: accepts commands, returns results.
    Control,
}

impl SyntheticService {
    pub fn from_source(source: &str) -> Self {
        match source {
            "echo" => Self::Echo,
            "status" => Self::Status,
            "ping" => Self::Ping,
            _ => Self::Control,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Echo => "echo",
            Self::Status => "status",
            Self::Ping => "ping",
            Self::Control => "control",
        }
    }

    /// Handle a request, returning a response.
    pub fn handle(&self, request: &[u8]) -> Vec<u8> {
        match self {
            Self::Echo => request.to_vec(),
            Self::Ping => b"pong".to_vec(),
            Self::Status => {
                let status = format!(
                    "{{\"service\":\"{}\",\"state\":\"running\",\"uptime_ms\":0}}",
                    self.name(),
                );
                status.into_bytes()
            }
            Self::Control => {
                // Parse simple text commands
                let cmd = std::str::from_utf8(request).unwrap_or("");
                let response = match cmd.trim() {
                    "version" => "1.0.0",
                    "help" => "commands: version, help, ping, status",
                    "ping" => "pong",
                    "status" => "ok",
                    _ => "unknown command",
                };
                response.as_bytes().to_vec()
            }
        }
    }
}

// ----------------------------------------------------------------
// IPC session
// ----------------------------------------------------------------

/// State of an IPC session (one logical connection to an endpoint).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionState {
    /// Session created but not yet connected.
    Created,
    /// Actively connected.
    Connected,
    /// Cleanly closed.
    Closed,
    /// Error state.
    Error,
}

impl SessionState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Connected => "connected",
            Self::Closed => "closed",
            Self::Error => "error",
        }
    }
}

/// A single IPC session — one connection to a realized endpoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IpcSession {
    /// Session identifier.
    pub session_id: String,
    /// Endpoint this session is connected to.
    pub endpoint: String,
    /// Current state.
    pub state: SessionState,
    /// Messages sent.
    pub messages_sent: u64,
    /// Messages received.
    pub messages_received: u64,
    /// Bytes sent.
    pub bytes_sent: u64,
    /// Bytes received.
    pub bytes_received: u64,
    /// Error message if in error state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcSession {
    pub fn new(session_id: &str, endpoint: &str) -> Self {
        Self {
            session_id: session_id.into(),
            endpoint: endpoint.into(),
            state: SessionState::Created,
            messages_sent: 0,
            messages_received: 0,
            bytes_sent: 0,
            bytes_received: 0,
            error: None,
        }
    }

    pub fn explain(&self) -> String {
        format!(
            "session: {} → {} [{}] (sent={}/{} recv={}/{})",
            self.session_id, self.endpoint, self.state.name(),
            self.messages_sent, self.bytes_sent,
            self.messages_received, self.bytes_received,
        )
    }
}

// ----------------------------------------------------------------
// Realized IPC endpoint
// ----------------------------------------------------------------

/// A realized IPC endpoint — ready to accept sessions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RealizedEndpoint {
    /// Manifest that produced this endpoint.
    pub manifest_id: String,
    /// Guest-visible endpoint path.
    pub endpoint: String,
    /// Channel kind.
    pub kind: IpcKind,
    /// Channel mode.
    pub mode: IpcMode,
    /// What backs it.
    pub target: IpcTarget,
    /// How it is exposed.
    pub exposure: IpcExposureMethod,
    /// Whether the endpoint is active.
    pub active: bool,
    /// Synthetic service type (if synthetic target).
    #[serde(skip)]
    pub synthetic_service: Option<SyntheticService>,
    /// Active session count.
    pub session_count: u32,
}

impl RealizedEndpoint {
    /// Handle a request/response exchange on this endpoint.
    pub fn exchange(&self, request: &[u8]) -> Result<Vec<u8>, String> {
        if !self.active {
            return Err("endpoint not active".into());
        }
        match self.target {
            IpcTarget::Synthetic => {
                if let Some(ref svc) = self.synthetic_service {
                    Ok(svc.handle(request))
                } else {
                    Err("no synthetic service configured".into())
                }
            }
            IpcTarget::HostService => {
                Err("host-service IPC not yet implemented".into())
            }
            IpcTarget::ComputeBacked => {
                Err("compute-backed IPC not yet implemented".into())
            }
        }
    }

    pub fn explain(&self) -> String {
        let svc_name = self.synthetic_service
            .as_ref()
            .map(|s| s.name())
            .unwrap_or("none");
        format!(
            "endpoint: {} [{}] kind={} mode={} target={} service={} sessions={}",
            self.endpoint,
            if self.active { "active" } else { "inactive" },
            self.kind.name(), self.mode.name(),
            self.target.name(), svc_name, self.session_count,
        )
    }
}

// ----------------------------------------------------------------
// Realization
// ----------------------------------------------------------------

/// Result of realizing an IPC manifest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IpcRealizationResult {
    pub manifest_id: String,
    pub endpoint: String,
    pub success: bool,
    pub error: Option<String>,
    pub exposure_method: IpcExposureMethod,
}

impl IpcRealizationResult {
    pub fn explain(&self) -> String {
        if self.success {
            format!(
                "realized: {} at {} via {}",
                self.manifest_id, self.endpoint, self.exposure_method.name(),
            )
        } else {
            format!(
                "realization failed: {} — {}",
                self.manifest_id,
                self.error.as_deref().unwrap_or("unknown"),
            )
        }
    }
}

/// Realize an IPC manifest into a usable endpoint.
pub fn realize_ipc(manifest: &IpcManifest) -> Result<RealizedEndpoint, IpcRealizationResult> {
    // Validate
    if let Err(errors) = manifest.validate() {
        return Err(IpcRealizationResult {
            manifest_id: manifest.id.clone(),
            endpoint: manifest.endpoint.clone(),
            success: false,
            error: Some(format!("validation: {}", errors.join("; "))),
            exposure_method: manifest.exposure,
        });
    }

    let synthetic_service = if manifest.target == IpcTarget::Synthetic {
        Some(SyntheticService::from_source(&manifest.target_source))
    } else {
        None
    };

    Ok(RealizedEndpoint {
        manifest_id: manifest.id.clone(),
        endpoint: manifest.endpoint.clone(),
        kind: manifest.kind,
        mode: manifest.mode,
        target: manifest.target,
        exposure: manifest.exposure,
        active: true,
        synthetic_service,
        session_count: 0,
    })
}

/// Create a session on a realized endpoint.
pub fn open_session(
    endpoint: &mut RealizedEndpoint,
    session_id: &str,
) -> IpcSession {
    endpoint.session_count += 1;
    let mut session = IpcSession::new(session_id, &endpoint.endpoint);
    session.state = SessionState::Connected;
    session
}

/// Perform a request/response exchange on a session.
pub fn session_exchange(
    session: &mut IpcSession,
    endpoint: &RealizedEndpoint,
    request: &[u8],
) -> Result<Vec<u8>, String> {
    if session.state != SessionState::Connected {
        return Err(format!("session {} not connected", session.session_id));
    }

    session.messages_sent += 1;
    session.bytes_sent += request.len() as u64;

    match endpoint.exchange(request) {
        Ok(response) => {
            session.messages_received += 1;
            session.bytes_received += response.len() as u64;
            Ok(response)
        }
        Err(e) => {
            session.state = SessionState::Error;
            session.error = Some(e.clone());
            Err(e)
        }
    }
}

/// Close a session.
pub fn close_session(session: &mut IpcSession, endpoint: &mut RealizedEndpoint) {
    session.state = SessionState::Closed;
    endpoint.session_count = endpoint.session_count.saturating_sub(1);
}

// ----------------------------------------------------------------
// Guest exposure
// ----------------------------------------------------------------

/// Prepare IPC endpoint for guest injection (stub script or marker).
///
/// For SyntheticSocket/InjectedStub: produces a small helper entry
/// in the initramfs that the guest can discover.
pub fn prepare_ipc_for_guest(
    endpoint: &RealizedEndpoint,
) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let path = endpoint.endpoint.trim_start_matches('/');

    match endpoint.exposure {
        IpcExposureMethod::SyntheticSocket | IpcExposureMethod::InjectedStub => {
            // Create a marker file at the endpoint path.
            // In a full implementation this would be a socket node
            // or a stub binary; for now it is a discoverable marker.
            let marker = format!(
                "IPC:{}:{}:{}:{}",
                endpoint.kind.name(),
                endpoint.mode.name(),
                endpoint.target.name(),
                endpoint.synthetic_service.as_ref().map(|s| s.name()).unwrap_or("none"),
            );
            files.insert(format!("/{}", path), marker.into_bytes());

            // Also create a metadata file for guest-side discovery
            let meta = serde_json::json!({
                "endpoint": endpoint.endpoint,
                "kind": endpoint.kind.name(),
                "mode": endpoint.mode.name(),
                "target": endpoint.target.name(),
                "active": endpoint.active,
            });
            files.insert(
                format!("/{}.meta", path),
                serde_json::to_vec_pretty(&meta).unwrap_or_default(),
            );
        }
        IpcExposureMethod::ParavirtualChannel => {
            // Not yet implemented — no files to inject
        }
    }

    files
}

// ----------------------------------------------------------------
// Restore
// ----------------------------------------------------------------

/// Restore an IPC endpoint according to its manifest policy.
pub fn restore_ipc(
    manifest: &IpcManifest,
) -> Result<RealizedEndpoint, String> {
    match manifest.restore {
        IpcRestorePolicy::ReEstablish => {
            // Re-create endpoint from manifest — no session state
            realize_ipc(manifest).map_err(|r| {
                r.error.unwrap_or_else(|| "realization failed".into())
            })
        }
        IpcRestorePolicy::Ephemeral => {
            Err("ephemeral IPC endpoint: not restored".into())
        }
    }
}

// ----------------------------------------------------------------
// Full explain
// ----------------------------------------------------------------

/// Full explain for an IPC endpoint pipeline.
pub fn explain_ipc_pipeline(
    manifest: &IpcManifest,
    endpoint: &RealizedEndpoint,
    sessions: &[IpcSession],
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("=== IPC: {} ===", manifest.id));
    lines.push(manifest.explain());
    lines.push(String::new());
    lines.push(endpoint.explain());
    if !sessions.is_empty() {
        lines.push(format!("\nsessions ({}):", sessions.len()));
        for s in sessions {
            lines.push(format!("  {}", s.explain()));
        }
    }
    lines.join("\n")
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Synthetic services --

    #[test]
    fn echo_service() {
        let svc = SyntheticService::Echo;
        assert_eq!(svc.handle(b"hello"), b"hello");
        assert_eq!(svc.handle(b""), b"");
        assert_eq!(svc.handle(b"\x00\xff"), b"\x00\xff");
    }

    #[test]
    fn ping_service() {
        let svc = SyntheticService::Ping;
        assert_eq!(svc.handle(b"anything"), b"pong");
    }

    #[test]
    fn status_service() {
        let svc = SyntheticService::Status;
        let resp = svc.handle(b"");
        let text = std::str::from_utf8(&resp).unwrap();
        assert!(text.contains("running"));
        assert!(text.contains("status"));
    }

    #[test]
    fn control_service_commands() {
        let svc = SyntheticService::Control;
        assert_eq!(svc.handle(b"version"), b"1.0.0");
        assert_eq!(svc.handle(b"ping"), b"pong");
        assert_eq!(svc.handle(b"status"), b"ok");
        assert!(std::str::from_utf8(&svc.handle(b"help")).unwrap().contains("commands"));
        assert_eq!(svc.handle(b"unknown"), b"unknown command");
    }

    #[test]
    fn service_from_source() {
        assert_eq!(SyntheticService::from_source("echo").name(), "echo");
        assert_eq!(SyntheticService::from_source("ping").name(), "ping");
        assert_eq!(SyntheticService::from_source("status").name(), "status");
        assert_eq!(SyntheticService::from_source("control").name(), "control");
        assert_eq!(SyntheticService::from_source("anything").name(), "control"); // default
    }

    // -- Realization --

    #[test]
    fn realize_synthetic_endpoint() {
        let manifest = control_socket("ctl", "/run/control.sock");
        let endpoint = realize_ipc(&manifest).unwrap();

        assert!(endpoint.active);
        assert_eq!(endpoint.endpoint, "/run/control.sock");
        assert_eq!(endpoint.kind, IpcKind::Stream);
        assert_eq!(endpoint.mode, IpcMode::RequestResponse);
        assert_eq!(endpoint.target, IpcTarget::Synthetic);
        assert!(endpoint.synthetic_service.is_some());
    }

    #[test]
    fn realize_invalid_manifest_fails() {
        let mut manifest = control_socket("bad", "");
        manifest.endpoint = String::new();
        let result = realize_ipc(&manifest);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(!err.success);
        assert!(err.error.as_deref().unwrap().contains("endpoint"));
    }

    // -- Session lifecycle --

    #[test]
    fn open_and_close_session() {
        let manifest = control_socket("ctl", "/run/ctl.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();

        let mut session = open_session(&mut endpoint, "sess-001");
        assert_eq!(session.state, SessionState::Connected);
        assert_eq!(endpoint.session_count, 1);

        close_session(&mut session, &mut endpoint);
        assert_eq!(session.state, SessionState::Closed);
        assert_eq!(endpoint.session_count, 0);
    }

    // -- Request/response exchange --

    #[test]
    fn exchange_echo() {
        let manifest = IpcManifest {
            target_source: "echo".into(),
            ..control_socket("echo", "/run/echo.sock")
        };
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");

        let response = session_exchange(&mut session, &endpoint, b"hello world").unwrap();
        assert_eq!(response, b"hello world");
        assert_eq!(session.messages_sent, 1);
        assert_eq!(session.messages_received, 1);
        assert_eq!(session.bytes_sent, 11);
        assert_eq!(session.bytes_received, 11);
    }

    #[test]
    fn exchange_control_commands() {
        let manifest = control_socket("ctl", "/run/ctl.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");

        let r1 = session_exchange(&mut session, &endpoint, b"version").unwrap();
        assert_eq!(r1, b"1.0.0");

        let r2 = session_exchange(&mut session, &endpoint, b"ping").unwrap();
        assert_eq!(r2, b"pong");

        assert_eq!(session.messages_sent, 2);
        assert_eq!(session.messages_received, 2);
    }

    #[test]
    fn exchange_on_closed_session_fails() {
        let manifest = control_socket("ctl", "/run/ctl.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");
        close_session(&mut session, &mut endpoint);

        let result = session_exchange(&mut session, &endpoint, b"ping");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not connected"));
    }

    #[test]
    fn exchange_on_inactive_endpoint_fails() {
        let manifest = control_socket("ctl", "/run/ctl.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        endpoint.active = false;
        let mut session = open_session(&mut endpoint, "sess-001");

        let result = session_exchange(&mut session, &endpoint, b"ping");
        assert!(result.is_err());
        assert_eq!(session.state, SessionState::Error);
    }

    #[test]
    fn multiple_sessions_tracked() {
        let manifest = control_socket("ctl", "/run/ctl.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();

        let _s1 = open_session(&mut endpoint, "sess-001");
        let _s2 = open_session(&mut endpoint, "sess-002");
        let mut s3 = open_session(&mut endpoint, "sess-003");
        assert_eq!(endpoint.session_count, 3);

        close_session(&mut s3, &mut endpoint);
        assert_eq!(endpoint.session_count, 2);
    }

    // -- Guest exposure --

    #[test]
    fn guest_exposure_produces_marker() {
        let manifest = control_socket("ctl", "/run/control.sock");
        let endpoint = realize_ipc(&manifest).unwrap();

        let files = prepare_ipc_for_guest(&endpoint);
        assert!(files.contains_key("/run/control.sock"));
        assert!(files.contains_key("/run/control.sock.meta"));

        let marker = std::str::from_utf8(&files["/run/control.sock"]).unwrap();
        assert!(marker.starts_with("IPC:"));
        assert!(marker.contains("stream"));
        assert!(marker.contains("request-response"));

        let meta: serde_json::Value =
            serde_json::from_slice(&files["/run/control.sock.meta"]).unwrap();
        assert_eq!(meta["endpoint"], "/run/control.sock");
        assert_eq!(meta["kind"], "stream");
        assert_eq!(meta["active"], true);
    }

    #[test]
    fn guest_exposure_in_cpio() {
        let manifest = control_socket("ctl", "/run/control.sock");
        let endpoint = realize_ipc(&manifest).unwrap();
        let files = prepare_ipc_for_guest(&endpoint);

        let cpio = crate::initramfs::build_with_filesystem(b"busybox", &[], &files);
        let entries = crate::initramfs::list_cpio_entries(&cpio);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

        assert!(names.contains(&"run/control.sock"), "entries: {:?}", names);
        assert!(names.contains(&"run/control.sock.meta"), "entries: {:?}", names);
    }

    // -- Restore --

    #[test]
    fn restore_re_establishes_endpoint() {
        let manifest = control_socket("ctl", "/run/ctl.sock");
        let endpoint = restore_ipc(&manifest).unwrap();
        assert!(endpoint.active);
        assert_eq!(endpoint.session_count, 0); // No sessions carried over
    }

    #[test]
    fn restore_ephemeral_not_restored() {
        let manifest = event_bus("events", "/run/events");
        let result = restore_ipc(&manifest);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not restored"));
    }

    // -- Explain --

    #[test]
    fn explain_pipeline_readable() {
        let manifest = control_socket("ctl", "/run/control.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");
        let _ = session_exchange(&mut session, &endpoint, b"version");

        let explain = explain_ipc_pipeline(&manifest, &endpoint, &[session]);
        assert!(explain.contains("IPC: ipc-ctl"));
        assert!(explain.contains("/run/control.sock"));
        assert!(explain.contains("stream"));
        assert!(explain.contains("request-response"));
        assert!(explain.contains("synthetic"));
        assert!(explain.contains("sessions (1)"));
        assert!(explain.contains("sent=1"));
    }

    // -- Host/compute not yet implemented --

    #[test]
    fn host_service_exchange_not_implemented() {
        let manifest = host_service_socket("docker", "/run/docker.sock", "/var/run/docker.sock");
        let mut endpoint = realize_ipc(&manifest).unwrap();
        let mut session = open_session(&mut endpoint, "sess-001");

        let result = session_exchange(&mut session, &endpoint, b"GET /version");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not yet implemented"));
    }
}
