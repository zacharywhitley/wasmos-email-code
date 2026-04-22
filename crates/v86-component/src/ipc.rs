//! I1.0 — IPC doctrine and guest exposure model.
//!
//! Local inter-component coordination surface for WasmMachine.
//! Exposes service endpoints to the guest without forcing them
//! through network or filesystem abstractions.
//!
//! An IPC surface is:
//!   - local to the guest machine model
//!   - endpoint-addressable without network routing
//!   - suitable for byte streams or structured messages
//!   - explicitly bound to a backing target
//!   - inspectable and reproducible like other attachments
//!
//! An IPC surface is not:
//!   - just loopback TCP with a different name
//!   - just a file unless file semantics are intended
//!   - tied to Unix legacy primitives one-to-one
//!
//! The six resource classes are now:
//!   - block-storage = raw persistence
//!   - filesystem = hierarchical file exposure
//!   - network = transport interface
//!   - projection = external service over network semantics
//!   - compute = external execution
//!   - ipc = local coordination channel
//!
//! Doctrine:
//!   - IPC is the sibling of projection: same role (service exposure),
//!     different guest-facing semantics (local channel vs network)
//!   - Restore replays realization intent, not connection state

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Channel kinds
// ----------------------------------------------------------------

/// What shape the IPC channel takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IpcKind {
    /// Byte stream (unix-socket-like).
    /// Ordered, reliable, bidirectional byte flow.
    Stream,
    /// Discrete messages (datagram-like).
    /// Framed, may be unordered, bounded size per message.
    Message,
}

impl IpcKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Message => "message",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "message" | "msg" | "datagram" => Self::Message,
            _ => Self::Stream,
        }
    }
}

// ----------------------------------------------------------------
// Channel mode
// ----------------------------------------------------------------

/// Interaction pattern on the channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IpcMode {
    /// Raw bidirectional stream — no request/response framing.
    RawStream,
    /// Request/response — each write expects a reply.
    RequestResponse,
    /// Publish — write-only from guest perspective.
    Publish,
    /// Subscribe — read-only from guest perspective.
    Subscribe,
}

impl IpcMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::RawStream => "raw-stream",
            Self::RequestResponse => "request-response",
            Self::Publish => "publish",
            Self::Subscribe => "subscribe",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "request-response" | "rpc" => Self::RequestResponse,
            "publish" | "pub" => Self::Publish,
            "subscribe" | "sub" => Self::Subscribe,
            _ => Self::RawStream,
        }
    }
}

// ----------------------------------------------------------------
// IPC target
// ----------------------------------------------------------------

/// What backs an IPC endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IpcTarget {
    /// Backed by a host-side service (e.g., host unix socket).
    HostService,
    /// Backed by a compute attachment (wasm component).
    ComputeBacked,
    /// Synthetic: control-plane-provided (echo, status, config).
    Synthetic,
}

impl IpcTarget {
    pub fn name(&self) -> &'static str {
        match self {
            Self::HostService => "host-service",
            Self::ComputeBacked => "compute-backed",
            Self::Synthetic => "synthetic",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "host-service" | "host" => Some(Self::HostService),
            "compute-backed" | "compute" => Some(Self::ComputeBacked),
            "synthetic" | "echo" => Some(Self::Synthetic),
            _ => None,
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Synthetic)
    }
}

// ----------------------------------------------------------------
// Guest exposure method
// ----------------------------------------------------------------

/// How the IPC endpoint appears inside the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IpcExposureMethod {
    /// Synthetic socket file injected into guest filesystem.
    /// Guest opens it like a unix domain socket.
    SyntheticSocket,
    /// Paravirtual channel — custom guest device/driver.
    ParavirtualChannel,
    /// Injected stub: a helper binary/script that bridges to
    /// the real channel via serial/device.
    InjectedStub,
}

impl IpcExposureMethod {
    pub fn name(&self) -> &'static str {
        match self {
            Self::SyntheticSocket => "synthetic-socket",
            Self::ParavirtualChannel => "paravirtual-channel",
            Self::InjectedStub => "injected-stub",
        }
    }

    pub fn requires_guest_driver(&self) -> bool {
        matches!(self, Self::ParavirtualChannel)
    }
}

// ----------------------------------------------------------------
// Restore policy
// ----------------------------------------------------------------

/// How IPC state is handled across snapshot/restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IpcRestorePolicy {
    /// Re-establish endpoint from binding spec. No connection state preserved.
    ReEstablish,
    /// Endpoint is ephemeral — not restored at all.
    Ephemeral,
}

impl IpcRestorePolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReEstablish => "re-establish",
            Self::Ephemeral => "ephemeral",
        }
    }
}

// ----------------------------------------------------------------
// IPC manifest
// ----------------------------------------------------------------

