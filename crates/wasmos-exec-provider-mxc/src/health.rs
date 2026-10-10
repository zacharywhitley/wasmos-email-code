//! Worker health self-test (follow-up plan track J, design brief §14).
//!
//! A worker is "healthy" only if it can:
//! - resolve the MXC Bubblewrap backend,
//! - enforce its advertised cgroup v2 controls,
//! - access the required rust toolchain path.
//!
//! `MxcProvider::startup_self_test()` runs these checks and returns a
//! structured report. Callers that MUST have enforcement available
//! (production deploys) refuse to serve on a non-healthy report.

use std::path::PathBuf;

use crate::cgroup;

/// Health-check facts collected at startup. The design brief §14
/// says: "On startup, the worker should run a bounded self-test and
/// reconcile any prior job state before accepting new work."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    /// `mxc_sdk::v1::available_backends()` reports Bubblewrap.
    pub bubblewrap_available: bool,
    /// cgroup v2 enforcement is actually usable on this host.
    pub cgroup_v2_enforceable: bool,
    /// A rust toolchain is reachable at the configured path.
    pub toolchain_reachable: Option<PathBuf>,
    /// Operator-friendly summary. One line per failed check.
    pub summary: Vec<String>,
}

impl HealthReport {
    /// True iff every mandatory check passed. The toolchain check
    /// is skipped — operators may legitimately ship a sandbox image
    /// with the toolchain baked in, in which case the host-side
    /// path is irrelevant.
    pub fn is_healthy(&self) -> bool {
        self.bubblewrap_available && self.cgroup_v2_enforceable
    }
}

/// Options for the self-test. All fields have reasonable defaults.
#[derive(Debug, Clone, Default)]
pub struct SelfTestOptions {
    /// Explicit toolchain path. If `None`, we check
    /// `$WASMOS_RUST_TOOLCHAIN`, then `/opt/rust-toolchain`,
    /// then skip the check.
    pub toolchain_path: Option<PathBuf>,
}

/// Run the full startup self-test. Probes bubblewrap availability +
/// cgroup v2 enforcement + toolchain path, then builds the report via
/// [`startup_self_test_from`]. Safe to call from any thread.
pub fn startup_self_test(opts: &SelfTestOptions) -> HealthReport {
    let bubblewrap_available = crate::MxcProvider::bubblewrap_available();
    let cgroup_support = cgroup::probe_support();
    startup_self_test_from(bubblewrap_available, cgroup_support, opts)
}

/// Pure build-the-report primitive. Takes raw probe results so a
/// test can mock bubblewrap availability + cgroup support without
/// touching the real `mxc_sdk::v1::available_backends()` or the host's
/// cgroup filesystem.
pub fn startup_self_test_from(
    bubblewrap_available: bool,
    cgroup_support: cgroup::CgroupSupport,
    opts: &SelfTestOptions,
) -> HealthReport {
    let mut summary = Vec::new();
    if !bubblewrap_available {
        summary.push(
            "bubblewrap backend not advertised by MXC's available_backends() — \
             install bubblewrap or check PATH"
                .to_string(),
        );
    }
    let cgroup_v2_enforceable = cgroup_support.can_enforce();
    if !cgroup_v2_enforceable {
        summary.push(
            "cgroup v2 enforcement not available — missing /sys/fs/cgroup/wasmos.slice \
             (needs root or systemd delegation per docs/mxc-operator-setup.md)"
                .to_string(),
        );
    }
    let toolchain_reachable = probe_toolchain(opts);
    if toolchain_reachable.is_none() {
        summary.push(
            "rust toolchain path not located; sandbox image must carry its own toolchain \
             or set $WASMOS_RUST_TOOLCHAIN"
                .to_string(),
        );
    }
    HealthReport {
        bubblewrap_available,
        cgroup_v2_enforceable,
        toolchain_reachable,
        summary,
    }
}

