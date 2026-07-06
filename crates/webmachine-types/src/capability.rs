//! Capability manifest and model broker types — machine substrate.
//!
//! Any app (OpenClaw, coding agents, deployment tools) compiles its
//! execution plans into capability manifests. The daemon enforces them.
//! These are machine-level abstractions, not app-specific.

// ================================================================
// Capability manifest
// ================================================================

/// Capability manifest — what a machine instance is allowed to do.
/// Compiled from an app's plan after policy evaluation.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct CapabilityManifest {
    /// Filesystem access grants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filesystem: Vec<FilesystemGrant>,
    /// Command execution grants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandGrant>,
    /// Network access grants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network: Vec<NetworkGrant>,
    /// Repository access grants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repository: Vec<RepositoryGrant>,
    /// Model API access grants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model: Vec<ModelGrant>,
    /// WebAuthn (FIDO2) grants — assertion capability, per relying-party + mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub webauthn: Vec<WebauthnGrant>,
    /// Explicit denials (always takes precedence).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FilesystemGrant {
    pub path: String,
    pub mode: String, // "read", "write", "read-write"
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CommandGrant {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_args: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NetworkGrant {
    pub domain: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RepositoryGrant {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelGrant {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

/// How a WebAuthn assertion is produced for a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WebauthnMode {
    /// Broker pushes a challenge to the admitting user's browser; user taps their key.
    UserConsent,
    /// Host-held credential (per-machine or per-cell) signs without human interaction.
    DeviceKey,
}

/// Where the WebAuthn credential material lives.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub enum CredentialSource {
    /// Ed25519 key file managed by the host (DeviceKey mode).
    HostKeyFile { path: String },
    /// vTPM-backed key (DeviceKey mode, harder to exfiltrate).
    HostVtpm { slot: u32 },
    /// User's browser-attached authenticator (UserConsent mode).
    UserAuthenticator,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WebauthnGrant {
    /// FIDO2 relying-party identifier the machine may request assertions for.
    pub relying_party: String,
    /// Origins the assertion is valid against.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_origins: Vec<String>,
    pub mode: WebauthnMode,
    pub credential_source: CredentialSource,
    /// Whether user approval is required per-assertion (usually true for UserConsent).
    #[serde(default)]
    pub requires_approval: bool,
}

impl CapabilityManifest {
    /// Check if a specific capability is denied.
    pub fn is_denied(&self, capability: &str) -> bool {
        self.deny.iter().any(|d| d == capability || capability.starts_with(d))
    }

    /// Check if filesystem access to a path is granted.
    pub fn can_access_path(&self, path: &str, write: bool) -> bool {
        if self.is_denied("filesystem") {
            return false;
        }
        self.filesystem.iter().any(|g| {
            path_matches(&g.path, path) && (!write || g.mode != "read")
        })
    }

    /// Check if a command is allowed.
    pub fn can_execute(&self, command: &str) -> bool {
        if self.is_denied("command.exec") {
            return false;
        }
        self.commands.iter().any(|g| g.command == command || g.command == "*")
    }

    /// Check if WebAuthn assertions may be requested for a given relying-party.
    pub fn can_webauthn(&self, relying_party: &str) -> Option<&WebauthnGrant> {
        if self.is_denied("webauthn") {
            return None;
        }
        self.webauthn.iter().find(|g| g.relying_party == relying_party)
    }
}

fn path_matches(pattern: &str, path: &str) -> bool {
    if pattern.ends_with("/**") {
        let prefix = &pattern[..pattern.len() - 2]; // keep trailing /
        path.starts_with(prefix) || path == &prefix[..prefix.len().saturating_sub(1)]
    } else if pattern.ends_with("/*") {
        let prefix = &pattern[..pattern.len() - 1]; // keep trailing /
        path.starts_with(prefix) && !path[prefix.len()..].contains('/')
    } else {
        pattern == path
    }
}

// ================================================================
// Model broker types (machine substrate, not app-specific)
// ================================================================

/// Model budget for a machine instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelBudget {
    pub max_tokens: u64,
    pub max_cost_cents: u64,
    pub max_requests: u32,
    #[serde(default)]
    pub tokens_used: u64,
    #[serde(default)]
    pub cost_used_cents: u64,
    #[serde(default)]
    pub requests_made: u32,
}

impl ModelBudget {
    pub fn new(max_tokens: u64, max_cost_cents: u64, max_requests: u32) -> Self {
        Self { max_tokens, max_cost_cents, max_requests, tokens_used: 0, cost_used_cents: 0, requests_made: 0 }
    }

    pub fn is_exhausted(&self) -> bool {
        self.tokens_used >= self.max_tokens
            || self.cost_used_cents >= self.max_cost_cents
            || self.requests_made >= self.max_requests
    }

    pub fn record_usage(&mut self, tokens: u64, cost_cents: u64) {
        self.tokens_used += tokens;
        self.cost_used_cents += cost_cents;
        self.requests_made += 1;
    }
}

/// Model completion request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelRequest {
    pub model: String,
    pub messages: Vec<ModelMessage>,
    #[serde(default)]
    pub max_tokens: u32,
    #[serde(default)]
    pub temperature: f32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelMessage {
    pub role: String,
    pub content: String,
}

/// Model completion response.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelResponse {
    pub content: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
}

// ================================================================
// Audit transcript (machine-level, not app-specific)
// ================================================================

/// An audit transcript entry for a machine instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AuditEntry {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub kind: AuditKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuditKind {
    CapabilityGranted,
    CapabilityDenied,
    ToolInvoked,
    ToolCompleted,
    ModelRequested,
    ModelResponded,
    FilesystemAccess,
    CommandExecuted,
    NetworkAccess,
    PolicyViolation,
    WebauthnAssertRequested,
    WebauthnAssertGranted,
    WebauthnAssertDenied,
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_path_matching() {
        let manifest = CapabilityManifest {
            filesystem: vec![
                FilesystemGrant { path: "./repo/**".into(), mode: "read-write".into() },
                FilesystemGrant { path: "/tmp/*".into(), mode: "read".into() },
            ],
            ..Default::default()
        };

        assert!(manifest.can_access_path("./repo/src/main.rs", false));
        assert!(manifest.can_access_path("./repo/src/main.rs", true));
        assert!(!manifest.can_access_path("/etc/passwd", false));
        assert!(manifest.can_access_path("/tmp/foo", false));
        assert!(!manifest.can_access_path("/tmp/foo", true)); // read-only
    }

    #[test]
    fn capability_command_check() {
        let manifest = CapabilityManifest {
            commands: vec![
                CommandGrant { command: "npm test".into(), allowed_args: Vec::new() },
                CommandGrant { command: "git diff".into(), allowed_args: Vec::new() },
            ],
            ..Default::default()
        };

        assert!(manifest.can_execute("npm test"));
        assert!(manifest.can_execute("git diff"));
        assert!(!manifest.can_execute("rm -rf /"));
    }

    #[test]
    fn deny_takes_precedence() {
        let manifest = CapabilityManifest {
            commands: vec![CommandGrant { command: "*".into(), allowed_args: Vec::new() }],
            deny: vec!["command.exec".into()],
            ..Default::default()
        };

        assert!(!manifest.can_execute("anything")); // denied overrides wildcard grant
    }

    #[test]
    fn model_budget_exhaustion() {
        let mut budget = ModelBudget::new(10000, 100, 5);
        assert!(!budget.is_exhausted());
        budget.record_usage(5000, 50);
        assert!(!budget.is_exhausted());
        budget.record_usage(6000, 60); // exceeds token limit
        assert!(budget.is_exhausted());
    }

    #[test]
    fn webauthn_grant_lookup() {
        let manifest = CapabilityManifest {
            webauthn: vec![WebauthnGrant {
                relying_party: "example.com".into(),
                allowed_origins: vec!["https://example.com".into()],
                mode: WebauthnMode::DeviceKey,
                credential_source: CredentialSource::HostKeyFile { path: "/var/lib/webmachine/wa.key".into() },
                requires_approval: false,
            }],
            ..Default::default()
        };

        assert!(manifest.can_webauthn("example.com").is_some());
        assert!(manifest.can_webauthn("evil.com").is_none());

        let denied = CapabilityManifest {
            webauthn: manifest.webauthn.clone(),
            deny: vec!["webauthn".into()],
            ..Default::default()
        };
        assert!(denied.can_webauthn("example.com").is_none());
    }

    #[test]
    fn manifest_serializable() {
        let manifest = CapabilityManifest {
            filesystem: vec![FilesystemGrant { path: "src/**".into(), mode: "write".into() }],
            commands: vec![CommandGrant { command: "make".into(), allowed_args: vec!["-j4".into()] }],
            deny: vec!["secrets.read".into()],
            ..Default::default()
        };

        let json = serde_json::to_string(&manifest).unwrap();
        let parsed: CapabilityManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.deny, vec!["secrets.read"]);
    }
}
