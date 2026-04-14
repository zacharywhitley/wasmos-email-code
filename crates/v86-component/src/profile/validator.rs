//! Machine profile validator.
//!
//! [`validate`] is the single entry point the control plane and
//! boot manager call to check whether a candidate assembled
//! machine satisfies a named profile.  It returns a structured
//! [`ProfileValidationResult`] with:
//!
//!   * `ok`: `true` iff no fatal errors were raised
//!   * `missing_classes`: required classes the machine didn't
//!     satisfy
//!   * `messages`: ordered list of all diagnostics (fatal + warn)
//!   * `capability_flags`: the profile's declared caps, echoed
//!     back so callers can query them without a second lookup
//!   * `resource_constraints`: the profile's resource invariants
//!
//! The validation order is fixed so diagnostics are predictable
//! (see §20.6 of the design doc):
//!
//!   1. Resolve the profile id + version from the registry.
//!   2. Normalize declared devices into a set of [`DeviceClass`]es.
//!   3. Check each required class is present.
//!   4. Check the boot provider is in the supported list.
//!   5. Check declared RAM meets the profile minimum.
//!   6. Emit non-fatal warnings for missing optional classes
//!      (upgraded to "degraded-allowed" notes if a matching
//!      [`DegradedModeRule`] exists).
//!   7. Snapshot capability flags + resource constraints into
//!      the result.
//!
//! Chain context (`chain_parent_profile`) is informational in v1
//! — the validator just records it in a diagnostic message so
//! logs can trace chain transitions.  The actual intersection
//! semantics fall out of running this function twice (once per
//! profile) against the same `devices` list.

use std::collections::BTreeSet;

use super::registry;
use super::types::{
    DegradedModeRule, DeviceClass, DeviceDecl, MachineProfileDescriptor,
    ProfileValidationRequest, ProfileValidationResult, ResourceConstraints,
    ValidationMessage,
};

/// Validate a candidate assembled machine against the profile
/// named in the request.
pub fn validate(req: &ProfileValidationRequest) -> ProfileValidationResult {
    let descriptor = match resolve_profile(req) {
        Ok(d) => d,
        Err(result) => return result,
    };

    let declared_classes = normalize_devices(&req.devices);
    let mut messages: Vec<ValidationMessage> = Vec::new();
    let mut missing_classes: Vec<DeviceClass> = Vec::new();

    check_required_classes(&descriptor, &declared_classes, &mut messages, &mut missing_classes);
    check_boot_provider(&descriptor, &req.boot_provider, &mut messages);
    check_min_ram(&descriptor, req.declared_ram_bytes, &mut messages);
    note_optional_classes(&descriptor, &declared_classes, &mut messages);
    if let Some(parent) = req.chain_parent_profile {
        messages.push(ValidationMessage::warning(
            "chain-transition",
            format!(
                "validating {} as chain target of {} (same machine declaration)",
                descriptor.id, parent
            ),
        ));
    }

    let ok = messages.iter().all(|m| !m.fatal);

    ProfileValidationResult {
        ok,
        resolved_profile_id: descriptor.id,
        resolved_version: descriptor.version,
        capability_flags: descriptor.capability_flags.clone(),
        missing_classes,
        messages,
        resource_constraints: descriptor.resource_constraints.clone(),
    }
}

// --- Helpers ----------------------------------------------------

/// Try to resolve the profile from the registry.  On failure,
/// return a pre-built "profile not found" result the caller can
/// pass straight back.
fn resolve_profile(
    req: &ProfileValidationRequest,
) -> Result<MachineProfileDescriptor, ProfileValidationResult> {
    let found = match req.profile_version {
        Some(v) => registry::lookup_versioned(req.profile_id, v),
        None => registry::lookup(req.profile_id),
    };

    found.ok_or_else(|| ProfileValidationResult {
        ok: false,
        resolved_profile_id: "",
        resolved_version: 0,
        capability_flags: Vec::new(),
        missing_classes: Vec::new(),
        messages: vec![ValidationMessage::fatal(
            "profile-not-found",
            match req.profile_version {
                Some(v) => format!(
                    "no built-in profile matches id={} version={}",
                    req.profile_id, v
                ),
                None => format!("no built-in profile matches id={}", req.profile_id),
            },
        )],
        resource_constraints: ResourceConstraints::simple(
            0,
            super::types::FirmwarePlacement::None,
        ),
    })
}