/// Full specification for an IPC endpoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IpcManifest {
    /// Unique identifier.
    pub id: String,
    /// Human-friendly name.
    pub name: String,
    /// Guest-visible endpoint path (e.g., "/run/control.sock").
    pub endpoint: String,
    /// Channel shape.
    pub kind: IpcKind,
    /// Interaction pattern.
    pub mode: IpcMode,
    /// What backs this endpoint.
    pub target: IpcTarget,
    /// Target source (host socket path, compute attachment name, etc.).
    pub target_source: String,
    /// How the guest sees this endpoint.
    pub exposure: IpcExposureMethod,
    /// Restore policy.
    pub restore: IpcRestorePolicy,
    /// Metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl IpcManifest {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.endpoint.is_empty() {
            errors.push("endpoint path is required".into());
        }
        if !self.endpoint.starts_with('/') {
            errors.push("endpoint must be an absolute path".into());
        }
        if self.target == IpcTarget::HostService && self.target_source.is_empty() {
            errors.push("host-service target requires a source path".into());
        }
        if self.target == IpcTarget::ComputeBacked && self.target_source.is_empty() {
            errors.push("compute-backed target requires an attachment name".into());
        }

        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("ipc: {} [{}]", self.id, self.name));
        lines.push(format!(
            "  endpoint: {} ({}:{})",
            self.endpoint, self.kind.name(), self.mode.name(),
        ));
        lines.push(format!(
            "  target: {} (source={})",
            self.target.name(), self.target_source,
        ));
        lines.push(format!(
            "  exposure: {} (driver_needed={})",
            self.exposure.name(), self.exposure.requires_guest_driver(),
        ));
        lines.push(format!("  restore: {}", self.restore.name()));
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Constructors for common patterns
// ----------------------------------------------------------------

/// Control socket — stream, request/response, synthetic echo.
pub fn control_socket(name: &str, endpoint: &str) -> IpcManifest {
    IpcManifest {
        id: format!("ipc-{}", name),
        name: name.into(),
        endpoint: endpoint.into(),
        kind: IpcKind::Stream,
        mode: IpcMode::RequestResponse,
        target: IpcTarget::Synthetic,
        target_source: "control".into(),
        exposure: IpcExposureMethod::InjectedStub,
        restore: IpcRestorePolicy::ReEstablish,
        metadata: BTreeMap::new(),
    }
}

/// Compute bridge — stream, raw, backed by a compute attachment.
pub fn compute_bridge(
    name: &str,
    endpoint: &str,
    compute_attachment: &str,
) -> IpcManifest {
    IpcManifest {
        id: format!("ipc-{}", name),
        name: name.into(),
        endpoint: endpoint.into(),
        kind: IpcKind::Stream,
        mode: IpcMode::RawStream,
        target: IpcTarget::ComputeBacked,
        target_source: compute_attachment.into(),
        exposure: IpcExposureMethod::SyntheticSocket,
        restore: IpcRestorePolicy::ReEstablish,
        metadata: BTreeMap::new(),
    }
}

/// Host service socket — stream, raw, backed by host unix socket.
pub fn host_service_socket(
    name: &str,
    guest_endpoint: &str,
    host_socket: &str,
) -> IpcManifest {
    IpcManifest {
        id: format!("ipc-{}", name),
        name: name.into(),
        endpoint: guest_endpoint.into(),
        kind: IpcKind::Stream,
        mode: IpcMode::RawStream,
        target: IpcTarget::HostService,
        target_source: host_socket.into(),
        exposure: IpcExposureMethod::SyntheticSocket,
        restore: IpcRestorePolicy::ReEstablish,
        metadata: BTreeMap::new(),
    }
}

