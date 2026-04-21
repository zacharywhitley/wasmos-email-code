//! S4 — Compute attachment and projection model.
//!
//! External compute is not executed inside the guest. It is attached
//! to the control plane and projected into the guest as local
//! infrastructure (TCP endpoints, sockets, filesystems).
//!
//! Architecture:
//!   Compute Plane → executes wasm instances
//!   WasmMachine   → projects resources into guest
//!   Guest OS      → consumes via familiar primitives
//!
//! Doctrine:
//!   - WASI is ingress (capabilities into instances)
//!   - Projection is egress (instances into guest)
//!   - WasmMachine sits at the boundary
//!   - Never route compute through x86 unless required for compatibility

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Compute class
// ----------------------------------------------------------------

/// The three honest compute backend classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComputeClass {
    /// Full x86 guest via v86 emulation — machine semantics,
    /// snapshot/restore, disks, NICs, console.
    GuestX86,
    /// Direct host-side wasm execution — no guest fiction,
    /// fast startup, direct capability wiring.
    NativeWasm,
    /// Protocol-mediated remote runtime — different trust,
    /// latency, and failure model.
    RemoteWasm,
}

impl ComputeClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::GuestX86 => "guest.x86.instance",
            Self::NativeWasm => "native.wasm.instance",
            Self::RemoteWasm => "remote.wasm.endpoint",
        }
    }

    pub fn supports_snapshot(&self) -> bool {
        matches!(self, Self::GuestX86)
    }

    pub fn supports_block_devices(&self) -> bool {
        matches!(self, Self::GuestX86)
    }

    pub fn is_local(&self) -> bool {
        !matches!(self, Self::RemoteWasm)
    }
}

// ----------------------------------------------------------------
// Compute artifact
// ----------------------------------------------------------------

/// What runs — the executable artifact identity.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputeArtifact {
    /// Content-addressed artifact identifier.
    pub artifact_id: String,
    /// Human-friendly name.
    pub name: String,
    /// Exported interfaces (what the instance provides).
    pub exports: Vec<String>,
    /// Required imports (WASI capabilities needed).
    pub imports: Vec<String>,
    /// Artifact format hint.
    #[serde(default)]
    pub format: String,
}

// ----------------------------------------------------------------
// Runtime target
// ----------------------------------------------------------------

/// Where execution occurs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeTarget {
    /// Target identifier.
    pub target_id: String,
    /// Compute class.
    pub class: ComputeClass,
    /// Location hint (e.g., "local", URL, cluster name).
    pub location: String,
    /// Resource limits.
    #[serde(default)]
    pub limits: ResourceLimits,
}

/// Resource limits for a compute target.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResourceLimits {
    pub max_memory_bytes: u64,
    pub max_cpu_time_ms: u64,
}

// ----------------------------------------------------------------
// Projection
// ----------------------------------------------------------------

/// Default projection CIDR — reserved address range for projected services.
/// Guest connects to addresses in this range; the gateway maps them
/// to actual host endpoints.
pub const PROJECTION_CIDR: &str = "192.168.100.0/24";

/// A single address mapping: guest-visible → host-side endpoint.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectionMapping {
    /// Guest-visible IP address (must NOT be loopback).
    pub guest_ip: String,
    /// Guest-visible port.
    pub guest_port: u16,
    /// Host-side endpoint (IP:port) that WASI sockets connect to.
    pub host_endpoint: String,
    /// Protocol hint for display/debugging.
    pub protocol: String,
}

impl ProjectionMapping {
    pub fn new(guest_ip: &str, guest_port: u16, host_endpoint: &str, protocol: &str) -> Self {
        Self {
            guest_ip: guest_ip.into(),
            guest_port,
            host_endpoint: host_endpoint.into(),
            protocol: protocol.into(),
        }
    }

    /// Guest-visible address as "ip:port".
    pub fn guest_addr(&self) -> String {
        format!("{}:{}", self.guest_ip, self.guest_port)
    }

    /// Validate: guest_ip must not be loopback.
    pub fn validate(&self) -> Result<(), String> {
        if self.guest_ip.starts_with("127.") {
            return Err(format!(
                "loopback address {} is not a valid projection target \
                 (Linux drops loopback-sourced packets on non-loopback interfaces)",
                self.guest_ip,
            ));
        }
        if self.guest_port == 0 {
            return Err("guest_port must be non-zero".into());
        }
        if self.host_endpoint.is_empty() {
            return Err("host_endpoint must be specified".into());
        }
        Ok(())
    }

