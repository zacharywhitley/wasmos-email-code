//! Assembly plan + manifest builder — the second half of Phase 3.
//!
//! [`build_plan`] consumes a [`ResolvedSpec`] (from the Phase 2
//! resolver), a [`ValidationReport`] (from [`super::validator::validate`]),
//! the original [`MachineSpecification`], and a set of
//! [`DeviceAttachmentInputs`] supplied by the caller (usually main.rs,
//! which gets them from the live device contract registry via
//! `substrate_bridge`).  It produces a fully-typed [`AssemblyPlan`]
//! ready for the Phase 4 lifecycle manager to hand to the
//! substrate.
//!
//! [`build_manifest`] produces the companion [`MachineManifest`] —
//! the stable, serialisable record of what was actually assembled.
//!
//! ## Pass-through attachment inputs
//!
//! The Phase 3 planner is deliberately layered above — not replaces —
//! the device-plane contract registry main.rs has been using since
//! Phase 6 of the substrate work.  Main.rs owns the registry; the
//! planner just accepts the
//! `Vec<substrate::AttachedDevice>` + `substrate::ResourceMap` the
//! registry produces.  This keeps Phase 3's scope limited to "plan
//! assembly" without pulling device semantics into the control
//! plane.
//!
//! ## Substrate handoff placeholder
//!
//! The plan's `substrate_request` carries an *empty* [`BootHandoff`]
//! — real memory segments and CPU init only arrive after Phase 4
//! runs the boot manager.  The Phase 4 lifecycle manager replaces
//! the handoff field before calling `substrate.instantiate()`.

use crate::boot;
use crate::profile;
use crate::substrate;

use super::resolver::ResolvedSpec;
use super::types::{
    ArtifactHashEntry, AssemblyPlan, MachineManifest, MachineSpecification,
    PolicySummary,
};
use super::validator::ValidationReport;

// ----------------------------------------------------------------
// Inputs from the caller
// ----------------------------------------------------------------

/// Device-attachment inputs the planner expects from its caller.
///
/// The control plane doesn't own a device contract registry of its
/// own — main.rs has one, already populated from per-mode device
/// registrations.  The planner accepts the caller's snapshot so it
/// can embed the real substrate-facing data without owning the
/// registry itself.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceAttachmentInputs {
    pub attached_devices: Vec<substrate::AttachedDevice>,
    pub resource_map: substrate::ResourceMap,
}

// ----------------------------------------------------------------
// PlannerError
// ----------------------------------------------------------------

/// Errors the plan builder may raise.  Most failure paths are
/// actually caught by the validator's [`ValidationReport::ok`]
/// flag — this enum is for conditions the planner itself detects
/// (e.g. the caller's attachment inputs don't match the resolved
/// device roster).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannerError {
    /// [`ValidationReport::ok`] was false; the planner refuses to
    /// build a plan from a failing validation.
    ValidationFailed { summary: String },
    /// The attachment inputs' device roster doesn't match the
    /// resolved device list — a device was declared in the spec
    /// but the caller's attachment snapshot doesn't cover it.
    DeviceAttachmentMismatch { missing_device_id: String },
}

impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ValidationFailed { summary } => {
                write!(f, "cannot build plan: validation {}", summary)
            }
            Self::DeviceAttachmentMismatch { missing_device_id } => write!(
                f,
                "declared device '{}' missing from caller's attachment \
                 inputs",
                missing_device_id
            ),
        }
    }
}

impl std::error::Error for PlannerError {}

// ----------------------------------------------------------------
// Leaking helpers
// ----------------------------------------------------------------

/// Leak a `String` into a `'static str`.  Used sparingly to bridge
/// the owned-String control plane with the `&'static str` fields on
/// [`boot::BootRequest`] and [`profile::DeviceDecl`].
///
/// The boot/profile layers use `&'static` because their historical
/// callers supplied compile-time literals.  The control plane's
/// dynamic inputs have to produce static references somehow; leaking
/// is the lowest-disruption choice for v1.  Each plan build leaks a
/// bounded number of small strings — single-digit bytes per launch
/// — so the memory growth is negligible.
fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

// ----------------------------------------------------------------
// build_plan
// ----------------------------------------------------------------

