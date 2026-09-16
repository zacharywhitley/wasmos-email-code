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
//!   The path may be an `http://` or `https://` URL; if so, the
//!   provider fetches it directly via `wasi:http/outgoing-handler`
//!   when `capabilities.network_read` is set (see *URL fetch path*
//!   below).
//! - `initrd <path>` — selects the initrd.  Optional.  Also accepts
//!   URLs when `network_read` is granted.
//! - `boot` — terminates parsing.  Anything after `boot` is ignored.
//!
//! Explicitly **not** supported: `imgfetch`, `chain`, `dhcp`, `set`,
//! conditional flow control, and most other iPXE features.
//!
//! # URL fetch path
//!
//! When a `kernel` or `initrd` directive names a URL
//! (`http://` / `https://`) and the caller grants
//! `capabilities.network_read`, the provider fetches the bytes itself
//! inside `prepare()` rather than requiring the caller to pre-resolve
//! them.  This makes `IpxeScriptProvider` self-contained for
//! URL-based scripts: the caller only needs to supply the `script`
//! artifact; kernel and initrd are fetched on demand.
//!
//! Non-URL paths still require the caller to have resolved the
//! artifact into the `BootRequest` before calling `prepare()`.
//!
//! # Chain flow
//!
//! The provider itself doesn't run any guest code.  It parses the
//! script, resolves kernel / initrd (via request artifact or URL
//! fetch), and returns `BootStageResult::Chain(NextStageRequest)`
//! targeting `linux-direct-v1`.  The boot manager picks up the chain,
//! runs linux-direct against the synthesised request, and Linux boots.
//!
//! This is the first production use of the chain mechanism from
//! §22.9 of the design doc.

use super::provider::BootProvider;
use super::types::{
    ArtifactSource, ArtifactType, BootArtifact, BootConfig, BootError, BootRequest,
    BootStageResult, CapabilitySet, NextStageRequest, ProviderMetadata, TrustState,
    ValidationResult,
};

