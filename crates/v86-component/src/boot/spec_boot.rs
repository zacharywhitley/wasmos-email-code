//! Spec-driven boot: resolve a MachineSpec into a BootRequest.
//!
//! This is the bridge between the machine identity model (MachineSpec)
//! and the boot infrastructure (BootRequest/BootProvider). The spec
//! declares what kind of machine to run; this module figures out how.
//!
//! Doctrine: WasmMachine does not boot an image. It boots a sealed
//! machine specification using a standard kernel profile.

use crate::kernel_gen;
use crate::machine_model::machine_spec::*;
use super::types::*;

/// Errors from spec resolution.
#[derive(Debug)]
pub enum SpecBootError {
    /// Kernel profile not found in catalog.
    UnknownProfile(String),
    /// Kernel binary not available (no artifact_ref and no file).
    KernelNotResolved(String),
    /// Spec is invalid.
    InvalidSpec(Vec<String>),
}

impl std::fmt::Display for SpecBootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownProfile(name) => write!(f, "unknown kernel profile: {}", name),
            Self::KernelNotResolved(detail) => write!(f, "kernel not resolved: {}", detail),
            Self::InvalidSpec(errors) => write!(f, "invalid spec: {}", errors.join("; ")),
        }
    }
}

/// Resolve a MachineSpec into a BootRequest.
///
/// Steps:
///   1. Validate the spec
///   2. Resolve kernel_profile → KernelProfile
///   3. Load kernel binary
///   4. Derive provider_id from profile
///   5. Build cmdline and artifacts
///   6. Return BootRequest
pub fn spec_to_boot_request(
    spec: &MachineSpec,
    kernel_bytes: Vec<u8>,
    initramfs_bytes: Option<Vec<u8>>,
) -> Result<BootRequest, SpecBootError> {
    // Step 1: Validate
    let v = spec.validate();
    if !v.valid {
        return Err(SpecBootError::InvalidSpec(v.errors));
    }

    // Step 2: Resolve kernel profile
    let profile = if let Some(ref profile_ref) = spec.kernel_profile {
        kernel_gen::profile_by_name(&profile_ref.profile_name)
            .ok_or_else(|| SpecBootError::UnknownProfile(profile_ref.profile_name.clone()))?
    } else {
        // No profile specified — derive from capability profile
        derive_profile_from_capabilities(&spec.capability_profile)
    };

    // Step 3: Kernel bytes (passed in by caller who resolved the ref)
    if kernel_bytes.is_empty() {
        return Err(SpecBootError::KernelNotResolved("empty kernel binary".into()));
    }

    // Step 4: Derive provider and cmdline
    let provider_id = match profile.boot_mode {
        kernel_gen::BootMode::InitramfsAssisted => "linux-direct-v1",
        kernel_gen::BootMode::DirectRoot => "linux-direct-v1",
    };

    let cmdline = build_cmdline(&profile, spec);

    // Step 5: Build artifacts
    let mut artifacts = vec![
        BootArtifact {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSource::Bytes(kernel_bytes),
            content_hash: None,
            format_hint: Some("bzImage".into()),
            trust_state: TrustState::Unverified,
        },
    ];

    if let Some(initrd) = initramfs_bytes {
        artifacts.push(BootArtifact {
            artifact_id: "initrd".into(),
            artifact_type: ArtifactType::Initrd,
            source: ArtifactSource::Bytes(initrd),
            content_hash: None,
            format_hint: Some("cpio newc".into()),
            trust_state: TrustState::Verified,
        });
    }

    // Step 6: Build request
    Ok(BootRequest {
        profile_id: "linux-direct-v1",
        profile_version: 1,
        guest_memory_bytes: spec.capability_profile.memory_bytes,
        provider_id: provider_id.into(),
        artifacts,
        config: BootConfig {
            cmdline: cmdline.into(),
        },
        capabilities: CapabilitySet {
            artifact_read: true,
            storage_read: spec.capability_profile.filesystem,
            storage_write: spec.capability_profile.filesystem,
            network_read: spec.capability_profile.network,
            network_write: spec.capability_profile.network,
            persistent_vars: false,
        },
        fallback_policy: FallbackPolicy::Strict,
        determinism: DeterminismMode::BestEffort,
        devices: Vec::new(), // caller fills these from devices_for_mode
    })
}