/// Assemble the validated inputs into a complete [`AssemblyPlan`].
pub fn build_plan(
    resolved: &ResolvedSpec,
    spec: &MachineSpecification,
    report: &ValidationReport,
    inputs: DeviceAttachmentInputs,
) -> Result<AssemblyPlan, PlannerError> {
    if !report.ok {
        return Err(PlannerError::ValidationFailed {
            summary: report.summary(),
        });
    }

    // Cross-check: every device in the resolved roster must also
    // be present in the caller's attachment inputs.  This catches
    // the (rare but real) case where a spec declares a device but
    // main.rs forgot to register it in the contract registry.
    let attached_ids: std::collections::HashSet<&str> = inputs
        .attached_devices
        .iter()
        .map(|d| d.device_id.as_str())
        .collect();
    for dev in &resolved.devices {
        if !attached_ids.contains(dev.id.as_str()) {
            return Err(PlannerError::DeviceAttachmentMismatch {
                missing_device_id: dev.id.clone(),
            });
        }
    }

    // ---- Build the BootRequest the boot manager will run ----
    let boot_artifacts: Vec<boot::BootArtifact> = resolved
        .artifacts
        .iter()
        .map(|ra| boot::BootArtifact {
            artifact_id: ra.artifact_id.clone(),
            artifact_type: ra.artifact_type,
            source: boot::ArtifactSource::Bytes(ra.bytes.clone()),
            content_hash: ra.content_hash.clone(),
            format_hint: ra.format_hint.clone(),
            trust_state: ra.trust_state,
        })
        .collect();

    let boot_devices: Vec<profile::DeviceDecl> = resolved
        .devices
        .iter()
        .map(|nd| profile::DeviceDecl {
            id: leak(nd.id.clone()),
            impl_kind: leak(nd.impl_kind.clone()),
            classes: nd.classes.clone(),
        })
        .collect();

    let boot_request = boot::BootRequest {
        profile_id: leak(spec.profile.profile_id.clone()),
        profile_version: resolved.profile_descriptor.version,
        guest_memory_bytes: spec.guest_memory_bytes,
        provider_id: spec.boot.provider_id.clone(),
        artifacts: boot_artifacts,
        config: spec.boot.config.clone(),
        capabilities: spec.capabilities.to_capability_set(),
        fallback_policy: spec.boot.fallback_policy.clone(),
        determinism: spec.determinism.mode,
        devices: boot_devices,
    };

    // ---- Build the substrate instantiation request ----
    let execution_config = substrate::ExecutionConfig {
        default_budget_kind: spec
            .determinism
            .default_budget_kind
            .unwrap_or(substrate::BudgetKind::None),
        default_budget_value: spec.determinism.default_budget_value.unwrap_or(0),
        deterministic: spec.determinism.mode != boot::DeterminismMode::BestEffort,
        reset_policy: spec.lifecycle_policy.reset_policy,
    };

    let substrate_request = substrate::MachineInstantiationRequest {
        machine_id: resolved.machine_id.clone(),
        profile_id: spec.profile.profile_id.clone(),
        profile_version: resolved.profile_descriptor.version,
        guest_memory_bytes: spec.guest_memory_bytes,
        // Placeholder — Phase 4 lifecycle manager replaces this
        // with the real handoff after running boot::manager::run.
        boot_handoff: boot::BootHandoff {
            cpu: boot::CpuStartState::Reset,
            memory: vec![],
            metadata: boot::BootMetadata::default(),
            next_stage: None,
        },
        attached_devices: inputs.attached_devices.clone(),
        resource_map: inputs.resource_map.clone(),
        execution_config,
    };

    let policy_summary = PolicySummary {
        auto_start: spec.lifecycle_policy.auto_start,
        restart_semantics: spec.lifecycle_policy.restart_semantics,
        reset_policy: spec.lifecycle_policy.reset_policy,
        determinism_mode: spec.determinism.mode,
        effective_capabilities: spec.capabilities.to_capability_set(),
        persistence: spec.persistence,
    };

    Ok(AssemblyPlan {
        machine_id: resolved.machine_id.clone(),
        resolved_profile: resolved.profile_descriptor.clone(),
        resolved_boot_request: boot_request,
        resolved_devices: inputs.attached_devices,
        resolved_artifacts: resolved.artifacts.clone(),
        resource_map: inputs.resource_map,
        substrate_request,
        policy_summary,
    })
}

// ----------------------------------------------------------------
// build_manifest
// ----------------------------------------------------------------