    pub fn summary(&self) -> String {
        format!(
            "{}:{} → {} ({})",
            self.guest_ip, self.guest_port, self.host_endpoint, self.protocol,
        )
    }
}

/// A set of projection mappings for a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectionTable {
    pub mappings: Vec<ProjectionMapping>,
}

impl ProjectionTable {
    /// Look up a mapping by guest IP and port.
    pub fn lookup(&self, guest_ip: &str, guest_port: u16) -> Option<&ProjectionMapping> {
        self.mappings.iter().find(|m| m.guest_ip == guest_ip && m.guest_port == guest_port)
    }

    /// Look up by guest port only (for any_ip mode).
    pub fn lookup_by_port(&self, guest_port: u16) -> Option<&ProjectionMapping> {
        self.mappings.iter().find(|m| m.guest_port == guest_port)
    }

    /// Validate all mappings.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let errors: Vec<String> = self.mappings.iter()
            .filter_map(|m| m.validate().err())
            .collect();
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn report(&self) {
        if self.mappings.is_empty() {
            return;
        }
        eprintln!("v86 projection: {} mapping(s):", self.mappings.len());
        for m in &self.mappings {
            eprintln!("  {} → {} ({})", m.guest_addr(), m.host_endpoint, m.protocol);
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// How a wasm instance appears inside the guest.
/// WASI is ingress (into instance). Projection is egress (into guest).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ProjectionSpec {
    /// TCP endpoint — guest connects to a projected address.
    Network {
        /// Guest-visible port.
        guest_port: u16,
        /// Protocol hint (tcp, http, postgres, etc.).
        protocol: String,
        /// Explicit host endpoint (if different from guest address).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_endpoint: Option<String>,
    },
    /// Unix socket — guest connects to a path.
    UnixSocket {
        /// Guest-visible socket path.
        guest_path: String,
    },
    /// Filesystem mount — instance data visible as a directory.
    Filesystem {
        /// Guest mount point.
        guest_path: String,
        /// Read-only or read-write.
        mode: String,
    },
    /// No guest projection — control-plane only.
    None,
}

impl ProjectionSpec {
    pub fn summary(&self) -> String {
        match self {
            Self::Network { guest_port, protocol, host_endpoint } => {
                let target = host_endpoint.as_deref().unwrap_or("(gateway-routed)");
                format!("tcp://guest:{} → {} ({})", guest_port, target, protocol)
            }
            Self::UnixSocket { guest_path } =>
                format!("unix://{}", guest_path),
            Self::Filesystem { guest_path, mode } =>
                format!("fs://{} ({})", guest_path, mode),
            Self::None => "none".into(),
        }
    }
}

// ----------------------------------------------------------------
// Compute attachment
// ----------------------------------------------------------------

/// The primary control-plane object for external compute.
/// Binds artifact + runtime + resources + projection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputeAttachment {
    /// Attachment identifier.
    pub id: String,
    /// Human-friendly name.
    pub name: String,
    /// What runs.
    pub artifact: ComputeArtifact,
    /// Where it runs.
    pub target: RuntimeTarget,
    /// How it appears in the guest.
    pub projection: ProjectionSpec,
    /// Snapshot policy for this attachment.
    pub snapshot_mode: SnapshotMode,
    /// Capability surface — what this backend supports.
    pub capabilities: ComputeCapabilities,
    /// Current health state.
    pub health: HealthState,
    /// Metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// Snapshot policy for compute attachments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotMode {
    /// Reconnect on restore — external state may diverge.
    Weak,
    /// References to artifact + storage — reconstructable.
    Referential,
    /// Synchronized checkpoint across instance + guest.
    Coordinated,
}

/// What this compute backend supports.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputeCapabilities {
    pub snapshot_restore: bool,
    pub suspend_resume: bool,
    pub block_devices: bool,
    pub network_interfaces: bool,
    pub console_streams: bool,
    pub deterministic_replay: bool,
}

/// Health state of a compute attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HealthState {
    Unknown,
    Starting,
    Healthy,
    Degraded,
    Failed,
    Stopped,
}

impl HealthState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Starting => "starting",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

