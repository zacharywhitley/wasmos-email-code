//! Resolver — Phase 2 of the Control Plane / Machine Assembly
//! Component.
//!
//! Turns a declarative [`MachineSpecification`] into a
//! [`ResolvedSpec`] by doing the I/O and registry lookups the
//! Phase 3 validator and Phase 3 plan builder rely on:
//!
//!   1. schema / version sanity check
//!   2. machine id assignment (user-specified or auto)
//!   3. profile descriptor lookup (with optional version pin)
//!   4. boot provider id lookup
//!   5. artifact byte loading (inline / path / URL) + warnings
//!   6. device declaration normalisation
//!
//! The resolver never validates cross-layer compatibility — that's
//! Phase 3.  It only answers: *can I read everything the spec
//! references, and does every referenced name exist in its
//! registry?*
//!
//! Every step returns [`ResolverError`] on failure with enough
//! context to point the caller at the offending spec field.

use std::collections::HashSet;

use crate::boot::manager;
use crate::boot::types::TrustState;
use crate::profile::registry as profile_registry;
use crate::profile::types::MachineProfileDescriptor;

use super::types::{
    ArtifactRef, ArtifactSourceRef, DeviceSpec, MachineSpecification,
    ProfileSelection, ResolvedArtifact, SPEC_VERSION,
};

// ----------------------------------------------------------------
// ResolverError
// ----------------------------------------------------------------

/// Errors raised during resolution.  Each variant points at the
/// concrete spec field that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolverError {
    /// `spec_version` doesn't match the control plane's current
    /// [`super::SPEC_VERSION`].
    InvalidSpecVersion { found: u32, expected: u32 },
    /// A required spec field was empty.
    EmptySpecField { field: &'static str },
    /// Two artifacts share the same `artifact_id`.
    DuplicateArtifactId { artifact_id: String },
    /// Two devices share the same `id`.
    DuplicateDeviceId { device_id: String },
    /// Profile registry lookup failed.
    ProfileNotFound { profile_id: String },
    /// Profile version pin didn't match the registry's version.
    ProfileVersionMismatch {
        profile_id: String,
        expected: u32,
        actual: u32,
    },
    /// Boot provider id isn't in the manager's default lookup.
    UnknownProvider {
        provider_id: String,
        reason: String,
    },
    /// Reading an artifact from its [`ArtifactSourceRef`] failed.
    ArtifactReadFailed {
        artifact_id: String,
        source_kind: &'static str,
        reason: String,
    },
    /// The resolver can't handle this artifact source in the
    /// current build (e.g. URL fetch on the host-test target).
    UnsupportedArtifactSource {
        artifact_id: String,
        source_kind: &'static str,
        reason: String,
    },
}

impl std::fmt::Display for ResolverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSpecVersion { found, expected } => write!(
                f,
                "invalid spec_version {}, expected {}",
                found, expected
            ),
            Self::EmptySpecField { field } => {
                write!(f, "required spec field '{}' is empty", field)
            }
            Self::DuplicateArtifactId { artifact_id } => write!(
                f,
                "duplicate artifact id '{}' in spec",
                artifact_id
            ),
            Self::DuplicateDeviceId { device_id } => {
                write!(f, "duplicate device id '{}' in spec", device_id)
            }
            Self::ProfileNotFound { profile_id } => {
                write!(f, "profile '{}' not found in registry", profile_id)
            }
            Self::ProfileVersionMismatch {
                profile_id,
                expected,
                actual,
            } => write!(
                f,
                "profile '{}' version mismatch: spec pinned {}, registry has {}",
                profile_id, expected, actual
            ),
            Self::UnknownProvider { provider_id, reason } => {
                write!(f, "unknown boot provider '{}': {}", provider_id, reason)
            }
            Self::ArtifactReadFailed { artifact_id, source_kind, reason } => {
                write!(
                    f,
                    "artifact '{}' ({}) read failed: {}",
                    artifact_id, source_kind, reason
                )
            }
            Self::UnsupportedArtifactSource {
                artifact_id,
                source_kind,
                reason,
            } => write!(
                f,
                "artifact '{}' source kind '{}' unsupported: {}",
                artifact_id, source_kind, reason
            ),
        }
    }
}

