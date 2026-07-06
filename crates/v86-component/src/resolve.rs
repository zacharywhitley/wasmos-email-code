//! S3.2 — Attachment naming, lookup, and environment-aware resolution.
//!
//! Logical names are the portable reference layer. Concrete paths,
//! endpoints, and backends are resolved at restore time through a
//! deterministic lookup chain:
//!
//!   1. Explicit override (V86_OVERRIDE_BINDING)
//!   2. Snapshot requested spec (inline binding)
//!   3. Logical name lookup (environment profile)
//!   4. Environment default
//!   5. Fail / degrade per policy
//!
//! Environment profiles map logical names to concrete realizations,
//! enabling the same snapshot to restore across different hosts,
//! CI systems, and remote runtimes.

use std::collections::BTreeMap;
use crate::attachment::*;

// ----------------------------------------------------------------
// Logical names
// ----------------------------------------------------------------

/// Canonical logical name conventions:
///
///   disk.rootfs       — primary boot/root filesystem
///   disk.data         — persistent data volume
///   disk.cache        — ephemeral cache
///   net.default       — primary network interface
///   net.management    — out-of-band management NIC
///   compute.default   — primary compute target
///
/// Names are dot-separated: class.role[.qualifier]

/// Parse a logical name into (class, role).
pub fn parse_logical_name(name: &str) -> Option<(&str, &str)> {
    let parts: Vec<&str> = name.splitn(2, '.').collect();
    if parts.len() == 2 { Some((parts[0], parts[1])) } else { None }
}

// ----------------------------------------------------------------
// Resolution provenance
// ----------------------------------------------------------------

/// How a binding was resolved — tracks the source of each decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionSource {
    /// Binding came directly from the snapshot/config (inline spec).
    Direct,
    /// Binding was overridden at restore time.
    Override,
    /// Binding was resolved via logical name lookup in a profile.
    Lookup,
    /// Binding came from an environment default.
    Default,
    /// Binding was synthesized by the resolver (e.g., auto-create).
    Synthesized,
    /// Resolution failed — no binding source found.
    Unresolved,
}

impl ResolutionSource {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Override => "override",
            Self::Lookup => "lookup",
            Self::Default => "default",
            Self::Synthesized => "synthesized",
            Self::Unresolved => "unresolved",
        }
    }
}

// ----------------------------------------------------------------
// Environment profile
// ----------------------------------------------------------------

/// An environment profile maps logical names to concrete bindings.
///
/// Profiles enable the same snapshot to restore in different
/// environments (local laptop, CI, remote cluster) by providing
/// environment-specific resource mappings.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct EnvironmentProfile {
    /// Profile name (e.g., "local", "ci", "production").
    pub name: String,
    /// Logical name → concrete binding spec.
    pub bindings: BTreeMap<String, BindingSpec>,
    /// Logical name → default realization requirement.
    #[serde(default)]
    pub realizations: BTreeMap<String, RealizationRequirement>,
}

impl EnvironmentProfile {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), ..Default::default() }
    }

    /// Add a binding for a logical name.
    pub fn bind(&mut self, logical_name: &str, spec: BindingSpec) {
        self.bindings.insert(logical_name.into(), spec);
    }

    /// Look up a binding by logical name.
    pub fn lookup(&self, logical_name: &str) -> Option<&BindingSpec> {
        self.bindings.get(logical_name)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse profile: {}", e))
    }
}

/// Built-in local development profile.
pub fn local_profile() -> EnvironmentProfile {
    let mut p = EnvironmentProfile::new("local");
    p.bind("disk.rootfs", BindingSpec::BlockStorage {
        backing_path: "/tmp/.webmachine/disks/rootfs.img".into(),
        mode: "ro".into(),
    });
    p.bind("disk.data", BindingSpec::BlockStorage {
        backing_path: "/tmp/.webmachine/disks/data.img".into(),
        mode: "rw".into(),
    });
    p.bind("net.default", BindingSpec::Network {
        backend: "responder".into(),
        bridge_ip: "10.0.0.1".into(),
    });
    p
}

// ----------------------------------------------------------------
// Enhanced resolver with lookup chain
// ----------------------------------------------------------------

