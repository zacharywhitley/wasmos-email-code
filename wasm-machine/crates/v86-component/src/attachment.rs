//! S3 — Unified attachment and binding model.
//!
//! An attachment is the universal primitive for connecting external
//! resources to a machine. Disk, NIC, and future resource classes
//! (external compute, filesystem mounts) all use the same model:
//!
//!   Attachment = resource_id + binding_spec + resolution_policy
//!
//! Resolution phases:
//!   1. Snapshot time: capture resource references
//!   2. Restore planning: resolve all bindings BEFORE execution
//!   3. Activation: attach devices with resolved bindings
//!
//! Binding states:
//!   Unbound → Resolving → Bound | Failed | Degraded

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Resource class
// ----------------------------------------------------------------

/// What kind of external resource this attachment refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceClass {
    /// Durable block storage (S1).
    BlockStorage,
    /// Network interface (S2).
    Network,
    /// External service projected into guest (S4).
    Projection,
    /// External compute (S5).
    Compute,
    /// Guest-visible hierarchical storage surface (F1).
    Filesystem,
    /// Local inter-component coordination channel (I1).
    Ipc,
    /// Brokered WebAuthn (FIDO2) assertion surface (A1).
    Webauthn,
}

impl ResourceClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::BlockStorage => "block-storage",
            Self::Network => "network",
            Self::Projection => "projection",
            Self::Compute => "compute",
            Self::Filesystem => "filesystem",
            Self::Ipc => "ipc",
            Self::Webauthn => "webauthn",
        }
    }

    /// Whether this class represents durable state.
    pub fn is_durable(&self) -> bool {
        matches!(self, Self::BlockStorage | Self::Filesystem)
    }

    /// Whether this class represents a live interaction surface.
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Network | Self::Projection | Self::Compute | Self::Ipc | Self::Webauthn)
    }

    /// Whether this class represents a hierarchical storage surface.
    pub fn is_hierarchical(&self) -> bool {
        matches!(self, Self::Filesystem)
    }

    /// Whether this class represents a local coordination surface.
    pub fn is_local_channel(&self) -> bool {
        matches!(self, Self::Ipc)
    }
}

// ----------------------------------------------------------------
// Resolution policy
// ----------------------------------------------------------------

/// What to do when a binding cannot be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionPolicy {
    /// Must resolve or execution is refused.
    Required,
    /// Try to resolve; degrade gracefully if unavailable.
    Optional,
    /// Try to resolve; warn but continue regardless.
    BestEffort,
}

impl ResolutionPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::BestEffort => "best-effort",
        }
    }
}

// ----------------------------------------------------------------
// Binding spec
// ----------------------------------------------------------------