pub const PROVIDER_ID: &str = "ipxe-script-v1";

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
                if is_url(&parsed.kernel_path) {
                    // URL kernel: the provider will fetch it in
                    // prepare(), but only if the caller granted
                    // network_read.
                    if !req.capabilities.network_read {
                        return ValidationResult::fail(format!(
                            "iPXE script references URL kernel '{}' but \
                             capabilities.network_read is not granted",
                            parsed.kernel_path,
                        ));
                    }
                } else if req.artifact("kernel").is_none()
                    && req.artifact(&parsed.kernel_path).is_none()
                {
                    // Non-URL kernel: must be pre-resolved by caller.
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

        // Resolve kernel: fetch from URL or look up in the request.
        let kernel = resolve_artifact(
            "kernel",
            &parsed.kernel_path,
            ArtifactType::LinuxKernel,
            Some("bzImage"),
            req,
        )?;

        // Resolve optional initrd.
        let initrd = parsed.initrd_path.as_deref()
            .map(|p| resolve_artifact("initrd", p, ArtifactType::Initrd, Some("cpio newc"), req))
            .transpose()?;

        // Build the NextStageRequest.  Canonical ids (`kernel`,
        // `initrd`) so linux-direct's validate() finds them.
        let mut artifacts = vec![kernel];
        if let Some(ia) = initrd {
            artifacts.push(ia);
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

// ---- URL detection and artifact resolution --------------------------------

/// Returns `true` if `s` is an `http://` or `https://` URL.
///
/// Exported so callers (e.g. `main.rs`) can skip pre-resolving URL
/// artifacts and rely on the provider to fetch them instead.
pub fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// Resolve an artifact by looking it up in the request, or — when the
/// path is a URL — fetching it via `wasi:http/outgoing-handler`.
///
/// `canonical_id` is the artifact id the next-stage provider expects
/// (e.g. `"kernel"`).  `path` is what the iPXE script named.
fn resolve_artifact(
    canonical_id: &str,
    path: &str,
    artifact_type: ArtifactType,
    format_hint: Option<&str>,
    req: &BootRequest,
) -> Result<BootArtifact, BootError> {
    if is_url(path) {
        // URL path: fetch bytes via wasi:http.  Only reachable when
        // validate() already confirmed network_read is granted.
        eprintln!("ipxe-script: fetching {} from {}", canonical_id, path);
        let bytes = fetch_artifact_url(path)?;
        eprintln!("ipxe-script: fetched {} bytes for {}", bytes.len(), canonical_id);
        return Ok(BootArtifact {
            artifact_id: canonical_id.into(),
            artifact_type,
            source: ArtifactSource::Bytes(bytes),
            content_hash: None,
            format_hint: format_hint.map(String::from),
            trust_state: TrustState::Unverified,
        });
    }
    // Non-URL: look up in request by script path, then canonical id.
    let a = req
        .artifact(path)
        .or_else(|| req.artifact(canonical_id))
        .ok_or_else(|| BootError::ArtifactMissing { artifact_id: path.to_string() })?;
    Ok(BootArtifact {
        artifact_id: canonical_id.into(),
        artifact_type,
        source: a.source.clone(),
        content_hash: a.content_hash.clone(),
        format_hint: a.format_hint.clone(),
        trust_state: a.trust_state,
    })
}

/// Fetch a URL via `wasi:http/outgoing-handler` (wstd).
///
/// Only compiled on wasm32 — on native targets this returns an error
/// so unit tests that don't exercise the URL path continue to compile
/// and pass.
fn fetch_artifact_url(url: &str) -> Result<Vec<u8>, BootError> {
    #[cfg(target_arch = "wasm32")]
    {
        use wstd::http::{Body, BodyExt, Client, Request};
        wstd::runtime::block_on(async {
            let client = Client::new();
            let uri: wstd::http::Uri = url
                .parse()
                .map_err(|e| BootError::ProviderPreparationFailed(
                    format!("invalid URL {url}: {e}"),
                ))?;
            let req = Request::builder()
                .uri(uri)
                .body(Body::empty())
                .map_err(|e| BootError::ProviderPreparationFailed(
                    format!("build request {url}: {e}"),
                ))?;
            let resp = client
                .send(req)
                .await
                .map_err(|e| BootError::ProviderPreparationFailed(
                    format!("fetch {url}: {e}"),
                ))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(BootError::ProviderPreparationFailed(
                    format!("HTTP {status} fetching {url}"),
                ));
            }
            let body = resp
                .into_body()
                .into_boxed_body()
                .collect()
                .await
                .map_err(|e| BootError::ProviderPreparationFailed(
                    format!("collect body {url}: {e}"),
                ))?;
            Ok(body.to_bytes().to_vec())
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err(BootError::ProviderPreparationFailed(format!(
            "wasi:http not available on this target; cannot fetch {url}"
        )))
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

    // ---- is_url tests ----

    #[test]
    fn is_url_recognises_http_and_https() {
        assert!(is_url("http://example.com/bzImage"));
        assert!(is_url("https://example.com/bzImage"));
        assert!(!is_url("bzImage"));
        assert!(!is_url("initramfs"));
        assert!(!is_url("/assets/bzImage"));
    }

    // ---- URL kernel validation tests ----

    #[test]
    fn validate_url_kernel_requires_network_read() {
        let p = IpxeScriptProvider::new();
        let req = make_request(vec![
            script_artifact("kernel http://example.com/bzImage\nboot\n"),
        ]);
        // network_read defaults to false in make_request
        let v = p.validate(&req);
        assert!(!v.ok);
        assert!(v.messages[0].message.contains("network_read"));
    }

    #[test]
    fn validate_url_kernel_passes_when_network_read_granted() {
        let p = IpxeScriptProvider::new();
        let mut req = make_request(vec![
            script_artifact("kernel http://example.com/bzImage\nboot\n"),
        ]);
        req.capabilities.network_read = true;
        let v = p.validate(&req);
        assert!(v.ok, "unexpected failure: {:?}", v.messages);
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
