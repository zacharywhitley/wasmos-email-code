//! Cosmonic campaign C3 adapter.
//!
//! This is the ONE wasmos crate that may name Cosmonic / wasmCloud
//! specifics. Everything else in wasmos consumes platform-neutral
//! types from here. The campaign-brief §2.1 invariant depends on
//! this boundary staying intact.
//!
//! What this crate ships:
//!
//! - [`PlatformConstraints`] — the platform-neutral snapshot of what
//!   the current wasmCloud host grants this workload.
//! - [`Platform`] — identifies which deployment surface we're on
//!   (local host / Cosmonic Desktop / Cosmonic Control / unknown).
//! - A `cosmonic::detect` function that inspects `wasi:config` /
//!   runtime env to guess the platform at startup.
//! - Translation from Cosmonic-shape values into the neutral
//!   types the Inspector campaign's `AuthoritySnapshot` consumes.
//!
//! What this crate explicitly does NOT ship:
//!
//! - No kube-rs. The adapter never reaches the Kubernetes API.
//! - No wasmCloud control-plane client. The adapter only sees what
//!   the running component sees.
//! - No policy semantics. FortuneCookie remains the semantic
//!   engine; the adapter translates platform input into neutral
//!   constraints that FortuneCookie then intersects.

use std::collections::BTreeMap;

use thiserror::Error;

/// Which deployment platform the workload is running on. Diagnostic
/// output + reports may branch on this; application logic MUST
/// NOT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// Non-Cosmonic native wasmos host.
    LocalHost,
    /// Cosmonic Desktop.
    CosmonicDesktop,
    /// Cosmonic Control (any backing cluster — k3d, GKE, …).
    CosmonicControl,
    /// Platform-detection declined to label the environment.
    /// Treated identically to `LocalHost` by downstream code.
    Unknown,
}

impl Platform {
    pub fn is_cosmonic(&self) -> bool {
        matches!(
            self,
            Platform::CosmonicDesktop | Platform::CosmonicControl
        )
    }
    pub fn label(&self) -> &'static str {
        match self {
            Platform::LocalHost => "local",
            Platform::CosmonicDesktop => "cosmonic-desktop",
            Platform::CosmonicControl => "cosmonic-control",
            Platform::Unknown => "unknown",
        }
    }
}

/// Platform-neutral snapshot of grants + restrictions the current
/// host applies to this workload. The Inspector campaign's
/// `AuthoritySnapshot` is downstream of this.
#[derive(Debug, Clone, Default)]
pub struct PlatformConstraints {
    pub platform: PlatformIdentity,
    /// Outbound hostnames the host will admit. Empty means
    /// deny-all (campaign brief §9: Cosmonic default is
    /// deny-by-default). None means "unknown — platform didn't
    /// expose a definitive answer." Downstream MUST treat None
    /// as deny-all.
    pub allowed_hosts: Option<Vec<String>>,
    /// Filesystem roots the component has been granted via WASI
    /// preopens. Empty list is a legitimate "no filesystem."
    pub filesystem_roots: Vec<FilesystemRoot>,
    /// Non-sensitive config keys the host has made available via
    /// `wasi:config`. Values aren't stored here — the adapter
    /// resolves on demand so plaintext never sits in a snapshot.
    pub config_keys: Vec<String>,
    /// Secret handles the host has made available. Same no-value
    /// discipline as config_keys.
    pub secret_handles: Vec<String>,
    /// A string hint about the workload's identity as the platform
    /// sees it (e.g. a wasmCloud workload id). TegmentumIAM
    /// translates this into its own principal shape; the raw hint
    /// NEVER appears in user-facing output.
    pub platform_identity_hint: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PlatformIdentity {
    pub kind: Platform,
    /// Platform version string ("Cosmonic Desktop 0.4.2",
    /// "wasmCloud 1.6.0", …). Diagnostic only.
    pub version: Option<String>,
}

impl Default for Platform {
    fn default() -> Self {
        Platform::Unknown
    }
}

#[derive(Debug, Clone)]
pub struct FilesystemRoot {
    /// Guest-side path the preopen is mounted at ("/workspace").
    pub guest_path: String,
    pub read: bool,
    pub write: bool,
    /// Host-side backing kind, for diagnostics only. Downstream
    /// MUST NOT branch on this.
    pub backing_kind: FilesystemBackingKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesystemBackingKind {
    HostFilesystem,
    Volume,
    ZeroFs,
    EphemeralTmp,
    Unknown,
}

/// Trait every platform-detection path implements. The adapter
/// crate ships `cosmonic::EnvDetector`; test code can swap in
/// a mock without pulling cosmonic in.
pub trait Detector {
    fn detect(&self) -> Result<PlatformConstraints, AdapterError>;
}

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("adapter: {0}")]
    Other(String),
    #[error("adapter: config read: key={key} reason={reason}")]
    Config { key: String, reason: String },
    #[error("adapter: identity translate: {0}")]
    Identity(String),
}