/// How to bind a resource — backend-specific parameters.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BindingSpec {
    /// Block storage: path to backing file, attach mode.
    BlockStorage {
        backing_path: String,
        mode: String,  // "rw", "ro", "cow"
    },
    /// Network: backend type + parameters.
    Network {
        backend: String,  // "off", "loopback", "responder", "gateway"
        bridge_ip: String,
    },
    /// External compute — execution realized outside the guest.
    ///
    /// Doctrine: compute attachments are external execution substrates.
    /// The guest sees the result as a service or capability, not as a
    /// local process. Restore replays the realization plan, not remote
    /// execution state.
    Compute {
        /// Where execution is realized (runtime URL, cluster endpoint, "local").
        endpoint: String,
        /// What artifact runs (content-addressed component identity).
        component: String,
        /// Entry surface / capability contract (e.g., "wasi:http/handler").
        #[serde(default)]
        interface: String,
        /// Execution configuration (key-value pairs).
        #[serde(default)]
        config: std::collections::BTreeMap<String, String>,
    },
    /// Filesystem — guest-visible hierarchical storage surface (F1).
    ///
    /// Distinct from block storage: the guest sees a file hierarchy,
    /// not a raw block device. Backing can be host directory, synthetic,
    /// remote, or compute-provided.
    Filesystem {
        /// Backing type: "host-directory", "synthetic", "remote", "compute".
        backing: String,
        /// Source path or identifier (host path, alias, endpoint URL).
        source: String,
        /// Guest mountpoint (e.g., "/mnt/share", "/cfg").
        mount_point: String,
        /// Access mode: "ro" or "rw".
        mode: String,
        /// Whether to create the backing if it doesn't exist.
        #[serde(default)]
        create: bool,
    },
    /// Local IPC channel — guest-visible local service endpoint (I1).
    ///
    /// Not network-routed. Not a file unless file semantics are intended.
    /// A local coordination surface for service endpoints, control
    /// sockets, and guest ↔ compute bridges.
    Ipc {
        /// Guest-visible endpoint path (e.g., "/run/control.sock").
        endpoint: String,
        /// Channel kind: "stream" or "message".
        kind: String,
        /// What backs this endpoint: "host-service", "compute", "synthetic".
        target: String,
        /// Target source (host socket path, compute attachment name, etc.).
        target_source: String,
        /// Channel mode: "request-response" or "raw-stream".
        #[serde(default)]
        mode: String,
    },
    /// Projected service — guest TCP endpoint mapped to host service.
    /// S4.4: projections are first-class attachments.
    Projection {
        /// Guest-visible IP (must NOT be loopback).
        guest_ip: String,
        /// Guest-visible port.
        guest_port: u16,
        /// Host-side endpoint (IP:port).
        host_endpoint: String,
        /// Protocol hint.
        protocol: String,
    },
    /// WebAuthn (FIDO2) brokered assertion (A1).
    ///
    /// Two modes:
    ///   - "user-consent" — controld pushes challenge to admitting user's browser;
    ///     user taps their authenticator; assertion flows back.
    ///   - "device-key" — host holds a per-machine credential and signs without
    ///     human interaction. Same crypto shape, no live-user requirement.
    ///
    /// The guest requests an assertion via the `webmachine:webauthn/webauthn-broker`
    /// WIT interface; the mode is chosen by policy (never by the guest).
    Webauthn {
        /// FIDO2 relying-party id (e.g., "example.com").
        relying_party: String,
        /// Allowed origins the assertion is valid against.
        #[serde(default)]
        allowed_origins: Vec<String>,
        /// "user-consent" or "device-key".
        mode: String,
        /// Where the credential material lives.
        /// "user-authenticator" (UserConsent), "host-key-file", "host-vtpm".
        credential_source: String,
        /// Backend-specific config (key file path, vTPM slot, etc.).
        #[serde(default)]
        source_config: BTreeMap<String, String>,
        /// Whether user approval is required per-assertion.
        #[serde(default)]
        requires_approval: bool,
    },
}

impl BindingSpec {
    pub fn class(&self) -> ResourceClass {
        match self {
            Self::BlockStorage { .. } => ResourceClass::BlockStorage,
            Self::Network { .. } => ResourceClass::Network,
            Self::Filesystem { .. } => ResourceClass::Filesystem,
            Self::Ipc { .. } => ResourceClass::Ipc,
            Self::Projection { .. } => ResourceClass::Projection,
            Self::Compute { .. } => ResourceClass::Compute,
            Self::Webauthn { .. } => ResourceClass::Webauthn,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::BlockStorage { backing_path, mode } =>
                format!("block:{} ({})", backing_path, mode),
            Self::Network { backend, bridge_ip } =>
                format!("net:{} ({})", backend, bridge_ip),
            Self::Filesystem { backing, source, mount_point, mode, .. } =>
                format!("fs:{} ({}) → {} ({})", backing, source, mount_point, mode),
            Self::Ipc { endpoint, kind, target, target_source, mode } =>
                format!("ipc:{} ({}:{}) → {} ({})", endpoint, kind, mode, target_source, target),
            Self::Compute { endpoint, component, interface, .. } => {
                let iface = if interface.is_empty() { "" } else { interface.as_str() };
                if iface.is_empty() {
                    format!("compute:{} → {}", component, endpoint)
                } else {
                    format!("compute:{} → {} ({})", component, endpoint, iface)
                }
            }
            Self::Projection { guest_ip, guest_port, host_endpoint, protocol } =>
                format!("proj:{}:{} → {} ({})", guest_ip, guest_port, host_endpoint, protocol),
            Self::Webauthn { relying_party, mode, credential_source, .. } =>
                format!("webauthn:{} ({}, src={})", relying_party, mode, credential_source),
        }
    }
}

// ----------------------------------------------------------------
// Binding state
// ----------------------------------------------------------------

/// Current resolution state of an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BindingState {
    /// Not yet resolved.
    Unbound,
    /// Resolution in progress.
    Resolving,
    /// Successfully bound to a resource.
    Bound,
    /// Resolution failed — resource unavailable.
    Failed,
    /// Partially resolved — operating in degraded mode.
    Degraded,
}

impl BindingState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unbound => "unbound",
            Self::Resolving => "resolving",
            Self::Bound => "bound",
            Self::Failed => "failed",
            Self::Degraded => "degraded",
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Bound | Self::Degraded)
    }
}

// ----------------------------------------------------------------
// Realization requirement
// ----------------------------------------------------------------

