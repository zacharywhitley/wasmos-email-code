//! Built-in machine profile descriptors.
//!
//! Six profiles ship with v1, matching the boot component's
//! existing `MachineProfile` catalog:
//!
//!   * [`linux_direct_v1`] — firmware-free Linux boot protocol
//!   * [`legacy_pc_v1`]    — SeaBIOS-compatible legacy PC
//!   * [`uefi_pc_v1`]      — OVMF-compatible UEFI PC
//!   * [`netboot_v1`]      — network-driven boot selection
//!   * [`test_payload_v1`] — minimal reset-vector test harness
//!   * [`pcitest_v1`]      — PCI dispatch verification harness
//!
//! The decisions baked into the required/optional class lists
//! here were locked in the Machine Profile Component design
//! review:
//!
//!   * v1 collapses `storage-controller` and `block-device`
//!     into a single `BlockDevice` class.
//!   * `uefi-pc-v1` requires `console` but treats `display` as
//!     optional so our headless UEFI-shell-over-serial path
//!     validates without needing real framebuffer work.
//!   * `linux-direct-v1` treats `block-device` as optional
//!     because the initramfs path is first-class; an IDE
//!     controller with no disk attached counts as "no block
//!     device present" (not "present-but-empty").
//!   * Resource constraints are thin: only `min_ram_bytes` and
//!     a symbolic [`FirmwarePlacement`].  MMIO planning is
//!     deferred to a future resource allocator component.

use super::types::{
    DegradedModeRule, DeviceClass, FirmwarePlacement,
    MachineProfileDescriptor, ResourceConstraints,
};

const SIXTY_FOUR_MIB: u64 = 64 * 1024 * 1024;

/// `linux-direct-v1` — minimal x86 machine that boots via the
/// Linux 32-bit boot protocol.  No firmware image, no mandatory
/// storage (initramfs is first-class).
pub fn linux_direct_v1() -> MachineProfileDescriptor {
    MachineProfileDescriptor {
        id: "linux-direct-v1",
        version: 1,
        required_classes: vec![
            DeviceClass::CpuCore,
            DeviceClass::Memory,
            DeviceClass::InterruptController,
            DeviceClass::Timer,
            DeviceClass::Console,
        ],
        optional_classes: vec![
            DeviceClass::BlockDevice,
            DeviceClass::NetworkDevice,
            DeviceClass::Input,
            DeviceClass::Rtc,
            DeviceClass::PciRoot,
        ],
        supported_boot_providers: vec![
            "linux-direct-v1",
            // Allowed as a chain target from netboot-v1.
            "ipxe-script-v1",
        ],
        capability_flags: vec![
            "supports-linux-direct",
            "supports-firmware-free-boot",
        ],
        resource_constraints: ResourceConstraints::simple(
            SIXTY_FOUR_MIB,
            FirmwarePlacement::None,
        ),
        degraded_mode_rules: vec![
            DegradedModeRule {
                when_missing: DeviceClass::BlockDevice,
                reason: "initramfs-only boot is a first-class linux-direct config",
            },
            DegradedModeRule {
                when_missing: DeviceClass::NetworkDevice,
                reason: "offline boot is allowed",
            },
        ],
    }
}

/// `legacy-pc-v1` — SeaBIOS-bootable legacy PC.  Requires storage
/// for the MBR path, console for BIOS POST, and an RTC because
/// SeaBIOS reads it.
pub fn legacy_pc_v1() -> MachineProfileDescriptor {
    MachineProfileDescriptor {
        id: "legacy-pc-v1",
        version: 1,
        required_classes: vec![
            DeviceClass::CpuCore,
            DeviceClass::Memory,
            DeviceClass::InterruptController,
            DeviceClass::Timer,
            DeviceClass::BlockDevice,
            DeviceClass::Console,
            DeviceClass::Rtc,
        ],
        optional_classes: vec![
            DeviceClass::Input,
            DeviceClass::NetworkDevice,
            DeviceClass::PciRoot,
            DeviceClass::Display,
        ],
        supported_boot_providers: vec!["seabios-v1"],
        capability_flags: vec![
            "supports-seabios",
            "supports-legacy-boot-ordering",
        ],
        resource_constraints: ResourceConstraints::simple(
            SIXTY_FOUR_MIB,
            FirmwarePlacement::LegacyBiosShadow,
        ),
        degraded_mode_rules: vec![DegradedModeRule {
            when_missing: DeviceClass::NetworkDevice,
            reason: "offline legacy boot is allowed",
        }],
    }
}

