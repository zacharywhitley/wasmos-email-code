#![allow(dead_code)]
//! iPXE script provider — parses a minimal subset of the iPXE
//! scripting language and chains to another provider via
//! `BootStageResult::Chain`.
//!
//! # Supported syntax
//!
//! ```text
//! #!ipxe
//! kernel bzImage console=ttyS0 panic=-1
//! initrd initramfs.cpio
//! boot
//! ```
//!
//! Lines starting with `#` or empty lines are ignored.  Supported
//! directives:
//!
//! - `kernel <path> [cmdline...]` — selects the Linux kernel and the
//!   rest of the line becomes the kernel command line.  Required.
//! - `initrd <path>` — selects the initrd.  Optional.
//! - `boot` — terminates parsing.  Anything after `boot` is ignored.
//!
//! Explicitly **not** supported in v1: HTTP URLs (paths are treated
//! as opaque identifiers — the caller's artifact resolver reads the
//! bytes and passes them in the `BootRequest`), `imgfetch`, `chain`,
//! `dhcp`, `set`, conditional flow control, and most other iPXE
//! features.  These land when the network bridge does.
//!
//! # Chain flow
//!
//! The provider itself doesn't run any guest code.  It parses the
//! script, looks for matching `kernel` / `initrd` artifacts in the
//! request (already resolved to bytes by the caller), and returns
//! `BootStageResult::Chain(NextStageRequest)` targeting
//! `linux-direct-v1`.  The boot manager picks up the chain, runs
//! linux-direct against the synthesised request, and Linux boots.
//!
//! This is the first production use of the chain mechanism from
//! §22.9 of the design doc.

use super::provider::BootProvider;
use super::types::{
    ArtifactType, BootArtifact, BootConfig, BootError, BootRequest, BootStageResult,
    CapabilitySet, NextStageRequest, ProviderMetadata, ValidationResult,
};

pub const PROVIDER_ID: &str = "ipxe-script-v1";
const SUPPORTED_PROFILES: &[&str] = &["netboot-v1"];

pub struct IpxeScriptProvider;

impl IpxeScriptProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for IpxeScriptProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BootProvider for IpxeScriptProvider {
    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            provider_id: PROVIDER_ID,
            provider_version: env!("CARGO_PKG_VERSION"),
            supported_profiles: SUPPORTED_PROFILES,
            required_artifact_types: &[ArtifactType::BootScript, ArtifactType::LinuxKernel],
            required_capabilities: CapabilitySet {
                artifact_read: true,
                // Future: network_read for HTTP-fetched scripts.
                ..Default::default()
            },
        }
    }

    fn validate(&self, req: &BootRequest) -> ValidationResult {
        let script = match req.artifact("script") {
            Some(a) => a,
            None => {
                return ValidationResult::fail(
                    "ipxe-script provider requires an artifact with id 'script'",
                );
            }
        };
        let text = match std::str::from_utf8(script.bytes()) {
            Ok(s) => s,
            Err(_) => {
                return ValidationResult::fail("iPXE script must be valid UTF-8");
            }
        };
        match parse_script(text) {
            Ok(parsed) => {
                // The script named a kernel; the caller must have
                // resolved it into the request as an artifact named
                // after the script's `kernel` directive OR as a
                // well-known id `kernel`.
                if req.artifact("kernel").is_none()
                    && req.artifact(&parsed.kernel_path).is_none()
                {
                    return ValidationResult::fail(format!(
                        "iPXE script references kernel '{}' but no matching \
                         artifact was resolved",
                        parsed.kernel_path,
                    ));
                }
                ValidationResult::pass()
            }
            Err(msg) => ValidationResult::fail(msg),
        }
    }

    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
        let script = req
            .artifact("script")
            .ok_or_else(|| BootError::ArtifactMissing { artifact_id: "script".into() })?;
        let text = std::str::from_utf8(script.bytes())
            .map_err(|_| BootError::ProviderPreparationFailed("iPXE script is not UTF-8".into()))?;
        let parsed = parse_script(text)
            .map_err(BootError::ProviderPreparationFailed)?;

        // Resolve the kernel + optional initrd.  Check by the
        // script's path first, then fall back to the conventional
        // ids `kernel` / `initrd`.
        let kernel = req
            .artifact(&parsed.kernel_path)
            .or_else(|| req.artifact("kernel"))
            .ok_or_else(|| {
                BootError::ArtifactMissing { artifact_id: parsed.kernel_path.clone() }
            })?;
        let initrd = parsed.initrd_path.as_deref().and_then(|p| {
            req.artifact(p).or_else(|| req.artifact("initrd"))
        });

        // Build the NextStageRequest.  We rebuild the artifact list
        // with canonical ids (`kernel`, `initrd`) so linux-direct's
        // validate() finds them under the names it expects.
        let mut artifacts: Vec<BootArtifact> = Vec::new();
        artifacts.push(BootArtifact {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: kernel.source.clone(),
            content_hash: kernel.content_hash.clone(),
            format_hint: kernel.format_hint.clone(),
            trust_state: kernel.trust_state,
        });
        if let Some(initrd) = initrd {
            artifacts.push(BootArtifact {
                artifact_id: "initrd".into(),
                artifact_type: ArtifactType::Initrd,
                source: initrd.source.clone(),
                content_hash: initrd.content_hash.clone(),
                format_hint: initrd.format_hint.clone(),
                trust_state: initrd.trust_state,
            });
        }

        let next = NextStageRequest {
            provider_id: super::linux_direct::PROVIDER_ID.into(),
            profile_id: "linux-direct-v1",
            profile_version: 1,
            guest_memory_bytes: req.guest_memory_bytes,
            artifacts,
            config: BootConfig { cmdline: parsed.cmdline },
        };

        Ok(BootStageResult::Chain(next))
    }

    fn report(&self) -> super::types::BootReport {
        super::types::BootReport {
            provider_id: PROVIDER_ID.into(),
            warnings: vec![],
            notes: vec![],
        }
    }
}