/// Compose two constraints: the stricter of the two per field.
/// Used when wasmos core intersects the platform's answer with
/// its own grant policy. Order of arguments is left-biased for
/// `platform` labels (we prefer the leftmost's platform id for
/// diagnostics).
pub fn intersect(a: PlatformConstraints, b: PlatformConstraints) -> PlatformConstraints {
    PlatformConstraints {
        platform: a.platform,
        allowed_hosts: intersect_hosts(a.allowed_hosts, b.allowed_hosts),
        filesystem_roots: intersect_roots(a.filesystem_roots, b.filesystem_roots),
        config_keys: intersect_keys(a.config_keys, b.config_keys),
        secret_handles: intersect_keys(a.secret_handles, b.secret_handles),
        platform_identity_hint: a.platform_identity_hint.or(b.platform_identity_hint),
    }
}

fn intersect_hosts(a: Option<Vec<String>>, b: Option<Vec<String>>) -> Option<Vec<String>> {
    match (a, b) {
        // Either side saying "unknown" collapses to deny-all.
        (None, _) | (_, None) => None,
        (Some(a), Some(b)) => {
            let ab: std::collections::BTreeSet<_> =
                a.into_iter().collect();
            let bb: std::collections::BTreeSet<_> =
                b.into_iter().collect();
            Some(ab.intersection(&bb).cloned().collect())
        }
    }
}

fn intersect_roots(
    a: Vec<FilesystemRoot>,
    b: Vec<FilesystemRoot>,
) -> Vec<FilesystemRoot> {
    let mut by_path: BTreeMap<String, FilesystemRoot> = BTreeMap::new();
    for r in a {
        by_path.insert(r.guest_path.clone(), r);
    }
    let mut out = Vec::new();
    for r in b {
        if let Some(a_r) = by_path.get(&r.guest_path) {
            out.push(FilesystemRoot {
                guest_path: r.guest_path.clone(),
                // Intersect: both sides must grant the mode.
                read: a_r.read && r.read,
                write: a_r.write && r.write,
                // Backing kind is diagnostic — pick the second
                // (more specific) if present, else the first.
                backing_kind: if r.backing_kind == FilesystemBackingKind::Unknown {
                    a_r.backing_kind
                } else {
                    r.backing_kind
                },
            });
        }
    }
    out
}

fn intersect_keys(a: Vec<String>, b: Vec<String>) -> Vec<String> {
    let ab: std::collections::BTreeSet<_> = a.into_iter().collect();
    let bb: std::collections::BTreeSet<_> = b.into_iter().collect();
    ab.intersection(&bb).cloned().collect()
}

/// Cosmonic-specific detector + translators. The ONLY module
/// permitted to name Cosmonic / wasmCloud concepts by name.
pub mod cosmonic {
    use super::*;

    /// Platform-detection via environment variables + known
    /// wasmCloud `wasi:config` keys. The exact detection path
    /// evolves as we actually run on Desktop/Control — the C0
    /// compatibility-report records what the current Cosmonic
    /// version exposes, and this struct's implementation matches.
    ///
    /// Phase-C3 scaffold: naive env-only detection. Follow-up
    /// slices wire wasi:config lookups once C3 has recorded
    /// which keys Cosmonic actually publishes.
    pub struct EnvDetector;

    impl Detector for EnvDetector {
        fn detect(&self) -> Result<PlatformConstraints, AdapterError> {
            // Phase-C3 scaffold: a trio of env-var hints the
            // operator sets manually until wasi:config detection
            // lands. Enables testing the shape without a real
            // Cosmonic run yet.
            let kind = match std::env::var("WASMMACHINE_PLATFORM").as_deref() {
                Ok("cosmonic-desktop") => Platform::CosmonicDesktop,
                Ok("cosmonic-control") => Platform::CosmonicControl,
                Ok("local") => Platform::LocalHost,
                _ => Platform::Unknown,
            };
            let version = std::env::var("WASMMACHINE_PLATFORM_VERSION").ok();
            let platform_identity_hint =
                std::env::var("WASMMACHINE_PLATFORM_WORKLOAD_ID").ok();

            Ok(PlatformConstraints {
                platform: PlatformIdentity { kind, version },
                allowed_hosts: None,
                filesystem_roots: Vec::new(),
                config_keys: Vec::new(),
                secret_handles: Vec::new(),
                platform_identity_hint,
            })
        }
    }

