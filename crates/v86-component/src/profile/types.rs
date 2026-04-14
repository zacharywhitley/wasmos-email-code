//! Core data types for the Machine Profile Component.
//!
//! These are the declarative shapes that providers, the control
//! plane, and future resource allocators exchange.  Everything here
//! is plain data — no I/O, no references to wasi, no substrate
//! state.  That lets the module stay trivially unit-testable on the
//! host.

use std::fmt;

// ----------------------------------------------------------------
// DeviceClass — abstract role taxonomy
// ----------------------------------------------------------------

/// Abstract device roles the profile component speaks in.
///
/// A [`DeviceClass`] is the contract — "this machine has a block
/// device" — not an implementation.  A concrete `ide.rs` may
/// declare `[InterruptController-free]`, `[BlockDevice, PciRoot]`,
/// or just `[BlockDevice]` depending on what else the same chip
/// owns.  The validator checks for the presence of classes, not
/// specific drivers.
///
/// **Stability**: the set of variants is part of the profile
/// component's public contract and may only be extended
/// additively.  A rename requires a new profile version; splitting
/// a class (e.g. `BlockDevice` → `BlockDevice` + `StorageController`
/// in v2 for AHCI) also bumps every profile that referenced the
/// coarser class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceClass {
    /// A CPU core the execution substrate can drive.
    CpuCore,
    /// Guest RAM backing store.
    Memory,
    /// Programmable Interrupt Controller (8259 master+slave, or
    /// future I/O APIC).
    InterruptController,
    /// Programmable interval timer (PIT, HPET, or future APIC
    /// timer).
    Timer,
    /// A block storage device.  In v1 this collapses together what
    /// the design doc calls `storage-controller` and `block-device`
    /// — "the machine has persistent block storage" is the only
    /// distinction the validator currently cares about.  v2 will
    /// split them when AHCI / NVMe / virtio-scsi arrive.
    BlockDevice,
    /// An Ethernet (or other L2) network device.
    NetworkDevice,
    /// A low-level text console surface (typically serial/UART).
    /// Required by profiles that need any kind of boot diagnostics
    /// or early firmware output.
    Console,
    /// A framebuffer / graphics surface.  Optional in the initial
    /// profiles; distinct from [`DeviceClass::Console`] so
    /// `uefi-pc-v1` can run headless on serial-only today.
    Display,
    /// A keyboard / pointer / equivalent input surface.
    Input,
    /// A persistent firmware variable store (NVRAM / UEFI vars).
    /// Required by profiles that run a firmware needing
    /// non-volatile settings.
    FirmwareVars,
    /// A PCI host bridge / root complex.
    PciRoot,
    /// A real-time clock / date source.
    Rtc,
}

impl DeviceClass {
    /// Stable machine-readable id for diagnostics, WIT exports,
    /// and test assertions.
    pub const fn as_str(self) -> &'static str {
        match self {
            DeviceClass::CpuCore => "cpu-core",
            DeviceClass::Memory => "memory",
            DeviceClass::InterruptController => "interrupt-controller",
            DeviceClass::Timer => "timer",
            DeviceClass::BlockDevice => "block-device",
            DeviceClass::NetworkDevice => "network-device",
            DeviceClass::Console => "console",
            DeviceClass::Display => "display",
            DeviceClass::Input => "input",
            DeviceClass::FirmwareVars => "firmware-vars",
            DeviceClass::PciRoot => "pci-root",
            DeviceClass::Rtc => "rtc",
        }
    }
}

impl fmt::Display for DeviceClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// FirmwarePlacement — symbolic address-space intent
// ----------------------------------------------------------------

/// Where a profile expects its firmware to live in the guest
/// address space.  Symbolic, not a raw address — the actual
/// offsets are owned by the device plane and the boot substrate.
///
/// The validator only checks that the selected boot provider's
/// implied firmware placement matches the profile's declared
/// placement (e.g. refuses to run `ovmf` on a profile that
/// declares `LegacyBiosShadow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwarePlacement {
    /// No firmware image is loaded — the boot provider hands
    /// control straight to the guest entry point.  Used by
    /// `linux-direct-v1`, `test-payload-v1`, and `pcitest-v1`.
    None,
    /// Legacy BIOS shadow region at the top of the first MiB
    /// (0xE0000..0x100000 / 0xF0000..0x100000).  Used by
    /// `legacy-pc-v1`.
    LegacyBiosShadow,
    /// UEFI flash at the top of the 4 GiB address space
    /// (typically 0xFFE00000..0xFFFFFFFF for a 2 MiB image).
    /// Used by `uefi-pc-v1`.
    UefiFlashTop4G,
}

