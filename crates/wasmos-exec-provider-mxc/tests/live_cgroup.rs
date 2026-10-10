//! Track A — live Linux cgroup v2 integration tests. Verify the
//! create/apply_limits/attach/kill/is_empty/destroy flow works
//! against a real `/sys/fs/cgroup/wasmos.slice/` on a Linux host.
//!
//! All tests are `#[ignore]` by default; a Linux CI runner that has
//! bubblewrap + cgroup v2 writable executes with:
//!
//! ```text
//! cargo test -p wasmos-exec-provider-mxc --test live_cgroup -- --ignored
//! ```
//!
//! macOS/Windows developer machines skip these at compile time via a
//! `cfg(target_os = "linux")` gate; the ignored stub below just
//! prints a SKIP reason so a non-Linux runner that invokes --ignored
//! still returns ok.

#[cfg(target_os = "linux")]
mod linux {
    use std::process::Command;
    use wasmos_exec_provider_mxc::cgroup::{CgroupHandle, CgroupLimits, probe_support};

    fn preflight() -> Option<&'static str> {
        let support = probe_support();
        if !support.platform_supported {
            return Some("cgroup v2 not supported on this kernel");
        }
        if !support.writable_slice {
            return Some(
                "/sys/fs/cgroup/wasmos.slice not writable — run as root or set up systemd \
                 Delegate=memory cpu pids per docs/mxc-operator-setup.md",
            );
        }
        None
    }

    #[test]
    #[ignore = "live cgroup v2; requires Linux + writable /sys/fs/cgroup/wasmos.slice"]
    fn create_apply_destroy_roundtrip() {
        if let Some(reason) = preflight() {
            eprintln!("SKIP: {reason}");
            return;
        }
        let id = format!("test-roundtrip-{}", uuid_v4_hex());
        let limits = CgroupLimits {
            memory_max_bytes: Some(64 * 1024 * 1024),
            cpu_max_millicores: Some(500),
            pids_max: Some(16),
            ..CgroupLimits::UNSET
        };
        let h = CgroupHandle::create(&id, &limits).expect("create");
        assert!(h.path().exists(), "cgroup dir not created");
        // Re-apply (idempotent).
        h.apply_limits(&limits).expect("re-apply");
        // Empty cgroup → destroy.
        assert_eq!(h.is_empty().expect("is_empty"), true);
        h.destroy().expect("destroy");
    }

    #[test]
    #[ignore = "live cgroup v2; requires Linux + writable /sys/fs/cgroup/wasmos.slice"]
    fn attach_pid_and_kill_cleans_up() {
        if let Some(reason) = preflight() {
            eprintln!("SKIP: {reason}");
            return;
        }
        let id = format!("test-kill-{}", uuid_v4_hex());
        let h = CgroupHandle::create(&id, &CgroupLimits::UNSET).expect("create");
        // Spawn a long-lived child so we have a pid to attach + kill.
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        h.attach(child.id()).expect("attach");
        assert!(!h.is_empty().expect("is_empty before kill"));
        h.kill().expect("cgroup.kill");
        // Give the kernel a moment to reap.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if h.is_empty().unwrap_or(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(h.is_empty().expect("is_empty after kill"));
        let _ = child.wait();
        h.destroy().expect("destroy");
    }

    fn uuid_v4_hex() -> String {
        // Avoid pulling uuid into this test file for one call.
        use std::time::{SystemTime, UNIX_EPOCH};
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        format!("{n:032x}")
    }
}

#[cfg(not(target_os = "linux"))]
mod non_linux_stub {
    #[test]
    #[ignore = "live cgroup v2; Linux-only"]
    fn skipped_on_non_linux() {
        eprintln!("SKIP: live_cgroup tests require Linux (cgroup v2 Linux-only)");
    }
}