/// Produce the canonical [`MachineManifest`] companion record for a
/// built plan.  See §9.
///
/// `logical_version` should be supplied by the caller's manifest
/// recorder — incremented on every successful assembly of a given
/// machine id so replay tooling can distinguish manifests across
/// time.
pub fn build_manifest(
    plan: &AssemblyPlan,
    resolved: &ResolvedSpec,
    spec: &MachineSpecification,
    report: &ValidationReport,
    logical_version: u64,
) -> MachineManifest {
    let artifact_hashes: Vec<ArtifactHashEntry> = plan
        .resolved_artifacts
        .iter()
        .map(|ra| ArtifactHashEntry {
            artifact_id: ra.artifact_id.clone(),
            artifact_type: ra.artifact_type,
            size_bytes: ra.size_bytes(),
            content_hash: ra.content_hash.clone(),
            trust_state: ra.trust_state,
        })
        .collect();

    let warnings: Vec<String> = report
        .diagnostics
        .iter()
        .filter(|d| !d.fatal)
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();

    MachineManifest {
        machine_id: plan.machine_id.clone(),
        spec_version: spec.spec_version,
        resolved_profile_id: resolved.profile_descriptor.id.to_string(),
        resolved_profile_version: resolved.profile_descriptor.version,
        resolved_provider_id: resolved.provider.provider_id.clone(),
        artifact_hashes,
        attached_devices: plan.resolved_devices.clone(),
        effective_capabilities: spec.capabilities.to_capability_set(),
        persistence_summary: spec.persistence,
        determinism_summary: spec.determinism.mode,
        warnings,
        logical_version,
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::DeterminismMode;
    use crate::control::resolver::resolve;
    use crate::control::types::{
        ArtifactRef, ArtifactSourceRef, BootSelection, DeviceSpec,
        MachineSpecification, ProfileSelection,
    };
    use crate::profile::types::DeviceClass;

    fn minimal_linux_spec() -> MachineSpecification {
        MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        )
        .with_device(DeviceSpec::new(
            "cpu0",
            "ia32-core",
            vec![DeviceClass::CpuCore],
        ))
        .with_device(DeviceSpec::new(
            "ram",
            "linear-ram",
            vec![DeviceClass::Memory],
        ))
        .with_device(DeviceSpec::new(
            "pit",
            "8253-pit",
            vec![DeviceClass::Timer, DeviceClass::InterruptController],
        ))
        .with_device(DeviceSpec::new(
            "uart0",
            "16550",
            vec![DeviceClass::Console],
        ))
    }

    fn attachment_inputs_for(resolved: &ResolvedSpec) -> DeviceAttachmentInputs {
        let attached_devices: Vec<substrate::AttachedDevice> = resolved
            .devices
            .iter()
            .flat_map(|nd| {
                // AttachedDevice is keyed by primary class per
                // substrate's conventions; one device entry per
                // class group is fine for the plan.
                let first_class = nd.classes.first().copied().unwrap_or(DeviceClass::CpuCore);
                Some(substrate::AttachedDevice {
                    device_id: nd.id.clone(),
                    device_class: first_class,
                    ready: true,
                })
            })
            .collect();
        let resource_map = substrate::ResourceMap::new().with_memory_region(
            substrate::MemoryRegion::ram(0, 64 * 1024 * 1024, "main RAM"),
        );
        DeviceAttachmentInputs {
            attached_devices,
            resource_map,
        }
    }

    fn resolve_and_validate(
        spec: &MachineSpecification,
    ) -> (ResolvedSpec, ValidationReport) {
        let resolved = resolve(spec).expect("resolver should succeed");
        let report = super::super::validator::validate(&resolved, spec);
        assert!(
            report.ok,
            "validator should accept test spec: {:?}",
            report.diagnostics
        );
        (resolved, report)
    }

    // ---- build_plan happy path ----

    #[test]
    fn build_plan_populates_every_field() {
        let spec = minimal_linux_spec();
        let (resolved, report) = resolve_and_validate(&spec);
        let inputs = attachment_inputs_for(&resolved);
        let plan = build_plan(&resolved, &spec, &report, inputs).unwrap();

        assert_eq!(plan.machine_id, "v86-linux-direct-v1-machine");
        assert_eq!(plan.resolved_profile.id, "linux-direct-v1");
        assert_eq!(
            plan.resolved_boot_request.profile_id,
            "linux-direct-v1"
        );
        assert_eq!(plan.resolved_boot_request.provider_id, "linux-direct-v1");
        assert_eq!(
            plan.resolved_boot_request.guest_memory_bytes,
            64 * 1024 * 1024
        );
        assert_eq!(plan.resolved_boot_request.devices.len(), 4);
        assert_eq!(plan.substrate_request.machine_id, plan.machine_id);
        // Placeholder handoff — Phase 4 will replace this.
        assert!(plan.substrate_request.boot_handoff.memory.is_empty());
        // Policy summary reflects the spec defaults.
        assert!(plan.policy_summary.auto_start);
        assert_eq!(
            plan.policy_summary.determinism_mode,
            DeterminismMode::BestEffort
        );
    }

    // ---- build_plan refuses on validation failure ----

    #[test]
    fn build_plan_refuses_when_validation_failed() {
        let spec = minimal_linux_spec();
        let resolved = resolve(&spec).unwrap();
        // Synthesize a failing report without going through validator.
        let report = ValidationReport {
            ok: false,
            diagnostics: vec![
                super::super::validator::ValidationDiagnostic::fatal(
                    "synthetic-failure",
                    "forced for test",
                ),
            ],
            missing_required_classes: vec![],
            missing_optional_classes: vec![],
        };
        let inputs = attachment_inputs_for(&resolved);
        let err = build_plan(&resolved, &spec, &report, inputs).unwrap_err();
        assert!(matches!(err, PlannerError::ValidationFailed { .. }));
    }

    // ---- build_plan refuses when inputs don't cover devices ----

    #[test]
    fn build_plan_refuses_on_device_attachment_mismatch() {
        let spec = minimal_linux_spec();
        let (resolved, report) = resolve_and_validate(&spec);
        let mut inputs = attachment_inputs_for(&resolved);
        // Drop one of the required attachments.
        inputs.attached_devices.retain(|d| d.device_id != "uart0");
        let err = build_plan(&resolved, &spec, &report, inputs).unwrap_err();
        match err {
            PlannerError::DeviceAttachmentMismatch { missing_device_id } => {
                assert_eq!(missing_device_id, "uart0");
            }
            other => panic!("expected DeviceAttachmentMismatch, got {other:?}"),
        }
    }

    // ---- build_plan propagates determinism into ExecutionConfig ----

    #[test]
    fn build_plan_marks_pinned_determinism_as_deterministic() {
        let mut spec = minimal_linux_spec();
        spec.determinism.mode = DeterminismMode::Pinned;
        spec.determinism.default_budget_kind = Some(substrate::BudgetKind::Steps);
        spec.determinism.default_budget_value = Some(1_000_000);
        let (resolved, report) = resolve_and_validate(&spec);
        let inputs = attachment_inputs_for(&resolved);
        let plan = build_plan(&resolved, &spec, &report, inputs).unwrap();
        let ec = &plan.substrate_request.execution_config;
        assert!(ec.deterministic);
        assert_eq!(ec.default_budget_kind, substrate::BudgetKind::Steps);
        assert_eq!(ec.default_budget_value, 1_000_000);
    }

    // ---- build_manifest ----

    #[test]
    fn build_manifest_captures_artifact_hashes_and_versions() {
        let spec = minimal_linux_spec().with_artifact(ArtifactRef {
            artifact_id: "kernel".into(),
            artifact_type: crate::boot::ArtifactType::LinuxKernel,
            source: ArtifactSourceRef::Inline(vec![0u8; 256]),
            expected_hash: None,
            format_hint: Some("bzImage".into()),
        });
        let (resolved, report) = resolve_and_validate(&spec);
        let inputs = attachment_inputs_for(&resolved);
        let plan = build_plan(&resolved, &spec, &report, inputs).unwrap();
        let manifest = build_manifest(&plan, &resolved, &spec, &report, 1);

        assert_eq!(manifest.machine_id, plan.machine_id);
        assert_eq!(manifest.resolved_profile_id, "linux-direct-v1");
        assert_eq!(manifest.resolved_profile_version, 1);
        assert_eq!(manifest.resolved_provider_id, "linux-direct-v1");
        assert_eq!(manifest.artifact_hashes.len(), 1);
        assert_eq!(manifest.artifact_hashes[0].artifact_id, "kernel");
        assert_eq!(manifest.artifact_hashes[0].size_bytes, 256);
        assert_eq!(manifest.logical_version, 1);
    }

    #[test]
    fn build_manifest_copies_warnings_from_report() {
        let spec = minimal_linux_spec();
        let (resolved, report) = resolve_and_validate(&spec);
        let inputs = attachment_inputs_for(&resolved);
        let plan = build_plan(&resolved, &spec, &report, inputs).unwrap();
        // If the report has any non-fatal diagnostics (e.g.
        // optional-class-absent), they should appear in the
        // manifest warnings list.
        let manifest = build_manifest(&plan, &resolved, &spec, &report, 1);
        assert_eq!(
            manifest.warnings.len(),
            report.diagnostics.iter().filter(|d| !d.fatal).count(),
        );
    }

    // ---- Plan's resolved_devices matches attachment inputs ----

    #[test]
    fn plan_resolved_devices_equals_attachment_inputs() {
        let spec = minimal_linux_spec();
        let (resolved, report) = resolve_and_validate(&spec);
        let inputs = attachment_inputs_for(&resolved);
        let expected = inputs.attached_devices.clone();
        let plan = build_plan(&resolved, &spec, &report, inputs).unwrap();
        assert_eq!(plan.resolved_devices, expected);
    }
}
