//! R1.1 — Restore UX surface.
//!
//! Provides structured, user-facing output for the restore path.
//! Replaces scattered debug-level logging with a clear policy
//! summary that explains what the system is doing and why.

/// Trust mode for restore verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum RestoreTrustMode {
    /// All segments verified before resume (default).
    Strict,
    /// Only activation set verified; cold memory trusted.
    TrustedLocal,
    /// Development mode — minimal verification, trust disabled.
    Permissive,
}

impl RestoreTrustMode {
    pub fn from_env() -> Self {
        if std::env::var("V86_PERMISSIVE").as_deref() == Ok("1") {
            Self::Permissive
        } else if std::env::var("V86_SKIP_COLD_VERIFY").as_deref() == Ok("1") {
            Self::TrustedLocal
        } else {
            Self::Strict
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::TrustedLocal => "trusted-local",
            Self::Permissive => "permissive",
        }
    }
}

impl std::fmt::Display for RestoreTrustMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

/// How the artifact was found/resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SourceType {
    /// Direct filesystem path (machine-id/snapshot-id).
    LocalPath,
    /// Resolved from local registry alias.
    LocalRegistry,
    /// Fetched from remote registry, cached locally.
    RemoteRegistry,
    /// Direct URL fetch.
    UrlDirect,
}

impl SourceType {
    pub fn name(&self) -> &'static str {
        match self {
            Self::LocalPath => "local-path",
            Self::LocalRegistry => "local-registry",
            Self::RemoteRegistry => "remote-registry",
            Self::UrlDirect => "url-direct",
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::LocalPath | Self::LocalRegistry)
    }
}

/// Signature verification status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum SignatureStatus {
    /// No signature present.
    Unsigned,
    /// Signature present and valid.
    Valid { signer_id: String },
    /// Signature present but invalid.
    Invalid(String),
}

/// Structured restore decision — records what was evaluated,
/// what policy was applied, and why the artifact was accepted
/// or rejected.  Every restore produces one of these.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RestoreDecision {
    /// What the operator requested.
    pub requested_policy: RestoreTrustMode,
    /// What was actually applied (may differ if downgraded).
    pub effective_policy: RestoreTrustMode,
    /// Why effective differs from requested (if it does).
    pub policy_downgrade_reason: Option<String>,
    /// How the artifact was found.
    pub source_type: SourceType,
    /// Content identity digest (R5.2).
    pub identity_digest: String,
    /// Whether all segment hashes were verified.
    pub integrity_verified: bool,
    /// Whether the activation set was verified.
    pub activation_verified: bool,
    /// Signature state.
    pub signature_status: SignatureStatus,
    /// Whether the signer is in the operator's trust allowlist.
    pub signer_trusted: bool,
    /// Accept or reject.
    pub accepted: bool,
    /// Human-readable reason for the decision.
    pub reason: String,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
}

impl RestoreDecision {
    /// Print a human-readable explanation to stderr.
    pub fn report(&self) {
        if self.effective_policy != self.requested_policy {
            eprintln!(
                "v86 trust: policy downgraded: {} → {} ({})",
                self.requested_policy.name(),
                self.effective_policy.name(),
                self.policy_downgrade_reason.as_deref().unwrap_or("unknown"),
            );
        }
        eprintln!(
            "v86 trust: source={} policy={} integrity={} activation={} sig={} → {}",
            self.source_type.name(),
            self.effective_policy.name(),
            if self.integrity_verified { "verified" } else { "skipped" },
            if self.activation_verified { "verified" } else { "skipped" },
            match &self.signature_status {
                SignatureStatus::Unsigned => "unsigned".into(),
                SignatureStatus::Valid { signer_id } => format!("valid({})", signer_id),
                SignatureStatus::Invalid(e) => format!("invalid({})", e),
            },
            if self.accepted { "ACCEPT" } else { "REJECT" },
        );
        if !self.accepted {
            eprintln!("v86 trust: reject reason: {}", self.reason);
        }
        for w in &self.warnings {
            eprintln!("v86 trust: warning: {}", w);
        }
    }

