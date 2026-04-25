//! H1.2 — Machine start request and response schemas.
//!
//! The request is declarative: what machine, what resources,
//! what attachments, what policy. The host decides admission.

use std::collections::BTreeMap;

// ================================================================
// Start request
// ================================================================

/// Declarative request to start a WasmMachine instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartRequest {
    /// Machine reference.
    pub machine: MachineRef,
    /// Resource requirements.
    pub resources: ResourceRequest,
    /// Attachment declarations.
    #[serde(default)]
    pub attachments: AttachmentRequest,
    /// Execution policy.
    pub policy: PolicyRequest,
}

/// How the machine is referenced.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineRef {
    /// Machine image URI (e.g., "wasmmachine://machines/claude-code").
    pub image: String,
    /// Optional snapshot to resume from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// Target architecture.
    #[serde(default = "default_target")]
    pub target: String,
}

fn default_target() -> String { "x86-linux".into() }

/// Resource requirements.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResourceRequest {
    /// CPU cores.
    pub cpu: String,
    /// Memory (e.g., "2GiB").
    pub memory: String,
    /// Disk (e.g., "20GiB").
    pub disk: String,
    /// Network mode.
    pub network: String,
}

/// Attachment declarations.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AttachmentRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filesystem: Vec<FilesystemAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<SecretAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projections: Vec<ProjectionAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FilesystemAttachment {
    pub name: String,
    pub source: String,
    pub mount_point: String,
    pub mode: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SecretAttachment {
    pub name: String,
    pub scope: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectionAttachment {
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, String>,
}

/// Execution policy.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PolicyRequest {
    /// Trust level.
    pub trust: String,
    /// Maximum duration (e.g., "2h").
    pub duration: String,
    /// Allowed egress hosts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub egress: Vec<String>,
    /// Snapshot on exit.
    #[serde(default)]
    pub snapshot_on_exit: bool,
}

// ================================================================
// Start response
// ================================================================

/// Response to a start request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartResponse {
    /// Machine identity (content digest).
    pub machine_id: String,
    /// Instance identity (unique per start).
    pub instance_id: String,
    /// Current state.
    pub state: InstanceState,
    /// Control URL for this instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
    /// Console URL (if available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    /// Snapshot URL (if taken).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_url: Option<String>,
}

/// Instance states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceState {
    Admitted,
    Materializing,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
    Denied,
    Queued,
}

impl InstanceState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Stopped | Self::Failed | Self::Denied)
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

// ================================================================
// Validation
// ================================================================

#[derive(Debug, Clone)]
pub struct RequestValidation {
    pub valid: bool,
    pub errors: Vec<String>,
}

impl StartRequest {
    pub fn validate(&self) -> RequestValidation {
        let mut errors = Vec::new();

        if self.machine.image.is_empty() {
            errors.push("machine.image is required".into());
        }
        if self.resources.cpu.is_empty() {
            errors.push("resources.cpu is required".into());
        }
        if self.resources.memory.is_empty() {
            errors.push("resources.memory is required".into());
        }
        if self.policy.trust.is_empty() {
            errors.push("policy.trust is required".into());
        }
        if self.policy.duration.is_empty() {
            errors.push("policy.duration is required".into());
        }

        // Parse resource values
        if parse_size(&self.resources.memory).is_none() {
            errors.push(format!("invalid memory value: {}", self.resources.memory));
        }
        if parse_size(&self.resources.disk).is_none() && !self.resources.disk.is_empty() {
            errors.push(format!("invalid disk value: {}", self.resources.disk));
        }

        RequestValidation {
            valid: errors.is_empty(),
            errors,
        }
    }
}

/// Parse a human-readable size (e.g., "2GiB", "512MiB") to bytes.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.ends_with("GiB") {
        s[..s.len() - 3].trim().parse::<u64>().ok().map(|v| v * 1024 * 1024 * 1024)
    } else if s.ends_with("MiB") {
        s[..s.len() - 3].trim().parse::<u64>().ok().map(|v| v * 1024 * 1024)
    } else if s.ends_with("KiB") {
        s[..s.len() - 3].trim().parse::<u64>().ok().map(|v| v * 1024)
    } else if s.ends_with("GB") {
        s[..s.len() - 2].trim().parse::<u64>().ok().map(|v| v * 1_000_000_000)
    } else if s.ends_with("MB") {
        s[..s.len() - 2].trim().parse::<u64>().ok().map(|v| v * 1_000_000)
    } else {
        s.parse::<u64>().ok()
    }
}

