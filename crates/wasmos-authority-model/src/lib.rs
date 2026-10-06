//! Agent Environment Inspector — AuthoritySnapshot data model.
//!
//! The design brief §22 Slice 1 goal: the data model + effective-
//! authority calculation, with a WIT/API surface described but no
//! GUI. This crate ships the Rust types + computation. The WIT
//! world (`tegmentum:wasmmachine/inspect`) that §19 names consumes
//! these types; the CLI + Web UI live in sibling crates.
//!
//! # The central question the model answers
//!
//! > What can this agent see, what can it do, and what can it
//! > reach?
//!
//! # Composition
//!
//! ```text
//! configured authority (wasmos-side grants)
//!             ∩
//! platform authority  (platform adapter — e.g. Cosmonic)
//!             ∩
//! identity authority  (TegmentumIAM)
//!             ∩
//! policy authority    (FortuneCookie)
//!             ∩
//! session authority   (session-specific restrictions)
//!             =
//! EFFECTIVE AuthoritySnapshot
//! ```
//!
//! Each layer contributes an [`AuthorityContribution`]; the model
//! intersects them via [`AuthoritySnapshot::compose`]. Downstream
//! callers see only the composed snapshot.
//!
//! # What this crate explicitly does NOT ship
//!
//! - No GUI. (Slice 3.)
//! - No live FortuneCookie Z3 integration. (Slice 5.)
//! - No interactive consent UI. (Slice 6.)
//! - No I/O. The crate is pure types + computation so a test can
//!   build a snapshot without a running wasmos.

use std::collections::BTreeMap;

use thiserror::Error;

// ---------------------------------------------------------------
// Top-level snapshot
// ---------------------------------------------------------------

/// What an agent CAN SEE, DO, AND REACH — the whole product
/// surface in one struct. The CLI, the Web UI, and the inspect
/// WIT export all consume this.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AuthoritySnapshot {
    pub principal: Principal,
    pub classification: AuthorityClassification,
    pub filesystem: Vec<FilesystemGrant>,
    pub network: Vec<NetworkGrant>,
    pub capabilities: Vec<CapabilityGrant>,
    pub secrets: Vec<SecretGrant>,
    pub compute: Vec<ComputeGrant>,
    pub identity: IdentityState,
    pub policy: PolicyState,
    /// Diagnostic label for the deployment platform. Diagnostic
    /// ONLY — application logic must not branch on this.
    pub platform_label: String,
}

impl AuthoritySnapshot {
    /// Compose a snapshot from one or more [`AuthorityContribution`]s.
    /// The result's grants are the INTERSECTION of every
    /// contribution's grants.
    pub fn compose(
        principal: Principal,
        platform_label: String,
        identity: IdentityState,
        policy: PolicyState,
        contributions: &[AuthorityContribution],
    ) -> Self {
        let mut filesystem = contributions
            .first()
            .map(|c| c.filesystem.clone())
            .unwrap_or_default();
        let mut network: Option<Vec<NetworkGrant>> = contributions
            .first()
            .and_then(|c| c.network.clone());
        let mut capabilities = contributions
            .first()
            .map(|c| c.capabilities.clone())
            .unwrap_or_default();
        let mut secrets = contributions
            .first()
            .map(|c| c.secrets.clone())
            .unwrap_or_default();
        let mut compute = contributions
            .first()
            .map(|c| c.compute.clone())
            .unwrap_or_default();

        for c in contributions.iter().skip(1) {
            filesystem = intersect_fs(filesystem, &c.filesystem);
            network = intersect_network(network, c.network.clone());
            capabilities = intersect_cap(capabilities, &c.capabilities);
            secrets = intersect_secret(secrets, &c.secrets);
            compute = intersect_compute(compute, &c.compute);
        }
        let network = network.unwrap_or_default();

        let classification = classify(
            &filesystem,
            &network,
            &capabilities,
            &secrets,
            &compute,
        );

        AuthoritySnapshot {
            principal,
            classification,
            filesystem,
            network,
            capabilities,
            secrets,
            compute,
            identity,
            policy,
            platform_label,
        }
    }
}