/// Resolve an attachment manifest using the full lookup chain.
///
/// Resolution order per attachment:
///   1. If overridden → use override (source = Override)
///   2. If requested has concrete spec → use it (source = Direct)
///   3. If attachment has logical_name → look up in profile (source = Lookup)
///   4. If profile has environment default → use it (source = Default)
///   5. Otherwise → fail/degrade per policy (source = Unresolved)
pub fn resolve_with_profile(
    manifest: &mut AttachmentManifest,
    profile: Option<&EnvironmentProfile>,
    overrides: Option<&str>,
) -> ResolutionPlan {
    // Phase 1: apply overrides
    if let Some(ovr) = overrides {
        apply_overrides(manifest, ovr);
    }

    let resolved_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_default();

    let profile_name = profile.map(|p| p.name.clone()).unwrap_or_default();
    let mut results = Vec::new();

    for attachment in &mut manifest.attachments {
        attachment.state = BindingState::Resolving;

        // Determine resolution source and effective binding
        let (source, effective) = if attachment.overridden {
            // Step 1: override was applied
            (ResolutionSource::Override, Some(attachment.requested.clone()))
        } else if !is_empty_binding(&attachment.requested) {
            // Step 2: concrete inline spec
            (ResolutionSource::Direct, Some(attachment.requested.clone()))
        } else if let Some(prof) = profile {
            // Step 3: logical name lookup
            if let Some(spec) = prof.lookup(&attachment.name) {
                (ResolutionSource::Lookup, Some(spec.clone()))
            } else {
                // Step 4: try class-based default
                let class_default = format!("{}.default",
                    attachment.class.name().split('-').next().unwrap_or(""));
                if let Some(spec) = prof.lookup(&class_default) {
                    (ResolutionSource::Default, Some(spec.clone()))
                } else {
                    (ResolutionSource::Unresolved, None)
                }
            }
        } else {
            // Step 5: no profile, use inline if present
            if !is_empty_binding(&attachment.requested) {
                (ResolutionSource::Direct, Some(attachment.requested.clone()))
            } else {
                (ResolutionSource::Unresolved, None)
            }
        };

        // Validate the resolved binding
        let (state, error) = match &effective {
            Some(spec) => {
                let check = validate_binding(spec, attachment.realization);
                match check {
                    Ok(()) => {
                        attachment.resolved = Some(spec.clone());
                        (BindingState::Bound, None)
                    }
                    Err(reason) => match attachment.policy {
                        ResolutionPolicy::Required =>
                            (BindingState::Failed, Some(reason)),
                        _ => {
                            attachment.resolved = Some(spec.clone());
                            (BindingState::Degraded, Some(reason))
                        }
                    }
                }
            }
            None => match attachment.policy {
                ResolutionPolicy::Required =>
                    (BindingState::Failed, Some("no binding source found".into())),
                _ =>
                    (BindingState::Degraded, Some("no binding source found".into())),
            }
        };

        attachment.state = state;
        attachment.error = error.clone();

        results.push(EnrichedResult {
            resource_id: attachment.resource_id.clone(),
            name: attachment.name.clone(),
            state,
            source,
            requested: attachment.requested.summary(),
            resolved: attachment.resolved.as_ref().map(|b| b.summary()),
            error,
            overridden: attachment.overridden,
        });
    }

    let bound = results.iter().filter(|r| r.state == BindingState::Bound).count() as u32;
    let degraded = results.iter().filter(|r| r.state == BindingState::Degraded).count() as u32;
    let failed = results.iter().filter(|r| r.state == BindingState::Failed).count() as u32;

    ResolutionPlan {
        total: results.len() as u32,
        bound,
        degraded,
        failed,
        blocked: failed > 0,
        resolved_at,
        results: results.iter().enumerate().map(|(i, r)| {
            let att = &manifest.attachments[i];
            AttachmentResult {
                resource_id: r.resource_id.clone(),
                name: r.name.clone(),
                class: att.class,
                policy: att.policy,
                state: r.state,
                source: r.source,
                requested: r.requested.clone(),
                resolved: r.resolved.clone(),
                error: r.error.clone(),
                overridden: r.overridden,
            }
        }).collect(),
    }
}

/// Enriched per-attachment result with provenance.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EnrichedResult {
    pub resource_id: String,
    pub name: String,
    pub state: BindingState,
    pub source: ResolutionSource,
    pub requested: String,
    pub resolved: Option<String>,
    pub error: Option<String>,
    pub overridden: bool,
}