/// `uefi-pc-v1` — OVMF-compatible UEFI PC.  Requires a firmware
/// variable store and a console (serial is fine); a framebuffer
/// `Display` is optional so our headless UEFI-shell-over-serial
/// path validates without pulling in real display work.
pub fn uefi_pc_v1() -> MachineProfileDescriptor {
    MachineProfileDescriptor {
        id: "uefi-pc-v1",
        version: 1,
        required_classes: vec![
            DeviceClass::CpuCore,
            DeviceClass::Memory,
            DeviceClass::InterruptController,
            DeviceClass::Timer,
            DeviceClass::BlockDevice,
            DeviceClass::Console,
            DeviceClass::FirmwareVars,
            DeviceClass::Rtc,
        ],
        optional_classes: vec![
            DeviceClass::Display,
            DeviceClass::Input,
            DeviceClass::NetworkDevice,
            DeviceClass::PciRoot,
        ],
        supported_boot_providers: vec!["ovmf-ia32-v1"],
        capability_flags: vec![
            "supports-ovmf",
            "supports-persistent-vars",
        ],
        resource_constraints: ResourceConstraints::simple(
            SIXTY_FOUR_MIB,
            FirmwarePlacement::UefiFlashTop4G,
        ),
        degraded_mode_rules: vec![
            DegradedModeRule {
                when_missing: DeviceClass::Display,
                reason: "headless UEFI shell over serial is supported",
            },
            DegradedModeRule {
                when_missing: DeviceClass::Input,
                reason: "headless UEFI shell takes input from serial",
            },
            DegradedModeRule {
                when_missing: DeviceClass::NetworkDevice,
                reason: "offline UEFI boot is allowed",
            },
        ],
    }
}

/// `netboot-v1` — network-driven boot.  Requires a working
/// network device and a console for iPXE's own diagnostics;
/// block and display are optional because netboot may operate
/// without any local storage at all.
pub fn netboot_v1() -> MachineProfileDescriptor {
    MachineProfileDescriptor {
        id: "netboot-v1",
        version: 1,
        required_classes: vec![
            DeviceClass::CpuCore,
            DeviceClass::Memory,
            DeviceClass::InterruptController,
            DeviceClass::Timer,
            DeviceClass::NetworkDevice,
            DeviceClass::Console,
        ],
        optional_classes: vec![
            DeviceClass::BlockDevice,
            DeviceClass::FirmwareVars,
            DeviceClass::Display,
            DeviceClass::PciRoot,
            DeviceClass::Rtc,
        ],
        supported_boot_providers: vec!["ipxe-script-v1"],
        capability_flags: vec![
            "supports-netboot",
            "supports-ipxe-chaining",
        ],
        resource_constraints: ResourceConstraints::simple(
            SIXTY_FOUR_MIB,
            // Chain target (linux-direct / ovmf / seabios) owns
            // the actual firmware placement; netboot itself is
            // placement-free.
            FirmwarePlacement::None,
        ),
        degraded_mode_rules: vec![
            DegradedModeRule {
                when_missing: DeviceClass::BlockDevice,
                reason: "netboot doesn't need local storage",
            },
            DegradedModeRule {
                when_missing: DeviceClass::Display,
                reason: "headless netboot is supported",
            },
        ],
    }
}

/// `test-payload-v1` — tiny 15-byte real-mode reset-vector
/// payload used to smoke-test the execution substrate.  No
/// devices, no firmware.
pub fn test_payload_v1() -> MachineProfileDescriptor {
    MachineProfileDescriptor {
        id: "test-payload-v1",
        version: 1,
        required_classes: vec![DeviceClass::CpuCore, DeviceClass::Memory],
        optional_classes: vec![],
        supported_boot_providers: test_payload_supported_providers(),
        capability_flags: vec!["supports-reset-vector-test"],
        resource_constraints: ResourceConstraints::simple(
            SIXTY_FOUR_MIB,
            FirmwarePlacement::None,
        ),
        degraded_mode_rules: vec![],
    }
}

#[cfg(not(test))]
fn test_payload_supported_providers() -> Vec<&'static str> {
    vec!["test-payload-v1"]
}

/// Under `cfg(test)` the synthetic chain-test providers declared
/// in `boot::manager::tests` (`test-stage-alpha`, `test-stage-beta`,
/// `test-loop`) also count as booting `test-payload-v1`.  They
/// exist purely to exercise the chain dispatch machinery and have
/// no non-test callers, so keeping them out of the release-build
/// list keeps production behaviour strict.
#[cfg(test)]
fn test_payload_supported_providers() -> Vec<&'static str> {
    vec![
        "test-payload-v1",
        "test-stage-alpha",
        "test-stage-beta",
        "test-loop",
    ]
}

/// `pcitest-v1` — minimal machine with a PCI root, used to
/// verify PCI config-space dispatch via a tiny payload.
pub fn pcitest_v1() -> MachineProfileDescriptor {
    MachineProfileDescriptor {
        id: "pcitest-v1",
        version: 1,
        required_classes: vec![
            DeviceClass::CpuCore,
            DeviceClass::Memory,
            DeviceClass::PciRoot,
        ],
        optional_classes: vec![],
        supported_boot_providers: vec!["pcitest-v1"],
        capability_flags: vec!["supports-pci-dispatch-test"],
        resource_constraints: ResourceConstraints::simple(
            SIXTY_FOUR_MIB,
            FirmwarePlacement::None,
        ),
        degraded_mode_rules: vec![],
    }
}

/// Enumerate every built-in profile.  Used by the registry.
pub fn all_builtin() -> Vec<MachineProfileDescriptor> {
    vec![
        linux_direct_v1(),
        legacy_pc_v1(),
        uefi_pc_v1(),
        netboot_v1(),
        test_payload_v1(),
        pcitest_v1(),
    ]
}