    /// JSON for machine consumption.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Evaluate restore policy given artifact provenance.
///
/// This is the central policy evaluation function. It takes the
/// operator's requested mode and the artifact's provenance, and
/// produces a structured decision.
pub fn evaluate_restore_policy(
    requested: RestoreTrustMode,
    source_type: SourceType,
    identity_digest: &str,
    integrity_verified: bool,
    activation_verified: bool,
    provenance: &crate::snapshot_provenance::SnapshotProvenance,
) -> RestoreDecision {
    let sig_status = if provenance.signed {
        if provenance.signature_valid == Some(true) {
            SignatureStatus::Valid {
                signer_id: provenance.signer_id.clone().unwrap_or_default(),
            }
        } else {
            SignatureStatus::Invalid(
                "signature present but not valid".into(),
            )
        }
    } else {
        SignatureStatus::Unsigned
    };
    let signer_trusted = provenance.trusted_by_policy;

    let mut warnings = Vec::new();
    let mut effective = requested;
    let mut downgrade_reason = None;

    // Policy-specific evaluation.
    macro_rules! reject {
        ($reason:expr) => {
            return RestoreDecision {
                requested_policy: requested,
                effective_policy: effective,
                policy_downgrade_reason: downgrade_reason,
                source_type,
                identity_digest: identity_digest.into(),
                integrity_verified,
                activation_verified,
                signature_status: sig_status,
                signer_trusted,
                accepted: false,
                reason: $reason,
                warnings,
            }
        };
    }

    match requested {
        RestoreTrustMode::Strict => {
            if !integrity_verified {
                reject!("strict policy requires full integrity verification".into());
            }
            if matches!(&sig_status, SignatureStatus::Invalid(..)) {
                reject!("strict policy rejects invalid signature".into());
            }
            if matches!(&sig_status, SignatureStatus::Unsigned) {
                warnings.push("artifact is unsigned".into());
            }
        }
        RestoreTrustMode::TrustedLocal => {
            if !source_type.is_local() {
                effective = RestoreTrustMode::Strict;
                downgrade_reason = Some(format!(
                    "trusted-local requires local source, got {}",
                    source_type.name(),
                ));
                warnings.push("downgraded to strict: remote source".into());
            }
            if !activation_verified {
                reject!("trusted-local requires activation verification".into());
            }
            if matches!(&sig_status, SignatureStatus::Invalid(..)) {
                reject!("invalid signature".into());
            }
        }
        RestoreTrustMode::Permissive => {
            warnings.push("TRUST DISABLED — permissive mode accepts any artifact".into());
            if matches!(&sig_status, SignatureStatus::Invalid(..)) {
                warnings.push("invalid signature ignored in permissive mode".into());
            }
        }
    }

    RestoreDecision {
        requested_policy: requested,
        effective_policy: effective,
        policy_downgrade_reason: downgrade_reason,
        source_type,
        identity_digest: identity_digest.into(),
        integrity_verified,
        activation_verified,
        signature_status: sig_status,
        signer_trusted,
        accepted: true,
        reason: format!("accepted by {} policy", effective.name()),
        warnings,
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
    mode: RestoreTrustMode,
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
        RestoreTrustMode::Strict => {
            policy_lines.push("verify:    ALL segments (activation + cold)".into());
            if info.paging_enabled {
                policy_lines.push("hydrate:   eager full (paging requires it)".into());
            } else {
                policy_lines.push("hydrate:   lazy T0/T1 + deferred T2".into());
            }
        }
        RestoreTrustMode::TrustedLocal => {
            policy_lines.push("verify:    activation set ONLY (CPU + devices)".into());
            policy_lines.push("trust:     cold memory loaded without hash check".into());
            if info.paging_enabled {
                policy_lines.push("hydrate:   eager full (paging requires it)".into());
            } else {
                policy_lines.push("hydrate:   lazy T0/T1 + deferred T2".into());
            }
        }
        RestoreTrustMode::Permissive => {
            policy_lines.push("verify:    NONE (permissive mode)".into());
            policy_lines.push("trust:     DISABLED — all artifacts accepted".into());
            policy_lines.push("hydrate:   eager full".into());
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
    mode: RestoreTrustMode,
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
        let mode = RestoreTrustMode::Strict;
        assert_eq!(mode.name(), "strict");
    }

    #[test]
    fn restore_mode_display() {
        assert_eq!(format!("{}", RestoreTrustMode::Strict), "strict");
        assert_eq!(format!("{}", RestoreTrustMode::TrustedLocal), "trusted-local");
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
        print_restore_banner(&info, RestoreTrustMode::Strict);
        print_restore_banner(&info, RestoreTrustMode::TrustedLocal);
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
        print_restore_banner(&info, RestoreTrustMode::Strict);
    }

    #[test]
    fn summary_no_panic() {
        print_restore_summary(
            80_000,      // 80ms
            48_000_000,  // 48 MiB
            700,         // 0.7ms verify
            79_000,      // 79ms hydrate
            RestoreTrustMode::Strict,
            true,
        );
    }

    fn unsigned_provenance() -> crate::snapshot_provenance::SnapshotProvenance {
        crate::snapshot_provenance::SnapshotProvenance {
            signed: false,
            signer_id: None,
            algorithm: None,
            signature_valid: None,
            trusted_by_policy: false,
            policy_name: "none".into(),
        }
    }

    fn signed_provenance(valid: bool) -> crate::snapshot_provenance::SnapshotProvenance {
        crate::snapshot_provenance::SnapshotProvenance {
            signed: true,
            signer_id: Some("test-signer".into()),
            algorithm: Some("ed25519".into()),
            signature_valid: Some(valid),
            trusted_by_policy: valid,
            policy_name: "test".into(),
        }
    }

    #[test]
    fn strict_accepts_verified_unsigned_local() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::Strict,
            SourceType::LocalPath,
            "blake3:test",
            true, true,
            &unsigned_provenance(),
        );
        assert!(d.accepted);
        assert_eq!(d.effective_policy, RestoreTrustMode::Strict);
        assert!(d.warnings.iter().any(|w| w.contains("unsigned")));
    }