impl EnrichedResult {
    pub fn report(&self) {
        eprintln!(
            "  {} [{}] state={} source={} → {}",
            self.resource_id, self.name,
            self.state.name(), self.source.name(),
            self.resolved.as_deref().unwrap_or("(none)"),
        );
        if self.overridden {
            eprintln!("    requested: {}", self.requested);
        }
        if let Some(ref e) = self.error {
            eprintln!("    error: {}", e);
        }
    }
}

// ----------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------

/// Check if a binding spec has no concrete content.
fn is_empty_binding(spec: &BindingSpec) -> bool {
    match spec {
        BindingSpec::BlockStorage { backing_path, .. } => backing_path.is_empty(),
        BindingSpec::Network { backend, .. } => backend.is_empty(),
        BindingSpec::Filesystem { source, mount_point, .. } => source.is_empty() && mount_point.is_empty(),
        BindingSpec::Ipc { endpoint, target_source, .. } => endpoint.is_empty() && target_source.is_empty(),
        BindingSpec::Projection { host_endpoint, .. } => host_endpoint.is_empty(),
        BindingSpec::Compute { endpoint, .. } => endpoint.is_empty(),
        BindingSpec::Webauthn { relying_party, credential_source, .. } =>
            relying_party.is_empty() && credential_source.is_empty(),
    }
}

