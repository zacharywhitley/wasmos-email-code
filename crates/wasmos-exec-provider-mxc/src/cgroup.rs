//! cgroup v2 helper for the MXC provider (design brief §9).
//!
//! On Linux: creates a per-job cgroup under
//! `/sys/fs/cgroup/wasmos.slice/<cgroup-id>`, writes `memory.max`,
//! `cpu.max`, `pids.max`, moves the given pid into it, and offers
//! `kill()` via `cgroup.kill` for whole-cgroup termination.
//!
//! On non-Linux: every operation returns [`CgroupError::Unsupported`]
//! so the provider's `can_satisfy` can honestly refuse jobs that
//! require cgroup enforcement. Per the design brief §9: "if the host
//! cannot enforce mandatory limits, it must refuse the job or
//! advertise a less-trusted capability tier that the broker cannot
//! select for workloads requiring those limits."

use std::path::PathBuf;

/// Advertised capability for cgroup v2 enforcement on the current
/// host. A provider inspects this before accepting a job that
/// mandates resource limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CgroupSupport {
    /// Platform supports cgroup v2 at all.
    pub platform_supported: bool,
    /// `wasmos.slice/` is writable and we can create nested cgroups
    /// inside it.
    pub writable_slice: bool,
}

impl CgroupSupport {
    pub const UNSUPPORTED: CgroupSupport = CgroupSupport {
        platform_supported: false,
        writable_slice: false,
    };

    /// True iff the host can actually enforce memory/cpu/pids limits.
    pub fn can_enforce(&self) -> bool {
        self.platform_supported && self.writable_slice
    }
}

/// Cheap platform probe. Checks `/sys/fs/cgroup/cgroup.controllers`
/// exists (indicates unified v2 hierarchy) and that
/// `/sys/fs/cgroup/wasmos.slice/` is writable by the current uid, or
/// that the parent is writable so we can mkdir the slice.
pub fn probe_support() -> CgroupSupport {
    #[cfg(target_os = "linux")]
    {
        use std::fs;
        if !PathBuf::from("/sys/fs/cgroup/cgroup.controllers").exists() {
            return CgroupSupport::UNSUPPORTED;
        }
        let slice = PathBuf::from("/sys/fs/cgroup/wasmos.slice");
        if slice.exists() {
            // Writable if we can create a probe subdir and remove it.
            // Per-thread+nanos name so concurrent probers (parallel
            // cargo tests inside one process) don't collide — a shared
            // ".probe" would alias and produce false negatives.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let probe = slice.join(format!(
                ".probe-{}-{:?}-{nanos}",
                std::process::id(),
                std::thread::current().id()
            ));
            match fs::create_dir(&probe) {
                Ok(()) => {
                    let _ = fs::remove_dir(&probe);
                    CgroupSupport {
                        platform_supported: true,
                        writable_slice: true,
                    }
                }
                Err(_) => CgroupSupport {
                    platform_supported: true,
                    writable_slice: false,
                },
            }
        } else {
            // Can we create the slice ourselves?
            match fs::create_dir(&slice) {
                Ok(()) => CgroupSupport {
                    platform_supported: true,
                    writable_slice: true,
                },
                Err(_) => CgroupSupport {
                    platform_supported: true,
                    writable_slice: false,
                },
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        CgroupSupport::UNSUPPORTED
    }
}

/// Numeric resource limits mirrored from
/// `wasmos_exec_broker::Resources` + the design brief §9 table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CgroupLimits {
    pub memory_max_bytes: Option<u64>,
    /// CPU quota in millicores. 1000 = 1 full CPU. Translated to
    /// `cpu.max` as `<quota_us> <period_us>`.
    pub cpu_max_millicores: Option<u32>,
    pub pids_max: Option<u32>,
}

impl CgroupLimits {
    pub const UNSET: CgroupLimits = CgroupLimits {
        memory_max_bytes: None,
        cpu_max_millicores: None,
        pids_max: None,
    };

    /// Encode `cpu.max` wire form: `"<quota_us> <period_us>"`. For
    /// 1000 millicores, uses a 100000 µs period (standard cgroup v2
    /// default) with quota = period, giving 1 full CPU.
    pub fn cpu_max_line(&self) -> Option<String> {
        let mc = self.cpu_max_millicores?;
        let period_us: u64 = 100_000;
        let quota_us: u64 = (u64::from(mc) * period_us) / 1000;
        Some(format!("{quota_us} {period_us}"))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CgroupError {
    #[error("cgroup v2 not supported on this host")]
    Unsupported,
    #[error("cgroup slice {slice} is not writable; need root or systemd delegation")]
    SliceNotWritable { slice: PathBuf },
    #[error("io error on cgroup path {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cgroup id {0:?} is not a bare slug")]
    InvalidId(String),
}

/// Handle to a per-job cgroup. `drop` is best-effort — call
/// [`CgroupHandle::destroy`] explicitly to surface any error.
#[derive(Debug)]
pub struct CgroupHandle {
    path: PathBuf,
}

impl CgroupHandle {
    /// Create `/sys/fs/cgroup/wasmos.slice/<id>` + apply the given
    /// limits. On non-Linux, returns `Unsupported`.
    pub fn create(id: &str, limits: &CgroupLimits) -> Result<Self, CgroupError> {
        if id.is_empty() || id.contains('/') || id.contains("..") {
            return Err(CgroupError::InvalidId(id.to_string()));
        }
        #[cfg(target_os = "linux")]
        {
            use std::fs;
            let support = probe_support();
            if !support.can_enforce() {
                return Err(CgroupError::SliceNotWritable {
                    slice: PathBuf::from("/sys/fs/cgroup/wasmos.slice"),
                });
            }
            let path = PathBuf::from("/sys/fs/cgroup/wasmos.slice").join(id);
            if let Err(e) = fs::create_dir(&path) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(CgroupError::Io { path, source: e });
                }
            }
            let handle = CgroupHandle { path };
            handle.apply_limits(limits)?;
            Ok(handle)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = limits;
            Err(CgroupError::Unsupported)
        }
    }