// ---- script parser --------------------------------------------------------

/// Result of parsing a minimal iPXE script.  The kernel path and
/// command line are always present; initrd is optional.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedScript {
    pub kernel_path: String,
    pub cmdline: String,
    pub initrd_path: Option<String>,
}

/// Parse a minimal iPXE script.  Returns an error string explaining
/// what was wrong for any malformed input.
pub fn parse_script(text: &str) -> Result<ParsedScript, String> {
    let mut kernel_path: Option<String> = None;
    let mut cmdline = String::new();
    let mut initrd_path: Option<String> = None;
    let mut saw_boot = false;

    for (lineno, raw) in text.lines().enumerate() {
        let lineno = lineno + 1;
        // The shebang / comment syntax: `#!ipxe` is traditionally
        // the first line of an iPXE script.  Any line starting with
        // `#` is a comment.  Blank lines are ignored.
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let directive = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();
        match directive {
            "kernel" => {
                if kernel_path.is_some() {
                    return Err(format!(
                        "line {}: duplicate `kernel` directive",
                        lineno,
                    ));
                }
                let mut path_parts = rest.splitn(2, char::is_whitespace);
                let path = path_parts.next().unwrap_or("").trim();
                if path.is_empty() {
                    return Err(format!(
                        "line {}: `kernel` directive needs a path",
                        lineno,
                    ));
                }
                kernel_path = Some(path.to_string());
                cmdline = path_parts.next().unwrap_or("").trim().to_string();
            }
            "initrd" => {
                if initrd_path.is_some() {
                    return Err(format!(
                        "line {}: duplicate `initrd` directive",
                        lineno,
                    ));
                }
                if rest.is_empty() {
                    return Err(format!(
                        "line {}: `initrd` directive needs a path",
                        lineno,
                    ));
                }
                initrd_path = Some(rest.to_string());
            }
            "boot" => {
                saw_boot = true;
                break;
            }
            other => {
                return Err(format!(
                    "line {}: unsupported iPXE directive `{}`",
                    lineno, other,
                ));
            }
        }
    }

    let kernel_path = kernel_path
        .ok_or_else(|| "script has no `kernel` directive".to_string())?;
    if !saw_boot {
        return Err("script is missing the final `boot` directive".into());
    }
    Ok(ParsedScript { kernel_path, cmdline, initrd_path })
}