fn probe_toolchain(opts: &SelfTestOptions) -> Option<PathBuf> {
    if let Some(p) = &opts.toolchain_path {
        if p.is_dir() {
            return Some(p.clone());
        }
    }
    if let Some(p) = std::env::var_os("WASMOS_RUST_TOOLCHAIN") {
        let p = PathBuf::from(p);
        if p.is_dir() {
            return Some(p);
        }
    }
    let default = PathBuf::from("/opt/rust-toolchain");
    if default.is_dir() {
        return Some(default);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_is_healthy_requires_bwrap_and_cgroup() {
        let r = HealthReport {
            bubblewrap_available: true,
            cgroup_v2_enforceable: true,
            toolchain_reachable: None,
            summary: Vec::new(),
        };
        assert!(r.is_healthy());

        let r2 = HealthReport {
            bubblewrap_available: false,
            ..r.clone()
        };
        assert!(!r2.is_healthy());

        let r3 = HealthReport {
            cgroup_v2_enforceable: false,
            ..r
        };
        assert!(!r3.is_healthy());
    }

    #[test]
    fn self_test_on_macos_fails_closed() {
        // On macOS, bubblewrap is Linux-only + cgroup v2 is Linux-only.
        // Both checks must fail; is_healthy() == false.
        #[cfg(not(target_os = "linux"))]
        {
            let r = startup_self_test(&SelfTestOptions::default());
            assert!(!r.is_healthy());
            assert!(!r.summary.is_empty());
            // Both reasons appear in the summary.
            let joined = r.summary.join("\n");
            assert!(joined.contains("bubblewrap"), "{joined}");
            assert!(joined.contains("cgroup v2"), "{joined}");
        }
    }

    /// Serialize env-mutating tests to prevent parallel runners racing
    /// on WASMOS_RUST_TOOLCHAIN.
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn self_test_env_toolchain_path_overrides() {
        let _guard = env_lock();
        let tmp = tempfile::tempdir().unwrap();
        let prev = std::env::var_os("WASMOS_RUST_TOOLCHAIN");
        unsafe {
            std::env::set_var("WASMOS_RUST_TOOLCHAIN", tmp.path());
        }
        let r = startup_self_test(&SelfTestOptions::default());
        match prev {
            Some(p) => unsafe { std::env::set_var("WASMOS_RUST_TOOLCHAIN", p) },
            None => unsafe { std::env::remove_var("WASMOS_RUST_TOOLCHAIN") },
        }
        assert_eq!(r.toolchain_reachable.as_deref(), Some(tmp.path()));
    }

    #[test]
    fn self_test_from_all_probes_pass_is_healthy() {
        let r = startup_self_test_from(
            true,
            cgroup::CgroupSupport {
                platform_supported: true,
                writable_slice: true,
            },
            &SelfTestOptions::default(),
        );
        assert!(r.is_healthy());
        assert!(r.bubblewrap_available);
        assert!(r.cgroup_v2_enforceable);
    }

    #[test]
    fn self_test_from_bubblewrap_missing_surfaces_summary() {
        let r = startup_self_test_from(
            false,
            cgroup::CgroupSupport {
                platform_supported: true,
                writable_slice: true,
            },
            &SelfTestOptions::default(),
        );
        assert!(!r.is_healthy());
        assert!(!r.bubblewrap_available);
        assert!(r.cgroup_v2_enforceable);
        let joined = r.summary.join("\n");
        assert!(joined.contains("bubblewrap"), "{joined}");
        assert!(!joined.contains("cgroup v2"), "{joined}");
    }

    #[test]
    fn self_test_from_cgroup_missing_surfaces_summary() {
        let r = startup_self_test_from(
            true,
            cgroup::CgroupSupport::UNSUPPORTED,
            &SelfTestOptions::default(),
        );
        assert!(!r.is_healthy());
        assert!(r.bubblewrap_available);
        assert!(!r.cgroup_v2_enforceable);
        let joined = r.summary.join("\n");
        assert!(joined.contains("cgroup v2"), "{joined}");
        assert!(!joined.contains("bubblewrap"), "{joined}");
    }

    #[test]
    fn self_test_from_both_missing_lists_both() {
        let r = startup_self_test_from(
            false,
            cgroup::CgroupSupport::UNSUPPORTED,
            &SelfTestOptions::default(),
        );
        assert!(!r.is_healthy());
        let joined = r.summary.join("\n");
        assert!(joined.contains("bubblewrap"), "{joined}");
        assert!(joined.contains("cgroup v2"), "{joined}");
    }

    #[test]
    fn self_test_from_cgroup_platform_without_writable_is_unhealthy() {
        // The partial case: kernel exposes cgroup v2 but wasmos.slice
        // isn't writable (common in a locked-down operator deploy).
        // can_enforce() must be false; is_healthy() must be false.
        let r = startup_self_test_from(
            true,
            cgroup::CgroupSupport {
                platform_supported: true,
                writable_slice: false,
            },
            &SelfTestOptions::default(),
        );
        assert!(!r.is_healthy());
        assert!(!r.cgroup_v2_enforceable);
        let joined = r.summary.join("\n");
        assert!(joined.contains("cgroup v2"), "{joined}");
    }

    #[test]
    fn self_test_explicit_toolchain_path_overrides_env() {
        let _guard = env_lock();
        let tmp_env = tempfile::tempdir().unwrap();
        let tmp_explicit = tempfile::tempdir().unwrap();
        let prev = std::env::var_os("WASMOS_RUST_TOOLCHAIN");
        unsafe {
            std::env::set_var("WASMOS_RUST_TOOLCHAIN", tmp_env.path());
        }
        let r = startup_self_test(&SelfTestOptions {
            toolchain_path: Some(tmp_explicit.path().to_path_buf()),
        });
        match prev {
            Some(p) => unsafe { std::env::set_var("WASMOS_RUST_TOOLCHAIN", p) },
            None => unsafe { std::env::remove_var("WASMOS_RUST_TOOLCHAIN") },
        }
        assert_eq!(r.toolchain_reachable.as_deref(), Some(tmp_explicit.path()));
    }
}