/// A single layer's contribution to the final snapshot. Each
/// adapter / policy engine builds one of these and hands it to
/// [`AuthoritySnapshot::compose`]. The layer's own identity /
/// policy state is reported separately.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AuthorityContribution {
    pub filesystem: Vec<FilesystemGrant>,
    /// `None` means "I don't speak to network grants" — a layer
    /// that doesn't bound the network passes None and does not
    /// change the intersection. `Some(empty)` means "deny-all".
    pub network: Option<Vec<NetworkGrant>>,
    pub capabilities: Vec<CapabilityGrant>,
    pub secrets: Vec<SecretGrant>,
    pub compute: Vec<ComputeGrant>,
}

// ---------------------------------------------------------------
// Principal / identity
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Principal {
    /// `agent:claude-code/session/93F...`
    pub urn: String,
    /// Display name for the UI's title card.
    pub display: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IdentityState {
    pub machine_urn: String,
    pub agent_urn: String,
    pub session_urn: String,
    pub attestations: Vec<Attestation>,
    /// How the platform identified this workload (opaque hint;
    /// NEVER user-visible without translation).
    pub platform_identity_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Attestation {
    pub kind: String,
    pub subject: String,
    pub ok: bool,
}

// ---------------------------------------------------------------
// Policy state
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PolicyState {
    pub engine: String,
    pub status: PolicyStatus,
    pub rules_loaded: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PolicyStatus {
    Enforced,
    PermissiveWarnOnly,
    Disabled,
    Unknown,
}

// ---------------------------------------------------------------
// Grants
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FilesystemGrant {
    /// Guest-visible path ("/workspace", "/tmp").
    pub guest_path: String,
    pub read: bool,
    pub write: bool,
    pub persistence: Persistence,
    pub backing_label: String,
    pub granted_by: Vec<Layer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Persistence {
    Ephemeral,
    SessionPersistent,
    MachinePersistent,
    GloballyPersistent,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct NetworkGrant {
    /// Human-readable form the UI shows ("github.com").
    pub display: String,
    /// Canonical lookup key for intersect operations.
    pub host_match: String,
    pub ports: Vec<u16>,
    pub granted_by: Vec<Layer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CapabilityGrant {
    pub name: String,
    pub display: String,
    pub provider_label: String,
    pub granted_by: Vec<Layer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SecretGrant {
    pub name: String,
    pub display: String,
    /// NEVER a secret value. Only metadata.
    pub scope_hint: String,
    pub granted_by: Vec<Layer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ComputeGrant {
    pub kind: ComputeKind,
    pub display: String,
    pub isolation: ComputeIsolation,
    pub granted_by: Vec<Layer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ComputeKind {
    Wasm,
    NativeBuild,
    HostShell,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ComputeIsolation {
    /// Shares the agent process. UNRESTRICTED-adjacent — review.
    SharedProcess,
    /// Ephemeral VM / microVM.
    EphemeralVm,
    /// Dedicated worker pool, non-ephemeral.
    DedicatedPool,
    /// Native host shell. Dangerous ambient authority; a snapshot
    /// containing this will classify as UNRESTRICTED.
    HostAmbient,
}

/// Which contributing layer attributed a grant. Shown in the
/// Inspector's provenance view (§14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Layer {
    WasmMachine,
    Platform,
    Identity,
    Policy,
    Session,
}

// ---------------------------------------------------------------
// Classification
// ---------------------------------------------------------------

/// Deterministic classification — never a security score. Rules:
///
/// - `Unrestricted` iff any dangerous ambient authority is present
///   (host-shell compute, unscoped filesystem write to '/', etc.).
/// - `Elevated` iff `write` on more than two filesystem roots OR
///   compute includes `Gpu` OR capabilities count ≥ 10.
/// - `Minimal` iff zero write grants + ≤ one capability.
/// - `Restricted` is the default when none of the above fire.
/// - `Custom` is reserved for future opt-in profiles; the model
///   never emits it on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AuthorityClassification {
    Minimal,
    Restricted,
    Elevated,
    Unrestricted,
    Custom,
}

fn classify(
    fs: &[FilesystemGrant],
    _net: &[NetworkGrant],
    caps: &[CapabilityGrant],
    _secrets: &[SecretGrant],
    compute: &[ComputeGrant],
) -> AuthorityClassification {
    let has_host_shell = compute
        .iter()
        .any(|c| c.kind == ComputeKind::HostShell || c.isolation == ComputeIsolation::HostAmbient);
    let has_root_write = fs
        .iter()
        .any(|g| g.write && (g.guest_path == "/" || g.guest_path.is_empty()));
    if has_host_shell || has_root_write {
        return AuthorityClassification::Unrestricted;
    }
    let write_count = fs.iter().filter(|g| g.write).count();
    let has_gpu = compute.iter().any(|c| c.kind == ComputeKind::Gpu);
    if write_count > 2 || has_gpu || caps.len() >= 10 {
        return AuthorityClassification::Elevated;
    }
    if write_count == 0 && caps.len() <= 1 {
        return AuthorityClassification::Minimal;
    }
    AuthorityClassification::Restricted
}

// ---------------------------------------------------------------
// Events (§18)
// ---------------------------------------------------------------

/// Capability-oriented runtime event (NOT syscall-oriented).
/// Drives the Activity view in the Inspector. Downstream code
/// that doesn't care about events can ignore this type.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AuthorityEvent {
    CapabilityInvoked { capability: String, timestamp_ms: u64 },
    FilesystemAccessed {
        path: String,
        mode: FilesystemAccessMode,
        timestamp_ms: u64,
    },
    NetworkRequested {
        host: String,
        allowed: bool,
        timestamp_ms: u64,
    },
    SecretRequested { secret: String, timestamp_ms: u64 },
    PolicyEvaluated {
        subject: String,
        decision: PolicyDecision,
        timestamp_ms: u64,
    },
    AuthorityDenied { reason: String, timestamp_ms: u64 },
    AuthorityGranted { capability: String, timestamp_ms: u64 },
    IdentityChanged { new_principal_urn: String, timestamp_ms: u64 },
    WorkloadStarted { timestamp_ms: u64 },
    WorkloadStopped { timestamp_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FilesystemAccessMode {
    Read,
    Write,
    Create,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PolicyDecision {
    Allow,
    Deny,
}

// ---------------------------------------------------------------
// Errors
// ---------------------------------------------------------------

#[derive(Debug, Error)]
pub enum AuthorityError {
    #[error("authority model: {0}")]
    Other(String),
}

// ---------------------------------------------------------------
// Intersect helpers
// ---------------------------------------------------------------

fn intersect_fs(
    base: Vec<FilesystemGrant>,
    other: &[FilesystemGrant],
) -> Vec<FilesystemGrant> {
    let mut by_path: BTreeMap<String, FilesystemGrant> = BTreeMap::new();
    for g in base {
        by_path.insert(g.guest_path.clone(), g);
    }
    let mut out = Vec::new();
    for g in other {
        if let Some(existing) = by_path.get(&g.guest_path) {
            let mut granted_by = existing.granted_by.clone();
            for layer in &g.granted_by {
                if !granted_by.contains(layer) {
                    granted_by.push(*layer);
                }
            }
            out.push(FilesystemGrant {
                guest_path: existing.guest_path.clone(),
                read: existing.read && g.read,
                write: existing.write && g.write,
                persistence: strictest_persistence(existing.persistence, g.persistence),
                backing_label: existing.backing_label.clone(),
                granted_by,
            });
        }
    }
    out
}

fn strictest_persistence(a: Persistence, b: Persistence) -> Persistence {
    let rank = |p: Persistence| match p {
        Persistence::Ephemeral => 0,
        Persistence::SessionPersistent => 1,
        Persistence::MachinePersistent => 2,
        Persistence::GloballyPersistent => 3,
    };
    if rank(a) <= rank(b) {
        a
    } else {
        b
    }
}

fn intersect_network(
    base: Option<Vec<NetworkGrant>>,
    other: Option<Vec<NetworkGrant>>,
) -> Option<Vec<NetworkGrant>> {
    match (base, other) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => {
            let mut by_match: BTreeMap<String, NetworkGrant> = BTreeMap::new();
            for g in a {
                by_match.insert(g.host_match.clone(), g);
            }
            let mut out = Vec::new();
            for g in b {
                if let Some(existing) = by_match.get(&g.host_match) {
                    let mut granted_by = existing.granted_by.clone();
                    for layer in &g.granted_by {
                        if !granted_by.contains(layer) {
                            granted_by.push(*layer);
                        }
                    }
                    out.push(NetworkGrant {
                        display: existing.display.clone(),
                        host_match: existing.host_match.clone(),
                        ports: intersect_ports(&existing.ports, &g.ports),
                        granted_by,
                    });
                }
            }
            Some(out)
        }
    }
}

fn intersect_ports(a: &[u16], b: &[u16]) -> Vec<u16> {
    if a.is_empty() {
        return b.to_vec();
    }
    if b.is_empty() {
        return a.to_vec();
    }
    let aa: std::collections::BTreeSet<_> = a.iter().collect();
    let bb: std::collections::BTreeSet<_> = b.iter().collect();
    aa.intersection(&bb).map(|p| **p).collect()
}

fn intersect_cap(
    base: Vec<CapabilityGrant>,
    other: &[CapabilityGrant],
) -> Vec<CapabilityGrant> {
    let mut by_name: BTreeMap<String, CapabilityGrant> = BTreeMap::new();
    for g in base {
        by_name.insert(g.name.clone(), g);
    }
    let mut out = Vec::new();
    for g in other {
        if let Some(existing) = by_name.get(&g.name) {
            let mut granted_by = existing.granted_by.clone();
            for layer in &g.granted_by {
                if !granted_by.contains(layer) {
                    granted_by.push(*layer);
                }
            }
            out.push(CapabilityGrant {
                granted_by,
                ..existing.clone()
            });
        }
    }
    out
}

fn intersect_secret(
    base: Vec<SecretGrant>,
    other: &[SecretGrant],
) -> Vec<SecretGrant> {
    let mut by_name: BTreeMap<String, SecretGrant> = BTreeMap::new();
    for g in base {
        by_name.insert(g.name.clone(), g);
    }
    let mut out = Vec::new();
    for g in other {
        if let Some(existing) = by_name.get(&g.name) {
            let mut granted_by = existing.granted_by.clone();
            for layer in &g.granted_by {
                if !granted_by.contains(layer) {
                    granted_by.push(*layer);
                }
            }
            out.push(SecretGrant {
                granted_by,
                ..existing.clone()
            });
        }
    }
    out
}

fn intersect_compute(
    base: Vec<ComputeGrant>,
    other: &[ComputeGrant],
) -> Vec<ComputeGrant> {
    let mut by_kind: BTreeMap<String, ComputeGrant> = BTreeMap::new();
    for g in base {
        by_kind.insert(format!("{:?}", g.kind), g);
    }
    let mut out = Vec::new();
    for g in other {
        let key = format!("{:?}", g.kind);
        if let Some(existing) = by_kind.get(&key) {
            let mut granted_by = existing.granted_by.clone();
            for layer in &g.granted_by {
                if !granted_by.contains(layer) {
                    granted_by.push(*layer);
                }
            }
            out.push(ComputeGrant {
                granted_by,
                ..existing.clone()
            });
        }
    }
    out
}

// ---------------------------------------------------------------
// Tests
// ---------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str) -> Principal {
        Principal {
            urn: format!("agent:{name}/session/test"),
            display: name.into(),
        }
    }

    fn ident() -> IdentityState {
        IdentityState {
            machine_urn: "wasmmachine:test".into(),
            agent_urn: "agent:claude-code".into(),
            session_urn: "session:test".into(),
            attestations: vec![Attestation {
                kind: "image".into(),
                subject: "wasmmachine:test".into(),
                ok: true,
            }],
            platform_identity_hint: None,
        }
    }

    fn pol() -> PolicyState {
        PolicyState {
            engine: "fortunecookie".into(),
            status: PolicyStatus::Enforced,
            rules_loaded: 42,
        }
    }

    fn contrib(network: Option<Vec<NetworkGrant>>) -> AuthorityContribution {
        AuthorityContribution {
            filesystem: Vec::new(),
            network,
            capabilities: Vec::new(),
            secrets: Vec::new(),
            compute: Vec::new(),
        }
    }

    #[test]
    fn empty_compose_classifies_minimal() {
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "local".into(),
            ident(),
            pol(),
            &[AuthorityContribution::default()],
        );
        assert_eq!(snap.classification, AuthorityClassification::Minimal);
    }

    #[test]
    fn host_shell_grant_forces_unrestricted() {
        let a = AuthorityContribution {
            compute: vec![ComputeGrant {
                kind: ComputeKind::HostShell,
                display: "Host shell".into(),
                isolation: ComputeIsolation::HostAmbient,
                granted_by: vec![Layer::WasmMachine],
            }],
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "local".into(),
            ident(),
            pol(),
            &[a],
        );
        assert_eq!(snap.classification, AuthorityClassification::Unrestricted);
    }

    #[test]
    fn root_write_forces_unrestricted() {
        let a = AuthorityContribution {
            filesystem: vec![FilesystemGrant {
                guest_path: "/".into(),
                read: true,
                write: true,
                persistence: Persistence::MachinePersistent,
                backing_label: "host".into(),
                granted_by: vec![Layer::WasmMachine],
            }],
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "local".into(),
            ident(),
            pol(),
            &[a],
        );
        assert_eq!(snap.classification, AuthorityClassification::Unrestricted);
    }

    #[test]
    fn intersect_filesystem_tightens_write() {
        let a = AuthorityContribution {
            filesystem: vec![FilesystemGrant {
                guest_path: "/workspace".into(),
                read: true,
                write: true,
                persistence: Persistence::MachinePersistent,
                backing_label: "zerofs".into(),
                granted_by: vec![Layer::WasmMachine],
            }],
            ..Default::default()
        };
        let b = AuthorityContribution {
            filesystem: vec![FilesystemGrant {
                guest_path: "/workspace".into(),
                read: true,
                write: false, // platform says read-only
                persistence: Persistence::MachinePersistent,
                backing_label: "zerofs".into(),
                granted_by: vec![Layer::Platform],
            }],
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "cosmonic-desktop".into(),
            ident(),
            pol(),
            &[a, b],
        );
        let g = &snap.filesystem[0];
        assert!(g.read);
        assert!(!g.write, "write collapses when any layer denies");
        assert!(g.granted_by.contains(&Layer::WasmMachine));
        assert!(g.granted_by.contains(&Layer::Platform));
    }

    #[test]
    fn intersect_network_none_means_deny_all() {
        // One layer has an opinion, the other doesn't — the
        // opinion wins. This differs from fs because empty
        // network grants legitimately mean deny-all; the
        // None/Some distinction captures "I'm not bounding
        // network at this layer".
        let a = contrib(Some(vec![NetworkGrant {
            display: "github.com".into(),
            host_match: "github.com".into(),
            ports: vec![443],
            granted_by: vec![Layer::WasmMachine],
        }]));
        let b = contrib(None);
        let snap = AuthoritySnapshot::compose(
            p("c"),
            "local".into(),
            ident(),
            pol(),
            &[a, b],
        );
        assert_eq!(snap.network.len(), 1);
    }

    #[test]
    fn intersect_network_both_present_takes_intersection() {
        let a = contrib(Some(vec![
            NetworkGrant {
                display: "github.com".into(),
                host_match: "github.com".into(),
                ports: vec![443],
                granted_by: vec![Layer::WasmMachine],
            },
            NetworkGrant {
                display: "crates.io".into(),
                host_match: "crates.io".into(),
                ports: vec![443],
                granted_by: vec![Layer::WasmMachine],
            },
        ]));
        let b = contrib(Some(vec![NetworkGrant {
            display: "crates.io".into(),
            host_match: "crates.io".into(),
            ports: vec![443],
            granted_by: vec![Layer::Platform],
        }]));
        let snap = AuthoritySnapshot::compose(
            p("c"),
            "cosmonic-desktop".into(),
            ident(),
            pol(),
            &[a, b],
        );
        assert_eq!(snap.network.len(), 1);
        assert_eq!(snap.network[0].host_match, "crates.io");
        assert!(snap.network[0].granted_by.contains(&Layer::WasmMachine));
        assert!(snap.network[0].granted_by.contains(&Layer::Platform));
    }

    #[test]
    fn two_write_roots_within_limits_classify_restricted() {
        // Two write roots is at the Elevated threshold boundary;
        // ≤2 stays Restricted.
        let a = AuthorityContribution {
            filesystem: vec![
                FilesystemGrant {
                    guest_path: "/workspace".into(),
                    read: true,
                    write: true,
                    persistence: Persistence::MachinePersistent,
                    backing_label: "x".into(),
                    granted_by: vec![Layer::WasmMachine],
                },
                FilesystemGrant {
                    guest_path: "/tmp".into(),
                    read: true,
                    write: true,
                    persistence: Persistence::Ephemeral,
                    backing_label: "x".into(),
                    granted_by: vec![Layer::WasmMachine],
                },
            ],
            capabilities: vec![CapabilityGrant {
                name: "git".into(),
                display: "Git".into(),
                provider_label: "wasmos-git".into(),
                granted_by: vec![Layer::WasmMachine],
            }],
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "local".into(),
            ident(),
            pol(),
            &[a],
        );
        assert_eq!(snap.classification, AuthorityClassification::Restricted);
    }

    #[test]
    fn gpu_grant_forces_elevated() {
        let a = AuthorityContribution {
            compute: vec![ComputeGrant {
                kind: ComputeKind::Gpu,
                display: "GPU".into(),
                isolation: ComputeIsolation::DedicatedPool,
                granted_by: vec![Layer::WasmMachine],
            }],
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "local".into(),
            ident(),
            pol(),
            &[a],
        );
        assert_eq!(snap.classification, AuthorityClassification::Elevated);
    }

    #[test]
    fn ten_capabilities_force_elevated() {
        let caps: Vec<CapabilityGrant> = (0..10)
            .map(|i| CapabilityGrant {
                name: format!("cap-{i}"),
                display: format!("Cap {i}"),
                provider_label: "p".into(),
                granted_by: vec![Layer::WasmMachine],
            })
            .collect();
        let a = AuthorityContribution {
            capabilities: caps,
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "local".into(),
            ident(),
            pol(),
            &[a],
        );
        assert_eq!(snap.classification, AuthorityClassification::Elevated);
    }

    #[test]
    fn provenance_accumulates_across_layers() {
        let a = AuthorityContribution {
            capabilities: vec![CapabilityGrant {
                name: "git".into(),
                display: "Git".into(),
                provider_label: "wasmos-git".into(),
                granted_by: vec![Layer::WasmMachine],
            }],
            ..Default::default()
        };
        let b = AuthorityContribution {
            capabilities: vec![CapabilityGrant {
                name: "git".into(),
                display: "Git".into(),
                provider_label: "wasmos-git".into(),
                granted_by: vec![Layer::Platform],
            }],
            ..Default::default()
        };
        let c = AuthorityContribution {
            capabilities: vec![CapabilityGrant {
                name: "git".into(),
                display: "Git".into(),
                provider_label: "wasmos-git".into(),
                granted_by: vec![Layer::Policy],
            }],
            ..Default::default()
        };
        let snap = AuthoritySnapshot::compose(
            p("claude"),
            "cosmonic-desktop".into(),
            ident(),
            pol(),
            &[a, b, c],
        );
        let g = &snap.capabilities[0];
        assert!(g.granted_by.contains(&Layer::WasmMachine));
        assert!(g.granted_by.contains(&Layer::Platform));
        assert!(g.granted_by.contains(&Layer::Policy));
    }

    #[test]
    fn strictest_persistence_picks_lowest_rank() {
        assert_eq!(
            strictest_persistence(
                Persistence::MachinePersistent,
                Persistence::Ephemeral
            ),
            Persistence::Ephemeral
        );
        assert_eq!(
            strictest_persistence(
                Persistence::GloballyPersistent,
                Persistence::SessionPersistent
            ),
            Persistence::SessionPersistent
        );
    }
}