/// Turn a list of [`DeviceDecl`]s into the flat set of classes
/// the assembled machine satisfies.  Duplicates collapse — if
/// two devices each declare `InterruptController`, the set just
/// has one `InterruptController` entry.
pub(crate) fn normalize_devices(devices: &[DeviceDecl]) -> BTreeSet<DeviceClass> {
    let mut out = BTreeSet::new();
    for d in devices {
        for c in &d.classes {
            out.insert(*c);
        }
    }
    out
}

fn check_required_classes(
    desc: &MachineProfileDescriptor,
    declared: &BTreeSet<DeviceClass>,
    messages: &mut Vec<ValidationMessage>,
    missing_classes: &mut Vec<DeviceClass>,
) {
    for required in &desc.required_classes {
        if !declared.contains(required) {
            missing_classes.push(*required);
            messages.push(ValidationMessage::fatal(
                "missing-required-class",
                format!(
                    "profile {} requires device class `{}` but it was not declared",
                    desc.id, required
                ),
            ));
        }
    }
}

fn check_boot_provider(
    desc: &MachineProfileDescriptor,
    requested_provider: &str,
    messages: &mut Vec<ValidationMessage>,
) {
    if !desc
        .supported_boot_providers
        .iter()
        .any(|p| *p == requested_provider)
    {
        messages.push(ValidationMessage::fatal(
            "unsupported-provider",
            format!(
                "boot provider `{}` is not compatible with profile {} \
                 (supported: {:?})",
                requested_provider, desc.id, desc.supported_boot_providers
            ),
        ));
    }
}

fn check_min_ram(
    desc: &MachineProfileDescriptor,
    declared_ram_bytes: u64,
    messages: &mut Vec<ValidationMessage>,
) {
    let min = desc.resource_constraints.min_ram_bytes;
    if declared_ram_bytes < min {
        messages.push(ValidationMessage::fatal(
            "insufficient-ram",
            format!(
                "profile {} requires at least {} bytes of RAM, \
                 declared machine has {}",
                desc.id, min, declared_ram_bytes
            ),
        ));
    }
}

fn note_optional_classes(
    desc: &MachineProfileDescriptor,
    declared: &BTreeSet<DeviceClass>,
    messages: &mut Vec<ValidationMessage>,
) {
    for optional in &desc.optional_classes {
        if declared.contains(optional) {
            continue;
        }
        // Upgrade to an explicit "degraded-allowed" note if the
        // profile lists a rule for this missing class; otherwise
        // it's a plain "optional-class-absent" diagnostic.
        if let Some(rule) = find_degraded_rule(desc, *optional) {
            messages.push(ValidationMessage::warning(
                "degraded-allowed",
                format!(
                    "profile {} tolerates missing optional class `{}`: {}",
                    desc.id, optional, rule.reason
                ),
            ));
        } else {
            messages.push(ValidationMessage::warning(
                "optional-class-absent",
                format!(
                    "profile {} optional class `{}` was not declared",
                    desc.id, optional
                ),
            ));
        }
    }
}