    /// Write memory.max / cpu.max / pids.max files per the limits.
    /// Omitted limits leave the current value untouched.
    pub fn apply_limits(&self, limits: &CgroupLimits) -> Result<(), CgroupError> {
        #[cfg(target_os = "linux")]
        {
            use std::fs;
            if let Some(bytes) = limits.memory_max_bytes {
                let p = self.path.join("memory.max");
                fs::write(&p, bytes.to_string()).map_err(|e| CgroupError::Io {
                    path: p,
                    source: e,
                })?;
            }
            if let Some(line) = limits.cpu_max_line() {
                let p = self.path.join("cpu.max");
                fs::write(&p, line).map_err(|e| CgroupError::Io {
                    path: p,
                    source: e,
                })?;
            }
            if let Some(n) = limits.pids_max {
                let p = self.path.join("pids.max");
                fs::write(&p, n.to_string()).map_err(|e| CgroupError::Io {
                    path: p,
                    source: e,
                })?;
            }
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = limits;
            Err(CgroupError::Unsupported)
        }
    }

    /// Move a pid into this cgroup. Called post-fork, pre-exec of
    /// the sandboxed process (or on an already-running pid).
    pub fn attach(&self, pid: u32) -> Result<(), CgroupError> {
        #[cfg(target_os = "linux")]
        {
            use std::fs;
            let p = self.path.join("cgroup.procs");
            fs::write(&p, pid.to_string()).map_err(|e| CgroupError::Io {
                path: p,
                source: e,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            Err(CgroupError::Unsupported)
        }
    }

    /// Kill every process in the cgroup (and descendants) using
    /// `cgroup.kill`. This is the design-brief §9 cleanup verifier.
    pub fn kill(&self) -> Result<(), CgroupError> {
        #[cfg(target_os = "linux")]
        {
            use std::fs;
            let p = self.path.join("cgroup.kill");
            fs::write(&p, "1").map_err(|e| CgroupError::Io {
                path: p,
                source: e,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(CgroupError::Unsupported)
        }
    }

    /// Verify the cgroup has no live processes (per §9 process
    /// cleanup step 6). Returns `Ok(true)` iff `cgroup.procs` is empty.
    pub fn is_empty(&self) -> Result<bool, CgroupError> {
        #[cfg(target_os = "linux")]
        {
            use std::fs;
            let p = self.path.join("cgroup.procs");
            let s = fs::read_to_string(&p).map_err(|e| CgroupError::Io {
                path: p,
                source: e,
            })?;
            Ok(s.trim().is_empty())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(CgroupError::Unsupported)
        }
    }

    /// Remove the cgroup directory. Fails if the cgroup is not empty.
    pub fn destroy(self) -> Result<(), CgroupError> {
        #[cfg(target_os = "linux")]
        {
            use std::fs;
            fs::remove_dir(&self.path).map_err(|e| CgroupError::Io {
                path: self.path,
                source: e,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(())
        }
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cgroup_support_unsupported_on_mac() {
        // On this macOS host, probe_support() must return Unsupported.
        #[cfg(not(target_os = "linux"))]
        {
            let s = probe_support();
            assert!(!s.platform_supported);
            assert!(!s.can_enforce());
        }
    }

    #[test]
    fn invalid_id_rejected() {
        for bad in ["", "foo/bar", "..", "../escape"] {
            let err = CgroupHandle::create(bad, &CgroupLimits::UNSET).unwrap_err();
            assert!(matches!(err, CgroupError::InvalidId(_)), "{bad}");
        }
    }

    #[test]
    fn cpu_max_line_translates_millicores() {
        let l = CgroupLimits {
            cpu_max_millicores: Some(1000),
            ..CgroupLimits::UNSET
        };
        assert_eq!(l.cpu_max_line().as_deref(), Some("100000 100000"));
        let l = CgroupLimits {
            cpu_max_millicores: Some(500),
            ..CgroupLimits::UNSET
        };
        assert_eq!(l.cpu_max_line().as_deref(), Some("50000 100000"));
        let l = CgroupLimits {
            cpu_max_millicores: Some(2000),
            ..CgroupLimits::UNSET
        };
        assert_eq!(l.cpu_max_line().as_deref(), Some("200000 100000"));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn non_linux_operations_return_unsupported() {
        // Non-Linux stub path for every CgroupHandle method. Build a
        // handle manually (bypassing create()) and verify each
        // op returns Unsupported.
        let h = CgroupHandle {
            path: PathBuf::from("/this/path/does/not/exist"),
        };
        assert!(matches!(
            h.apply_limits(&CgroupLimits::UNSET),
            Err(CgroupError::Unsupported)
        ));
        assert!(matches!(h.attach(1), Err(CgroupError::Unsupported)));
        assert!(matches!(h.kill(), Err(CgroupError::Unsupported)));
        assert!(matches!(h.is_empty(), Err(CgroupError::Unsupported)));
        // create() returns Unsupported too (SliceNotWritable path
        // never reached because probe_support says !platform).
        let err = CgroupHandle::create("ok", &CgroupLimits::UNSET).unwrap_err();
        assert!(matches!(err, CgroupError::Unsupported));
    }
}