impl std::error::Error for ResolverError {}

// ----------------------------------------------------------------
// Resolved sub-types
// ----------------------------------------------------------------

/// Minimal record of a successfully looked-up boot provider.
/// Phase 3 uses the id to build a [`crate::boot::BootRequest`];
/// the version string is captured for the manifest's
/// `resolved_provider_versions` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProvider {
    pub provider_id: String,
    /// Best-effort version string — the boot manager's provider
    /// metadata uses the crate's `CARGO_PKG_VERSION`, which we
    /// capture here so the manifest has a stable record.
    pub provider_version: String,
}

/// Owned-string normalized form of [`DeviceSpec`].  Phase 3 will
/// translate this into whatever shape the profile validator needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedDevice {
    pub id: String,
    pub impl_kind: String,
    pub classes: Vec<crate::profile::types::DeviceClass>,
}

impl From<&DeviceSpec> for NormalizedDevice {
    fn from(spec: &DeviceSpec) -> Self {
        Self {
            id: spec.id.clone(),
            impl_kind: spec.impl_kind.clone(),
            classes: spec.classes.clone(),
        }
    }
}

/// Aggregate output of [`resolve`] — everything Phase 3 needs to
/// run its validation orchestrator and build an
/// [`super::AssemblyPlan`].
#[derive(Debug, Clone)]
pub struct ResolvedSpec {
    pub machine_id: String,
    pub profile_descriptor: MachineProfileDescriptor,
    pub provider: ResolvedProvider,
    pub artifacts: Vec<ResolvedArtifact>,
    pub devices: Vec<NormalizedDevice>,
    /// Non-fatal notes collected during resolution.  Things like
    /// "artifact X requested hash verification but no hash
    /// implementation is available in this build".
    pub warnings: Vec<String>,
}

// ----------------------------------------------------------------
// Top-level entry point
// ----------------------------------------------------------------

/// Run the full resolution pipeline on `spec` in the canonical
/// order (schema → profile → provider → artifacts → devices).
///
/// Returns [`ResolverError`] on any failure; warnings that don't
/// break resolution land in `ResolvedSpec::warnings`.
pub fn resolve(spec: &MachineSpecification) -> Result<ResolvedSpec, ResolverError> {
    validate_schema(spec)?;
    let machine_id = resolve_machine_id(spec);
    let profile_descriptor = resolve_profile(&spec.profile)?;
    let provider = resolve_provider(&spec.boot.provider_id)?;
    let (artifacts, mut warnings) = resolve_artifacts(&spec.artifacts)?;
    let devices = normalize_devices(&spec.devices)?;

    // Cross-spec sanity: device id / artifact id duplication is
    // caught inside the per-step helpers.  Anything else that's
    // cross-cutting lands here.

    // Warn if the spec sets determinism=Pinned but no artifact
    // carries an expected_hash — the policy is effectively a
    // no-op and the operator should know.
    if spec.determinism.mode == crate::boot::DeterminismMode::Pinned
        && spec.artifacts.iter().all(|a| a.expected_hash.is_none())
    {
        warnings.push(
            "determinism=Pinned but no artifact has expected_hash — \
             reproducibility cannot be enforced"
                .into(),
        );
    }

    Ok(ResolvedSpec {
        machine_id,
        profile_descriptor,
        provider,
        artifacts,
        devices,
        warnings,
    })
}

// ----------------------------------------------------------------
// Per-step helpers
// ----------------------------------------------------------------