// ================================================================
// Builder helpers
// ================================================================

/// Build a minimal start request.
pub fn minimal_request(image: &str) -> StartRequest {
    StartRequest {
        machine: MachineRef {
            image: image.into(),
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
    }
}

/// Build a developer start request.
pub fn developer_request(image: &str, egress: Vec<String>) -> StartRequest {
    StartRequest {
        machine: MachineRef {
            image: image.into(),
            snapshot: None,
            target: "x86-linux".into(),
        },
        resources: ResourceRequest {
            cpu: "2".into(),
            memory: "2GiB".into(),
            disk: "20GiB".into(),
            network: "egress-restricted".into(),
        },
        attachments: AttachmentRequest {
            tools: vec!["jq".into(), "ripgrep".into(), "git".into()],
            ..Default::default()
        },
        policy: PolicyRequest {
            trust: "strict".into(),
            duration: "2h".into(),
            egress,
            snapshot_on_exit: true,
        },
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_request_valid() {
        let req = minimal_request("wasmmachine://machines/hello");
        assert!(req.validate().valid);
    }

    #[test]
    fn developer_request_valid() {
        let req = developer_request(
            "wasmmachine://machines/claude-code",
            vec!["api.anthropic.com".into()],
        );
        assert!(req.validate().valid);
    }

    #[test]
    fn empty_image_rejected() {
        let mut req = minimal_request("");
        let v = req.validate();
        assert!(!v.valid);
        assert!(v.errors.iter().any(|e| e.contains("image")));
    }

    #[test]
    fn invalid_memory_rejected() {
        let mut req = minimal_request("test");
        req.resources.memory = "lots".into();
        assert!(!req.validate().valid);
    }

    #[test]
    fn parse_size_values() {
        assert_eq!(parse_size("2GiB"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("512MiB"), Some(512 * 1024 * 1024));
        assert_eq!(parse_size("128KiB"), Some(128 * 1024));
        assert_eq!(parse_size("1GB"), Some(1_000_000_000));
        assert_eq!(parse_size("100MB"), Some(100_000_000));
        assert_eq!(parse_size("1024"), Some(1024));
        assert_eq!(parse_size("nope"), None);
    }

    #[test]
    fn instance_state_terminal() {
        assert!(InstanceState::Stopped.is_terminal());
        assert!(InstanceState::Failed.is_terminal());
        assert!(InstanceState::Denied.is_terminal());
        assert!(!InstanceState::Running.is_terminal());
        assert!(!InstanceState::Admitted.is_terminal());
    }

    #[test]
    fn request_json_roundtrip() {
        let req = developer_request(
            "wasmmachine://machines/claude-code",
            vec!["api.anthropic.com".into()],
        );
        let json = serde_json::to_string_pretty(&req).unwrap();
        let parsed: StartRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.machine.image, req.machine.image);
        assert_eq!(parsed.policy.egress, req.policy.egress);
        assert!(parsed.policy.snapshot_on_exit);
    }

    #[test]
    fn response_json_roundtrip() {
        let resp = StartResponse {
            machine_id: "blake3:abc123".into(),
            instance_id: "wm-01J".into(),
            state: InstanceState::Admitted,
            control_url: Some("https://host01/machines/wm-01J".into()),
            console_url: None,
            snapshot_url: None,
        };
        let json = serde_json::to_string_pretty(&resp).unwrap();
        let parsed: StartResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.machine_id, "blake3:abc123");
        assert_eq!(parsed.state, InstanceState::Admitted);
    }

    #[test]
    fn json_deterministic() {
        let r1 = serde_json::to_string(&minimal_request("test")).unwrap();
        let r2 = serde_json::to_string(&minimal_request("test")).unwrap();
        assert_eq!(r1, r2);
    }
}