impl FirmwarePlacement {
    pub const fn as_str(self) -> &'static str {
        match self {
            FirmwarePlacement::None => "none",
            FirmwarePlacement::LegacyBiosShadow => "legacy-bios-shadow",
            FirmwarePlacement::UefiFlashTop4G => "uefi-flash-top-4g",
        }
    }
}

// ----------------------------------------------------------------
// ResourceConstraints — thin v1 resource contract
// ----------------------------------------------------------------

/// Declarative resource invariants a profile imposes.
///
/// v1 keeps this deliberately thin: only `min_ram_bytes` and
/// `firmware_placement` are enforced by the validator.  MMIO /
/// reserved-region planning is left to a future resource
/// allocator component; each profile's implicit hardware layout
/// is declared by the device plane at assembly time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceConstraints {
    /// Minimum RAM the profile needs to boot its typical
    /// workload.  The validator rejects machines whose declared
    /// memory is below this.
    pub min_ram_bytes: u64,
    /// Where the profile's firmware image (if any) lives.
    pub firmware_placement: FirmwarePlacement,
    /// Free-form notes surfaced in diagnostics but not used for
    /// validation decisions.  Intended for documenting intent
    /// that the validator doesn't (yet) enforce.
    pub placement_notes: Vec<String>,
}

impl ResourceConstraints {
    pub fn simple(min_ram_bytes: u64, firmware_placement: FirmwarePlacement) -> Self {
        Self {
            min_ram_bytes,
            firmware_placement,
            placement_notes: Vec::new(),
        }
    }
}

// ----------------------------------------------------------------
// DegradedModeRule — explicit allowance for missing optional gear
// ----------------------------------------------------------------

/// An explicit rule allowing a profile to operate with a specific
/// optional class absent.  Degraded mode is never implicit: a
/// missing optional class only produces a warning (not an error)
/// if it matches a declared `DegradedModeRule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegradedModeRule {
    /// The optional class whose absence this rule permits.
    pub when_missing: DeviceClass,
    /// Human-readable reason to surface in diagnostics.
    pub reason: &'static str,
}

// ----------------------------------------------------------------
// MachineProfileDescriptor — the core profile data structure
// ----------------------------------------------------------------

/// A versioned machine profile descriptor.
///
/// Profiles are registered in [`super::registry::REGISTRY`] as
/// const-fn builders and looked up by `id` at validation time.
/// The validator compares a candidate
/// [`ProfileValidationRequest`] against the matched descriptor
/// and produces a [`ProfileValidationResult`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineProfileDescriptor {
    /// Stable profile id, e.g. `"linux-direct-v1"`.
    pub id: &'static str,
    /// Monotonic version counter — bumped only when the profile
    /// contract changes incompatibly (per §12 of the design doc).
    pub version: u32,
    /// Classes the validator **requires** to be present.
    pub required_classes: Vec<DeviceClass>,
    /// Classes the validator treats as optional — absent ones
    /// produce a warning (or a DegradedModeRule-matched warning)
    /// rather than a fatal error.
    pub optional_classes: Vec<DeviceClass>,
    /// Boot provider ids this profile is compatible with.  A
    /// boot request targeting this profile must name one of
    /// these ids.
    pub supported_boot_providers: Vec<&'static str>,
    /// Capability flags derived from the profile — free-form
    /// strings exposed in the validation result so downstream
    /// consumers can query profile-level intent without
    /// hard-coding the profile id.
    pub capability_flags: Vec<&'static str>,
    /// Resource invariants the validator enforces.
    pub resource_constraints: ResourceConstraints,
    /// Explicit rules permitting degraded-mode operation.
    pub degraded_mode_rules: Vec<DegradedModeRule>,
}

// ----------------------------------------------------------------
// DeviceDecl — what the control plane tells the validator
// ----------------------------------------------------------------