/// Reject malformed specs up-front so later steps can assume the
/// shape is sane.
pub fn validate_schema(spec: &MachineSpecification) -> Result<(), ResolverError> {
    if spec.spec_version != SPEC_VERSION {
        return Err(ResolverError::InvalidSpecVersion {
            found: spec.spec_version,
            expected: SPEC_VERSION,
        });
    }
    if spec.profile.profile_id.is_empty() {
        return Err(ResolverError::EmptySpecField { field: "profile.profile_id" });
    }
    if spec.boot.provider_id.is_empty() {
        return Err(ResolverError::EmptySpecField { field: "boot.provider_id" });
    }
    if let Some(id) = spec.machine_id.as_deref() {
        if id.is_empty() {
            return Err(ResolverError::EmptySpecField { field: "machine_id" });
        }
    }
    Ok(())
}

/// Return the machine id the control plane should use for this
/// instance.  User-specified takes precedence (§19.2 lock-in);
/// otherwise derive a deterministic default from the profile id.
pub fn resolve_machine_id(spec: &MachineSpecification) -> String {
    spec.machine_id.clone().unwrap_or_else(|| {
        format!("v86-{}-machine", spec.profile.profile_id)
    })
}

/// Look up the profile descriptor and, when a `version_pin` is
/// present, reject any version mismatch.
pub fn resolve_profile(
    selection: &ProfileSelection,
) -> Result<MachineProfileDescriptor, ResolverError> {
    let descriptor =
        profile_registry::lookup(&selection.profile_id).ok_or_else(|| {
            ResolverError::ProfileNotFound {
                profile_id: selection.profile_id.clone(),
            }
        })?;
    if let Some(pin) = selection.version_pin {
        if descriptor.version != pin {
            return Err(ResolverError::ProfileVersionMismatch {
                profile_id: selection.profile_id.clone(),
                expected: pin,
                actual: descriptor.version,
            });
        }
    }
    Ok(descriptor)
}

/// Verify the provider id is known to the boot manager.
///
/// `default_lookup` constructs a `Box<dyn BootProvider>` which we
/// immediately drop — the allocation cost is negligible and it
/// reuses the manager's existing validation logic.
pub fn resolve_provider(provider_id: &str) -> Result<ResolvedProvider, ResolverError> {
    match manager::default_lookup(provider_id) {
        Ok(boxed) => {
            let metadata = boxed.metadata();
            Ok(ResolvedProvider {
                provider_id: provider_id.to_string(),
                provider_version: metadata.provider_version.to_string(),
            })
        }
        Err(e) => Err(ResolverError::UnknownProvider {
            provider_id: provider_id.to_string(),
            reason: format!("{:?}", e),
        }),
    }
}

/// Read every artifact's bytes and assemble a
/// `Vec<ResolvedArtifact>`.  Returns resolved artifacts and any
/// non-fatal warnings collected along the way.
pub fn resolve_artifacts(
    refs: &[ArtifactRef],
) -> Result<(Vec<ResolvedArtifact>, Vec<String>), ResolverError> {
    // Duplicate-id check before we start reading bytes.
    let mut seen: HashSet<&str> = HashSet::new();
    for r in refs {
        if !seen.insert(r.artifact_id.as_str()) {
            return Err(ResolverError::DuplicateArtifactId {
                artifact_id: r.artifact_id.clone(),
            });
        }
    }

    let mut resolved = Vec::with_capacity(refs.len());
    let mut warnings = Vec::new();
    for r in refs {
        let bytes = load_bytes(r)?;
        if r.expected_hash.is_some() {
            warnings.push(format!(
                "artifact '{}' requested hash verification (expected_hash set) \
                 but the resolver has no hash implementation in this build — \
                 value will be recorded as unverified",
                r.artifact_id,
            ));
        }
        resolved.push(ResolvedArtifact {
            artifact_id: r.artifact_id.clone(),
            artifact_type: r.artifact_type,
            bytes,
            content_hash: r.expected_hash.clone(),
            format_hint: r.format_hint.clone(),
            trust_state: if r.expected_hash.is_some() {
                TrustState::Unverified
            } else {
                TrustState::Unknown
            },
            source_kind: r.source.kind_str(),
        });
    }
    Ok((resolved, warnings))
}

