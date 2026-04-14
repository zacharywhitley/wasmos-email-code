#![allow(dead_code)]
//! Linux 32-bit boot protocol provider.
//!
//! Reference implementation of the `BootProvider` trait.  This is
//! the body of the previous top-level `linux::load_and_enter`,
//! re-shaped so it constructs a `BootHandoff` value instead of
//! mutating v86's `global_pointers` directly.  The substrate-side
//! application happens in `boot::apply::apply_handoff`.
//!
//! Boot protocol references:
//!   * Documentation/x86/boot.txt in the Linux source tree
//!   * vendor/v86/src/kernel.js (16-bit protocol via SeaBIOS+optrom)
//!
//! # Memory layout we synthesize
//!
//! | Range                | Purpose                                  |
//! |----------------------|------------------------------------------|
//! | 0x00000..0x00500     | Real-mode IVT + BDA (untouched)          |
//! | 0x00500..0x00520     | GDT (null, null, code32, data32 — 32 B)  |
//! | 0x01000..0x02000     | boot_params / zero-page (4 KiB)          |
//! | 0x02000..0x02800     | kernel command line                      |
//! | 0x09000..0x0A000     | initial kernel stack (ESP=0xA000)        |
//! | 0x100000..end        | protected-mode kernel                    |
//! | 0x02000000..         | initramfs (if present)                   |

use super::provider::BootProvider;
use super::types::{
    ArtifactType, BootArtifact, BootError, BootMetadata, BootReport, BootRequest, BootStageResult,
    BootHandoff, CapabilitySet, CpuInit, CpuStartState, DescriptorTableReg, MemorySegment,
    ProviderMetadata, SegmentReg, ValidationResult,
};

pub const PROVIDER_ID: &str = "linux-direct-v1";

const SUPPORTED_PROFILES: &[&str] = &["linux-direct-v1"];
const REQUIRED_ARTIFACT_TYPES: &[ArtifactType] = &[ArtifactType::LinuxKernel];

const REQUIRED_CAPABILITIES: CapabilitySet = CapabilitySet {
    artifact_read: true,
    storage_read: false,
    storage_write: false,
    network_read: false,
    network_write: false,
    persistent_vars: false,
};

// ---- Boot header field offsets (within bzImage and boot_params) -----------
const HDR_SETUP_SECTS: usize = 0x1F1;
const HDR_BOOT_FLAG: usize = 0x1FE;
const HDR_HEADER: usize = 0x202;
const HDR_VERSION: usize = 0x206;
const HDR_TYPE_OF_LOADER: usize = 0x210;
const HDR_LOADFLAGS: usize = 0x211;
const HDR_CODE32_START: usize = 0x214;
const HDR_RAMDISK_IMAGE: usize = 0x218;
const HDR_RAMDISK_SIZE: usize = 0x21C;
const HDR_HEAP_END_PTR: usize = 0x224;
const HDR_CMD_LINE_PTR: usize = 0x228;
const HDR_CMDLINE_SIZE: usize = 0x238;
const HDR_INIT_SIZE: usize = 0x260;
const HDR_END: usize = 0x264;

const LOADFLAGS_LOADED_HIGH: u8 = 1 << 0;
const LOADFLAGS_QUIET_FLAG: u8 = 1 << 5;
const LOADFLAGS_KEEP_SEGMENTS: u8 = 1 << 6;
const LOADFLAGS_CAN_USE_HEAPS: u8 = 1 << 7;

// ---- boot_params field offsets --------------------------------------------
const BP_E820_ENTRIES: usize = 0x1E8;
const BP_E820_TABLE: usize = 0x2D0;

// ---- Memory layout --------------------------------------------------------
const GDT_ADDR: u32 = 0x0500;
const BOOT_PARAMS_ADDR: u32 = 0x1000;
const BOOT_PARAMS_LEN: usize = 4096;
const CMDLINE_ADDR: u32 = 0x2000;
const CMDLINE_MAX: usize = 0x800;
const INITIAL_ESP: u32 = 0xA000;
const KERNEL_LOAD_ADDR: u32 = 0x100000;
const INITRD_ADDR: u32 = 0x0200_0000;

// ---- GDT selectors (matching Linux's __BOOT_CS / __BOOT_DS) --------------
const BOOT_CS: u16 = 0x10;
const BOOT_DS: u16 = 0x18;