// ---- tests ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::types::{
        ArtifactSource, BootArtifact, BootConfig, BootRequest, CapabilitySet, DeterminismMode,
        FallbackPolicy, TrustState,
    };

    // ---- parser tests ----

    #[test]
    fn parse_minimal_script() {
        let script = "#!ipxe\nkernel bzImage console=ttyS0\ninitrd initramfs\nboot\n";
        let parsed = parse_script(script).unwrap();
        assert_eq!(parsed.kernel_path, "bzImage");
        assert_eq!(parsed.cmdline, "console=ttyS0");
        assert_eq!(parsed.initrd_path.as_deref(), Some("initramfs"));
    }

    #[test]
    fn parse_kernel_only_no_cmdline() {
        let script = "kernel vmlinuz\nboot\n";
        let parsed = parse_script(script).unwrap();
        assert_eq!(parsed.kernel_path, "vmlinuz");
        assert_eq!(parsed.cmdline, "");
        assert_eq!(parsed.initrd_path, None);
    }

    #[test]
    fn parse_ignores_blank_and_comment_lines() {
        let script = "\n# comment\n\n#!ipxe\n\nkernel k a=1 b=2\n\nboot\n";
        let parsed = parse_script(script).unwrap();
        assert_eq!(parsed.kernel_path, "k");
        assert_eq!(parsed.cmdline, "a=1 b=2");
    }

    #[test]
    fn parse_rejects_missing_kernel() {
        let err = parse_script("initrd foo\nboot\n").unwrap_err();
        assert!(err.contains("no `kernel` directive"));
    }

    #[test]
    fn parse_rejects_missing_boot() {
        let err = parse_script("kernel k\ninitrd i\n").unwrap_err();
        assert!(err.contains("missing the final `boot` directive"));
    }

    #[test]
    fn parse_rejects_duplicate_kernel() {
        let err = parse_script("kernel a\nkernel b\nboot\n").unwrap_err();
        assert!(err.contains("duplicate `kernel`"));
    }

    #[test]
    fn parse_rejects_unsupported_directive() {
        let err = parse_script("dhcp net0\nkernel k\nboot\n").unwrap_err();
        assert!(err.contains("unsupported iPXE directive `dhcp`"));
    }

    #[test]
    fn parse_stops_at_boot() {
        // Anything after `boot` is ignored — iPXE scripts can have
        // cleanup / error-handler code that only runs on fall-through.
        let script = "kernel k\nboot\nshould_not_be_parsed\n";
        let parsed = parse_script(script).unwrap();
        assert_eq!(parsed.kernel_path, "k");
    }

    // ---- provider tests ----

    fn script_artifact(text: &str) -> BootArtifact {
        BootArtifact {
            artifact_id: "script".into(),
            artifact_type: ArtifactType::BootScript,
            source: ArtifactSource::Bytes(text.as_bytes().to_vec()),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn kernel_artifact(id: &str) -> BootArtifact {
        BootArtifact {
            artifact_id: id.into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSource::Bytes(vec![0u8; 1024]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn initrd_artifact(id: &str) -> BootArtifact {
        BootArtifact {
            artifact_id: id.into(),
            artifact_type: ArtifactType::Initrd,
            source: ArtifactSource::Bytes(vec![0u8; 256]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn make_request(artifacts: Vec<BootArtifact>) -> BootRequest {
        BootRequest {
            profile_id: "netboot-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig::default(),
            capabilities: CapabilitySet {
                artifact_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
            devices: Vec::new(),
        }
    }

    #[test]
    fn validate_passes_with_script_and_kernel() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("#!ipxe\nkernel bzImage console=ttyS0\nboot\n"),
            kernel_artifact("bzImage"),
        ]);
        assert!(p.validate(&req).ok);
    }

    #[test]
    fn validate_rejects_missing_script() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![kernel_artifact("kernel")]);
        let v = p.validate(&req);
        assert!(!v.ok);
        assert!(v.messages[0].message.contains("'script'"));
    }

    #[test]
    fn validate_rejects_missing_kernel_artifact() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("kernel bzImage\nboot\n"),
            // no kernel resolved
        ]);
        let v = p.validate(&req);
        assert!(!v.ok);
        assert!(v.messages[0].message.contains("bzImage"));
    }

    #[test]
    fn validate_accepts_well_known_kernel_id() {
        // Script refers to kernel as "bzImage" but the resolver
        // provided it under the canonical id "kernel".  Both should
        // satisfy the validator.
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("kernel bzImage\nboot\n"),
            kernel_artifact("kernel"),
        ]);
        assert!(p.validate(&req).ok);
    }

    #[test]
    fn prepare_chains_to_linux_direct() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("kernel bzImage console=ttyS0 panic=-1\ninitrd initramfs\nboot\n"),
            kernel_artifact("bzImage"),
            initrd_artifact("initramfs"),
        ]);
        let stage = p.prepare(&req).expect("prepare");
        match stage {
            BootStageResult::Chain(next) => {
                assert_eq!(next.provider_id, super::super::linux_direct::PROVIDER_ID);
                assert_eq!(next.profile_id, "linux-direct-v1");
                assert_eq!(next.config.cmdline, "console=ttyS0 panic=-1");
                // Artifacts should be renamed to canonical ids so
                // linux-direct's validate() finds them.
                assert!(next.artifacts.iter().any(|a| a.artifact_id == "kernel"));
                assert!(next.artifacts.iter().any(|a| a.artifact_id == "initrd"));
            }
            BootStageResult::Final(_) => panic!("expected Chain, got Final"),
        }
    }

    #[test]
    fn prepare_without_initrd_omits_it_from_next_stage() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("kernel vmlinuz quiet\nboot\n"),
            kernel_artifact("vmlinuz"),
        ]);
        let stage = p.prepare(&req).unwrap();
        match stage {
            BootStageResult::Chain(next) => {
                assert_eq!(next.config.cmdline, "quiet");
                assert_eq!(next.artifacts.len(), 1);
                assert_eq!(next.artifacts[0].artifact_id, "kernel");
            }
            _ => panic!("expected Chain"),
        }
    }

    #[test]
    fn prepare_propagates_script_parse_errors() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("dhcp\nboot\n"),
            kernel_artifact("kernel"),
        ]);
        match p.prepare(&req) {
            Err(BootError::ProviderPreparationFailed(msg)) => {
                assert!(msg.contains("unsupported"));
            }
            other => panic!("expected ProviderPreparationFailed, got {:?}", other),
        }
    }
}