impl ComputeAttachment {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse compute attachment: {}", e))
    }

    pub fn report(&self) {
        eprintln!("v86 compute: {} [{}]", self.id, self.name);
        eprintln!("  class:      {}", self.target.class.name());
        eprintln!("  artifact:   {} ({})", self.artifact.name, self.artifact.artifact_id);
        eprintln!("  target:     {} @ {}", self.target.target_id, self.target.location);
        eprintln!("  projection: {}", self.projection.summary());
        eprintln!("  snapshot:   {:?}", self.snapshot_mode);
        eprintln!("  health:     {}", self.health.name());
        if self.target.class.supports_snapshot() {
            eprintln!("  caps:       snapshot={} suspend={}",
                self.capabilities.snapshot_restore, self.capabilities.suspend_resume);
        }
    }
}

// ----------------------------------------------------------------
// Constructors for common patterns
// ----------------------------------------------------------------

static COMPUTE_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

fn generate_compute_id(name: &str) -> String {
    let seq = COMPUTE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seed = format!("compute:{}:{}:{}", name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis()).unwrap_or(0),
        seq);
    format!("cmp-{}", &blake3::hash(seed.as_bytes()).to_hex()[..12])
}

/// Create a native wasm compute attachment projected as a TCP endpoint.
pub fn native_tcp_service(
    name: &str,
    artifact_id: &str,
    guest_port: u16,
    host_endpoint: &str,
    protocol: &str,
) -> ComputeAttachment {
    ComputeAttachment {
        id: generate_compute_id(name),
        name: name.into(),
        artifact: ComputeArtifact {
            artifact_id: artifact_id.into(),
            name: name.into(),
            exports: vec![format!("{}:{}", protocol, guest_port)],
            imports: vec!["wasi:io".into(), "wasi:sockets".into()],
            format: "wasm-component".into(),
        },
        target: RuntimeTarget {
            target_id: "local-wasmtime".into(),
            class: ComputeClass::NativeWasm,
            location: "local".into(),
            limits: ResourceLimits::default(),
        },
        projection: ProjectionSpec::Network {
            guest_port,
            protocol: protocol.into(),
            host_endpoint: Some(host_endpoint.into()),
        },
        snapshot_mode: SnapshotMode::Weak,
        capabilities: ComputeCapabilities {
            console_streams: true,
            ..ComputeCapabilities::default()
        },
        health: HealthState::Unknown,
        metadata: BTreeMap::new(),
    }
}

/// Create a remote wasm compute attachment.
pub fn remote_tcp_service(
    name: &str,
    artifact_id: &str,
    endpoint: &str,
    guest_port: u16,
    protocol: &str,
) -> ComputeAttachment {
    ComputeAttachment {
        id: generate_compute_id(name),
        name: name.into(),
        artifact: ComputeArtifact {
            artifact_id: artifact_id.into(),
            name: name.into(),
            exports: vec![format!("{}:{}", protocol, guest_port)],
            imports: vec![],
            format: "wasm-component".into(),
        },
        target: RuntimeTarget {
            target_id: format!("remote:{}", endpoint),
            class: ComputeClass::RemoteWasm,
            location: endpoint.into(),
            limits: ResourceLimits::default(),
        },
        projection: ProjectionSpec::Network {
            guest_port,
            protocol: protocol.into(),
            host_endpoint: Some(endpoint.into()),
        },
        snapshot_mode: SnapshotMode::Weak,
        capabilities: ComputeCapabilities::default(),
        health: HealthState::Unknown,
        metadata: BTreeMap::new(),
    }
}

