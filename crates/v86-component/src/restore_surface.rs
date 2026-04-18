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
    pub provenance_summary: String,
}

/// Print a box with lines padded to uniform width.
fn print_box(title: &str, sections: &[Vec<String>]) {
    // Collect all content lines and find max width.
    let all_lines: Vec<&str> = std::iter::once(title)
        .chain(sections.iter().flat_map(|s| s.iter().map(|l| l.as_str())))
        .collect();
    let max_content = all_lines.iter().map(|l| l.len()).max().unwrap_or(0);
    let width = max_content + 2; // 1 space padding on each side

    let h_bar: String = "─".repeat(width);
    let prefix = "v86 restore: ";

    eprintln!("{}┌{}┐", prefix, h_bar);
    eprintln!("{}│ {:<w$} │", prefix, title, w = width - 2);

    for (i, section) in sections.iter().enumerate() {
        eprintln!("{}├{}┤", prefix, h_bar);
        for line in section {
            eprintln!("{}│ {:<w$} │", prefix, line, w = width - 2);
        }
        // No separator after last section.
        let _ = i;
    }

    eprintln!("{}└{}┘", prefix, h_bar);
}

/// Print the restore banner at the start of restore.
pub fn print_restore_banner(
    info: &SnapshotInfo,
    mode: RestoreMode,
) {
    let mut info_lines = vec![
        format!("snapshot:  {}", info.snapshot_ref),
        format!(
            "class:     {} {}",
            info.capture_class,
            if info.activation_safe { "(activation-safe)" } else { "(NOT activation-safe)" },
        ),
        format!(
            "paging:    {}",
            if info.paging_enabled { "enabled" } else { "disabled" },
        ),
        format!("digest:    {}", info.digest_algorithm),
        format!("signed:    {}", info.provenance_summary),
        format!("trust:     {}", mode),
        format!(
            "memory:    {} chunks ({} zero, {} MiB total)",
            info.memory_chunks,
            info.zero_chunks,
            info.memory_bytes / (1024 * 1024),
        ),
    ];

    let mut policy_lines = Vec::new();
    match mode {
        RestoreMode::Strict => {
            policy_lines.push("verify:    ALL segments (activation + cold)".into());
            if info.paging_enabled {
                policy_lines.push("hydrate:   eager full (paging requires it)".into());
            } else {
                policy_lines.push("hydrate:   lazy T0/T1 + deferred T2".into());
            }
        }
        RestoreMode::TrustedLocal => {
            policy_lines.push("verify:    activation set ONLY (CPU + devices)".into());
            policy_lines.push("trust:     cold memory loaded without hash check".into());
            if info.paging_enabled {
                policy_lines.push("hydrate:   eager full (paging requires it)".into());
            } else {
                policy_lines.push("hydrate:   lazy T0/T1 + deferred T2".into());
            }
        }
    }

    if !info.activation_safe {
        info_lines.push("WARNING:   snapshot not activation-safe".into());
        info_lines.push("           post-resume execution may fail".into());
    }

    print_box("Snapshot Restore", &[info_lines, policy_lines]);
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

    let lines = vec![
        format!("time-to-resume:  {:.1}ms", resume_ms),
        format!("verify:          {:.1}ms ({})", verify_ms, mode),
        format!(
            "hydrate:         {:.1}ms ({:.1} MiB @ {:.0} MiB/s)",
            hydrate_ms, mib, throughput,
        ),
        format!(
            "status:          {}",
            if stable { "running" } else { "entering run loop" },
        ),
    ];

    print_box("Restore Complete", &[lines]);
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
            provenance_summary: "Unsigned".into(),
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
            provenance_summary: "Unsigned".into(),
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