fn find_degraded_rule(
    desc: &MachineProfileDescriptor,
    class: DeviceClass,
) -> Option<&DegradedModeRule> {
    desc.degraded_mode_rules
        .iter()
        .find(|r| r.when_missing == class)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal declared-device set satisfying the linux-direct
    /// required classes.
    fn linux_direct_minimal_devices() -> Vec<DeviceDecl> {
        vec![
            DeviceDecl::new("cpu", "v86-i686", vec![DeviceClass::CpuCore]),
            DeviceDecl::new("ram", "linear-mem", vec![DeviceClass::Memory]),
            DeviceDecl::new(
                "pic",
                "i8259-pair",
                vec![DeviceClass::InterruptController],
            ),
            DeviceDecl::new("pit", "i8253", vec![DeviceClass::Timer]),
            DeviceDecl::new("uart", "uart-16550", vec![DeviceClass::Console]),
        ]
    }

    fn linux_direct_req() -> ProfileValidationRequest {
        ProfileValidationRequest {
            profile_id: "linux-direct-v1",
            profile_version: Some(1),
            devices: linux_direct_minimal_devices(),
            boot_provider: "linux-direct-v1".to_string(),
            declared_ram_bytes: 64 * 1024 * 1024,
            chain_parent_profile: None,
        }
    }

    // ---- profile resolution -----------------------------------

    #[test]
    fn unknown_profile_is_fatal() {
        let req = ProfileValidationRequest {
            profile_id: "nope-v99",
            profile_version: None,
            devices: vec![],
            boot_provider: "whatever".to_string(),
            declared_ram_bytes: 0,
            chain_parent_profile: None,
        };
        let res = validate(&req);
        assert!(!res.ok);
        assert_eq!(res.messages.len(), 1);
        assert_eq!(res.messages[0].code, "profile-not-found");
    }

    #[test]
    fn version_mismatch_is_fatal() {
        let mut req = linux_direct_req();
        req.profile_version = Some(99);
        let res = validate(&req);
        assert!(!res.ok);
        assert_eq!(res.messages[0].code, "profile-not-found");
    }

    // ---- happy path -------------------------------------------

    #[test]
    fn linux_direct_minimal_machine_validates() {
        let res = validate(&linux_direct_req());
        assert!(
            res.ok,
            "expected ok, got messages={:#?}",
            res.messages
        );
        assert_eq!(res.resolved_profile_id, "linux-direct-v1");
        assert_eq!(res.resolved_version, 1);
        assert!(res.missing_classes.is_empty());
        assert!(res.capability_flags.contains(&"supports-linux-direct"));
    }

    #[test]
    fn linux_direct_missing_optional_block_device_is_degraded_not_fatal() {
        let req = linux_direct_req();
        let res = validate(&req);
        assert!(res.ok);
        // Our minimal devices omit BlockDevice, which is
        // optional *and* has a degraded-mode rule — expect a
        // "degraded-allowed" warning, not an error.
        let warn = res
            .messages
            .iter()
            .find(|m| m.code == "degraded-allowed" && m.message.contains("block-device"));
        assert!(warn.is_some(), "messages={:#?}", res.messages);
    }

    #[test]
    fn linux_direct_missing_optional_without_rule_is_plain_warning() {
        let req = linux_direct_req();
        let res = validate(&req);
        // PciRoot is optional on linux-direct-v1 but has NO
        // degraded-mode rule — it should come through as a
        // plain "optional-class-absent" note.
        let plain = res
            .messages
            .iter()
            .find(|m| m.code == "optional-class-absent" && m.message.contains("pci-root"));
        assert!(plain.is_some(), "messages={:#?}", res.messages);
    }

    // ---- required class failure -------------------------------

    #[test]
    fn linux_direct_missing_required_console_is_fatal() {
        let mut req = linux_direct_req();
        req.devices.retain(|d| !d.classes.contains(&DeviceClass::Console));
        let res = validate(&req);
        assert!(!res.ok);
        assert!(res.missing_classes.contains(&DeviceClass::Console));
        assert!(res
            .messages
            .iter()
            .any(|m| m.code == "missing-required-class" && m.message.contains("console")));
    }

    // ---- boot provider compatibility --------------------------

    #[test]
    fn linux_direct_rejects_wrong_provider() {
        let mut req = linux_direct_req();
        req.boot_provider = "ovmf-ia32-v1".to_string();
        let res = validate(&req);
        assert!(!res.ok);
        assert!(res
            .messages
            .iter()
            .any(|m| m.code == "unsupported-provider"));
    }

    #[test]
    fn linux_direct_accepts_ipxe_script_as_chain_target() {
        let mut req = linux_direct_req();
        req.boot_provider = "ipxe-script-v1".to_string();
        let res = validate(&req);
        assert!(res.ok, "messages={:#?}", res.messages);
    }

    // ---- RAM minimum ------------------------------------------

    #[test]
    fn insufficient_ram_is_fatal() {
        let mut req = linux_direct_req();
        req.declared_ram_bytes = 1024;
        let res = validate(&req);
        assert!(!res.ok);
        assert!(res
            .messages
            .iter()
            .any(|m| m.code == "insufficient-ram"));
    }

    // ---- uefi-pc-v1 (loose display policy) --------------------

    fn uefi_minimal_devices() -> Vec<DeviceDecl> {
        vec![
            DeviceDecl::new("cpu", "v86-i686", vec![DeviceClass::CpuCore]),
            DeviceDecl::new("ram", "linear-mem", vec![DeviceClass::Memory]),
            DeviceDecl::new(
                "pic",
                "i8259-pair",
                vec![DeviceClass::InterruptController],
            ),
            DeviceDecl::new("pit", "i8253", vec![DeviceClass::Timer]),
            DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ),
            DeviceDecl::new("uart", "uart-16550", vec![DeviceClass::Console]),
            DeviceDecl::new(
                "nvram",
                "ovmf-varstore",
                vec![DeviceClass::FirmwareVars],
            ),
            DeviceDecl::new("rtc", "mc146818", vec![DeviceClass::Rtc]),
        ]
    }

    #[test]
    fn uefi_pc_v1_headless_validates_with_degraded_display_warning() {
        let req = ProfileValidationRequest {
            profile_id: "uefi-pc-v1",
            profile_version: Some(1),
            devices: uefi_minimal_devices(),
            boot_provider: "ovmf-ia32-v1".to_string(),
            declared_ram_bytes: 64 * 1024 * 1024,
            chain_parent_profile: None,
        };
        let res = validate(&req);
        assert!(res.ok, "headless UEFI must validate, messages={:#?}", res.messages);
        // Display is optional + has a degraded-mode rule.
        assert!(res
            .messages
            .iter()
            .any(|m| m.code == "degraded-allowed" && m.message.contains("display")));
    }

    // ---- chain transition note --------------------------------

    #[test]
    fn chain_parent_produces_transition_message() {
        let mut req = linux_direct_req();
        req.chain_parent_profile = Some("netboot-v1");
        let res = validate(&req);
        assert!(res.ok);
        assert!(res
            .messages
            .iter()
            .any(|m| m.code == "chain-transition" && m.message.contains("netboot-v1")));
    }

    // ---- netboot-v1 (network required) ------------------------

    #[test]
    fn netboot_missing_network_is_fatal() {
        let devices = vec![
            DeviceDecl::new("cpu", "v86-i686", vec![DeviceClass::CpuCore]),
            DeviceDecl::new("ram", "linear-mem", vec![DeviceClass::Memory]),
            DeviceDecl::new(
                "pic",
                "i8259-pair",
                vec![DeviceClass::InterruptController],
            ),
            DeviceDecl::new("pit", "i8253", vec![DeviceClass::Timer]),
            DeviceDecl::new("uart", "uart-16550", vec![DeviceClass::Console]),
        ];
        let req = ProfileValidationRequest {
            profile_id: "netboot-v1",
            profile_version: Some(1),
            devices,
            boot_provider: "ipxe-script-v1".to_string(),
            declared_ram_bytes: 64 * 1024 * 1024,
            chain_parent_profile: None,
        };
        let res = validate(&req);
        assert!(!res.ok);
        assert!(res.missing_classes.contains(&DeviceClass::NetworkDevice));
    }

    // ---- normalize_devices collapsing ------------------------

    #[test]
    fn normalize_devices_collapses_duplicates() {
        let devices = vec![
            DeviceDecl::new("a", "impl-a", vec![DeviceClass::Memory, DeviceClass::CpuCore]),
            DeviceDecl::new("b", "impl-b", vec![DeviceClass::Memory]),
        ];
        let set = normalize_devices(&devices);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&DeviceClass::Memory));
        assert!(set.contains(&DeviceClass::CpuCore));
    }
}