/// Validate a resolved binding against realization requirements.
fn validate_binding(spec: &BindingSpec, realization: RealizationRequirement) -> Result<(), String> {
    match spec {
        BindingSpec::BlockStorage { backing_path, .. } => {
            match realization {
                RealizationRequirement::MustExist => {
                    if backing_path.is_empty() {
                        Err("no backing path".into())
                    } else if std::path::Path::new(backing_path).exists() {
                        Ok(())
                    } else {
                        Err(format!("backing not found: {}", backing_path))
                    }
                }
                _ => Ok(()),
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
            } else if backing == "host-directory" && realization == RealizationRequirement::MustExist {
                if std::path::Path::new(source).is_dir() {
                    Ok(())
                } else {
                    Err(format!("host directory not found: {}", source))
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
                Err(format!(
                    "loopback {} is not a valid projection target",
                    guest_ip,
                ))
            } else if *guest_port == 0 {
                Err("projection guest_port must be non-zero".into())
            } else if host_endpoint.is_empty() {
                Err("projection host_endpoint must be specified".into())
            } else {
                Ok(())
            }
        }
        BindingSpec::Compute { endpoint, component, .. } => {
            if endpoint.is_empty() {
                Err("compute endpoint must be specified".into())
            } else if component.is_empty() {
                Err("compute component identity must be specified".into())
            } else {
                Ok(())
            }
        }
        BindingSpec::Webauthn { relying_party, mode, credential_source, .. } => {
            if relying_party.is_empty() {
                Err("webauthn relying_party must be specified".into())
            } else if mode != "user-consent" && mode != "device-key" {
                Err(format!("webauthn mode must be 'user-consent' or 'device-key', got '{}'", mode))
            } else if credential_source.is_empty() {
                Err("webauthn credential_source must be specified".into())
            } else if mode == "device-key" && credential_source == "user-authenticator" {
                Err("device-key mode cannot use user-authenticator source".into())
            } else if mode == "user-consent" && credential_source != "user-authenticator" {
                Err(format!("user-consent mode requires user-authenticator source, got '{}'", credential_source))
            } else {
                Ok(())
            }
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_attachment(name: &str, class: ResourceClass, spec: BindingSpec, policy: ResolutionPolicy) -> Attachment {
        Attachment {
            resource_id: format!("test-{}", name),
            name: name.into(),
            class,
            requested: spec,
            resolved: None,
            policy,
            realization: RealizationRequirement::default(),
            state: BindingState::Unbound,
            guest_device: String::new(),
            error: None,
            overridden: false,
        }
    }

    #[test]
    fn parse_logical_name_works() {
        assert_eq!(parse_logical_name("disk.data"), Some(("disk", "data")));
        assert_eq!(parse_logical_name("net.default"), Some(("net", "default")));
        assert_eq!(parse_logical_name("nope"), None);
    }

    #[test]
    fn profile_lookup() {
        let p = local_profile();
        assert!(p.lookup("disk.data").is_some());
        assert!(p.lookup("net.default").is_some());
        assert!(p.lookup("nonexistent").is_none());
    }

    #[test]
    fn resolve_direct_binding() {
        let tmp = std::env::temp_dir().join("v86-resolve-direct.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        let mut manifest = AttachmentManifest {
            attachments: vec![test_attachment(
                "disk.data",
                ResourceClass::BlockStorage,
                BindingSpec::BlockStorage {
                    backing_path: tmp.to_string_lossy().into(),
                    mode: "rw".into(),
                },
                ResolutionPolicy::Required,
            )],
        };

        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
        assert!(manifest.attachments[0].resolved.is_some());

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn resolve_via_profile_lookup() {
        let mut profile = EnvironmentProfile::new("test");
        let tmp = std::env::temp_dir().join("v86-resolve-lookup.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        profile.bind("disk.data", BindingSpec::BlockStorage {
            backing_path: tmp.to_string_lossy().into(),
            mode: "rw".into(),
        });

        // Attachment with empty backing — needs profile lookup
        let mut manifest = AttachmentManifest {
            attachments: vec![test_attachment(
                "disk.data",
                ResourceClass::BlockStorage,
                BindingSpec::BlockStorage {
                    backing_path: String::new(),
                    mode: "rw".into(),
                },
                ResolutionPolicy::Required,
            )],
        };
        manifest.attachments[0].realization = RealizationRequirement::MustExist;

        let plan = resolve_with_profile(&mut manifest, Some(&profile), None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn override_takes_precedence() {
        let tmp = std::env::temp_dir().join("v86-resolve-override.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        let mut manifest = AttachmentManifest {
            attachments: vec![test_attachment(
                "disk.data",
                ResourceClass::BlockStorage,
                BindingSpec::BlockStorage {
                    backing_path: "/original/path.img".into(),
                    mode: "rw".into(),
                },
                ResolutionPolicy::Required,
            )],
        };
        manifest.attachments[0].realization = RealizationRequirement::MustExist;

        let override_str = format!("disk.data:path={}", tmp.to_string_lossy());
        let plan = resolve_with_profile(&mut manifest, None, Some(&override_str));
        assert!(!plan.blocked);
        assert!(manifest.attachments[0].overridden);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn profile_json_roundtrip() {
        let p = local_profile();
        let json = p.to_json();
        let parsed = EnvironmentProfile::from_json(&json).unwrap();
        assert_eq!(parsed.name, "local");
        assert!(parsed.lookup("disk.data").is_some());
    }

    #[test]
    fn unresolved_required_blocks() {
        let mut manifest = AttachmentManifest {
            attachments: vec![test_attachment(
                "disk.missing",
                ResourceClass::BlockStorage,
                BindingSpec::BlockStorage {
                    backing_path: String::new(),
                    mode: "rw".into(),
                },
                ResolutionPolicy::Required,
            )],
        };

        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(plan.blocked);
        assert_eq!(plan.failed, 1);
    }

    #[test]
    fn network_always_resolves() {
        let mut manifest = AttachmentManifest {
            attachments: vec![test_attachment(
                "net.default",
                ResourceClass::Network,
                BindingSpec::Network {
                    backend: "responder".into(),
                    bridge_ip: "10.0.0.1".into(),
                },
                ResolutionPolicy::BestEffort,
            )],
        };

        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
    }

    #[test]
    fn projection_resolves_as_attachment() {
        let mapping = crate::compute::ProjectionMapping::new(
            "192.168.100.1", 5432, "127.0.0.1:5432", "postgres",
        );
        let att = crate::attachment::from_projection(&mapping, ResolutionPolicy::Required);
        assert_eq!(att.class, ResourceClass::Projection);
        assert!(matches!(att.requested, BindingSpec::Projection { .. }));

        let mut manifest = AttachmentManifest {
            attachments: vec![att],
        };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
    }

    #[test]
    fn projection_loopback_rejected_in_strict() {
        let mapping = crate::compute::ProjectionMapping::new(
            "127.0.0.1", 5432, "127.0.0.1:5432", "postgres",
        );
        let att = crate::attachment::from_projection(&mapping, ResolutionPolicy::Required);
        let mut manifest = AttachmentManifest {
            attachments: vec![att],
        };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(plan.blocked);
        assert_eq!(plan.failed, 1);
    }

    #[test]
    fn projection_loopback_degrades_when_optional() {
        let mapping = crate::compute::ProjectionMapping::new(
            "127.0.0.1", 5432, "127.0.0.1:5432", "postgres",
        );
        let mut att = crate::attachment::from_projection(&mapping, ResolutionPolicy::Optional);
        att.policy = ResolutionPolicy::Optional;
        let mut manifest = AttachmentManifest {
            attachments: vec![att],
        };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(!plan.blocked);
        assert_eq!(plan.degraded, 1);
    }

    #[test]
    fn projection_resolved_via_profile() {
        let mut profile = EnvironmentProfile::new("test");
        profile.bind("projection.database", BindingSpec::Projection {
            guest_ip: "192.168.100.1".into(),
            guest_port: 5432,
            host_endpoint: "10.1.0.50:5432".into(),
            protocol: "postgres".into(),
        });

        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "proj-db".into(),
                name: "projection.database".into(),
                class: ResourceClass::Projection,
                requested: BindingSpec::Projection {
                    guest_ip: String::new(),
                    guest_port: 0,
                    host_endpoint: String::new(),
                    protocol: String::new(),
                },
                policy: ResolutionPolicy::Required,
                state: BindingState::Unbound,
                guest_device: String::new(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::None,
                overridden: false,
            }],
        };

        let plan = resolve_with_profile(&mut manifest, Some(&profile), None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
        // The resolved binding should come from the profile
        assert!(manifest.attachments[0].resolved.is_some());
    }
}

    #[test]
    fn compute_direct_bind_resolves() {
        let att = crate::attachment::from_compute(
            "analytics", "cluster/primary", "sha256:abc", "wasi:http/handler",
            ResolutionPolicy::Required,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
        assert_eq!(manifest.attachments[0].class, ResourceClass::Compute);
    }

    #[test]
    fn compute_profile_lookup_resolves() {
        let mut profile = EnvironmentProfile::new("test");
        profile.bind("compute.analytics", BindingSpec::Compute {
            endpoint: "node-a/runtime-1".into(),
            component: "sha256:abc".into(),
            interface: "wasi:http/handler".into(),
            config: std::collections::BTreeMap::new(),
        });
        // Empty direct spec → needs profile
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "cmp-analytics".into(),
                name: "compute.analytics".into(),
                class: ResourceClass::Compute,
                requested: BindingSpec::Compute {
                    endpoint: String::new(),
                    component: String::new(),
                    interface: String::new(),
                    config: std::collections::BTreeMap::new(),
                },
                policy: ResolutionPolicy::Required,
                state: BindingState::Unbound,
                guest_device: String::new(),
                error: None,
                resolved: None,
                realization: RealizationRequirement::None,
                overridden: false,
            }],
        };
        let plan = resolve_with_profile(&mut manifest, Some(&profile), None);
        assert!(!plan.blocked);
        assert_eq!(plan.bound, 1);
        assert!(manifest.attachments[0].resolved.is_some());
    }

    #[test]
    fn compute_override_replaces_direct() {
        let att = crate::attachment::from_compute(
            "db", "original-endpoint", "sha256:abc", "",
            ResolutionPolicy::Required,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_with_profile(
            &mut manifest, None,
            Some("compute.db:endpoint=new-endpoint"),
        );
        assert!(!plan.blocked);
        assert!(manifest.attachments[0].overridden);
    }

    #[test]
    fn compute_missing_endpoint_required_blocks() {
        let att = crate::attachment::from_compute(
            "missing", "", "sha256:abc", "",
            ResolutionPolicy::Required,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(plan.blocked);
        assert_eq!(plan.failed, 1);
    }

    #[test]
    fn compute_missing_endpoint_optional_degrades() {
        let att = crate::attachment::from_compute(
            "optional", "", "sha256:abc", "",
            ResolutionPolicy::Optional,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(!plan.blocked);
        assert_eq!(plan.degraded, 1);
    }

    #[test]
    fn compute_missing_component_required_blocks() {
        let att = crate::attachment::from_compute(
            "nocomp", "cluster/primary", "", "",
            ResolutionPolicy::Required,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert!(plan.blocked);
        assert_eq!(plan.failed, 1);
    }

    #[test]
    fn compute_explain_shows_class_and_source() {
        let att = crate::attachment::from_compute(
            "explain-test", "endpoint-a", "sha256:xyz", "wasi:cli/run",
            ResolutionPolicy::Required,
        );
        let mut manifest = AttachmentManifest { attachments: vec![att] };
        let plan = resolve_with_profile(&mut manifest, None, None);
        assert_eq!(plan.results[0].class, ResourceClass::Compute);
        let explanation = plan.results[0].explain();
        assert!(explanation.contains("compute"));
        assert!(explanation.contains("required"));
        assert!(explanation.contains("bound"));
    }