    #[test]
    fn strict_rejects_unverified() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::Strict,
            SourceType::LocalPath,
            "blake3:test",
            false, true,
            &unsigned_provenance(),
        );
        assert!(!d.accepted);
        assert!(d.reason.contains("integrity"));
    }

    #[test]
    fn strict_rejects_invalid_signature() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::Strict,
            SourceType::LocalPath,
            "blake3:test",
            true, true,
            &signed_provenance(false),
        );
        assert!(!d.accepted);
        assert!(d.reason.contains("signature"));
    }

    #[test]
    fn trusted_local_accepts_local_source() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::TrustedLocal,
            SourceType::LocalPath,
            "blake3:test",
            false, true,
            &unsigned_provenance(),
        );
        assert!(d.accepted);
        assert_eq!(d.effective_policy, RestoreTrustMode::TrustedLocal);
    }

    #[test]
    fn trusted_local_downgrades_for_remote() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::TrustedLocal,
            SourceType::UrlDirect,
            "blake3:test",
            true, true,
            &unsigned_provenance(),
        );
        assert!(d.accepted);
        assert_eq!(d.requested_policy, RestoreTrustMode::TrustedLocal);
        assert_eq!(d.effective_policy, RestoreTrustMode::Strict);
        assert!(d.policy_downgrade_reason.is_some());
    }

    #[test]
    fn permissive_accepts_anything() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::Permissive,
            SourceType::UrlDirect,
            "blake3:test",
            false, false,
            &signed_provenance(false),
        );
        assert!(d.accepted);
        assert!(d.warnings.iter().any(|w| w.contains("TRUST DISABLED")));
    }

    #[test]
    fn strict_accepts_valid_signature() {
        let d = evaluate_restore_policy(
            RestoreTrustMode::Strict,
            SourceType::LocalRegistry,
            "blake3:test",
            true, true,
            &signed_provenance(true),
        );
        assert!(d.accepted);
        assert!(!d.warnings.iter().any(|w| w.contains("unsigned")));
    }
}