/// What the resolver requires of a backing resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RealizationRequirement {
    /// Backing resource must already exist.
    MustExist,
    /// Backing resource may be created if absent.
    CreateIfAbsent,
    /// Backing is a logical name — resolver maps it to a concrete path.
    LogicalName,
    /// No backing needed (ephemeral / in-memory).
    None,
}

// ----------------------------------------------------------------
// Attachment
// ----------------------------------------------------------------

/// A single external resource attachment.
///
/// Carries both the **requested** binding (intent from snapshot/config)
/// and the **resolved** binding (what the resolver actually mapped to).
/// These may differ due to overrides, portability, or environment changes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    /// Stable resource identifier (disk-xxx, nic-xxx, etc.).
    pub resource_id: String,
    /// Human-friendly name.
    pub name: String,
    /// Resource class.
    pub class: ResourceClass,
    /// Requested binding — what the snapshot/config asks for.
    pub requested: BindingSpec,
    /// Resolved binding — what the resolver actually mapped to.
    /// None until resolution completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<BindingSpec>,
    /// What to do on resolution failure.
    pub policy: ResolutionPolicy,
    /// What the resolver requires of the backing resource.
    #[serde(default)]
    pub realization: RealizationRequirement,
    /// Current binding state.
    pub state: BindingState,
    /// Guest-visible device hint ("sda", "eth0", etc.).
    pub guest_device: String,
    /// Resolution error detail (if Failed or Degraded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Whether this binding was overridden at restore time.
    #[serde(default)]
    pub overridden: bool,
}

impl Default for RealizationRequirement {
    fn default() -> Self { Self::MustExist }
}

impl Attachment {
    /// The effective binding — resolved if available, otherwise requested.
    pub fn effective_binding(&self) -> &BindingSpec {
        self.resolved.as_ref().unwrap_or(&self.requested)
    }

    pub fn report(&self) {
        let override_tag = if self.overridden { " [override]" } else { "" };
        eprintln!(
            "  {} [{}] {} policy={} state={}{} → {}",
            self.resource_id, self.name,
            self.class.name(), self.policy.name(), self.state.name(),
            override_tag,
            self.effective_binding().summary(),
        );
        if self.resolved.is_some() && self.resolved != Some(self.requested.clone()) {
            eprintln!("    requested: {}", self.requested.summary());
        }
        if let Some(ref e) = self.error {
            eprintln!("    error: {}", e);
        }
    }
}

// ----------------------------------------------------------------
// AttachmentManifest — the set for a machine/snapshot
// ----------------------------------------------------------------

/// All attachments for a machine state.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttachmentManifest {
    pub attachments: Vec<Attachment>,
}

