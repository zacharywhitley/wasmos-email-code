//! Core boot subsystem types.
//!
//! All four canonical structures from §22.4 of the design doc plus
//! the supporting enums and small structs.  Pure data — no I/O, no
//! references to v86-core, no JSON escape hatches.  This module is
//! intentionally substrate-agnostic so a future implementation can
//! reuse the same types behind a different CPU model.
//!
//! Some types in this file are not yet read by any v1 code path
//! (e.g. `BootDiagnostics`, `ProviderMetadata`, `BootReport`).  They
//! are part of the spec'd contract — additional providers and the
//! eventual diagnostics recorder will populate them.

#![allow(dead_code)]
//!
//! Decisions captured from the spec clarification round:
//!
//! 1. `MemorySegment::tag` is purely advisory (diagnostics only).
//!    The substrate's `apply_handoff` ignores it.
//! 2. Providers receive eager bytes via `ArtifactSource::Bytes(_)`.
//!    The resolver layer (in `main.rs`) reads files before the
//!    request reaches a provider.  Disks are NOT artifacts.
//! 3. `CpuInit` is a typed struct covering exactly v86's
//!    `global_pointers` surface (~30 fields).  No JSON escape hatch.

use std::time::Duration;

// ----------------------------------------------------------------------
// MachineProfile — typed machine shape (RAM, devices, features).
// ----------------------------------------------------------------------

/// A typed description of the guest machine the boot will run on.
/// Distinct from `BootRequest` because the machine shape is decided
/// by the control plane independently of which boot intent runs on
/// it.  Two boots against the same profile produce the same physical
/// hardware view; differences in artifacts / cmdline / capabilities
/// belong in `BootRequest`, not here.
///
/// In v1 the catalog is a small const-fn list (linux-direct, legacy
/// PC, test, pcitest).  Future versions may add machine-specific
/// device class lists, NUMA topology, etc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineProfile {
    pub id: &'static str,
    pub version: u32,
    pub guest_memory_bytes: u64,
    pub features: ProfileFeatures,
}

/// Coarse-grained capability flags describing what the machine
/// profile supports.  v1 keeps these as bools because there's only
/// one device plane and one CPU substrate; future versions may
/// replace them with typed device-class enumerations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProfileFeatures {
    /// Has a PCI bus exposed at config-space ports 0xCF8 / 0xCFC.
    pub supports_pci: bool,
    /// Has an IDE controller at the legacy ISA ports 0x1F0..0x1F7.
    pub supports_ide: bool,
    /// Has a 16550-style UART at 0x3F8 (COM1).
    pub supports_serial: bool,
    /// Can run a legacy BIOS firmware (SeaBIOS).
    pub supports_legacy_bios: bool,
    /// Can run a UEFI firmware (OVMF).
    pub supports_uefi: bool,
    /// Supports the Linux 32-bit boot protocol (firmware-bypass entry).
    pub supports_linux_boot_protocol_32: bool,
    /// Has a persistent variable store (for OVMF NVRAM, future).
    pub supports_persistent_vars: bool,
}

impl MachineProfile {
    /// Profile for `linux-direct-v1`: a minimal x86 machine with
    /// PCI, serial, IDE, and the Linux 32-bit boot protocol.  64 MiB
    /// of RAM (enough for the buildroot kernel + initramfs).
    pub const fn linux_direct_v1() -> Self {
        Self {
            id: "linux-direct-v1",
            version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            features: ProfileFeatures {
                supports_pci: true,
                supports_ide: true,
                supports_serial: true,
                supports_legacy_bios: false,
                supports_uefi: false,
                supports_linux_boot_protocol_32: true,
                supports_persistent_vars: false,
            },
        }
    }

    /// Profile for `legacy-pc-v1`: a SeaBIOS-bootable machine with
    /// the full set of legacy PC devices.  64 MiB of RAM.
    pub const fn legacy_pc_v1() -> Self {
        Self {
            id: "legacy-pc-v1",
            version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            features: ProfileFeatures {
                supports_pci: false, // PCI is wired in linux mode only
                supports_ide: true,
                supports_serial: true,
                supports_legacy_bios: true,
                supports_uefi: false,
                supports_linux_boot_protocol_32: false,
                supports_persistent_vars: false,
            },
        }
    }

