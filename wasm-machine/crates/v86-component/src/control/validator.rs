//! Validation orchestrator — part of Phase 3 of the Control Plane
//! / Machine Assembly Component.
//!
//! Takes a [`ResolvedSpec`] (from the Phase 2 resolver) plus the
//! original [`MachineSpecification`] and runs the §21.6 cross-layer
//! validation steps **5–9**: profile validation, device attachment,
//! boot provider compatibility, and RAM-size checks.  Produces a
//! [`ValidationReport`] whose `ok` flag drives whether the Phase 3
//! plan builder proceeds.
//!
//! Unlike [`crate::profile::validator::validate`], this runs
//! directly against the owned-string types the control plane uses,
//! so no static-lifetime juggling is needed.  The checks are the
//! same in spirit — required-class coverage, supported-provider
//! check, min-RAM check, optional-class warnings, degraded-mode
//! rules — just expressed against [`ResolvedSpec`] inputs.

use std::collections::BTreeSet;

use crate::profile::types::DeviceClass;

use super::resolver::ResolvedSpec;
use super::types::MachineSpecification;

// ----------------------------------------------------------------
// ValidationDiagnostic
// ----------------------------------------------------------------

/// One validation diagnostic.
///
/// Mirrors [`crate::profile::types::ValidationMessage`] but uses
/// an owned `code: &'static str` (fine — codes are compile-time
/// constants).  Stays separate from the profile layer's type so
/// future control-plane-specific codes can land without touching
/// the profile validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationDiagnostic {
    /// Stable short code for programmatic handling.
    pub code: &'static str,
    /// Human-readable description.
    pub message: String,
    /// `true` if this diagnostic causes `ok = false`.
    pub fatal: bool,
}

impl ValidationDiagnostic {
    pub fn fatal(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fatal: true,
        }
    }

    pub fn warning(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fatal: false,
        }
    }
}

// ----------------------------------------------------------------
// ValidationReport
// ----------------------------------------------------------------

/// Aggregate validation output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport {
    /// `true` iff no fatal diagnostic was raised.
    pub ok: bool,
    /// All diagnostics — fatal + warning + degraded-allowed notes —
    /// in the order they were produced.
    pub diagnostics: Vec<ValidationDiagnostic>,
    /// Required profile classes the declared device set did NOT
    /// satisfy.  Always empty when `ok == true`.
    pub missing_required_classes: Vec<DeviceClass>,
    /// Optional profile classes that weren't declared.  Always
    /// non-fatal.
    pub missing_optional_classes: Vec<DeviceClass>,
}

impl ValidationReport {
    /// Short one-line summary of the report for diagnostics dumps.
    pub fn summary(&self) -> String {
        if self.ok {
            format!(
                "ok ({} warning{})",
                self.diagnostics.len(),
                if self.diagnostics.len() == 1 { "" } else { "s" },
            )
        } else {
            let fatal = self.diagnostics.iter().filter(|d| d.fatal).count();
            format!(
                "failed ({} fatal, {} total)",
                fatal,
                self.diagnostics.len(),
            )
        }
    }
}

// ----------------------------------------------------------------
// Entry point
// ----------------------------------------------------------------

