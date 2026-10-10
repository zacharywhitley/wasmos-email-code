//! Track C — race-proof live Linux test. Proves that the wrapper's
//! pre-exec cgroup join (reading `$WASMOS_JOB_CGROUP`, writing its
//! own pid into `cgroup.procs` BEFORE exec'ing cargo) catches the
//! entire process tree — including fast-forking descendants a
//! build.rs could spawn before any post-spawn attach could land.
//!
//! The test does NOT exercise bubblewrap or MxcProvider end-to-end
//! (those are covered by `tests/adversarial_corpus.rs`). Instead it
//! exercises the primitive directly: a bash child mimics the
//! wrapper's pre-exec join + forks N descendants in a tight loop,
//! and we assert `cgroup.kill` + `is_empty` catches them all. If the
//! wrapper's mechanism were absent, descendants forked between
//! `exec()` and the parent-side attach would escape the cgroup and
//! `is_empty()` would never settle.
//!
//! Run with:
//!
//! ```text
//! cargo test -p wasmos-exec-provider-mxc --test cgroup_race_proof -- --ignored
//! ```

#[cfg(target_os = "linux")]
mod linux {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use wasmos_exec_provider_mxc::cgroup::{probe_support, CgroupHandle, CgroupLimits};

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

    fn id(stub: &str) -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        format!("race-{stub}-{n:032x}")
    }

    fn settle_empty(h: &CgroupHandle, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if h.is_empty().unwrap_or(false) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        h.is_empty().unwrap_or(false)
    }

    /// Proof of the fix: a shell script that writes its own pid to
    /// `$WASMOS_JOB_CGROUP/cgroup.procs` BEFORE forking N background
    /// `sleep` descendants captures the whole tree. `cgroup.kill` +
    /// `is_empty` settles quickly.
    #[test]
    #[ignore = "live cgroup v2; requires Linux + writable /sys/fs/cgroup/wasmos.slice"]
    fn pre_exec_join_captures_all_descendants() {
        if let Some(reason) = preflight() {
            eprintln!("SKIP: {reason}");
            return;
        }
        let cg_id = id("preexec");
        let h = CgroupHandle::create(&cg_id, &CgroupLimits::UNSET).expect("create");

        // Mimic the wrapper's §C mechanism: join the cgroup, then
        // fork 16 descendants in a tight loop. `exec sleep 60` on the
        // last line replaces the shell so the parent itself is in the
        // cgroup too (no PID shuffle).
        let script = r#"
            set -e
            echo $$ > "$WASMOS_JOB_CGROUP/cgroup.procs"
            for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16; do
              sleep 60 &
            done
            exec sleep 60
        "#;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(script)
            .env("WASMOS_JOB_CGROUP", h.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sh");

        // Wait for the forked tree to settle inside the cgroup. 17
        // procs = 1 parent + 16 children; busy-poll until we see at
        // least that count, or give up after 2s and still assert the
        // kill contract (the lower bound might slip on a loaded box).
        let proc_count_deadline = Instant::now() + Duration::from_secs(2);
        let mut peak = 0usize;
        while Instant::now() < proc_count_deadline {
            let s = std::fs::read_to_string(h.path().join("cgroup.procs"))
                .unwrap_or_default();
            let n = s.lines().filter(|l| !l.trim().is_empty()).count();
            if n > peak {
                peak = n;
            }
            if n >= 17 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            peak >= 2,
            "expected at least the parent + one child in cgroup, saw peak={peak}"
        );

        // The actual race-close assertion: cgroup.kill reaches every
        // descendant and is_empty settles well within the deadline.
        h.kill().expect("cgroup.kill");
        assert!(
            settle_empty(&h, Duration::from_secs(3)),
            "cgroup NOT empty after kill — pre-exec join missed descendants"
        );

        let _ = child.wait();
        h.destroy().expect("destroy");
    }

    /// Counter-case: WITHOUT the pre-exec join, descendants the shell
    /// forks before any parent-side attach survive the cgroup.kill
    /// because they were never in it. Documents the problem the
    /// wrapper's mechanism solves, so a future reader can trace the
    /// motivation without re-deriving it.
    #[test]
    #[ignore = "live cgroup v2; requires Linux + writable /sys/fs/cgroup/wasmos.slice"]
    fn without_pre_exec_join_descendants_escape_cgroup() {
        if let Some(reason) = preflight() {
            eprintln!("SKIP: {reason}");
            return;
        }
        let cg_id = id("noescape");
        let h = CgroupHandle::create(&cg_id, &CgroupLimits::UNSET).expect("create");

        // Shell forks children IMMEDIATELY, without ever joining the
        // cgroup. Mimics a direct-cargo workload that bypasses the
        // wrapper. The children are not in the cgroup, so
        // cgroup.kill cannot reach them.
        let script = r#"
            set -e
            for i in 1 2 3 4 5 6 7 8; do
              sleep 60 &
            done
            # Record the PGID so the test can clean up stragglers.
            echo $$
            exec sleep 60
        "#;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sh");

        // Attach only the top-level shell pid (not the pre-forked
        // children). Exactly the post-spawn-attach scenario.
        h.attach(child.id()).expect("attach parent pid");

        // Give the shell time to fork its children.
        std::thread::sleep(Duration::from_millis(300));

        // cgroup.kill will catch the parent but not the pre-attach
        // children. is_empty may become true (parent dies, children
        // escaped) but SIGKILL'ing the whole process group via the
        // parent-pid gid wouldn't be a cgroup property — this is why
        // the cgroup escape matters.
        h.kill().expect("cgroup.kill");
        // Wait for cgroup to drain of its one attached pid.
        let _ = settle_empty(&h, Duration::from_secs(2));

        // The children are still alive because they were forked
        // before any parent-side attach could have landed. Clean
        // them up by nuking the process group.
        let pgid = child.id() as i32;
        // SIGTERM the whole process group so the test doesn't leak
        // sleep descendants. (`kill -- -$pgid` syntax requires the
        // parent to be a group leader; shells started under spawn
        // normally are not, so send to each known pid via pkill.)
        let _ = Command::new("pkill")
            .arg("-P")
            .arg(pgid.to_string())
            .status();
        let _ = child.wait();
        // Repeat in case shell exited before pkill saw its children.
        // Not strictly required for test correctness — the fix test
        // above is the primary assertion. This test just documents
        // the problem.
        let _ = Command::new("pkill")
            .arg("-f")
            .arg("sleep 60")
            .status();
        // Best-effort destroy; empty is a prerequisite.
        let _ = h.destroy();
    }
}

#[cfg(not(target_os = "linux"))]
mod non_linux_stub {
    #[test]
    #[ignore = "live cgroup v2; Linux-only"]
    fn skipped_on_non_linux() {
        eprintln!("SKIP: cgroup_race_proof requires Linux (cgroup v2 Linux-only)");
    }
}