/// Stateless reference provider.  No fields — every boot is a fresh
/// transformation from request data to handoff data.
pub struct LinuxDirectProvider;

impl LinuxDirectProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for LinuxDirectProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BootProvider for LinuxDirectProvider {
    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            provider_id: PROVIDER_ID,
            provider_version: env!("CARGO_PKG_VERSION"),
            supported_profiles: SUPPORTED_PROFILES,
            required_artifact_types: REQUIRED_ARTIFACT_TYPES,
            required_capabilities: REQUIRED_CAPABILITIES,
        }
    }

    fn validate(&self, req: &BootRequest) -> ValidationResult {
        // Profile + capability checks are handled by the manager
        // before we're called.  We only need to check the things
        // specific to this provider.
        if req.artifact("kernel").is_none() {
            return ValidationResult::fail(
                "linux-direct requires an artifact with id 'kernel'",
            );
        }
        // initrd is optional — main.rs may or may not pass one.
        if req.machine_profile.guest_memory_bytes == 0 {
            return ValidationResult::fail("machine_profile.guest_memory_bytes must be non-zero");
        }
        ValidationResult::pass()
    }

    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
        let kernel = req
            .artifact("kernel")
            .ok_or_else(|| BootError::ArtifactMissing { artifact_id: "kernel".into() })?;
        verify_artifact_type(kernel, ArtifactType::LinuxKernel)?;
        let bzimage = kernel.bytes();

        let initrd = req.artifact("initrd");
        if let Some(a) = initrd {
            verify_artifact_type(a, ArtifactType::Initrd)?;
        }
        let initrd_bytes = initrd.map(BootArtifact::bytes);

        let guest_memory_size = req.machine_profile.guest_memory_bytes as u32;
        let cmdline = req.config.cmdline.as_str();

        // ---- Validate the bzImage header ------------------------------
        let boot_flag = read_u16(bzimage, HDR_BOOT_FLAG)?;
        if boot_flag != 0xAA55 {
            return Err(BootError::ProviderPreparationFailed(format!(
                "bad bzImage boot_flag 0x{:04x}",
                boot_flag
            )));
        }
        if &bzimage[HDR_HEADER..HDR_HEADER + 4] != b"HdrS" {
            return Err(BootError::ProviderPreparationFailed(
                "bad bzImage header magic (expected 'HdrS')".into(),
            ));
        }
        let version = read_u16(bzimage, HDR_VERSION)?;
        if version < 0x0202 {
            return Err(BootError::ProviderPreparationFailed(format!(
                "bzImage boot protocol 0x{:04x} too old (need >= 0x0202)",
                version
            )));
        }

        let setup_sects_raw = bzimage[HDR_SETUP_SECTS];
        let setup_sects = if setup_sects_raw == 0 { 4 } else { setup_sects_raw } as usize;
        let prot_mode_offset = (setup_sects + 1) * 512;
        if prot_mode_offset > bzimage.len() {
            return Err(BootError::ProviderPreparationFailed(format!(
                "bzImage truncated: setup_sects={} requires {} bytes, have {}",
                setup_sects,
                prot_mode_offset,
                bzimage.len(),
            )));
        }

        let code32_start = read_u32(bzimage, HDR_CODE32_START)?;
        let init_size = read_u32(bzimage, HDR_INIT_SIZE)?;

        let load_flags = bzimage[HDR_LOADFLAGS];
        if load_flags & LOADFLAGS_LOADED_HIGH == 0 {
            return Err(BootError::ProviderPreparationFailed(
                "kernel must be loaded-high (bzImage, not zImage)".into(),
            ));
        }

        if KERNEL_LOAD_ADDR.saturating_add(init_size) >= guest_memory_size {
            return Err(BootError::ProviderPreparationFailed(format!(
                "guest RAM too small: need {} bytes, have {}",
                KERNEL_LOAD_ADDR + init_size,
                guest_memory_size,
            )));
        }

        let cmdline_size_max = read_u32(bzimage, HDR_CMDLINE_SIZE)?;
        if (cmdline.len() as u32) >= cmdline_size_max {
            return Err(BootError::ProviderPreparationFailed(format!(
                "cmdline too long: {} bytes, max {}",
                cmdline.len(),
                cmdline_size_max
            )));
        }
        if cmdline.len() >= CMDLINE_MAX {
            return Err(BootError::ProviderPreparationFailed(format!(
                "cmdline exceeds reserved region ({} bytes, max {})",
                cmdline.len(),
                CMDLINE_MAX
            )));
        }

        // ---- Build memory segments ------------------------------------
        let mut memory: Vec<MemorySegment> = Vec::new();

        // Protected-mode kernel image at 0x100000.
        let prot_mode_kernel = bzimage[prot_mode_offset..].to_vec();
        memory.push(MemorySegment {
            guest_pa: KERNEL_LOAD_ADDR as u64,
            data: prot_mode_kernel,
            artifact_id: Some("kernel".into()),
            writable: true,
            executable: true,
            tag: Some("protected-mode kernel".into()),
        });

        // Optional initramfs at 0x02000000.
        if let Some(initrd) = initrd_bytes {
            if INITRD_ADDR as u64 + initrd.len() as u64 > guest_memory_size as u64 {
                return Err(BootError::ProviderPreparationFailed(format!(
                    "initramfs ({} bytes) past end of {}-byte guest RAM",
                    initrd.len(),
                    guest_memory_size,
                )));
            }
            memory.push(MemorySegment {
                guest_pa: INITRD_ADDR as u64,
                data: initrd.to_vec(),
                artifact_id: Some("initrd".into()),
                writable: true,
                executable: false,
                tag: Some("initramfs".into()),
            });
        }

        // boot_params zero-page at 0x1000.
        let boot_params = build_boot_params(
            bzimage,
            load_flags,
            cmdline.len(),
            initrd_bytes.map(|b| (INITRD_ADDR, b.len() as u32)),
            guest_memory_size,
        );
        memory.push(MemorySegment {
            guest_pa: BOOT_PARAMS_ADDR as u64,
            data: boot_params,
            artifact_id: None,
            writable: true,
            executable: false,
            tag: Some("boot_params zero-page".into()),
        });

        // Kernel command line at 0x2000 (NUL-terminated).
        let mut cmdline_buf = Vec::with_capacity(cmdline.len() + 1);
        cmdline_buf.extend_from_slice(cmdline.as_bytes());
        cmdline_buf.push(0);
        memory.push(MemorySegment {
            guest_pa: CMDLINE_ADDR as u64,
            data: cmdline_buf,
            artifact_id: None,
            writable: true,
            executable: false,
            tag: Some("cmdline".into()),
        });

        // GDT at 0x500: 4 entries × 8 bytes each.
        let gdt = build_gdt();
        memory.push(MemorySegment {
            guest_pa: GDT_ADDR as u64,
            data: gdt,
            artifact_id: None,
            writable: false,
            executable: false,
            tag: Some("GDT (null, null, code32, data32)".into()),
        });

        // ---- CPU init ------------------------------------------------
        let cpu = build_cpu_init(code32_start);

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.machine_profile.id.to_string(),
            entry_point_description: format!(
                "linux-direct: code32_start=0x{:08x} esi=boot_params(0x{:08x}) esp=0x{:08x}",
                code32_start, BOOT_PARAMS_ADDR, INITIAL_ESP,
            ),
            notes: vec![
                format!("bzImage version 0x{:04x}", version),
                format!("setup_sects={}", setup_sects),
                format!(
                    "prot_mode_len={} bytes loaded at 0x{:08x}",
                    bzimage.len() - prot_mode_offset,
                    KERNEL_LOAD_ADDR,
                ),
                format!("init_size=0x{:x}", init_size),
            ],
        };

        Ok(BootStageResult::Final(BootHandoff {
            cpu: CpuStartState::Explicit(cpu),
            memory,
            metadata,
            next_stage: None,
        }))
    }

    fn report(&self) -> BootReport {
        BootReport {
            provider_id: PROVIDER_ID.into(),
            warnings: vec![],
            notes: vec![],
        }
    }

    /// §19.3: record the artifacts this provider consumed and the
    /// resulting CPU-init state as measured events.  v1 doesn't
    /// hash anything; the resolver may have attached `content_hash`
    /// to the artifact already, in which case we pass it through.
    fn measured_boot_events(&self, req: &BootRequest) -> Vec<super::types::MeasuredBootEvent> {
        use super::types::{MeasuredBootEvent, MeasuredEventKind};
        let mut events = Vec::new();
        for artifact in &req.artifacts {
            events.push(MeasuredBootEvent {
                label: artifact.artifact_id.clone(),
                kind: MeasuredEventKind::Artifact,
                digest: artifact.content_hash.clone(),
                size: Some(artifact.bytes().len() as u64),
                note: artifact
                    .format_hint
                    .as_ref()
                    .map(|h| format!("format={h}")),
            });
        }
        events.push(MeasuredBootEvent {
            label: "linux-direct-cpu-init".into(),
            kind: MeasuredEventKind::CpuInit,
            digest: None,
            size: None,
            note: Some("32-bit protected mode, linux boot protocol".into()),
        });
        events
    }
}