    /// Profile for `test-payload-v1`: minimal machine for the
    /// tiniest reset-vector payload.  64 MiB of RAM, no devices the
    /// payload uses (port 0xE9 is part of the substrate, not a
    /// device).
    pub const fn test_payload_v1() -> Self {
        Self {
            id: "test-payload-v1",
            version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            features: ProfileFeatures {
                supports_pci: false,
                supports_ide: false,
                supports_serial: false,
                supports_legacy_bios: false,
                supports_uefi: false,
                supports_linux_boot_protocol_32: false,
                supports_persistent_vars: false,
            },
        }
    }

    /// Profile for `pcitest-v1`: like test-payload but with the PCI
    /// bus exposed so the verification payload can read CONFIG_DATA.
    pub const fn pcitest_v1() -> Self {
        Self {
            id: "pcitest-v1",
            version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            features: ProfileFeatures {
                supports_pci: true,
                supports_ide: false,
                supports_serial: false,
                supports_legacy_bios: false,
                supports_uefi: false,
                supports_linux_boot_protocol_32: false,
                supports_persistent_vars: false,
            },
        }
    }

    /// Profile for `uefi-pc-v1`: a UEFI-firmware-bootable machine with
    /// PCI, serial, and IDE.  Used by the OVMF provider.  64 MiB of
    /// RAM (expandable once OVMF is proven to POST).
    pub const fn uefi_pc_v1() -> Self {
        Self {
            id: "uefi-pc-v1",
            version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            features: ProfileFeatures {
                supports_pci: true,
                supports_ide: true,
                supports_serial: true,
                supports_legacy_bios: false,
                supports_uefi: true,
                supports_linux_boot_protocol_32: false,
                supports_persistent_vars: false,
            },
        }
    }

    /// Profile for `netboot-v1`: the machine shape the iPXE script
    /// provider expects to end up running on.  Identical feature set
    /// to `linux-direct-v1` because iPXE's happy path is to parse a
    /// script and chain to linux-direct with the downloaded kernel
    /// and initrd.  A separate profile id keeps the metadata check
    /// honest — a provider that advertises `netboot-v1` isn't
    /// claiming to directly support linux-direct boots.
    pub const fn netboot_v1() -> Self {
        Self {
            id: "netboot-v1",
            version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            features: ProfileFeatures {
                supports_pci: true,
                supports_ide: true,
                supports_serial: true,
                supports_legacy_bios: false,
                supports_uefi: false,
                supports_linux_boot_protocol_32: true,
                supports_persistent_vars: false,
            },
        }
    }
}

// ----------------------------------------------------------------------
// BootRequest — what the control plane hands to the boot manager.
// ----------------------------------------------------------------------

/// A complete boot intent: which provider, against which machine
/// profile, with which artifacts and what configuration.
///
/// The `devices` field is the Phase 5 migration anchor: it's the
/// structured device-declaration list the [`crate::profile`]
/// validator consumes.  During the transition it coexists with
/// the legacy `machine_profile` field; once every caller
/// populates `devices` directly, the legacy field (and the
/// `MachineProfile` struct itself) gets deleted.
///
/// If a caller leaves `devices` empty, the manager falls back to
/// synthesizing a list from `machine_profile` via the legacy
/// bridge — behaviour preserved from the pre-Phase-5 world.
#[derive(Debug, Clone)]
pub struct BootRequest {
    pub machine_profile: MachineProfile,
    pub provider_id: String,
    pub artifacts: Vec<BootArtifact>,
    pub config: BootConfig,
    pub capabilities: CapabilitySet,
    pub fallback_policy: FallbackPolicy,
    pub determinism: DeterminismMode,
    /// Structured device declarations for the Machine Profile
    /// Component validator.  New in Phase 5 of the profile
    /// rollout — see `crate::profile`.  An empty `Vec` triggers
    /// the manager's legacy-synthesis fallback.
    pub devices: Vec<crate::profile::DeviceDecl>,
}

impl BootRequest {
    /// Look up an artifact by id.  Used by providers that need a
    /// specific named input (e.g. linux-direct asks for "kernel").
    pub fn artifact(&self, id: &str) -> Option<&BootArtifact> {
        self.artifacts.iter().find(|a| a.artifact_id == id)
    }
}

// ----------------------------------------------------------------------
// BootArtifact — a typed input the provider consumes.
// ----------------------------------------------------------------------