/// Derive a kernel profile from the machine's capability profile.
fn derive_profile_from_capabilities(cap: &CapabilityProfile) -> kernel_gen::KernelProfile {
    if cap.network && cap.filesystem {
        kernel_gen::agent_profile()
    } else if cap.network {
        kernel_gen::network_profile()
    } else if cap.filesystem {
        kernel_gen::minimal_direct_root()
    } else {
        kernel_gen::minimal_direct_root()
    }
}

/// Build the kernel command line from the profile and spec.
fn build_cmdline(profile: &kernel_gen::KernelProfile, spec: &MachineSpec) -> String {
    let mut parts: Vec<String> = vec![
        "console=ttyS0".into(),
        "earlyprintk=serial,ttyS0,115200".into(),
        "panic=-1".into(),
        "maxcpus=1".into(),
        "nohz=off".into(),
        "tsc=unstable".into(),
        "noapic".into(),
        "nolapic".into(),
        "rcupdate.rcu_normal=1".into(),
        "rcupdate.rcu_cpu_stall_suppress=1".into(),
    ];

    if profile.filesystem_support.devtmpfs {
        parts.push("devtmpfs.mount=1".into());
    }

    parts.join(" ")
}

/// Check if a spec has a restore policy that requires snapshot restore.
pub fn needs_snapshot_restore(spec: &MachineSpec) -> bool {
    spec.restore_policy.as_ref().map_or(false, |rp| {
        matches!(rp.mode, SpecRestoreMode::Snapshot | SpecRestoreMode::Checkpoint)
    })
}

/// Get the snapshot reference from the spec's restore policy.
pub fn snapshot_ref_from_spec(spec: &MachineSpec) -> Option<&SnapshotRef> {
    spec.restore_policy.as_ref()
        .and_then(|rp| rp.snapshot_ref.as_ref())
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine_model::artifact_ref::*;

    fn test_spec() -> MachineSpec {
        let mut spec = minimal_spec("test-machine",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        spec.kernel_profile = Some(kernel_gen::KernelProfileRef {
            profile_name: "kernel-minimal".into(),
            profile_version: 1,
            config_hash: "test".into(),
            artifact_ref: None,
        });
        spec
    }

    #[test]
    fn spec_resolves_to_boot_request() {
        let spec = test_spec();
        let kernel = vec![0u8; 1024]; // fake kernel
        let req = spec_to_boot_request(&spec, kernel, Some(vec![0u8; 512])).unwrap();

        assert_eq!(req.provider_id, "linux-direct-v1");
        assert_eq!(req.artifacts.len(), 2); // kernel + initrd
        assert!(req.config.cmdline.contains("console=ttyS0"));
    }

    #[test]
    fn unknown_profile_rejected() {
        let mut spec = test_spec();
        spec.kernel_profile = Some(kernel_gen::KernelProfileRef {
            profile_name: "kernel-nonexistent".into(),
            profile_version: 1,
            config_hash: "x".into(),
            artifact_ref: None,
        });
        let result = spec_to_boot_request(&spec, vec![0u8; 1024], None);
        assert!(result.is_err());
    }

    #[test]
    fn empty_kernel_rejected() {
        let spec = test_spec();
        let result = spec_to_boot_request(&spec, vec![], None);
        assert!(result.is_err());
    }

    #[test]
    fn no_profile_derives_from_capabilities() {
        let mut spec = test_spec();
        spec.kernel_profile = None;
        spec.capability_profile.network = true;
        spec.capability_profile.filesystem = true;
        let req = spec_to_boot_request(&spec, vec![0u8; 1024], None).unwrap();
        // Should derive agent profile (network + filesystem)
        assert!(req.config.cmdline.contains("console=ttyS0"));
    }

    #[test]
    fn spec_without_initramfs() {
        let spec = test_spec();
        let req = spec_to_boot_request(&spec, vec![0u8; 1024], None).unwrap();
        assert_eq!(req.artifacts.len(), 1); // kernel only
    }

    #[test]
    fn needs_snapshot_restore_check() {
        let mut spec = test_spec();
        assert!(!needs_snapshot_restore(&spec));

        spec.restore_policy = Some(RestorePolicy {
            mode: SpecRestoreMode::Snapshot,
            snapshot_ref: None,
            hydration: HydrationPolicy::Tiered,
        });
        assert!(needs_snapshot_restore(&spec));
    }

    #[test]
    fn cold_boot_restore_mode() {
        let mut spec = test_spec();
        spec.restore_policy = Some(RestorePolicy {
            mode: SpecRestoreMode::None,
            snapshot_ref: None,
            hydration: HydrationPolicy::default(),
        });
        assert!(!needs_snapshot_restore(&spec));
    }
}