    /// Default detector handle for most callers.
    pub fn default_detector() -> impl Detector {
        EnvDetector
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_label_stable() {
        assert_eq!(Platform::LocalHost.label(), "local");
        assert_eq!(Platform::CosmonicDesktop.label(), "cosmonic-desktop");
        assert_eq!(Platform::CosmonicControl.label(), "cosmonic-control");
        assert_eq!(Platform::Unknown.label(), "unknown");
    }

    #[test]
    fn is_cosmonic_covers_both_surfaces() {
        assert!(Platform::CosmonicDesktop.is_cosmonic());
        assert!(Platform::CosmonicControl.is_cosmonic());
        assert!(!Platform::LocalHost.is_cosmonic());
        assert!(!Platform::Unknown.is_cosmonic());
    }

    #[test]
    fn intersect_hosts_both_present() {
        let a = PlatformConstraints {
            allowed_hosts: Some(vec!["github.com".into(), "crates.io".into()]),
            ..Default::default()
        };
        let b = PlatformConstraints {
            allowed_hosts: Some(vec!["crates.io".into(), "api.anthropic.com".into()]),
            ..Default::default()
        };
        let out = intersect(a, b);
        assert_eq!(out.allowed_hosts.as_deref().unwrap(), ["crates.io"]);
    }

    #[test]
    fn intersect_hosts_none_collapses_to_deny_all() {
        let a = PlatformConstraints {
            allowed_hosts: Some(vec!["github.com".into()]),
            ..Default::default()
        };
        let b = PlatformConstraints {
            allowed_hosts: None,
            ..Default::default()
        };
        let out = intersect(a, b);
        assert!(
            out.allowed_hosts.is_none(),
            "unknown-side intersect must deny-all",
        );
    }

    #[test]
    fn intersect_filesystem_roots_tightens_modes() {
        let a = PlatformConstraints {
            filesystem_roots: vec![FilesystemRoot {
                guest_path: "/workspace".into(),
                read: true,
                write: true,
                backing_kind: FilesystemBackingKind::ZeroFs,
            }],
            ..Default::default()
        };
        let b = PlatformConstraints {
            filesystem_roots: vec![FilesystemRoot {
                guest_path: "/workspace".into(),
                read: true,
                write: false,
                backing_kind: FilesystemBackingKind::Volume,
            }],
            ..Default::default()
        };
        let out = intersect(a, b);
        let r = &out.filesystem_roots[0];
        assert!(r.read);
        assert!(!r.write, "write collapses when either side denies");
        assert_eq!(r.backing_kind, FilesystemBackingKind::Volume);
    }

    #[test]
    fn intersect_filesystem_roots_drops_non_overlapping_paths() {
        let a = PlatformConstraints {
            filesystem_roots: vec![FilesystemRoot {
                guest_path: "/workspace".into(),
                read: true,
                write: true,
                backing_kind: FilesystemBackingKind::ZeroFs,
            }],
            ..Default::default()
        };
        let b = PlatformConstraints {
            filesystem_roots: vec![FilesystemRoot {
                guest_path: "/tmp".into(),
                read: true,
                write: true,
                backing_kind: FilesystemBackingKind::EphemeralTmp,
            }],
            ..Default::default()
        };
        let out = intersect(a, b);
        assert!(
            out.filesystem_roots.is_empty(),
            "non-overlapping paths drop out of the intersection",
        );
    }

    #[test]
    fn env_detector_defaults_to_unknown() {
        let old = std::env::var("WASMMACHINE_PLATFORM").ok();
        std::env::remove_var("WASMMACHINE_PLATFORM");
        let got = cosmonic::EnvDetector.detect().unwrap();
        assert_eq!(got.platform.kind, Platform::Unknown);
        if let Some(v) = old {
            std::env::set_var("WASMMACHINE_PLATFORM", v);
        }
    }

    #[test]
    fn env_detector_sees_cosmonic_desktop_hint() {
        // Use a scoped guard pattern — tests on the same env var
        // run on separate threads in cargo test, so we snapshot +
        // restore.
        let old = std::env::var("WASMMACHINE_PLATFORM").ok();
        std::env::set_var("WASMMACHINE_PLATFORM", "cosmonic-desktop");
        let got = cosmonic::EnvDetector.detect().unwrap();
        assert_eq!(got.platform.kind, Platform::CosmonicDesktop);
        if let Some(v) = old {
            std::env::set_var("WASMMACHINE_PLATFORM", v);
        } else {
            std::env::remove_var("WASMMACHINE_PLATFORM");
        }
    }
}