// ---- helpers (pure functions on byte buffers) -----------------------------

fn verify_artifact_type(a: &BootArtifact, want: ArtifactType) -> Result<(), BootError> {
    if a.artifact_type != want {
        return Err(BootError::ArtifactTypeMismatch {
            artifact_id: a.artifact_id.clone(),
            expected: want,
            actual: a.artifact_type,
        });
    }
    Ok(())
}

fn read_u16(buf: &[u8], offset: usize) -> Result<u16, BootError> {
    if offset + 2 > buf.len() {
        return Err(BootError::ProviderPreparationFailed(format!(
            "out-of-bounds u16 read at offset 0x{:x}",
            offset
        )));
    }
    Ok(u16::from_le_bytes([buf[offset], buf[offset + 1]]))
}

fn read_u32(buf: &[u8], offset: usize) -> Result<u32, BootError> {
    if offset + 4 > buf.len() {
        return Err(BootError::ProviderPreparationFailed(format!(
            "out-of-bounds u32 read at offset 0x{:x}",
            offset
        )));
    }
    Ok(u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]))
}

/// Construct the 4 KiB boot_params zero-page that goes at 0x1000.
/// Mirrors what the previous `linux::load_and_enter` wrote into guest
/// RAM, but as an owned byte buffer rather than scattered pointer
/// writes.
fn build_boot_params(
    bzimage: &[u8],
    bzimage_loadflags: u8,
    cmdline_len: usize,
    initrd: Option<(u32, u32)>,
    guest_memory_size: u32,
) -> Vec<u8> {
    let mut bp = vec![0u8; BOOT_PARAMS_LEN];

    // Copy the setup_header slice (0x1F1..0x264) from the bzImage into
    // boot_params at the same offset — the layouts match.
    let header = &bzimage[HDR_SETUP_SECTS..HDR_END];
    bp[HDR_SETUP_SECTS..HDR_END].copy_from_slice(header);

    // Fields only the bootloader (us) gets to set.
    bp[HDR_TYPE_OF_LOADER] = 0xFF;

    let mut new_loadflags = bzimage_loadflags;
    new_loadflags &= !LOADFLAGS_QUIET_FLAG;
    new_loadflags |= LOADFLAGS_KEEP_SEGMENTS;
    new_loadflags |= LOADFLAGS_CAN_USE_HEAPS;
    bp[HDR_LOADFLAGS] = new_loadflags;

    // Heap end isn't used by the 32-bit protocol, but some kernels
    // sanity check it — give it an in-range value.
    write_u16_le(&mut bp, HDR_HEAP_END_PTR, 0xE000);

    // Ramdisk fields.
    let (ramdisk_addr, ramdisk_size) = initrd.unwrap_or((0, 0));
    write_u32_le(&mut bp, HDR_RAMDISK_IMAGE, ramdisk_addr);
    write_u32_le(&mut bp, HDR_RAMDISK_SIZE, ramdisk_size);

    // cmd_line_ptr — points at the cmdline segment we placed at
    // CMDLINE_ADDR.  cmdline_len is recorded by the kernel.
    let _ = cmdline_len;
    write_u32_le(&mut bp, HDR_CMD_LINE_PTR, CMDLINE_ADDR);

    // ---- E820 memory map ------------------------------------------------
    // 3 entries: usable low RAM, reserved VGA/BIOS, usable extended RAM.
    bp[BP_E820_ENTRIES] = 3;
    let e820 = BP_E820_TABLE;
    write_e820(&mut bp, e820, 0, 0xA0000, 1); // 0..640K usable
    write_e820(&mut bp, e820 + 20, 0xA0000, 0x60000, 2); // VGA + BIOS reserved
    write_e820(
        &mut bp,
        e820 + 40,
        0x100000,
        guest_memory_size as u64 - 0x100000,
        1,
    );

    bp
}