/// A declaration of one device the control plane has assembled
/// into the machine.
///
/// The validator normalises a `Vec<DeviceDecl>` into the set of
/// [`DeviceClass`]es the assembled machine satisfies, then
/// checks that set against the profile's required/optional
/// lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceDecl {
    /// A human-readable id the diagnostics can reference
    /// (e.g. `"ide0"`, `"uart-com1"`).
    pub id: &'static str,
    /// The implementation kind — informational only, e.g.
    /// `"ide-piix3"`, `"ne2k-pci"`, `"uart-16550"`.  Not used for
    /// validation decisions.
    pub impl_kind: &'static str,
    /// Abstract classes this device satisfies.  A single
    /// implementation may declare multiple classes
    /// (an `i440fx` host bridge declares
    /// `[PciRoot, InterruptController]` for example).
    pub classes: Vec<DeviceClass>,
}

impl DeviceDecl {
    pub fn new(
        id: &'static str,
        impl_kind: &'static str,
        classes: Vec<DeviceClass>,
    ) -> Self {
        Self {
            id,
            impl_kind,
            classes,
        }
    }
}

// ----------------------------------------------------------------
// Validation I/O: request + result + message
// ----------------------------------------------------------------

/// A request to validate a candidate assembled machine against a
/// named profile.
///
/// Built freshly at each validation call; owns the
/// boot-provider string so the caller can feed it a runtime
/// `BootRequest::provider_id` (which is a `String`, not a
/// `'static` literal).  The profile id stays `&'static str`
/// because it's always looked up from the registry's const
/// catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileValidationRequest {
    /// Profile id to validate against.
    pub profile_id: &'static str,
    /// Expected profile version.  If `None`, the registry's
    /// current version is used; if `Some(n)`, the validator
    /// refuses mismatched versions.
    pub profile_version: Option<u32>,
    /// Devices the control plane has assembled.
    pub devices: Vec<DeviceDecl>,
    /// Boot provider id the request wants to run.
    pub boot_provider: String,
    /// Declared guest RAM size.  Validated against
    /// [`ResourceConstraints::min_ram_bytes`].
    pub declared_ram_bytes: u64,
    /// Optional chain context: when a boot provider chains into
    /// another, the chain target's validation should be run
    /// against the *same* machine declaration, not a fresh one.
    /// `None` on the initial (non-chained) validation call; the
    /// boot manager passes `Some(parent_profile_id)` when running
    /// the validator for a chain-target profile.
    pub chain_parent_profile: Option<&'static str>,
}

/// The result of a validation call.
///
/// `ok == true` iff there are no fatal [`ValidationMessage`]s in
/// `messages` *and* all required classes were satisfied *and*
/// the boot provider is supported.  Non-fatal messages (degraded
/// warnings, optional-class-absent notes) are still collected
/// even when `ok == true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileValidationResult {
    pub ok: bool,
    pub resolved_profile_id: &'static str,
    pub resolved_version: u32,
    pub capability_flags: Vec<&'static str>,
    /// Required classes that the candidate machine did NOT
    /// satisfy.  Always empty when `ok == true`.
    pub missing_classes: Vec<DeviceClass>,
    /// Ordered diagnostic messages — both fatal errors and
    /// non-fatal warnings (degraded modes, optional absences).
    pub messages: Vec<ValidationMessage>,
    /// Snapshot of the profile's resource constraints, echoed
    /// back so downstream consumers don't need a second lookup.
    pub resource_constraints: ResourceConstraints,
}

/// One validation diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationMessage {
    /// Stable short code for programmatic handling
    /// (`"missing-required-class"`, `"unsupported-provider"`,
    /// `"optional-class-absent"`, `"degraded-allowed"`, …).
    pub code: &'static str,
    /// Human-readable message.
    pub message: String,
    /// `true` if this message causes `ok = false`.
    pub fatal: bool,
}

impl ValidationMessage {
    pub fn fatal(code: &'static str, message: String) -> Self {
        Self {
            code,
            message,
            fatal: true,
        }
    }

    pub fn warning(code: &'static str, message: String) -> Self {
        Self {
            code,
            message,
            fatal: false,
        }
    }
}