impl AttachmentManifest {
    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty()
    }

    pub fn by_class(&self, class: ResourceClass) -> Vec<&Attachment> {
        self.attachments.iter().filter(|a| a.class == class).collect()
    }

    pub fn report(&self) {
        if self.attachments.is_empty() {
            eprintln!("v86 attachments: (none)");
            return;
        }
        eprintln!("v86 attachments: {} total", self.attachments.len());
        for a in &self.attachments {
            a.report();
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Resolver
// ----------------------------------------------------------------

/// Resolve all attachments: check that bindings can be satisfied.
/// Returns the manifest with updated binding states.
/// Apply overrides to an attachment manifest.
/// Format: "resource_id:field=value,resource_id:field=value"
pub fn apply_overrides(manifest: &mut AttachmentManifest, overrides: &str) {
    for spec in overrides.split(',') {
        let spec = spec.trim();
        if spec.is_empty() { continue; }
        // Parse: resource_id:field=value
        let parts: Vec<&str> = spec.splitn(2, ':').collect();
        if parts.len() != 2 { continue; }
        let resource_id = parts[0];
        let kv: Vec<&str> = parts[1].splitn(2, '=').collect();
        if kv.len() != 2 { continue; }
        let (field, value) = (kv[0], kv[1]);

        for att in &mut manifest.attachments {
            if att.resource_id == resource_id || att.name == resource_id {
                let mut new_binding = att.requested.clone();
                match &mut new_binding {
                    BindingSpec::BlockStorage { ref mut backing_path, ref mut mode } => {
                        match field {
                            "path" => *backing_path = value.into(),
                            "mode" => *mode = value.into(),
                            _ => continue,
                        }
                    }
                    BindingSpec::Network { ref mut backend, ref mut bridge_ip } => {
                        match field {
                            "backend" => *backend = value.into(),
                            "bridge_ip" => *bridge_ip = value.into(),
                            _ => continue,
                        }
                    }
                    BindingSpec::Compute { ref mut endpoint, ref mut component, ref mut interface, ref mut config } => {
                        match field {
                            "endpoint" => *endpoint = value.into(),
                            "component" => *component = value.into(),
                            "interface" => *interface = value.into(),
                            _ => { config.insert(field.into(), value.into()); }
                        }
                    }
                    BindingSpec::Filesystem { ref mut backing, ref mut source, ref mut mount_point, ref mut mode, ref mut create } => {
                        match field {
                            "backing" => *backing = value.into(),
                            "source" => *source = value.into(),
                            "mount_point" => *mount_point = value.into(),
                            "mode" => *mode = value.into(),
                            "create" => *create = value == "true",
                            _ => continue,
                        }
                    }
                    BindingSpec::Ipc { ref mut endpoint, ref mut kind, ref mut target, ref mut target_source, ref mut mode } => {
                        match field {
                            "endpoint" => *endpoint = value.into(),
                            "kind" => *kind = value.into(),
                            "target" => *target = value.into(),
                            "target_source" => *target_source = value.into(),
                            "mode" => *mode = value.into(),
                            _ => continue,
                        }
                    }
                    BindingSpec::Projection { ref mut guest_ip, ref mut guest_port, ref mut host_endpoint, ref mut protocol } => {
                        match field {
                            "guest_ip" => *guest_ip = value.into(),
                            "guest_port" => *guest_port = value.parse().unwrap_or(0),
                            "host_endpoint" => *host_endpoint = value.into(),
                            "protocol" => *protocol = value.into(),
                            _ => continue,
                        }
                    }
                    BindingSpec::Webauthn { ref mut relying_party, ref mut mode, ref mut credential_source, ref mut requires_approval, ref mut source_config, .. } => {
                        match field {
                            "relying_party" => *relying_party = value.into(),
                            "mode" => *mode = value.into(),
                            "credential_source" => *credential_source = value.into(),
                            "requires_approval" => *requires_approval = value == "true",
                            _ => { source_config.insert(field.into(), value.into()); }
                        }
                    }
                }
                att.requested = new_binding;
                att.overridden = true;
            }
        }
    }
}

/// Resolve all attachments. Sets `resolved` binding and state.
/// Respects `realization` requirement for storage checks.
pub fn resolve_attachments(manifest: &mut AttachmentManifest) -> ResolutionPlan {
    let resolved_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_default();

    let mut results = Vec::new();

    for attachment in &mut manifest.attachments {
        attachment.state = BindingState::Resolving;

        let check = match &attachment.requested {
            BindingSpec::BlockStorage { backing_path, .. } => {
                match attachment.realization {
                    RealizationRequirement::MustExist => {
                        if backing_path.is_empty() {
                            Err("no backing path specified".into())
                        } else if std::path::Path::new(backing_path).exists() {
                            Ok(())
                        } else {
                            Err(format!("backing file not found: {}", backing_path))
                        }
                    }
                    RealizationRequirement::CreateIfAbsent => {
                        // Always OK — file will be created at activation.
                        Ok(())
                    }
                    RealizationRequirement::LogicalName => {
                        // TODO: resolve logical name to concrete path.
                        Ok(())
                    }
                    RealizationRequirement::None => Ok(()),
                }
            }
            BindingSpec::Network { .. } => Ok(()),
            BindingSpec::Filesystem { mount_point, backing, source, .. } => {
                if mount_point.is_empty() {
                    Err("filesystem mount_point is required".into())
                } else if backing.is_empty() {
                    Err("filesystem backing type is required".into())
                } else if backing == "host-directory" && source.is_empty() {
                    Err("host-directory filesystem requires a source path".into())
                } else if backing == "host-directory" {
                    match attachment.realization {
                        RealizationRequirement::MustExist => {
                            if std::path::Path::new(source).is_dir() {
                                Ok(())
                            } else {
                                Err(format!("host directory not found: {}", source))
                            }
                        }
                        _ => Ok(()),
                    }
                } else {
                    Ok(())
                }
            }
            BindingSpec::Ipc { endpoint, kind, target, .. } => {
                if endpoint.is_empty() {
                    Err("IPC endpoint path is required".into())
                } else if kind.is_empty() {
                    Err("IPC channel kind is required".into())
                } else if target.is_empty() {
                    Err("IPC target type is required".into())
                } else {
                    Ok(())
                }
            }
            BindingSpec::Projection { guest_ip, guest_port, host_endpoint, .. } => {
                if guest_ip.starts_with("127.") {
                    Err(format!("loopback {} rejected as projection target", guest_ip))
                } else if *guest_port == 0 {
                    Err("projection guest_port must be non-zero".into())
                } else if host_endpoint.is_empty() {
                    Err("projection host_endpoint required".into())
                } else {
                    Ok(())
                }
            }
            BindingSpec::Compute { endpoint, .. } => {
                if endpoint.is_empty() {
                    Err("no compute endpoint specified".into())
                } else {
                    Ok(())
                }
            }
            BindingSpec::Webauthn { relying_party, mode, credential_source, .. } => {
                if relying_party.is_empty() {
                    Err("webauthn relying_party is required".into())
                } else if mode != "user-consent" && mode != "device-key" {
                    Err(format!("webauthn mode must be 'user-consent' or 'device-key', got '{}'", mode))
                } else if credential_source.is_empty() {
                    Err("webauthn credential_source is required".into())
                } else {
                    Ok(())
                }
            }
        };

        let (state, error) = match check {
            Ok(()) => {
                attachment.resolved = Some(attachment.requested.clone());
                (BindingState::Bound, None)
            }
            Err(reason) => {
                match attachment.policy {
                    ResolutionPolicy::Required =>
                        (BindingState::Failed, Some(reason)),
                    ResolutionPolicy::Optional | ResolutionPolicy::BestEffort =>
                        (BindingState::Degraded, Some(reason)),
                }
            }
        };

        attachment.state = state;
        attachment.error = error.clone();

        results.push(AttachmentResult {
            resource_id: attachment.resource_id.clone(),
            name: attachment.name.clone(),
            class: attachment.class,
            policy: attachment.policy,
            state,
            source: crate::resolve::ResolutionSource::Direct, // basic resolver uses direct
            requested: attachment.requested.summary(),
            resolved: attachment.resolved.as_ref().map(|b| b.summary()),
            error,
            overridden: attachment.overridden,
        });
    }

    let bound = results.iter().filter(|r| r.state == BindingState::Bound).count() as u32;
    let degraded = results.iter().filter(|r| r.state == BindingState::Degraded).count() as u32;
    let failed = results.iter().filter(|r| r.state == BindingState::Failed).count() as u32;
    let blocked = failed > 0;

    ResolutionPlan {
        total: results.len() as u32,
        bound,
        degraded,
        failed,
        blocked,
        resolved_at,
        results,
    }
}

/// Per-attachment resolution result — fully self-describing.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AttachmentResult {
    pub resource_id: String,
    /// Human-friendly name (e.g., "projection.database").
    pub name: String,
    /// Resource class.
    pub class: ResourceClass,
    /// Policy that governed this binding.
    pub policy: ResolutionPolicy,
    /// Resolution state.
    pub state: BindingState,
    /// How this binding was resolved (provenance).
    pub source: crate::resolve::ResolutionSource,
    /// What was requested (summary string).
    pub requested: String,
    /// What was resolved (summary string, if bound).
    pub resolved: Option<String>,
    /// Error detail (if failed or degraded).
    pub error: Option<String>,
    /// Whether an override was applied.
    pub overridden: bool,
}

impl AttachmentResult {
    /// Human-readable explanation of this binding decision.
    pub fn explain(&self) -> String {
        let mut parts = Vec::new();
        parts.push(format!("{} [{}]", self.resource_id, self.name));
        parts.push(format!("  class:    {}", self.class.name()));
        parts.push(format!("  policy:   {}", self.policy.name()));
        parts.push(format!("  state:    {}", self.state.name()));
        parts.push(format!("  source:   {}", self.source.name()));
        parts.push(format!("  requested: {}", self.requested));
        if let Some(ref r) = self.resolved {
            parts.push(format!("  resolved:  {}", r));
        }
        if self.overridden {
            parts.push("  [OVERRIDDEN at restore time]".into());
        }
        if let Some(ref e) = self.error {
            parts.push(format!("  reason:   {}", e));
        }
        parts.join("\n")
    }
}

/// Complete resolution plan — emitted before activation.
/// Machine-readable, diffable, auditable.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ResolutionPlan {
    pub total: u32,
    pub bound: u32,
    pub degraded: u32,
    pub failed: u32,
    pub blocked: bool,
    pub resolved_at: String,
    pub results: Vec<AttachmentResult>,
}