/// Run the §21.6 steps 5–9 cross-layer validation against a
/// resolved spec.
///
/// The resolver has already caught any spec-schema / lookup /
/// artifact-read failures, so this function operates on a
/// structurally-sound [`ResolvedSpec`] and only complains about
/// cross-layer compatibility problems.
pub fn validate(
    resolved: &ResolvedSpec,
    spec: &MachineSpecification,
) -> ValidationReport {
    let descriptor = &resolved.profile_descriptor;
    let mut diagnostics: Vec<ValidationDiagnostic> = Vec::new();
    let mut missing_required: Vec<DeviceClass> = Vec::new();
    let mut missing_optional: Vec<DeviceClass> = Vec::new();

    // Aggregate declared classes across all normalised devices.
    let declared_classes: BTreeSet<DeviceClass> = resolved
        .devices
        .iter()
        .flat_map(|d| d.classes.iter().copied())
        .collect();

    // ---- step 5: required classes --------------------------------
    for required in &descriptor.required_classes {
        if !declared_classes.contains(required) {
            missing_required.push(*required);
            diagnostics.push(ValidationDiagnostic::fatal(
                "missing-required-class",
                format!(
                    "profile '{}' requires {} but no declared device \
                     provides it",
                    descriptor.id, required,
                ),
            ));
        }
    }

    // ---- step 6: device attachment (covered by class check) ----
    //
    // The Phase 3 scope delegates device attachment semantics to
    // the class-coverage check above: a device is "attached" iff
    // it appeared in the spec's device list and its classes have
    // been collected into `declared_classes`.  A future phase may
    // add per-device capability / conflict checks here.

    // ---- step 8: boot provider compatibility --------------------
    let provider_supported = descriptor
        .supported_boot_providers
        .iter()
        .any(|p| *p == spec.boot.provider_id.as_str());
    if !provider_supported {
        diagnostics.push(ValidationDiagnostic::fatal(
            "unsupported-provider",
            format!(
                "profile '{}' does not list boot provider '{}' (supported: {:?})",
                descriptor.id,
                spec.boot.provider_id,
                descriptor.supported_boot_providers,
            ),
        ));
    }

    // ---- step 9 (partial): min-RAM check ------------------------
    let min_ram = descriptor.resource_constraints.min_ram_bytes;
    if spec.guest_memory_bytes < min_ram {
        diagnostics.push(ValidationDiagnostic::fatal(
            "insufficient-ram",
            format!(
                "profile '{}' requires at least {} bytes of RAM, spec declares {}",
                descriptor.id, min_ram, spec.guest_memory_bytes,
            ),
        ));
    }

    // ---- optional-class notes (non-fatal) -----------------------
    for optional in &descriptor.optional_classes {
        if !declared_classes.contains(optional) {
            missing_optional.push(*optional);
            let degraded = descriptor
                .degraded_mode_rules
                .iter()
                .any(|r| r.when_missing == *optional);
            let (code, message) = if degraded {
                (
                    "degraded-allowed",
                    format!(
                        "optional class {} missing; degraded mode rule \
                         permits continuing",
                        optional,
                    ),
                )
            } else {
                (
                    "optional-class-absent",
                    format!(
                        "optional class {} not declared by any device",
                        optional,
                    ),
                )
            };
            diagnostics.push(ValidationDiagnostic::warning(code, message));
        }
    }

    // Propagate resolver-level warnings into the report so
    // downstream consumers see every observation in one place.
    for w in &resolved.warnings {
        diagnostics.push(ValidationDiagnostic::warning("resolver-warning", w.clone()));
    }

    // Phase 5: strict validation escalates every non-fatal
    // diagnostic to fatal.  The original non-fatal messages stay
    // in the report for diagnostics; they just stop being
    // warnings and start causing ok=false.  §10.2 permits this
    // as an opt-in control-plane policy.
    if spec.lifecycle_policy.strict_validation {
        for d in diagnostics.iter_mut() {
            if !d.fatal {
                d.fatal = true;
            }
        }
    }

    let ok = diagnostics.iter().all(|d| !d.fatal);
    ValidationReport {
        ok,
        diagnostics,
        missing_required_classes: missing_required,
        missing_optional_classes: missing_optional,
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::resolver::{resolve, NormalizedDevice};
    use crate::control::types::{
        BootSelection, DeviceSpec, MachineSpecification, ProfileSelection,
    };

    fn spec_with_provider(profile: &str, provider: &str) -> MachineSpecification {
        MachineSpecification::new(
            ProfileSelection::new(profile),
            BootSelection::new(provider),
        )
    }

    fn resolve_or_panic(spec: &MachineSpecification) -> ResolvedSpec {
        resolve(spec).expect("resolver should succeed for test fixtures")
    }

    // ---- required classes ----

    #[test]
    fn validate_fails_when_required_class_missing() {
        let spec = spec_with_provider("linux-direct-v1", "linux-direct-v1");
        let resolved = resolve_or_panic(&spec);
        let report = validate(&resolved, &spec);
        assert!(!report.ok);
        assert!(!report.missing_required_classes.is_empty());
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "missing-required-class" && d.fatal));
    }

    #[test]
    fn validate_passes_when_all_required_classes_declared() {
        // linux-direct-v1 requires: cpu-core, memory, console,
        // timer, interrupt-controller.  Declare one device per class.
        let spec = spec_with_provider("linux-direct-v1", "linux-direct-v1")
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
            ));
        let resolved = resolve_or_panic(&spec);
        let report = validate(&resolved, &spec);
        assert!(report.ok, "unexpected failures: {:?}", report.diagnostics);
        assert!(report.missing_required_classes.is_empty());
    }

    // ---- provider compatibility ----

    #[test]
    fn validate_fails_on_unsupported_provider() {
        // linux-direct-v1 profile supports only the linux-direct
        // provider, so pointing it at seabios is rejected.
        let spec = spec_with_provider("linux-direct-v1", "seabios-v1")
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
            ));
        let resolved = resolve_or_panic(&spec);
        let report = validate(&resolved, &spec);
        assert!(!report.ok);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "unsupported-provider" && d.fatal));
    }

    // ---- min-RAM check ----

    #[test]
    fn validate_fails_on_insufficient_ram() {
        let spec = spec_with_provider("linux-direct-v1", "linux-direct-v1")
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
            .with_guest_memory_bytes(1024);
        let resolved = resolve_or_panic(&spec);
        let report = validate(&resolved, &spec);
        assert!(!report.ok);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "insufficient-ram" && d.fatal));
    }

    // ---- optional classes ----

    #[test]
    fn validate_emits_optional_absence_warning_not_fatal() {
        let spec = spec_with_provider("linux-direct-v1", "linux-direct-v1")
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
            ));
        let resolved = resolve_or_panic(&spec);
        let report = validate(&resolved, &spec);
        assert!(report.ok);
        // Missing optional classes should show up as non-fatal.
        if !report.missing_optional_classes.is_empty() {
            assert!(report.diagnostics.iter().any(|d| {
                (d.code == "optional-class-absent" || d.code == "degraded-allowed")
                    && !d.fatal
            }));
        }
    }

    // ---- resolver warnings propagation ----

    #[test]
    fn validate_propagates_resolver_warnings() {
        use crate::boot::{ArtifactType, DeterminismMode};
        use crate::control::types::{ArtifactRef, ArtifactSourceRef};
        // Pinned determinism with an artifact that has no
        // expected_hash → resolver emits a warning that the
        // validator should carry forward.
        let mut spec = spec_with_provider("linux-direct-v1", "linux-direct-v1")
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
            .with_artifact(ArtifactRef {
                artifact_id: "kernel".into(),
                artifact_type: ArtifactType::LinuxKernel,
                source: ArtifactSourceRef::Inline(vec![0u8; 4]),
                expected_hash: None,
                format_hint: None,
            });
        spec.determinism.mode = DeterminismMode::Pinned;
        let resolved = resolve_or_panic(&spec);
        let report = validate(&resolved, &spec);
        assert!(report.ok);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "resolver-warning"));
    }

    // ---- summary formatting ----

    #[test]
    fn report_summary_reflects_ok_state() {
        let report = ValidationReport {
            ok: true,
            diagnostics: vec![],
            missing_required_classes: vec![],
            missing_optional_classes: vec![],
        };
        assert!(report.summary().starts_with("ok"));

        let report = ValidationReport {
            ok: false,
            diagnostics: vec![ValidationDiagnostic::fatal("x", "bad")],
            missing_required_classes: vec![],
            missing_optional_classes: vec![],
        };
        assert!(report.summary().contains("failed"));
        assert!(report.summary().contains("1 fatal"));
    }

    // Prevent a dead-import warning on the reusable NormalizedDevice.
    #[test]
    fn normalized_device_import_is_live() {
        let nd = NormalizedDevice {
            id: "x".into(),
            impl_kind: "y".into(),
            classes: vec![],
        };
        assert_eq!(nd.id, "x");
    }
}