/// Create the x86 guest compute attachment (the v86 machine itself).
pub fn guest_x86_instance(name: &str, snapshot_id: &str) -> ComputeAttachment {
    ComputeAttachment {
        id: generate_compute_id(name),
        name: name.into(),
        artifact: ComputeArtifact {
            artifact_id: snapshot_id.into(),
            name: name.into(),
            exports: vec!["console".into(), "network".into()],
            imports: vec![],
            format: "v86-snapshot".into(),
        },
        target: RuntimeTarget {
            target_id: "local-v86".into(),
            class: ComputeClass::GuestX86,
            location: "local".into(),
            limits: ResourceLimits::default(),
        },
        projection: ProjectionSpec::None,
        snapshot_mode: SnapshotMode::Referential,
        capabilities: ComputeCapabilities {
            snapshot_restore: true,
            suspend_resume: true,
            block_devices: true,
            network_interfaces: true,
            console_streams: true,
            deterministic_replay: false,
        },
        health: HealthState::Unknown,
        metadata: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_class_properties() {
        assert!(ComputeClass::GuestX86.supports_snapshot());
        assert!(ComputeClass::GuestX86.supports_block_devices());
        assert!(ComputeClass::GuestX86.is_local());

        assert!(!ComputeClass::NativeWasm.supports_snapshot());
        assert!(!ComputeClass::NativeWasm.supports_block_devices());
        assert!(ComputeClass::NativeWasm.is_local());

        assert!(!ComputeClass::RemoteWasm.supports_snapshot());
        assert!(!ComputeClass::RemoteWasm.is_local());
    }

    #[test]
    fn projection_summary() {
        let net = ProjectionSpec::Network { guest_port: 5432, protocol: "postgres".into(), host_endpoint: Some("127.0.0.1:5432".into()) };
        assert_eq!(net.summary(), "tcp://guest:5432 → 127.0.0.1:5432 (postgres)");

        let sock = ProjectionSpec::UnixSocket { guest_path: "/run/db.sock".into() };
        assert!(sock.summary().contains("/run/db.sock"));

        let fs = ProjectionSpec::Filesystem { guest_path: "/data".into(), mode: "ro".into() };
        assert!(fs.summary().contains("/data"));
    }

    #[test]
    fn native_tcp_service_constructor() {
        let a = native_tcp_service("duckdb", "blake3:abc123", 5432, "127.0.0.1:5432", "postgres");
        assert_eq!(a.target.class, ComputeClass::NativeWasm);
        assert_eq!(a.target.location, "local");
        match &a.projection {
            ProjectionSpec::Network { guest_port, protocol, .. } => {
                assert_eq!(*guest_port, 5432);
                assert_eq!(protocol, "postgres");
            }
            _ => panic!("wrong projection type"),
        }
        assert!(!a.capabilities.snapshot_restore);
    }

    #[test]
    fn remote_service_constructor() {
        let a = remote_tcp_service("inference", "blake3:model1", "ml.example.com:8080", 8080, "http");
        assert_eq!(a.target.class, ComputeClass::RemoteWasm);
        assert!(!a.target.class.is_local());
        assert_eq!(a.target.location, "ml.example.com:8080");
    }

    #[test]
    fn guest_x86_has_full_capabilities() {
        let a = guest_x86_instance("dev-shell", "snap-001");
        assert_eq!(a.target.class, ComputeClass::GuestX86);
        assert!(a.capabilities.snapshot_restore);
        assert!(a.capabilities.block_devices);
        assert!(a.capabilities.network_interfaces);
        assert!(a.capabilities.console_streams);
        assert_eq!(a.snapshot_mode, SnapshotMode::Referential);
    }

    #[test]
    fn attachment_json_roundtrip() {
        let a = native_tcp_service("db", "blake3:hash", 3306, "127.0.0.1:3306", "mysql");
        let json = a.to_json();
        let parsed = ComputeAttachment::from_json(&json).unwrap();
        assert_eq!(parsed.name, "db");
        assert_eq!(parsed.target.class, ComputeClass::NativeWasm);
    }

    #[test]
    fn projection_mapping_validates_no_loopback() {
        let m = ProjectionMapping::new("127.0.0.1", 5432, "127.0.0.1:5432", "postgres");
        assert!(m.validate().is_err());

        let m2 = ProjectionMapping::new("192.168.100.1", 5432, "127.0.0.1:5432", "postgres");
        assert!(m2.validate().is_ok());
    }

    #[test]
    fn projection_table_lookup() {
        let table = ProjectionTable {
            mappings: vec![
                ProjectionMapping::new("192.168.100.1", 5432, "127.0.0.1:5432", "postgres"),
                ProjectionMapping::new("192.168.100.2", 8080, "10.1.0.50:8080", "http"),
            ],
        };
        assert!(table.lookup("192.168.100.1", 5432).is_some());
        assert!(table.lookup("192.168.100.2", 8080).is_some());
        assert!(table.lookup("192.168.100.3", 9090).is_none());
        assert!(table.lookup_by_port(5432).is_some());
    }

    #[test]
    fn projection_table_validates() {
        let table = ProjectionTable {
            mappings: vec![
                ProjectionMapping::new("192.168.100.1", 5432, "127.0.0.1:5432", "ok"),
                ProjectionMapping::new("127.0.0.1", 3306, "127.0.0.1:3306", "bad"),
            ],
        };
        let result = table.validate();
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().len(), 1);
    }
}