impl ResolutionPlan {
    /// Per-class breakdown.
    pub fn class_summary(&self) -> std::collections::BTreeMap<String, (u32, u32, u32)> {
        let mut map = std::collections::BTreeMap::new();
        for r in &self.results {
            let entry = map.entry(r.class.name().into()).or_insert((0u32, 0u32, 0u32));
            match r.state {
                BindingState::Bound => entry.0 += 1,
                BindingState::Degraded => entry.1 += 1,
                BindingState::Failed => entry.2 += 1,
                _ => {}
            }
        }
        map
    }

    /// Full explain output for all attachments.
    /// Short summary to stderr.
    pub fn report(&self) {
        eprintln!(
            "v86 resolve: {}/{} bound, {} degraded, {} failed{}",
            self.bound, self.total, self.degraded, self.failed,
            if self.blocked { " — BLOCKED" } else { "" },
        );
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "Resolution Plan: {}/{} bound, {} degraded, {} failed{}",
            self.bound, self.total, self.degraded, self.failed,
            if self.blocked { " — BLOCKED" } else { "" },
        ));
        lines.push(format!("Resolved at: {}", self.resolved_at));
        for (class, (b, d, f)) in self.class_summary() {
            lines.push(format!("  {}: {} bound, {} degraded, {} failed", class, b, d, f));
        }
        lines.push(String::new());
        for r in &self.results {
            lines.push(r.explain());
            lines.push(String::new());
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Conversion helpers — from S1/S2 types
// ----------------------------------------------------------------

/// Create an attachment from a DiskManifest.
pub fn from_disk(disk: &crate::disk::DiskManifest, policy: ResolutionPolicy) -> Attachment {
    Attachment {
        resource_id: disk.id.clone(),
        name: disk.name.clone(),
        class: ResourceClass::BlockStorage,
        requested: BindingSpec::BlockStorage {
            backing_path: disk.backing_path.clone(),
            mode: disk.mode.name().into(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: "sda".into(),
        error: None,
        resolved: None,
        realization: RealizationRequirement::default(),
        overridden: false,
    }
}

/// Create an attachment from a NicManifest.
pub fn from_nic(nic: &crate::nic::NicManifest, policy: ResolutionPolicy) -> Attachment {
    Attachment {
        resource_id: nic.id.clone(),
        name: nic.name.clone(),
        class: ResourceClass::Network,
        requested: BindingSpec::Network {
            backend: nic.backend.name().into(),
            bridge_ip: nic.bridge_ip.clone(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: "eth0".into(),
        error: None,
        resolved: None,
        realization: RealizationRequirement::default(),
        overridden: false,
    }
}

/// Create an attachment from a ProjectionMapping.
pub fn from_projection(
    mapping: &crate::compute::ProjectionMapping,
    policy: ResolutionPolicy,
) -> Attachment {
    Attachment {
        resource_id: format!("proj-{}:{}", mapping.guest_ip, mapping.guest_port),
        name: format!("projection.{}", mapping.protocol),
        class: ResourceClass::Projection,
        requested: BindingSpec::Projection {
            guest_ip: mapping.guest_ip.clone(),
            guest_port: mapping.guest_port,
            host_endpoint: mapping.host_endpoint.clone(),
            protocol: mapping.protocol.clone(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: format!("tcp:{}:{}", mapping.guest_ip, mapping.guest_port),
        error: None,
        resolved: None,
        realization: RealizationRequirement::None,
        overridden: false,
    }
}

/// Create an attachment from a compute specification.
pub fn from_compute(
    name: &str,
    endpoint: &str,
    component: &str,
    interface: &str,
    policy: ResolutionPolicy,
) -> Attachment {
    Attachment {
        resource_id: format!("compute-{}", name),
        name: format!("compute.{}", name),
        class: ResourceClass::Compute,
        requested: BindingSpec::Compute {
            endpoint: endpoint.into(),
            component: component.into(),
            interface: interface.into(),
            config: std::collections::BTreeMap::new(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: String::new(),
        error: None,
        resolved: None,
        realization: RealizationRequirement::None,
        overridden: false,
    }
}

/// Create an IPC attachment from specification.
pub fn from_ipc(
    name: &str,
    endpoint: &str,
    kind: &str,
    target: &str,
    target_source: &str,
    policy: ResolutionPolicy,
) -> Attachment {
    Attachment {
        resource_id: format!("ipc-{}", name),
        name: format!("ipc.{}", name),
        class: ResourceClass::Ipc,
        requested: BindingSpec::Ipc {
            endpoint: endpoint.into(),
            kind: kind.into(),
            target: target.into(),
            target_source: target_source.into(),
            mode: "raw-stream".into(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: String::new(),
        error: None,
        resolved: None,
        realization: RealizationRequirement::None,
        overridden: false,
    }
}

/// Create a filesystem attachment from specification.
pub fn from_filesystem(
    name: &str,
    backing: &str,
    source: &str,
    mount_point: &str,
    mode: &str,
    policy: ResolutionPolicy,
) -> Attachment {
    Attachment {
        resource_id: format!("fs-{}", name),
        name: format!("filesystem.{}", name),
        class: ResourceClass::Filesystem,
        requested: BindingSpec::Filesystem {
            backing: backing.into(),
            source: source.into(),
            mount_point: mount_point.into(),
            mode: mode.into(),
            create: false,
        },
        policy,
        state: BindingState::Unbound,
        guest_device: String::new(),
        error: None,
        resolved: None,
        realization: RealizationRequirement::None,
        overridden: false,
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_class_properties() {
        assert!(ResourceClass::BlockStorage.is_durable());
        assert!(!ResourceClass::BlockStorage.is_live());
        assert!(!ResourceClass::Network.is_durable());
        assert!(ResourceClass::Network.is_live());
    }

    #[test]
    fn attachment_roundtrip() {
        let a = Attachment {
            resource_id: "disk-abc".into(),
            name: "data".into(),
            class: ResourceClass::BlockStorage,
            requested: BindingSpec::BlockStorage {
                backing_path: "/tmp/data.img".into(),
                mode: "rw".into(),
            },
            policy: ResolutionPolicy::Required,
            state: BindingState::Unbound,
            guest_device: "sda".into(),
            error: None,
            resolved: None,
            realization: RealizationRequirement::default(),
            overridden: false,
        };
        let json = serde_json::to_string(&a).unwrap();
        let parsed: Attachment = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.resource_id, "disk-abc");
        assert_eq!(parsed.class, ResourceClass::BlockStorage);
    }

    #[test]
    fn resolve_required_missing_blocks() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "disk-missing".into(),
                name: "data".into(),
                class: ResourceClass::BlockStorage,
                requested: BindingSpec::BlockStorage {
                    backing_path: "/nonexistent/path.img".into(),
                    mode: "rw".into(),
                },
                policy: ResolutionPolicy::Required,
                state: BindingState::Unbound,
                guest_device: "sda".into(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::default(),
                overridden: false,
            }],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(result.blocked);
        assert_eq!(result.failed, 1);
        assert_eq!(manifest.attachments[0].state, BindingState::Failed);
    }

    #[test]
    fn resolve_optional_missing_degrades() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "disk-opt".into(),
                name: "cache".into(),
                class: ResourceClass::BlockStorage,
                requested: BindingSpec::BlockStorage {
                    backing_path: "/nonexistent/cache.img".into(),
                    mode: "cow".into(),
                },
                policy: ResolutionPolicy::Optional,
                state: BindingState::Unbound,
                guest_device: "sdb".into(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::default(),
                overridden: false,
            }],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(!result.blocked);
        assert_eq!(result.degraded, 1);
        assert_eq!(manifest.attachments[0].state, BindingState::Degraded);
    }

    #[test]
    fn resolve_network_always_binds() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "nic-eth0".into(),
                name: "eth0".into(),
                class: ResourceClass::Network,
                requested: BindingSpec::Network {
                    backend: "responder".into(),
                    bridge_ip: "10.0.0.1".into(),
                },
                policy: ResolutionPolicy::Optional,
                state: BindingState::Unbound,
                guest_device: "eth0".into(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::default(),
                overridden: false,
            }],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(!result.blocked);
        assert_eq!(result.bound, 1);
        assert_eq!(manifest.attachments[0].state, BindingState::Bound);
    }

    #[test]
    fn resolve_mixed_blocks_on_required_failure() {
        let tmp = std::env::temp_dir().join("v86-test-resolve.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        let mut manifest = AttachmentManifest {
            attachments: vec![
                Attachment {
                    resource_id: "disk-ok".into(),
                    name: "data".into(),
                    class: ResourceClass::BlockStorage,
                    requested: BindingSpec::BlockStorage {
                        backing_path: tmp.to_string_lossy().into(),
                        mode: "rw".into(),
                    },
                    policy: ResolutionPolicy::Required,
                    state: BindingState::Unbound,
                    guest_device: "sda".into(),
                    error: None,
                    resolved: None,
                    realization: RealizationRequirement::default(),
                    overridden: false,
                },
                Attachment {
                    resource_id: "nic-ok".into(),
                    name: "eth0".into(),
                    class: ResourceClass::Network,
                    requested: BindingSpec::Network {
                        backend: "loopback".into(),
                        bridge_ip: String::new(),
                    },
                    policy: ResolutionPolicy::Optional,
                    state: BindingState::Unbound,
                    guest_device: "eth0".into(),
                    error: None,
                    resolved: None,
                    realization: RealizationRequirement::default(),
                    overridden: false,
                },
                Attachment {
                    resource_id: "disk-bad".into(),
                    name: "missing".into(),
                    class: ResourceClass::BlockStorage,
                    requested: BindingSpec::BlockStorage {
                        backing_path: "/no/such/file.img".into(),
                        mode: "rw".into(),
                    },
                    policy: ResolutionPolicy::Required,
                    state: BindingState::Unbound,
                    guest_device: "sdb".into(),
                    error: None,
                    resolved: None,
                    realization: RealizationRequirement::default(),
                    overridden: false,
                },
            ],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(result.blocked);
        assert_eq!(result.bound, 2);  // disk-ok + nic-ok
        assert_eq!(result.failed, 1); // disk-bad
        assert_eq!(manifest.attachments[0].state, BindingState::Bound);
        assert_eq!(manifest.attachments[1].state, BindingState::Bound);
        assert_eq!(manifest.attachments[2].state, BindingState::Failed);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn from_disk_creates_attachment() {
        let disk = crate::disk::DiskManifest {
            id: "disk-test".into(),
            name: "data".into(),
            backing_path: "/tmp/data.img".into(),
            size_bytes: 4 << 20,
            bus: crate::disk::BusType::Ide,
            mode: crate::disk::DiskMode::ReadWrite,
            lifecycle: crate::disk::DiskLifecycle::External,
            content_digest: None,
            created_at: String::new(),
            metadata: BTreeMap::new(),
        };
        let a = from_disk(&disk, ResolutionPolicy::Required);
        assert_eq!(a.class, ResourceClass::BlockStorage);
        assert_eq!(a.policy, ResolutionPolicy::Required);
    }

    #[test]
    fn from_nic_creates_attachment() {
        let nic = crate::nic::default_ne2k();
        let a = from_nic(&nic, ResolutionPolicy::Optional);
        assert_eq!(a.class, ResourceClass::Network);
        assert_eq!(a.policy, ResolutionPolicy::Optional);
    }
}

    #[test]
    fn override_changes_requested_binding() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "disk-data".into(),
                name: "data".into(),
                class: ResourceClass::BlockStorage,
                requested: BindingSpec::BlockStorage {
                    backing_path: "/original/path.img".into(),
                    mode: "rw".into(),
                },
                policy: ResolutionPolicy::Required,
                state: BindingState::Unbound,
                guest_device: "sda".into(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::default(),
                overridden: false,
            }],
        };
        apply_overrides(&mut manifest, "disk-data:path=/new/path.img");
        assert!(manifest.attachments[0].overridden);
        match &manifest.attachments[0].requested {
            BindingSpec::BlockStorage { backing_path, .. } =>
                assert_eq!(backing_path, "/new/path.img"),
            _ => panic!("wrong binding type"),
        }
    }

    #[test]
    fn resolution_plan_has_per_attachment_results() {
        let tmp = std::env::temp_dir().join("v86-test-plan.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        let mut manifest = AttachmentManifest {
            attachments: vec![
                Attachment {
                    resource_id: "disk-ok".into(),
                    name: "data".into(),
                    class: ResourceClass::BlockStorage,
                    requested: BindingSpec::BlockStorage {
                        backing_path: tmp.to_string_lossy().into(),
                        mode: "rw".into(),
                    },
                    policy: ResolutionPolicy::Required,
                    state: BindingState::Unbound,
                    guest_device: "sda".into(),
                    error: None,
                    resolved: None,
                    realization: RealizationRequirement::MustExist,
                    overridden: false,
                },
                Attachment {
                    resource_id: "nic-eth0".into(),
                    name: "eth0".into(),
                    class: ResourceClass::Network,
                    requested: BindingSpec::Network {
                        backend: "loopback".into(),
                        bridge_ip: String::new(),
                    },
                    policy: ResolutionPolicy::BestEffort,
                    state: BindingState::Unbound,
                    guest_device: "eth0".into(),
                    error: None,
                    resolved: None,
                    realization: RealizationRequirement::None,
                    overridden: false,
                },
            ],
        };

        let plan = resolve_attachments(&mut manifest);
        assert_eq!(plan.total, 2);
        assert_eq!(plan.bound, 2);
        assert!(!plan.blocked);
        assert_eq!(plan.results.len(), 2);
        assert!(plan.results[0].resolved.is_some());
        assert!(!plan.resolved_at.is_empty());

        // Resolved bindings should be set
        assert!(manifest.attachments[0].resolved.is_some());
        assert!(manifest.attachments[1].resolved.is_some());

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn create_if_absent_does_not_fail() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "disk-new".into(),
                name: "new-disk".into(),
                class: ResourceClass::BlockStorage,
                requested: BindingSpec::BlockStorage {
                    backing_path: "/nonexistent/new.img".into(),
                    mode: "rw".into(),
                },
                policy: ResolutionPolicy::Required,
                state: BindingState::Unbound,
                guest_device: "sda".into(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::CreateIfAbsent,
                overridden: false,
            }],
        };
        let plan = resolve_attachments(&mut manifest);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
    }