/// Dispatch artifact byte loading based on the source variant.
fn load_bytes(r: &ArtifactRef) -> Result<Vec<u8>, ResolverError> {
    match &r.source {
        ArtifactSourceRef::Inline(bytes) => Ok(bytes.clone()),
        ArtifactSourceRef::Path(path) => {
            std::fs::read(path).map_err(|e| ResolverError::ArtifactReadFailed {
                artifact_id: r.artifact_id.clone(),
                source_kind: "path",
                reason: format!("{}: {}", path, e),
            })
        }
        ArtifactSourceRef::Url(url) => load_url(&r.artifact_id, url),
    }
}

#[cfg(target_arch = "wasm32")]
fn load_url(artifact_id: &str, url: &str) -> Result<Vec<u8>, ResolverError> {
    use wstd::http::{Body, BodyExt, Client, Request};
    wstd::runtime::block_on(async {
        let client = Client::new();
        let uri: wstd::http::Uri = url.parse().map_err(|e| {
            ResolverError::ArtifactReadFailed {
                artifact_id: artifact_id.to_string(),
                source_kind: "url",
                reason: format!("invalid URI {}: {}", url, e),
            }
        })?;
        let req = Request::builder()
            .uri(uri)
            .body(Body::empty())
            .map_err(|e| ResolverError::ArtifactReadFailed {
                artifact_id: artifact_id.to_string(),
                source_kind: "url",
                reason: format!("build request {}: {}", url, e),
            })?;
        let resp = client.send(req).await.map_err(|e| ResolverError::ArtifactReadFailed {
            artifact_id: artifact_id.to_string(),
            source_kind: "url",
            reason: format!("send {}: {}", url, e),
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ResolverError::ArtifactReadFailed {
                artifact_id: artifact_id.to_string(),
                source_kind: "url",
                reason: format!("HTTP {} for {}", status, url),
            });
        }
        let body = resp
            .into_body()
            .into_boxed_body()
            .collect()
            .await
            .map_err(|e| ResolverError::ArtifactReadFailed {
                artifact_id: artifact_id.to_string(),
                source_kind: "url",
                reason: format!("collect body {}: {}", url, e),
            })?;
        Ok(body.to_bytes().to_vec())
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn load_url(artifact_id: &str, url: &str) -> Result<Vec<u8>, ResolverError> {
    Err(ResolverError::UnsupportedArtifactSource {
        artifact_id: artifact_id.to_string(),
        source_kind: "url",
        reason: format!(
            "wasi:http not available on this target; cannot fetch {}",
            url
        ),
    })
}

/// Convert the spec's device list to [`NormalizedDevice`]s.  Fails
/// if two devices share an id — the profile validator would catch
/// this later, but surfacing it at resolver time gives a more
/// localised error.
pub fn normalize_devices(
    specs: &[DeviceSpec],
) -> Result<Vec<NormalizedDevice>, ResolverError> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out = Vec::with_capacity(specs.len());
    for s in specs {
        if !seen.insert(s.id.as_str()) {
            return Err(ResolverError::DuplicateDeviceId {
                device_id: s.id.clone(),
            });
        }
        out.push(NormalizedDevice::from(s));
    }
    Ok(out)
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{ArtifactType, DeterminismMode};
    use crate::control::types::{
        ArtifactRef, ArtifactSourceRef, BootSelection, DeviceSpec,
        MachineSpecification, ProfileSelection,
    };
    use crate::profile::types::DeviceClass;

    fn sample_spec() -> MachineSpecification {
        MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        )
    }

    fn kernel_inline() -> ArtifactRef {
        ArtifactRef {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSourceRef::Inline(vec![0x12, 0x34, 0x56, 0x78]),
            expected_hash: None,
            format_hint: Some("bzImage".into()),
        }
    }

    // ---- validate_schema ----

    #[test]
    fn schema_rejects_wrong_version() {
        let mut s = sample_spec();
        s.spec_version = 99;
        assert!(matches!(
            validate_schema(&s),
            Err(ResolverError::InvalidSpecVersion { .. })
        ));
    }

    #[test]
    fn schema_rejects_empty_profile_id() {
        let mut s = sample_spec();
        s.profile.profile_id.clear();
        assert!(matches!(
            validate_schema(&s),
            Err(ResolverError::EmptySpecField { field: "profile.profile_id" })
        ));
    }

    #[test]
    fn schema_rejects_empty_provider_id() {
        let mut s = sample_spec();
        s.boot.provider_id.clear();
        assert!(matches!(
            validate_schema(&s),
            Err(ResolverError::EmptySpecField { field: "boot.provider_id" })
        ));
    }

    #[test]
    fn schema_rejects_empty_machine_id_override() {
        let s = sample_spec().with_machine_id("");
        assert!(matches!(
            validate_schema(&s),
            Err(ResolverError::EmptySpecField { field: "machine_id" })
        ));
    }

    // ---- resolve_machine_id ----

    #[test]
    fn machine_id_user_specified_wins() {
        let s = sample_spec().with_machine_id("my-machine");
        assert_eq!(resolve_machine_id(&s), "my-machine");
    }

    #[test]
    fn machine_id_auto_derived_from_profile() {
        let s = sample_spec();
        assert_eq!(resolve_machine_id(&s), "v86-linux-direct-v1-machine");
    }

    // ---- resolve_profile ----

    #[test]
    fn profile_lookup_happy_path() {
        let d = resolve_profile(&ProfileSelection::new("linux-direct-v1")).unwrap();
        assert_eq!(d.id, "linux-direct-v1");
    }

    #[test]
    fn profile_lookup_unknown_fails() {
        let err = resolve_profile(&ProfileSelection::new("nope")).unwrap_err();
        assert!(matches!(err, ResolverError::ProfileNotFound { .. }));
    }

    #[test]
    fn profile_version_pin_matches_registry() {
        assert!(resolve_profile(&ProfileSelection::pinned("linux-direct-v1", 1)).is_ok());
    }

    #[test]
    fn profile_version_pin_mismatch_rejected() {
        let err = resolve_profile(&ProfileSelection::pinned("linux-direct-v1", 99))
            .unwrap_err();
        assert!(matches!(err, ResolverError::ProfileVersionMismatch { .. }));
    }

    // ---- resolve_provider ----

    #[test]
    fn provider_lookup_linux_direct_succeeds() {
        let p = resolve_provider("linux-direct-v1").unwrap();
        assert_eq!(p.provider_id, "linux-direct-v1");
        assert!(!p.provider_version.is_empty());
    }

    #[test]
    fn provider_lookup_unknown_fails() {
        let err = resolve_provider("mystery-v1").unwrap_err();
        assert!(matches!(err, ResolverError::UnknownProvider { .. }));
    }

    // ---- resolve_artifacts ----

    #[test]
    fn artifacts_resolve_inline_source() {
        let (artifacts, warnings) =
            resolve_artifacts(&[kernel_inline()]).unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].bytes, vec![0x12, 0x34, 0x56, 0x78]);
        assert_eq!(artifacts[0].size_bytes(), 4);
        assert_eq!(artifacts[0].source_kind, "inline");
        assert!(warnings.is_empty());
    }

    #[test]
    fn artifacts_rejects_duplicate_ids() {
        let dup = vec![kernel_inline(), kernel_inline()];
        assert!(matches!(
            resolve_artifacts(&dup),
            Err(ResolverError::DuplicateArtifactId { .. })
        ));
    }

    #[test]
    fn artifacts_expected_hash_adds_warning_but_not_error() {
        let mut a = kernel_inline();
        a.expected_hash = Some("sha256:deadbeef".into());
        let (resolved, warnings) = resolve_artifacts(&[a]).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].trust_state, TrustState::Unverified);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("hash verification"));
    }

    #[test]
    fn artifacts_path_read_failure_reports_path() {
        let r = ArtifactRef {
            artifact_id: "ghost".into(),
            artifact_type: ArtifactType::ConfigBlob,
            source: ArtifactSourceRef::Path(
                "/definitely/not/a/real/path/ghost.bin".into(),
            ),
            expected_hash: None,
            format_hint: None,
        };
        let err = resolve_artifacts(&[r]).unwrap_err();
        match err {
            ResolverError::ArtifactReadFailed {
                artifact_id,
                source_kind,
                reason,
            } => {
                assert_eq!(artifact_id, "ghost");
                assert_eq!(source_kind, "path");
                assert!(reason.contains("ghost.bin"));
            }
            other => panic!("expected ArtifactReadFailed, got {other:?}"),
        }
    }

    #[test]
    fn artifacts_url_unsupported_on_host_target() {
        let r = ArtifactRef {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSourceRef::Url("http://example/k".into()),
            expected_hash: None,
            format_hint: None,
        };
        // On the host test target, URL fetches are unsupported.
        // On wasm32-wasip2 the wstd path compiles — but unit tests
        // run on the host so this test exercises the non-wasm stub.
        let err = resolve_artifacts(&[r]).unwrap_err();
        assert!(matches!(err, ResolverError::UnsupportedArtifactSource { .. }));
    }

    // ---- normalize_devices ----

    #[test]
    fn normalize_devices_happy_path() {
        let specs = vec![
            DeviceSpec::new("pit", "8253", vec![DeviceClass::Timer]),
            DeviceSpec::new("uart0", "16550", vec![DeviceClass::Console]),
        ];
        let out = normalize_devices(&specs).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].id, "pit");
        assert_eq!(out[1].classes, vec![DeviceClass::Console]);
    }

    #[test]
    fn normalize_devices_rejects_duplicate_ids() {
        let specs = vec![
            DeviceSpec::new("pit", "8253", vec![DeviceClass::Timer]),
            DeviceSpec::new("pit", "8253", vec![DeviceClass::Timer]),
        ];
        assert!(matches!(
            normalize_devices(&specs),
            Err(ResolverError::DuplicateDeviceId { .. })
        ));
    }

    // ---- resolve() integration ----

    #[test]
    fn resolve_happy_path_populates_all_fields() {
        let spec = sample_spec()
            .with_artifact(kernel_inline())
            .with_device(DeviceSpec::new("pit", "8253", vec![DeviceClass::Timer]));
        let resolved = resolve(&spec).unwrap();
        assert_eq!(resolved.machine_id, "v86-linux-direct-v1-machine");
        assert_eq!(resolved.profile_descriptor.id, "linux-direct-v1");
        assert_eq!(resolved.provider.provider_id, "linux-direct-v1");
        assert_eq!(resolved.artifacts.len(), 1);
        assert_eq!(resolved.devices.len(), 1);
        assert!(resolved.warnings.is_empty());
    }

    #[test]
    fn resolve_propagates_profile_not_found() {
        let mut spec = sample_spec();
        spec.profile.profile_id = "nope".into();
        assert!(matches!(
            resolve(&spec),
            Err(ResolverError::ProfileNotFound { .. })
        ));
    }

    #[test]
    fn resolve_warns_when_pinned_determinism_has_no_hashes() {
        let mut spec = sample_spec().with_artifact(kernel_inline());
        spec.determinism.mode = DeterminismMode::Pinned;
        let resolved = resolve(&spec).unwrap();
        assert!(resolved
            .warnings
            .iter()
            .any(|w| w.contains("determinism=Pinned")));
    }
}