/// Event bus — message channel for notifications/events.
pub fn event_bus(name: &str, endpoint: &str) -> IpcManifest {
    IpcManifest {
        id: format!("ipc-{}", name),
        name: name.into(),
        endpoint: endpoint.into(),
        kind: IpcKind::Message,
        mode: IpcMode::Subscribe,
        target: IpcTarget::Synthetic,
        target_source: "events".into(),
        exposure: IpcExposureMethod::InjectedStub,
        restore: IpcRestorePolicy::Ephemeral,
        metadata: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Kind --

    #[test]
    fn ipc_kind_parsing() {
        assert_eq!(IpcKind::from_str("stream"), IpcKind::Stream);
        assert_eq!(IpcKind::from_str("message"), IpcKind::Message);
        assert_eq!(IpcKind::from_str("datagram"), IpcKind::Message);
        assert_eq!(IpcKind::from_str("unknown"), IpcKind::Stream); // default
    }

    // -- Mode --

    #[test]
    fn ipc_mode_parsing() {
        assert_eq!(IpcMode::from_str("raw-stream"), IpcMode::RawStream);
        assert_eq!(IpcMode::from_str("request-response"), IpcMode::RequestResponse);
        assert_eq!(IpcMode::from_str("rpc"), IpcMode::RequestResponse);
        assert_eq!(IpcMode::from_str("publish"), IpcMode::Publish);
        assert_eq!(IpcMode::from_str("subscribe"), IpcMode::Subscribe);
    }

    // -- Target --

    #[test]
    fn ipc_target_parsing() {
        assert_eq!(IpcTarget::from_str("host-service"), Some(IpcTarget::HostService));
        assert_eq!(IpcTarget::from_str("host"), Some(IpcTarget::HostService));
        assert_eq!(IpcTarget::from_str("compute"), Some(IpcTarget::ComputeBacked));
        assert_eq!(IpcTarget::from_str("synthetic"), Some(IpcTarget::Synthetic));
        assert_eq!(IpcTarget::from_str("nope"), None);
    }

    #[test]
    fn target_locality() {
        assert!(IpcTarget::Synthetic.is_local());
        assert!(!IpcTarget::HostService.is_local());
        assert!(!IpcTarget::ComputeBacked.is_local());
    }

    // -- Validation --

    #[test]
    fn valid_control_socket() {
        let m = control_socket("ctl", "/run/control.sock");
        assert!(m.validate().is_ok());
    }

    #[test]
    fn empty_endpoint_rejected() {
        let mut m = control_socket("bad", "");
        m.endpoint = String::new();
        let errs = m.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("endpoint")));
    }

    #[test]
    fn relative_endpoint_rejected() {
        let mut m = control_socket("bad", "relative/path");
        m.endpoint = "relative/path".into();
        let errs = m.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("absolute")));
    }

    #[test]
    fn host_service_needs_source() {
        let mut m = host_service_socket("bad", "/run/x.sock", "");
        m.target_source = String::new();
        let errs = m.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("source path")));
    }

    #[test]
    fn compute_backed_needs_source() {
        let mut m = compute_bridge("bad", "/run/x.sock", "");
        m.target_source = String::new();
        let errs = m.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("attachment name")));
    }

    // -- Constructors --

    #[test]
    fn control_socket_constructor() {
        let m = control_socket("ctl", "/run/control.sock");
        assert_eq!(m.kind, IpcKind::Stream);
        assert_eq!(m.mode, IpcMode::RequestResponse);
        assert_eq!(m.target, IpcTarget::Synthetic);
        assert_eq!(m.exposure, IpcExposureMethod::InjectedStub);
        assert_eq!(m.restore, IpcRestorePolicy::ReEstablish);
    }

    #[test]
    fn compute_bridge_constructor() {
        let m = compute_bridge("db", "/run/db.sock", "compute.database");
        assert_eq!(m.target, IpcTarget::ComputeBacked);
        assert_eq!(m.target_source, "compute.database");
        assert_eq!(m.exposure, IpcExposureMethod::SyntheticSocket);
    }

    #[test]
    fn host_service_constructor() {
        let m = host_service_socket("docker", "/run/docker.sock", "/var/run/docker.sock");
        assert_eq!(m.target, IpcTarget::HostService);
        assert_eq!(m.target_source, "/var/run/docker.sock");
    }

    #[test]
    fn event_bus_constructor() {
        let m = event_bus("events", "/run/events");
        assert_eq!(m.kind, IpcKind::Message);
        assert_eq!(m.mode, IpcMode::Subscribe);
        assert_eq!(m.restore, IpcRestorePolicy::Ephemeral);
    }

    // -- Exposure --

    #[test]
    fn exposure_driver_requirements() {
        assert!(!IpcExposureMethod::SyntheticSocket.requires_guest_driver());
        assert!(!IpcExposureMethod::InjectedStub.requires_guest_driver());
        assert!(IpcExposureMethod::ParavirtualChannel.requires_guest_driver());
    }

    // -- Restore --

    #[test]
    fn restore_policy_names() {
        assert_eq!(IpcRestorePolicy::ReEstablish.name(), "re-establish");
        assert_eq!(IpcRestorePolicy::Ephemeral.name(), "ephemeral");
    }

    // -- Explain --

    #[test]
    fn explain_includes_all_fields() {
        let m = compute_bridge("db-bridge", "/run/db.sock", "compute.database");
        let explain = m.explain();
        assert!(explain.contains("db-bridge"));
        assert!(explain.contains("/run/db.sock"));
        assert!(explain.contains("stream"));
        assert!(explain.contains("compute-backed"));
        assert!(explain.contains("compute.database"));
        assert!(explain.contains("synthetic-socket"));
        assert!(explain.contains("re-establish"));
    }

    // -- JSON roundtrip --

    #[test]
    fn manifest_json_roundtrip() {
        let m = control_socket("ctl", "/run/control.sock");
        let json = m.to_json();
        let parsed: IpcManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "ctl");
        assert_eq!(parsed.kind, IpcKind::Stream);
        assert_eq!(parsed.target, IpcTarget::Synthetic);
    }

    // -- Attachment integration --

    #[test]
    fn ipc_attachment_resolves() {
        use crate::attachment::*;

        let att = from_ipc(
            "control", "/run/control.sock", "stream",
            "synthetic", "control", ResolutionPolicy::Required,
        );
        assert_eq!(att.class, ResourceClass::Ipc);
        assert!(att.class.is_live());
        assert!(att.class.is_local_channel());
        assert!(!att.class.is_durable());

        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_attachments(&mut manifest);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
    }

    #[test]
    fn ipc_empty_endpoint_fails_resolution() {
        use crate::attachment::*;

        let att = from_ipc(
            "bad", "", "stream", "synthetic", "x",
            ResolutionPolicy::Required,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_attachments(&mut manifest);
        assert!(plan.blocked);
        assert_eq!(plan.failed, 1);
    }
}
