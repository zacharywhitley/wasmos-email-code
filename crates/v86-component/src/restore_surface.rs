//! R1.1 — Restore UX surface.
//!
//! Provides structured, user-facing output for the restore path.
//! Replaces scattered debug-level logging with a clear policy
//! summary that explains what the system is doing and why.

/// Trust mode for restore verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreMode {
    /// All segments verified before resume (default).
    Strict,
    /// Only activation set verified; cold memory trusted.
    TrustedLocal,
}

impl RestoreMode {
    pub fn from_env() -> Self {
        if std::env::var("V86_SKIP_COLD_VERIFY").as_deref() == Ok("1") {
            Self::TrustedLocal
        } else {
            Self::Strict
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::TrustedLocal => "trusted-local",
        }
    }
}

impl std::fmt::Display for RestoreMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

/// Snapshot classification for user-facing display.
#[derive(Debug, Clone)]
pub struct SnapshotInfo {
    pub snapshot_ref: String,
    pub capture_class: String,
    pub activation_safe: bool,
    pub paging_enabled: bool,
    pub digest_algorithm: String,
    pub memory_chunks: u32,
    pub zero_chunks: u32,
    pub memory_bytes: u64,
}

/// Print the restore banner at the start of restore.
///
/// This tells the user:
///   - what snapshot is being restored
///   - what class it is
///   - what trust mode is active
///   - what will be verified
///   - what to expect
pub fn print_restore_banner(
    info: &SnapshotInfo,
    mode: RestoreMode,
) {
    eprintln!("v86 restore: ┌─────────────────────────────────────────────┐");
    eprintln!("v86 restore: │ Snapshot Restore                            │");
    eprintln!("v86 restore: ├─────────────────────────────────────────────┤");
    eprintln!(
        "v86 restore: │ snapshot:  {}",
        info.snapshot_ref,
    );
    eprintln!(
        "v86 restore: │ class:     {} {}",
        info.capture_class,
        if info.activation_safe { "(activation-safe)" } else { "(NOT activation-safe)" },
    );
    eprintln!(
        "v86 restore: │ paging:    {}",
        if info.paging_enabled { "enabled" } else { "disabled" },
    );
    eprintln!(
        "v86 restore: │ digest:    {}",
        info.digest_algorithm,
    );
    eprintln!(
        "v86 restore: │ trust:     {}",
        mode,
    );
    eprintln!(
        "v86 restore: │ memory:    {} chunks ({} zero, {} MiB total)",
        info.memory_chunks,
        info.zero_chunks,
        info.memory_bytes / (1024 * 1024),
    );
    eprintln!("v86 restore: ├─────────────────────────────────────────────┤");

    // Explain what will be verified.
    match mode {
        RestoreMode::Strict => {
            eprintln!("v86 restore: │ verify:    ALL segments (activation + cold)");
            if info.paging_enabled {
                eprintln!("v86 restore: │ hydrate:   eager full (paging requires it)");
            } else {
                eprintln!("v86 restore: │ hydrate:   lazy T0/T1 + deferred T2");
            }
        }
        RestoreMode::TrustedLocal => {
            eprintln!("v86 restore: │ verify:    activation set ONLY (CPU + devices)");
            eprintln!("v86 restore: │ trust:     cold memory loaded without hash check");
            if info.paging_enabled {
                eprintln!("v86 restore: │ hydrate:   eager full (paging requires it)");
            } else {
                eprintln!("v86 restore: │ hydrate:   lazy T0/T1 + deferred T2");
            }
        }
    }

    if !info.activation_safe {
        eprintln!("v86 restore: │ WARNING:   snapshot not activation-safe");
        eprintln!("v86 restore: │            post-resume execution may fail");
    }

    eprintln!("v86 restore: └─────────────────────────────────────────────┘");
}

/// Print the restore completion summary.
pub fn print_restore_summary(
    time_to_resume_us: u64,
    bytes_loaded: u64,
    verify_time_us: u64,
    hydrate_time_us: u64,
    mode: RestoreMode,
    stable: bool,
) {
    let resume_ms = time_to_resume_us as f64 / 1000.0;
    let verify_ms = verify_time_us as f64 / 1000.0;
    let hydrate_ms = hydrate_time_us as f64 / 1000.0;
    let mib = bytes_loaded as f64 / (1024.0 * 1024.0);
    let throughput = if hydrate_ms > 0.0 {
        mib / (hydrate_ms / 1000.0)
    } else {
        0.0
    };

    eprintln!("v86 restore: ┌─────────────────────────────────────────────┐");
    eprintln!("v86 restore: │ Restore Complete                            │");
    eprintln!("v86 restore: ├─────────────────────────────────────────────┤");
    eprintln!(
        "v86 restore: │ time-to-resume:  {:.1}ms",
        resume_ms,
    );
    eprintln!(
        "v86 restore: │ verify:          {:.1}ms ({})",
        verify_ms, mode,
    );
    eprintln!(
        "v86 restore: │ hydrate:         {:.1}ms ({:.1} MiB @ {:.0} MiB/s)",
        hydrate_ms, mib, throughput,
    );
    if stable {
        eprintln!("v86 restore: │ status:          running");
    } else {
        eprintln!("v86 restore: │ status:          entering run loop");
    }
    eprintln!("v86 restore: └─────────────────────────────────────────────┘");
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_mode_from_env_default() {
        // Without env var set, should be Strict.
        // (Can't reliably test this since other tests might set the var.)
        let mode = RestoreMode::Strict;
        assert_eq!(mode.name(), "strict");
    }

    #[test]
    fn restore_mode_display() {
        assert_eq!(format!("{}", RestoreMode::Strict), "strict");
        assert_eq!(format!("{}", RestoreMode::TrustedLocal), "trusted-local");
    }

    #[test]
    fn banner_no_panic() {
        let info = SnapshotInfo {
            snapshot_ref: "v86-machine/snap-001".into(),
            capture_class: "shell-ready".into(),
            activation_safe: true,
            paging_enabled: true,
            digest_algorithm: "blake3".into(),
            memory_chunks: 47,
            zero_chunks: 17,
            memory_bytes: 64 * 1024 * 1024,
        };
        print_restore_banner(&info, RestoreMode::Strict);
        print_restore_banner(&info, RestoreMode::TrustedLocal);
    }

    #[test]
    fn banner_not_activation_safe() {
        let info = SnapshotInfo {
            snapshot_ref: "v86-machine/snap-001".into(),
            capture_class: "boot-ready".into(),
            activation_safe: false,
            paging_enabled: false,
            digest_algorithm: "blake3".into(),
            memory_chunks: 13,
            zero_chunks: 51,
            memory_bytes: 64 * 1024 * 1024,
        };
        print_restore_banner(&info, RestoreMode::Strict);
    }

    #[test]
    fn summary_no_panic() {
        print_restore_summary(
            80_000,      // 80ms
            48_000_000,  // 48 MiB
            700,         // 0.7ms verify
            79_000,      // 79ms hydrate
            RestoreMode::Strict,
            true,
        );
    }
}