/// A single typed boot input — kernel image, initrd, firmware blob,
/// boot script, etc.  In v1 the resolver always populates `source`
/// as `Bytes(_)` before the request reaches a provider; future
/// versions may add `Path` / `Url` variants for lazy resolution.
#[derive(Debug, Clone)]
pub struct BootArtifact {
    pub artifact_id: String,
    pub artifact_type: ArtifactType,
    pub source: ArtifactSource,
    pub content_hash: Option<String>,
    pub format_hint: Option<String>,
    pub trust_state: TrustState,
}

impl BootArtifact {
    /// Provider-facing accessor.  Panics if the source isn't
    /// `Bytes(_)` — the resolver is required to read every artifact
    /// before the request reaches the provider.  This invariant
    /// keeps providers I/O-free and easy to test.
    pub fn bytes(&self) -> &[u8] {
        match &self.source {
            ArtifactSource::Bytes(b) => b,
        }
    }

    pub fn len(&self) -> usize {
        self.bytes().len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes().is_empty()
    }
}

#[derive(Debug, Clone)]
pub enum ArtifactSource {
    /// Already-loaded bytes — the only variant the provider sees in v1.
    Bytes(Vec<u8>),
    // Future: Path(PathBuf), Url(String), Stream(...)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactType {
    /// Linux kernel bzImage.
    LinuxKernel,
    /// Linux initrd / initramfs (cpio archive, optionally compressed).
    Initrd,
    /// BIOS / firmware ROM image (SeaBIOS, OVMF, VGA BIOS, option ROMs).
    FirmwareImage,
    /// Firmware variable store (e.g. OVMF NVRAM).
    FirmwareVars,
    /// iPXE-compatible boot script.
    BootScript,
    /// Higher-level boot manifest (JSON / TOML).
    BootManifest,
    /// Opaque configuration blob.
    ConfigBlob,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustState {
    Unknown,
    Unverified,
    Verified,
    Rejected,
}

// ----------------------------------------------------------------------
// BootConfig — provider-namespaced configuration.
// ----------------------------------------------------------------------

/// Configuration values the boot manager passes through to the
/// provider.  Top-level fields are common to all providers; the
/// `provider_specific` map is the per-provider extension point.
#[derive(Debug, Clone, Default)]
pub struct BootConfig {
    /// Kernel / firmware command line.  Empty if not used.
    pub cmdline: String,
}

// ----------------------------------------------------------------------
// CapabilitySet — coarse v1 capability flags (intentionally simple).
// ----------------------------------------------------------------------

/// Coarse-grained capability flags.  v1 uses booleans because there's
/// only one resolver and one substrate; v2 will replace these with
/// typed handles for per-artifact least-privilege.
#[derive(Debug, Clone, Copy, Default)]
pub struct CapabilitySet {
    pub artifact_read: bool,
    pub storage_read: bool,
    pub storage_write: bool,
    pub network_read: bool,
    pub network_write: bool,
    pub persistent_vars: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FallbackPolicy {
    /// Fail immediately if the chosen provider fails.
    #[default]
    Strict,
    /// If the primary provider fails at any phase before the handoff,
    /// retry the full pipeline with this secondary provider id.  The
    /// secondary runs against the same `BootRequest` — same machine
    /// profile, same artifacts, same capabilities.  Chains started by
    /// the primary do NOT fall back; only the top-level dispatch does.
    TrySecondary { provider_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeterminismMode {
    /// No additional determinism enforcement.  v1 default.
    #[default]
    BestEffort,
    /// Pin all artifact hashes; fail if any input changes.
    Pinned,
    /// Pin everything *and* refuse non-deterministic providers.
    Strict,
}

// ----------------------------------------------------------------------
// BootHandoff — what the provider returns to the manager.
// ----------------------------------------------------------------------

/// The state the substrate needs to start executing the guest.  Pure
/// data — no v86-specific types, no pointers, no I/O.  The substrate
/// applies it via `boot::apply::apply_handoff`.
#[derive(Debug, Clone)]
pub struct BootHandoff {
    /// How to initialise the CPU before execution starts.
    /// `Reset` means "use the v86 substrate's reset_cpu defaults
    /// verbatim" — what firmware-based providers (SeaBIOS, OVMF)
    /// want, since the firmware does its own real-mode setup.
    /// `Explicit(_)` means "apply this typed CpuInit on top of the
    /// reset state" — what firmware-bypass providers like
    /// linux-direct want.
    pub cpu: CpuStartState,
    /// Memory regions the substrate must populate before execution
    /// starts.  Each segment carries its own bytes.
    pub memory: Vec<MemorySegment>,
    /// Diagnostic metadata about how the handoff was constructed.
    pub metadata: BootMetadata,
    /// If `Some`, the boot manager should treat this as a
    /// `Chain(NextStageRequest)` rather than a final handoff.  v1
    /// providers all return `None`.
    pub next_stage: Option<NextStageRequest>,
}

/// How the substrate should set up the CPU before running.
#[derive(Debug, Clone)]
pub enum CpuStartState {
    /// Use v86's reset_cpu defaults verbatim — real-mode entry at
    /// CS:IP = 0xF000:0xFFF0.  Used by firmware boot.
    Reset,
    /// Apply this typed CPU state on top of reset.  Used by
    /// firmware-bypass boot like linux-direct.
    Explicit(CpuInit),
}

#[derive(Debug, Clone)]
pub struct MemorySegment {
    pub guest_pa: u64,
    pub data: Vec<u8>,
    /// Diagnostic back-reference: which artifact (if any) the bytes
    /// in this segment came from.
    pub artifact_id: Option<String>,
    pub writable: bool,
    pub executable: bool,
    /// Free-form label for diagnostics.  The substrate ignores this.
    pub tag: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BootMetadata {
    pub provider_id: String,
    pub machine_profile_id: String,
    pub entry_point_description: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NextStageRequest {
    pub provider_id: String,
    pub machine_profile: MachineProfile,
    pub artifacts: Vec<BootArtifact>,
    pub config: BootConfig,
}

// ----------------------------------------------------------------------
// CpuInit — typed CPU state covering v86's global_pointers surface.
// ----------------------------------------------------------------------

/// Initial CPU state the substrate writes to v86's `global_pointers`
/// before `main_loop` starts.  ~30 fields covering exactly the
/// register surface our four planned providers exercise:
/// linux-direct, seabios, ovmf, and ipxe-script-chain-to-linux.
///
/// Explicitly *not* in scope for v1 (add when a provider asks):
///   * FPU state (st0..st7, control/status/tag, fpu_ip)
///   * SSE/MMX (xmm0..7, mxcsr)
///   * MSRs (sysenter_*, IA32_*)
///   * Debug registers
///   * Per-CPU state for SMP
#[derive(Debug, Clone, Copy, Default)]
pub struct CpuInit {
    // General purpose
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esi: u32,
    pub edi: u32,
    pub ebp: u32,
    pub esp: u32,

    // Instruction pointer + flags
    pub eip: u32,
    pub eflags: u32,

    // Control registers
    pub cr0: u32,
    pub cr2: u32,
    pub cr3: u32,
    pub cr4: u32,

    // Segments — six of them, all with cached descriptor state.
    pub cs: SegmentReg,
    pub ds: SegmentReg,
    pub es: SegmentReg,
    pub ss: SegmentReg,
    pub fs: SegmentReg,
    pub gs: SegmentReg,

    // Descriptor table registers.
    pub gdtr: DescriptorTableReg,
    pub idtr: DescriptorTableReg,

    // CPU mode flags.
    pub protected_mode: bool,
    pub is_32: bool,
    pub stack_size_32: bool,
    pub cpl: u8,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SegmentReg {
    pub selector: u16,
    pub base: u32,
    pub limit: u32,
    pub access: u8,
    pub is_null: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DescriptorTableReg {
    pub base: u32,
    pub limit: u16,
}

// ----------------------------------------------------------------------
// BootStageResult — provider returns either a final handoff or a
// chain request that the manager dispatches to a different provider.
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum BootStageResult {
    Final(BootHandoff),
    Chain(NextStageRequest),
}

// ----------------------------------------------------------------------
// BootDiagnostics — structured record of how the boot went.
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct BootDiagnostics {
    pub provider_id: String,
    pub machine_profile_id: String,
    pub phases: Vec<BootPhaseRecord>,
    pub artifacts: Vec<ResolvedArtifactRecord>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
    pub errors: Vec<BootError>,
    pub timeline: Vec<TimedCheckpoint>,
    pub determinism_notes: Vec<String>,
    /// §19.3 measured boot events emitted by the provider's
    /// `measured_boot_events` hook.  The manager never looks at
    /// these; they're passthrough data for a future attestation
    /// consumer to read from.
    pub measured_events: Vec<MeasuredBootEvent>,
}

#[derive(Debug, Clone)]
pub struct BootPhaseRecord {
    pub phase: BootPhase,
    pub at: Duration,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootPhase {
    Unconfigured,
    Configured,
    Validated,
    ArtifactsResolved,
    Preparing,
    HandoffReady,
    Transferred,
    Failed,
}

#[derive(Debug, Clone)]
pub struct ResolvedArtifactRecord {
    pub artifact_id: String,
    pub artifact_type: ArtifactType,
    pub size: usize,
    pub hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TimedCheckpoint {
    pub label: String,
    pub at: Duration,
}

// ----------------------------------------------------------------------
// BootError — structured failure classes (§22.10).
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootError {
    ConfigurationError(String),
    ProfileIncompatibility(String),
    ArtifactMissing { artifact_id: String },
    ArtifactTypeMismatch { artifact_id: String, expected: ArtifactType, actual: ArtifactType },
    ArtifactTrustFailure { artifact_id: String },
    CapabilityDenied(String),
    ProviderPreparationFailed(String),
    HandoffConstructionFailed(String),
    NextStageRejected(String),
    ChainHopLimitExceeded { limit: u32 },
    Unsupported(String),
}

impl std::fmt::Display for BootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BootError::ConfigurationError(s) => write!(f, "configuration error: {}", s),
            BootError::ProfileIncompatibility(s) => write!(f, "profile incompatibility: {}", s),
            BootError::ArtifactMissing { artifact_id } => {
                write!(f, "artifact missing: {}", artifact_id)
            }
            BootError::ArtifactTypeMismatch { artifact_id, expected, actual } => write!(
                f,
                "artifact type mismatch for {}: expected {:?}, got {:?}",
                artifact_id, expected, actual,
            ),
            BootError::ArtifactTrustFailure { artifact_id } => {
                write!(f, "artifact trust failure: {}", artifact_id)
            }
            BootError::CapabilityDenied(s) => write!(f, "capability denied: {}", s),
            BootError::ProviderPreparationFailed(s) => {
                write!(f, "provider preparation failed: {}", s)
            }
            BootError::HandoffConstructionFailed(s) => {
                write!(f, "handoff construction failed: {}", s)
            }
            BootError::NextStageRejected(s) => write!(f, "next stage rejected: {}", s),
            BootError::ChainHopLimitExceeded { limit } => {
                write!(f, "chain hop limit exceeded (limit = {})", limit)
            }
            BootError::Unsupported(s) => write!(f, "unsupported: {}", s),
        }
    }
}

impl std::error::Error for BootError {}

// ----------------------------------------------------------------------
// ProviderMetadata + ValidationResult — what providers describe and
// return from validate().
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ProviderMetadata {
    pub provider_id: &'static str,
    pub provider_version: &'static str,
    pub supported_profiles: &'static [&'static str],
    pub required_artifact_types: &'static [ArtifactType],
    pub required_capabilities: CapabilitySet,
}

#[derive(Debug, Clone, Default)]
pub struct ValidationResult {
    pub ok: bool,
    pub messages: Vec<ValidationMessage>,
}

impl ValidationResult {
    pub fn pass() -> Self {
        Self { ok: true, messages: vec![] }
    }

    pub fn fail(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            messages: vec![ValidationMessage { fatal: true, message: msg.into() }],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidationMessage {
    pub fatal: bool,
    pub message: String,
}

// ----------------------------------------------------------------------
// BootReport — what providers return from report() after prepare.
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct BootReport {
    pub provider_id: String,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

// ----------------------------------------------------------------------
// MeasuredBootEvent — §19.3 of the boot component design, no-op by
// default.  A measured-boot event is a record "this boot step
// observed these exact bytes at this exact address", the kind of
// thing TPM-backed attestation systems extend into PCRs.  Providers
// can optionally emit events describing the artifacts they consumed
// and the memory regions they populated; the manager collects them
// into `BootDiagnostics::measured_events` without otherwise
// interpreting them.
//
// v1 does *not* hash anything, sign anything, or talk to a TPM.  The
// events exist so that a future attestation hook has a stable place
// to read from, and so that the spec arc (§19.3) has a concrete
// anchor rather than a TODO.
// ----------------------------------------------------------------------

/// A single observation recorded by a provider during `prepare`.
#[derive(Debug, Clone)]
pub struct MeasuredBootEvent {
    /// Human-readable label for the thing being measured
    /// (e.g. "kernel", "initrd", "ovmf", "cpu-init").
    pub label: String,
    /// What kind of measurement this is.  v1 ships two kinds;
    /// future versions can add more.
    pub kind: MeasuredEventKind,
    /// Content-addressed digest of the measured bytes, if any.
    /// `None` means the provider wanted to mark the event without
    /// actually hashing (either because the artifact is already
    /// hashed by the resolver, or because hashing is deferred).
    /// The format is a hex string prefixed by algorithm name,
    /// e.g. `"sha256:abcdef…"`.
    pub digest: Option<String>,
    /// Byte size of the measured content.  `None` if not applicable
    /// (e.g. a CPU-init record has no natural size).
    pub size: Option<u64>,
    /// Provider-specific free-form note.  Not interpreted by the
    /// manager; useful for a human reading `BootDiagnostics`.
    pub note: Option<String>,
}

/// Discriminates the different kinds of measurement a provider
/// might want to record.  Kept intentionally small in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredEventKind {
    /// A boot artifact was consumed — firmware, kernel, initrd,
    /// OVMF image, etc.  Typically carries a content digest.
    Artifact,
    /// A CPU-initial-state record — the handoff's
    /// `CpuInit` fields, or equivalent.
    CpuInit,
    /// A memory-map entry — the handoff installed content at
    /// a particular guest-physical address.
    MemorySegment,
    /// A catch-all for provider-specific events that don't fit
    /// into the above.  The `label` and `note` fields carry the
    /// meaning.
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_direct_profile_has_expected_features() {
        let p = MachineProfile::linux_direct_v1();
        assert_eq!(p.id, "linux-direct-v1");
        assert_eq!(p.version, 1);
        assert_eq!(p.guest_memory_bytes, 64 * 1024 * 1024);
        assert!(p.features.supports_pci);
        assert!(p.features.supports_ide);
        assert!(p.features.supports_serial);
        assert!(p.features.supports_linux_boot_protocol_32);
        assert!(!p.features.supports_legacy_bios);
        assert!(!p.features.supports_uefi);
        assert!(!p.features.supports_persistent_vars);
    }

    #[test]
    fn legacy_pc_profile_targets_seabios() {
        let p = MachineProfile::legacy_pc_v1();
        assert_eq!(p.id, "legacy-pc-v1");
        assert!(p.features.supports_legacy_bios);
        assert!(p.features.supports_ide);
        assert!(!p.features.supports_linux_boot_protocol_32);
    }

    #[test]
    fn test_payload_profile_has_no_device_features() {
        let p = MachineProfile::test_payload_v1();
        assert_eq!(p.id, "test-payload-v1");
        assert_eq!(p.features, ProfileFeatures::default());
    }

    #[test]
    fn pcitest_profile_exposes_pci_only() {
        let p = MachineProfile::pcitest_v1();
        assert_eq!(p.id, "pcitest-v1");
        assert!(p.features.supports_pci);
        assert!(!p.features.supports_ide);
        assert!(!p.features.supports_serial);
    }

    #[test]
    fn uefi_pc_profile_has_expected_features() {
        let p = MachineProfile::uefi_pc_v1();
        assert_eq!(p.id, "uefi-pc-v1");
        assert!(p.features.supports_uefi);
        assert!(p.features.supports_pci);
        assert!(p.features.supports_ide);
        assert!(p.features.supports_serial);
        assert!(!p.features.supports_legacy_bios);
        assert!(!p.features.supports_linux_boot_protocol_32);
    }

    #[test]
    fn netboot_profile_mirrors_linux_direct() {
        let p = MachineProfile::netboot_v1();
        assert_eq!(p.id, "netboot-v1");
        assert!(p.features.supports_pci);
        assert!(p.features.supports_serial);
        assert!(p.features.supports_linux_boot_protocol_32);
        assert!(!p.features.supports_uefi);
        assert!(!p.features.supports_legacy_bios);
    }

    #[test]
    fn all_catalog_profiles_have_distinct_ids() {
        let ids = [
            MachineProfile::linux_direct_v1().id,
            MachineProfile::legacy_pc_v1().id,
            MachineProfile::test_payload_v1().id,
            MachineProfile::pcitest_v1().id,
            MachineProfile::uefi_pc_v1().id,
            MachineProfile::netboot_v1().id,
        ];
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                assert_ne!(ids[i], ids[j], "duplicate profile id {}", ids[i]);
            }
        }
    }
}