fn write_u16_le(buf: &mut [u8], at: usize, value: u16) {
    let bytes = value.to_le_bytes();
    buf[at..at + 2].copy_from_slice(&bytes);
}

fn write_u32_le(buf: &mut [u8], at: usize, value: u32) {
    let bytes = value.to_le_bytes();
    buf[at..at + 4].copy_from_slice(&bytes);
}

fn write_e820(buf: &mut [u8], at: usize, base: u64, size: u64, kind: u32) {
    buf[at..at + 8].copy_from_slice(&base.to_le_bytes());
    buf[at + 8..at + 16].copy_from_slice(&size.to_le_bytes());
    buf[at + 16..at + 20].copy_from_slice(&kind.to_le_bytes());
}

/// 32-byte GDT: null, null placeholder, flat code32, flat data32.
fn build_gdt() -> Vec<u8> {
    let mut gdt = vec![0u8; 32];
    // Entry 0: null (already zero).
    // Entry 1: null placeholder (also zero).
    // Entry 2 (selector 0x10): flat code32, base=0, limit=0xFFFFFFFF, 4K G.
    gdt[16..24].copy_from_slice(&0x00CF_9B00_0000_FFFFu64.to_le_bytes());
    // Entry 3 (selector 0x18): flat data32.
    gdt[24..32].copy_from_slice(&0x00CF_9300_0000_FFFFu64.to_le_bytes());
    gdt
}

