//! Bridge between the legacy `boot::types::MachineProfile` struct
//! and the new Machine Profile Component.
//!
//! The legacy struct carries a flat `ProfileFeatures` record of
//! boolean flags (`supports_pci`, `supports_ide`, `supports_serial`,
//! …) which isn't rich enough to describe every class the new
//! validator checks — notably, `netboot-v1` needs `NetworkDevice`
//! as a required class but the legacy struct has no
//! `supports_network` flag.
//!
//! Rather than retrofit booleans into the legacy struct (which is
//! about to be retired in Phase 5), this module hardcodes the
//! device-class synthesis per profile id.  The per-id tables
//! here are the single source of truth for "what devices does a
//! v86 machine with profile X bring?" until the control plane
//! grows a real `DeviceDecl` surface.
//!
//! ## Flow
//!
//! ```text
//! BootRequest.machine_profile (legacy, by-value)
//!     │
//!     │  synthesize_device_decls
//!     ▼
//! Vec<DeviceDecl>            ── passed to profile::validator::validate
//! ```

use crate::boot::types::MachineProfile as LegacyProfile;

use super::types::{DeviceClass, DeviceDecl};

/// Synthesize a device-declaration list equivalent to the legacy
/// profile.  Used by the boot manager to build
/// `ProfileValidationRequest`s without touching provider code.
///
/// The synthesis is intentionally conservative: each profile id
/// has a hardcoded table of classes representing the concrete
/// devices v86 exposes when booting that profile.  When the
/// control plane eventually passes a real `Vec<DeviceDecl>` on
/// the boot request this helper goes away entirely.
pub fn synthesize_device_decls(profile: &LegacyProfile) -> Vec<DeviceDecl> {
    // Every v86 machine has at least these core classes — the
    // substrate provides them regardless of profile.
    let mut out = vec![
        DeviceDecl::new("cpu", "v86-i686", vec![DeviceClass::CpuCore]),
        DeviceDecl::new("ram", "linear-mem", vec![DeviceClass::Memory]),
        DeviceDecl::new(
            "pic",
            "i8259-pair",
            vec![DeviceClass::InterruptController],
        ),
        DeviceDecl::new("pit", "i8253", vec![DeviceClass::Timer]),
        DeviceDecl::new("rtc", "mc146818", vec![DeviceClass::Rtc]),
    ];

    // Profile-id-specific add-ons.  Each arm lists the extra
    // device classes that machine brings beyond the core set.
    match profile.id {
        "test-payload-v1" => {
            // Smallest possible machine — only CPU + RAM are
            // actually required, but we still keep PIC/PIT/RTC
            // in the synthesized list because the substrate
            // exposes them unconditionally.  The test-payload
            // profile descriptor has no required or optional
            // classes beyond CpuCore+Memory, so the extras are
            // silently ignored by the validator.
        }
        "pcitest-v1" => {
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
        }
        "linux-direct-v1" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
            out.push(DeviceDecl::new(
                "ne2k",
                "ne2k-pci",
                vec![DeviceClass::NetworkDevice],
            ));
        }
        "legacy-pc-v1" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            // SeaBIOS needs a keyboard-ish input path for the
            // boot menu even when we pipe serial.
            out.push(DeviceDecl::new(
                "kbd",
                "i8042",
                vec![DeviceClass::Input],
            ));
        }
        "uefi-pc-v1" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
            out.push(DeviceDecl::new(
                "nvram",
                "ovmf-varstore",
                vec![DeviceClass::FirmwareVars],
            ));
            // Display and Input are deliberately omitted — our
            // OVMF path runs headless UEFI shell over serial and
            // the `uefi-pc-v1` descriptor has degraded-mode
            // rules for both classes.
        }
        "netboot-v1" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
            out.push(DeviceDecl::new(
                "ne2k",
                "ne2k-pci",
                vec![DeviceClass::NetworkDevice],
            ));
        }
        _ => {
            // Unknown legacy profile — return the bare core set.
            // The validator will flag it via `profile-not-found`
            // on the new side.
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::super::{registry, validator};
    use super::super::types::{
        DeviceClass, ProfileValidationRequest,
    };
    use super::*;

    /// Every legacy profile should synthesize a device list that
    /// validates cleanly against its new-side descriptor.  This
    /// is the contract Phase 4 relies on: the manager can call
    /// `validate()` on any legacy-profile boot request and get
    /// `ok == true` back (possibly with warnings, but no
    /// fatals).
    fn assert_legacy_profile_validates(legacy: LegacyProfile, provider: &'static str) {
        let devices = synthesize_device_decls(&legacy);
        let req = ProfileValidationRequest {
            profile_id: legacy.id,
            profile_version: Some(legacy.version),
            devices,
            boot_provider: provider.to_string(),
            declared_ram_bytes: legacy.guest_memory_bytes,
            chain_parent_profile: None,
        };
        let res = validator::validate(&req);
        assert!(
            res.ok,
            "profile {} failed to validate: {:#?}",
            legacy.id, res.messages
        );
    }

    #[test]
    fn linux_direct_legacy_synthesizes_valid_devices() {
        assert_legacy_profile_validates(LegacyProfile::linux_direct_v1(), "linux-direct-v1");
    }

    #[test]
    fn legacy_pc_legacy_synthesizes_valid_devices() {
        assert_legacy_profile_validates(LegacyProfile::legacy_pc_v1(), "seabios-v1");
    }

    #[test]
    fn uefi_pc_legacy_synthesizes_valid_devices() {
        assert_legacy_profile_validates(LegacyProfile::uefi_pc_v1(), "ovmf-ia32-v1");
    }

    #[test]
    fn netboot_legacy_synthesizes_valid_devices() {
        assert_legacy_profile_validates(LegacyProfile::netboot_v1(), "ipxe-script-v1");
    }

    #[test]
    fn test_payload_legacy_synthesizes_valid_devices() {
        assert_legacy_profile_validates(LegacyProfile::test_payload_v1(), "test-payload-v1");
    }

    #[test]
    fn pcitest_legacy_synthesizes_valid_devices() {
        assert_legacy_profile_validates(LegacyProfile::pcitest_v1(), "pcitest-v1");
    }

    #[test]
    fn synthesized_linux_direct_has_network_device() {
        let decls = synthesize_device_decls(&LegacyProfile::linux_direct_v1());
        let classes = validator::normalize_devices(&decls);
        assert!(classes.contains(&DeviceClass::NetworkDevice));
    }

    #[test]
    fn synthesized_uefi_pc_omits_display_for_headless_path() {
        let decls = synthesize_device_decls(&LegacyProfile::uefi_pc_v1());
        let classes = validator::normalize_devices(&decls);
        assert!(!classes.contains(&DeviceClass::Display));
        assert!(!classes.contains(&DeviceClass::Input));
    }

    #[test]
    fn unknown_profile_id_synthesizes_bare_core_set() {
        let mut profile = LegacyProfile::linux_direct_v1();
        profile.id = "unknown-v99";
        let decls = synthesize_device_decls(&profile);
        assert_eq!(decls.len(), 5); // cpu, ram, pic, pit, rtc
    }

    #[test]
    fn _compiler_sanity_registry_lookup_works_for_every_legacy_profile() {
        // A smoke test making sure the legacy profile ids all
        // have matching new-side descriptors.  If someone adds a
        // legacy profile without a new-side counterpart, this
        // catches it.
        for legacy in [
            LegacyProfile::linux_direct_v1(),
            LegacyProfile::legacy_pc_v1(),
            LegacyProfile::uefi_pc_v1(),
            LegacyProfile::netboot_v1(),
            LegacyProfile::test_payload_v1(),
            LegacyProfile::pcitest_v1(),
        ] {
            assert!(
                registry::lookup(legacy.id).is_some(),
                "new-side descriptor missing for legacy profile {}",
                legacy.id
            );
        }
    }
}