// ---- tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::types::{
        ArtifactSource, BootArtifact, BootConfig, BootRequest, CapabilitySet, DeterminismMode,
        FallbackPolicy, MachineProfile, TrustState,
    };

    fn fake_kernel_bytes() -> Vec<u8> {
        // Smallest plausible bzImage that passes header validation
        // (boot_flag = 0xAA55, "HdrS" magic, version >= 0x0202,
        // loadflags has LOADED_HIGH).
        let mut buf = vec![0u8; 0x300 + 512];
        buf[HDR_SETUP_SECTS] = 0; // → defaults to 4 setup sectors
        buf[HDR_BOOT_FLAG] = 0x55;
        buf[HDR_BOOT_FLAG + 1] = 0xAA;
        buf[HDR_HEADER..HDR_HEADER + 4].copy_from_slice(b"HdrS");
        buf[HDR_VERSION] = 0x0F;
        buf[HDR_VERSION + 1] = 0x02;
        buf[HDR_LOADFLAGS] = LOADFLAGS_LOADED_HIGH;
        // code32_start = 0x100000
        buf[HDR_CODE32_START..HDR_CODE32_START + 4].copy_from_slice(&0x100000u32.to_le_bytes());
        // init_size = 0x10000
        buf[HDR_INIT_SIZE..HDR_INIT_SIZE + 4].copy_from_slice(&0x10000u32.to_le_bytes());
        // cmdline_size = 0x100
        buf[HDR_CMDLINE_SIZE..HDR_CMDLINE_SIZE + 4].copy_from_slice(&0x100u32.to_le_bytes());
        // setup_sects=0 means 4, so prot_mode_offset = 5*512 = 0x A00.
        // We pad the buffer past that so prot_mode_len > 0.
        buf.resize(0x1000, 0xCC);
        buf
    }

    fn make_request(artifacts: Vec<BootArtifact>, cmdline: &str) -> BootRequest {
        BootRequest {
            machine_profile: MachineProfile::linux_direct_v1(),
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig {
                cmdline: cmdline.into(),
            },
            capabilities: CapabilitySet {
                artifact_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
            devices: Vec::new(),
        }
    }

    fn kernel_artifact() -> BootArtifact {
        BootArtifact {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSource::Bytes(fake_kernel_bytes()),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    #[test]
    fn metadata_advertises_linux_direct_profile() {
        let p = LinuxDirectProvider::new();
        let m = p.metadata();
        assert_eq!(m.provider_id, "linux-direct-v1");
        assert!(m.supported_profiles.contains(&"linux-direct-v1"));
        assert!(m.required_artifact_types.contains(&ArtifactType::LinuxKernel));
        assert!(m.required_capabilities.artifact_read);
    }

    #[test]
    fn validate_passes_with_kernel_only() {
        let p = LinuxDirectProvider::new();
        let req = make_request(vec![kernel_artifact()], "console=ttyS0");
        let v = p.validate(&req);
        assert!(v.ok, "expected validation to pass, got {:?}", v.messages);
    }

    #[test]
    fn validate_rejects_missing_kernel_artifact() {
        let p = LinuxDirectProvider::new();
        let req = make_request(vec![], "console=ttyS0");
        let v = p.validate(&req);
        assert!(!v.ok);
        assert!(v.messages[0].message.contains("kernel"));
    }

    #[test]
    fn validate_rejects_zero_guest_memory() {
        let p = LinuxDirectProvider::new();
        let mut req = make_request(vec![kernel_artifact()], "");
        req.machine_profile.guest_memory_bytes = 0;
        let v = p.validate(&req);
        assert!(!v.ok);
        assert!(v.messages[0].message.contains("guest_memory_bytes"));
    }

    #[test]
    fn prepare_initrd_is_optional() {
        let p = LinuxDirectProvider::new();
        // No initrd artifact in the request — should still prepare cleanly.
        let req = make_request(vec![kernel_artifact()], "");
        let result = p.prepare(&req);
        assert!(result.is_ok(), "prepare without initrd should succeed: {:?}", result.err());
    }

    #[test]
    fn prepare_returns_five_segments_with_initrd() {
        let p = LinuxDirectProvider::new();
        let initrd = BootArtifact {
            artifact_id: "initrd".into(),
            artifact_type: ArtifactType::Initrd,
            source: ArtifactSource::Bytes(vec![0u8; 256]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        };
        let req = make_request(vec![kernel_artifact(), initrd], "");
        let stage = p.prepare(&req).expect("prepare");
        match stage {
            BootStageResult::Final(handoff) => {
                // kernel + initramfs + boot_params + cmdline + GDT
                assert_eq!(handoff.memory.len(), 5);
                assert!(matches!(handoff.cpu, CpuStartState::Explicit(_)));
                assert!(handoff.next_stage.is_none());
            }
            BootStageResult::Chain(_) => panic!("linux-direct should never return Chain"),
        }
    }

    #[test]
    fn prepare_rejects_oversized_cmdline() {
        let p = LinuxDirectProvider::new();
        let big = "x".repeat(0x900); // > CMDLINE_MAX (0x800)
        let req = make_request(vec![kernel_artifact()], &big);
        let result = p.prepare(&req);
        assert!(matches!(result, Err(BootError::ProviderPreparationFailed(_))));
    }

    #[test]
    fn measured_boot_events_cover_artifacts_and_cpu_init() {
        use super::super::types::MeasuredEventKind;
        let p = LinuxDirectProvider::new();
        let req = make_request(vec![kernel_artifact()], "");
        let events = p.measured_boot_events(&req);
        // One event per artifact + one CpuInit record.
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, MeasuredEventKind::Artifact);
        assert_eq!(events[0].label, "kernel");
        assert!(events[0].size.unwrap() > 0);
        assert_eq!(events[1].kind, MeasuredEventKind::CpuInit);
        assert_eq!(events[1].label, "linux-direct-cpu-init");
    }
}

/// CPU init for entering Linux's 32-bit boot protocol.
fn build_cpu_init(code32_start: u32) -> CpuInit {
    let flat_code = SegmentReg {
        selector: BOOT_CS,
        base: 0,
        limit: 0xFFFF_FFFF,
        access: 0x9B,
        is_null: false,
    };
    let flat_data = SegmentReg {
        selector: BOOT_DS,
        base: 0,
        limit: 0xFFFF_FFFF,
        access: 0x93,
        is_null: false,
    };

    CpuInit {
        // GP regs: per the 32-bit boot protocol.
        eax: 0,
        ebx: 0,
        ecx: 0,
        edx: 0,
        esi: BOOT_PARAMS_ADDR, // ESI = physical address of boot_params
        edi: 0,
        ebp: 0,
        esp: INITIAL_ESP,

        eip: code32_start,
        eflags: 0x0000_0002, // reserved bit set, IF/DF clear

        // CR0: PE (protected) + ET (always).  No paging.
        cr0: 0x0000_0011,
        cr2: 0,
        cr3: 0,
        cr4: 0,

        cs: flat_code,
        ds: flat_data,
        es: flat_data,
        ss: flat_data,
        fs: flat_data,
        gs: flat_data,

        gdtr: DescriptorTableReg {
            base: GDT_ADDR,
            limit: 4 * 8 - 1,
        },
        idtr: DescriptorTableReg {
            base: 0,
            limit: 0,
        },

        protected_mode: true,
        is_32: true,
        stack_size_32: true,
        cpl: 0,
    }
}
