//! K1 — Kernel generation infrastructure.
//!
//! Synthesizes minimal, reproducible guest kernels from declared
//! machine capabilities and boot policy. Kernel generation is
//! derived from WebMachine doctrine, not from generic distro defaults.
//!
//! Pipeline:
//!   KernelProfile → capability resolution → config synthesis
//!     → fragment output → build orchestration → artifact metadata
//!
//! Doctrine:
//!   - Kernel config is generated from machine capabilities, not hand-edited
//!   - Built-ins by default, modules only if specifically required
//!   - Every generated config is reproducible and diffable
//!   - Artifact metadata describes what was built and why
//!   - Compatibility checking verifies kernel fits machine shape

use std::collections::BTreeMap;
use crate::attachment::ResourceClass;

// ----------------------------------------------------------------
// Boot mode
// ----------------------------------------------------------------

/// How the kernel boots into the root filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BootMode {
    /// Direct root mount — no initramfs.
    DirectRoot,
    /// Initramfs-assisted boot.
    InitramfsAssisted,
}

impl BootMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::DirectRoot => "direct-root",
            Self::InitramfsAssisted => "initramfs-assisted",
        }
    }
}

// ----------------------------------------------------------------
// Debug / optimization intent
// ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DebugLevel {
    /// No debug support. Smallest kernel.
    None,
    /// Basic printk and early_printk.
    Minimal,
    /// Full debug kernel with symbols and assertions.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OptimizationIntent {
    /// Smallest possible kernel.
    Size,
    /// Balance of size and observability.
    Balanced,
    /// Maximum observability (debug, profiling, tracing).
    Observability,
}

// ----------------------------------------------------------------
// Kernel profile
// ----------------------------------------------------------------

/// Typed declaration of what kind of kernel to build.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KernelProfile {
    /// Profile name (e.g., "minimal-direct-root").
    pub name: String,
    /// Target architecture.
    pub arch: String,
    /// Boot mode.
    pub boot_mode: BootMode,
    /// Required device surfaces (derived from machine resource classes).
    pub device_surface: DeviceSurface,
    /// Filesystem support needed.
    pub filesystem_support: FilesystemSupport,
    /// Whether networking is needed.
    pub networking: bool,
    /// Whether loadable modules are allowed.
    pub modules: bool,
    /// Debug level.
    pub debug: DebugLevel,
    /// Optimization intent.
    pub optimization: OptimizationIntent,
    /// Additional config overrides (raw CONFIG_* = value).
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

/// Required device surfaces for the kernel.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DeviceSurface {
    /// Serial console (8250 UART).
    pub serial_console: bool,
    /// Block storage (ATA/PATA).
    pub block_ata: bool,
    /// PCI bus (needed for virtio, NE2K, etc.).
    pub pci: bool,
    /// Network attachment model.
    #[serde(default)]
    pub network: NetworkSurface,
    /// Virtio-fs (FUSE over virtio — paravirt filesystem).
    pub virtio_fs: bool,
    /// Framebuffer/VGA.
    pub framebuffer: bool,
}

/// Network device surface — how the kernel accesses the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkSurface {
    /// No kernel NIC — guest has no network device.
    #[default]
    None,
    /// Legacy: NE2000 PCI NIC emulation (full Ethernet, ne2k-pci driver).
    Ne2kPci,
    /// Paravirt: virtio-net device (kernel needs virtio-net driver).
    VirtioNet,
    /// Direct: TUN/TAP packet-net attachment (future kernel driver).
    PacketNet,
    /// No kernel NIC — apps use WASI sockets directly (no guest networking).
    WasiOnly,
}

impl NetworkSurface {
    /// Whether this surface requires kernel networking support.
    pub fn needs_kernel_net(&self) -> bool {
        matches!(self, Self::Ne2kPci | Self::VirtioNet | Self::PacketNet)
    }

    /// Whether this surface requires PCI.
    pub fn needs_pci(&self) -> bool {
        matches!(self, Self::Ne2kPci | Self::VirtioNet)
    }
}

/// Required filesystem support.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct FilesystemSupport {
    pub ext4: bool,
    pub fat: bool,
    pub tmpfs: bool,
    pub proc: bool,
    pub sysfs: bool,
    pub devtmpfs: bool,
}

impl KernelProfile {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("kernel-profile: {} ({})", self.name, self.arch));
        lines.push(format!("  boot:    {}", self.boot_mode.name()));
        lines.push(format!("  debug:   {:?}", self.debug));
        lines.push(format!("  opt:     {:?}", self.optimization));
        lines.push(format!("  modules: {}", self.modules));
        lines.push(format!("  net:     {}", self.networking));
        lines.push(format!(
            "  devices: serial={} ata={} pci={} net={:?} virtiofs={} fb={}",
            self.device_surface.serial_console,
            self.device_surface.block_ata,
            self.device_surface.pci,
            self.device_surface.network,
            self.device_surface.virtio_fs,
            self.device_surface.framebuffer,
        ));
        lines.push(format!(
            "  fs:      ext4={} fat={} tmpfs={} proc={} sysfs={} devtmpfs={}",
            self.filesystem_support.ext4,
            self.filesystem_support.fat,
            self.filesystem_support.tmpfs,
            self.filesystem_support.proc,
            self.filesystem_support.sysfs,
            self.filesystem_support.devtmpfs,
        ));
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// Named profiles
// ----------------------------------------------------------------

/// Minimal direct-root profile — smallest clean boot substrate.
pub fn minimal_direct_root() -> KernelProfile {
    KernelProfile {
        name: "minimal-direct-root".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted, // initramfs for v86 current path
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: false,
            pci: false,
            network: NetworkSurface::None,
            virtio_fs: false,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: false,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: false,
        modules: false,
        debug: DebugLevel::None,
        optimization: OptimizationIntent::Size,
        overrides: BTreeMap::new(),
    }
}

/// Debug direct-root profile — more observability for bring-up.
pub fn debug_direct_root() -> KernelProfile {
    KernelProfile {
        name: "debug-direct-root".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: false,
            pci: false,
            network: NetworkSurface::None,
            virtio_fs: false,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: false,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: false,
        modules: false,
        debug: DebugLevel::Full,
        optimization: OptimizationIntent::Observability,
        overrides: BTreeMap::new(),
    }
}

/// Storage profile — block devices + ext4.
pub fn storage_profile() -> KernelProfile {
    KernelProfile {
        name: "storage".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: true,
            pci: true,
            network: NetworkSurface::None,
            virtio_fs: false,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: true,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: false,
        modules: false,
        debug: DebugLevel::None,
        optimization: OptimizationIntent::Size,
        overrides: BTreeMap::new(),
    }
}

/// Network profile — block + NE2K + networking.
pub fn network_profile() -> KernelProfile {
    KernelProfile {
        name: "network".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: true,
            pci: true,
            network: NetworkSurface::Ne2kPci,
            virtio_fs: false,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: true,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: true,
        modules: false,
        debug: DebugLevel::None,
        optimization: OptimizationIntent::Size,
        overrides: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Capability-to-config resolution
// ----------------------------------------------------------------

/// Resolve a kernel profile into required config symbols.
///
/// This is where WebMachine capabilities map to kernel requirements.
pub fn resolve_config_requirements(profile: &KernelProfile) -> BTreeMap<String, String> {
    let mut config = BTreeMap::new();

    // Architecture
    config.insert("CONFIG_X86".into(), "y".into());
    config.insert("CONFIG_X86_32".into(), "y".into());
    config.insert("CONFIG_MMU".into(), "y".into());
    config.insert("CONFIG_BINFMT_ELF".into(), "y".into());
    config.insert("CONFIG_BINFMT_SCRIPT".into(), "y".into());
    config.insert("CONFIG_EXPERT".into(), "y".into());
    // Note: CONFIG_EMBEDDED depends on EXPERT and may not be selectable
    // independently in allnoconfig mode. It only controls kconfig
    // option visibility, not kernel build output.
    config.insert("CONFIG_KERNEL_GZIP".into(), "y".into());

    // Single CPU (snapshot-safe)
    set_unset(&mut config, "CONFIG_SMP");
    set_unset(&mut config, "CONFIG_NUMA");
    set_unset(&mut config, "CONFIG_HOTPLUG_CPU");

    // Boring scheduling/timing
    config.insert("CONFIG_PREEMPT_NONE".into(), "y".into());
    config.insert("CONFIG_HZ_100".into(), "y".into());
    config.insert("CONFIG_HZ_PERIODIC".into(), "y".into());

    // Boot mode
    match profile.boot_mode {
        BootMode::InitramfsAssisted => {
            config.insert("CONFIG_BLK_DEV_INITRD".into(), "y".into());
            config.insert("CONFIG_RD_GZIP".into(), "y".into());
            config.insert("CONFIG_INITRAMFS_SOURCE".into(), "\"\"".into());
        }
        BootMode::DirectRoot => {
            set_unset(&mut config, "CONFIG_BLK_DEV_INITRD");
        }
    }

    // Modules
    if profile.modules {
        config.insert("CONFIG_MODULES".into(), "y".into());
    } else {
        set_unset(&mut config, "CONFIG_MODULES");
    }

    // Networking
    if profile.networking {
        config.insert("CONFIG_NET".into(), "y".into());
        config.insert("CONFIG_INET".into(), "y".into());
        config.insert("CONFIG_PACKET".into(), "y".into());
        config.insert("CONFIG_UNIX".into(), "y".into());
        // TCP/IP
        config.insert("CONFIG_IP_PNP".into(), "y".into());
    } else {
        set_unset(&mut config, "CONFIG_NET");
    }

    // Console
    if profile.device_surface.serial_console {
        config.insert("CONFIG_TTY".into(), "y".into());
        config.insert("CONFIG_UNIX98_PTYS".into(), "y".into());
        config.insert("CONFIG_SERIAL_8250".into(), "y".into());
        config.insert("CONFIG_SERIAL_8250_CONSOLE".into(), "y".into());
        config.insert("CONFIG_PRINTK".into(), "y".into());
        config.insert("CONFIG_EARLY_PRINTK".into(), "y".into());
    }

    // Block storage
    config.insert("CONFIG_BLOCK".into(), "y".into());
    config.insert("CONFIG_BLK_DEV".into(), "y".into());
    if profile.device_surface.block_ata {
        config.insert("CONFIG_ATA".into(), "y".into());
        config.insert("CONFIG_ATA_VERBOSE_ERROR".into(), "y".into());
        config.insert("CONFIG_ATA_SFF".into(), "y".into());
        config.insert("CONFIG_PATA_LEGACY".into(), "y".into());
        config.insert("CONFIG_SCSI".into(), "y".into());
        config.insert("CONFIG_BLK_DEV_SD".into(), "y".into());
        set_unset(&mut config, "CONFIG_SCSI_SCAN_ASYNC");
        config.insert("CONFIG_PARTITION_ADVANCED".into(), "y".into());
        config.insert("CONFIG_MSDOS_PARTITION".into(), "y".into());
    }

    // PCI
    if profile.device_surface.pci {
        config.insert("CONFIG_PCI".into(), "y".into());
    } else {
        set_unset(&mut config, "CONFIG_PCI");
    }

    // Virtio-fs (FUSE over virtio — paravirt filesystem)
    if profile.device_surface.virtio_fs {
        config.insert("CONFIG_PCI".into(), "y".into());
        config.insert("CONFIG_VIRTIO".into(), "y".into());
        config.insert("CONFIG_VIRTIO_PCI".into(), "y".into());
        config.insert("CONFIG_VIRTIO_MENU".into(), "y".into());
        config.insert("CONFIG_FUSE_FS".into(), "y".into());
        config.insert("CONFIG_VIRTIO_FS".into(), "y".into());
    }

    // Network device surface
    match profile.device_surface.network {
        NetworkSurface::Ne2kPci => {
            // NE2K PCI NIC
            // Dependency chain: NETDEVICES → ETHERNET → NET_VENDOR_NATSEMI
            //   → NET_VENDOR_8390 → NE2K_PCI (+ depends on PCI)
            config.insert("CONFIG_PCI".into(), "y".into());
            config.insert("CONFIG_NET".into(), "y".into());
            config.insert("CONFIG_NETDEVICES".into(), "y".into());
            config.insert("CONFIG_ETHERNET".into(), "y".into());
            config.insert("CONFIG_NET_VENDOR_NATSEMI".into(), "y".into());
            config.insert("CONFIG_NET_VENDOR_8390".into(), "y".into());
            config.insert("CONFIG_NE2K_PCI".into(), "y".into());
        }
        NetworkSurface::VirtioNet => {
            // Virtio-net paravirt NIC
            config.insert("CONFIG_PCI".into(), "y".into());
            config.insert("CONFIG_NET".into(), "y".into());
            config.insert("CONFIG_NETDEVICES".into(), "y".into());
            config.insert("CONFIG_VIRTIO".into(), "y".into());
            config.insert("CONFIG_VIRTIO_PCI".into(), "y".into());
            config.insert("CONFIG_VIRTIO_NET".into(), "y".into());
        }
        NetworkSurface::PacketNet | NetworkSurface::WasiOnly | NetworkSurface::None => {
            // No kernel NIC driver needed
        }
    }

    // Framebuffer
    if profile.device_surface.framebuffer {
        config.insert("CONFIG_FB".into(), "y".into());
        config.insert("CONFIG_VT".into(), "y".into());
        config.insert("CONFIG_VT_CONSOLE".into(), "y".into());
    } else {
        set_unset(&mut config, "CONFIG_FB");
    }

    // Filesystems
    if profile.filesystem_support.ext4 {
        config.insert("CONFIG_EXT4_FS".into(), "y".into());
        config.insert("CONFIG_JBD2".into(), "y".into());
    }
    if profile.filesystem_support.fat {
        config.insert("CONFIG_FAT_FS".into(), "y".into());
        config.insert("CONFIG_VFAT_FS".into(), "y".into());
        config.insert("CONFIG_NLS".into(), "y".into());
        config.insert("CONFIG_NLS_CODEPAGE_437".into(), "y".into());
        config.insert("CONFIG_NLS_ISO8859_1".into(), "y".into());
    }
    if profile.filesystem_support.tmpfs {
        config.insert("CONFIG_TMPFS".into(), "y".into());
        config.insert("CONFIG_SHMEM".into(), "y".into());
    }
    if profile.filesystem_support.proc {
        config.insert("CONFIG_PROC_FS".into(), "y".into());
    }
    if profile.filesystem_support.sysfs {
        config.insert("CONFIG_SYSFS".into(), "y".into());
    }
    if profile.filesystem_support.devtmpfs {
        config.insert("CONFIG_DEVTMPFS".into(), "y".into());
        config.insert("CONFIG_DEVTMPFS_MOUNT".into(), "y".into());
    }

    // Debug
    match profile.debug {
        DebugLevel::None => {
            set_unset(&mut config, "CONFIG_DEBUG_KERNEL");
            set_unset(&mut config, "CONFIG_MAGIC_SYSRQ");
        }
        DebugLevel::Minimal => {
            // printk and early_printk already set above
        }
        DebugLevel::Full => {
            config.insert("CONFIG_DEBUG_KERNEL".into(), "y".into());
            config.insert("CONFIG_DEBUG_INFO".into(), "y".into());
            config.insert("CONFIG_MAGIC_SYSRQ".into(), "y".into());
            config.insert("CONFIG_STACKTRACE".into(), "y".into());
            config.insert("CONFIG_KALLSYMS".into(), "y".into());
        }
    }

    // No virtualization (we ARE the hypervisor)
    set_unset(&mut config, "CONFIG_HYPERVISOR_GUEST");
    set_unset(&mut config, "CONFIG_PARAVIRT");

    // Host-tool-dependent features that may fail on macOS
    set_unset(&mut config, "CONFIG_BUILDTIME_TABLE_SORT");
    // RANDSTRUCT requires plugin support or clang >= 15
    set_unset(&mut config, "CONFIG_RANDSTRUCT_FULL");

    config.insert("CONFIG_BUG".into(), "y".into());

    // Apply profile overrides last
    for (key, value) in &profile.overrides {
        config.insert(key.clone(), value.clone());
    }

    config
}

fn set_unset(config: &mut BTreeMap<String, String>, symbol: &str) {
    config.insert(symbol.into(), "n".into());
}

// ----------------------------------------------------------------
// Config synthesis
// ----------------------------------------------------------------

/// Synthesize a kernel .config fragment from resolved requirements.
///
/// Output format: KCONFIG_ALLCONFIG fragment suitable for
/// `make allnoconfig KCONFIG_ALLCONFIG=fragment`.
pub fn synthesize_fragment(
    profile: &KernelProfile,
    requirements: &BTreeMap<String, String>,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "# Generated by WebMachine kernel-gen for profile: {}",
        profile.name,
    ));
    lines.push(format!("# arch={} boot={} debug={:?} opt={:?}",
        profile.arch, profile.boot_mode.name(),
        profile.debug, profile.optimization,
    ));
    lines.push(String::new());

    for (key, value) in requirements {
        if value == "n" {
            lines.push(format!("# {} is not set", key));
        } else {
            lines.push(format!("{}={}", key, value));
        }
    }

    lines.join("\n")
}

// ----------------------------------------------------------------
// Artifact metadata
// ----------------------------------------------------------------

/// Structured metadata for a built kernel artifact.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KernelArtifact {
    /// Profile name that generated this kernel.
    pub profile_name: String,
    /// Kernel version.
    pub kernel_version: String,
    /// Source identity (commit hash or tarball SHA).
    pub source_identity: String,
    /// Config fragment hash (BLAKE3 of generated fragment).
    pub config_hash: String,
    /// Boot mode.
    pub boot_mode: BootMode,
    /// Required resource classes this kernel supports.
    pub supported_resources: Vec<String>,
    /// Device surface.
    pub device_summary: String,
    /// Whether networking is enabled.
    pub networking: bool,
    /// Whether modules are enabled.
    pub modules: bool,
    /// Artifact file path.
    pub artifact_path: String,
    /// Artifact size in bytes.
    pub artifact_size: u64,
}

impl KernelArtifact {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("kernel-artifact: {} ({})", self.profile_name, self.kernel_version));
        lines.push(format!("  source:    {}", self.source_identity));
        lines.push(format!("  config:    {}", &self.config_hash[..16.min(self.config_hash.len())]));
        lines.push(format!("  boot:      {}", self.boot_mode.name()));
        lines.push(format!("  devices:   {}", self.device_summary));
        lines.push(format!("  net:       {}", self.networking));
        lines.push(format!("  modules:   {}", self.modules));
        lines.push(format!("  resources: [{}]", self.supported_resources.join(", ")));
        if !self.artifact_path.is_empty() {
            lines.push(format!("  path:      {} ({} bytes)", self.artifact_path, self.artifact_size));
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Build artifact metadata from a profile and generated config.
pub fn build_artifact_metadata(
    profile: &KernelProfile,
    kernel_version: &str,
    source_identity: &str,
    config_fragment: &str,
) -> KernelArtifact {
    let config_hash = blake3::hash(config_fragment.as_bytes()).to_hex().to_string();

    let mut supported = Vec::new();
    if profile.device_surface.block_ata { supported.push("block-storage".into()); }
    if profile.networking { supported.push("network".into()); }
    supported.push("filesystem".into()); // always via initramfs/tmpfs
    // projection and compute are control-plane, not kernel
    // IPC is control-plane, not kernel

    let device_summary = format!(
        "serial={} ata={} pci={} net={:?} virtiofs={} fb={}",
        profile.device_surface.serial_console,
        profile.device_surface.block_ata,
        profile.device_surface.pci,
        profile.device_surface.network,
        profile.device_surface.virtio_fs,
        profile.device_surface.framebuffer,
    );

    KernelArtifact {
        profile_name: profile.name.clone(),
        kernel_version: kernel_version.into(),
        source_identity: source_identity.into(),
        config_hash,
        boot_mode: profile.boot_mode,
        supported_resources: supported,
        device_summary,
        networking: profile.networking,
        modules: profile.modules,
        artifact_path: String::new(),
        artifact_size: 0,
    }
}

// ----------------------------------------------------------------
// Compatibility checking
// ----------------------------------------------------------------

/// Compatibility check result.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub missing: Vec<String>,
    pub extra: Vec<String>,
    pub warnings: Vec<String>,
}

impl CompatibilityReport {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("compatible: {}", self.compatible));
        if !self.missing.is_empty() {
            lines.push(format!("  missing: [{}]", self.missing.join(", ")));
        }
        if !self.extra.is_empty() {
            lines.push(format!("  extra: [{}]", self.extra.join(", ")));
        }
        for w in &self.warnings {
            lines.push(format!("  warning: {}", w));
        }
        lines.join("\n")
    }
}

/// Check if a kernel artifact is compatible with a set of required resource classes.
pub fn check_compatibility(
    artifact: &KernelArtifact,
    required_resources: &[ResourceClass],
) -> CompatibilityReport {
    let mut missing = Vec::new();
    let mut warnings = Vec::new();

    for resource in required_resources {
        let needed = resource.name();
        match resource {
            ResourceClass::BlockStorage => {
                if !artifact.supported_resources.contains(&"block-storage".to_string()) {
                    missing.push(format!("{}: kernel has no ATA/block support", needed));
                }
            }
            ResourceClass::Network => {
                if !artifact.networking {
                    missing.push(format!("{}: kernel has no networking", needed));
                }
            }
            ResourceClass::Filesystem => {
                // Always supported via tmpfs/initramfs
            }
            ResourceClass::Projection | ResourceClass::Compute | ResourceClass::Ipc | ResourceClass::Webauthn => {
                // Control-plane resources — no kernel requirement
                // But networking may be needed for projection
                if *resource == ResourceClass::Projection && !artifact.networking {
                    warnings.push("projection requires networking for TCP gateway".into());
                }
            }
        }
    }

    let extra: Vec<String> = if artifact.networking
        && !required_resources.contains(&ResourceClass::Network)
        && !required_resources.contains(&ResourceClass::Projection)
    {
        vec!["networking enabled but not required".into()]
    } else {
        Vec::new()
    };

    CompatibilityReport {
        compatible: missing.is_empty(),
        missing,
        extra,
        warnings,
    }
}

/// Derive the required kernel profile from a set of resource classes.
///
/// Network defaults to WasiOnly (WASI sockets, no kernel NIC).
/// Use the `network` profile directly for full NE2K compat.
pub fn profile_from_resources(
    name: &str,
    resources: &[ResourceClass],
) -> KernelProfile {
    let needs_block = resources.contains(&ResourceClass::BlockStorage);
    let needs_network = resources.contains(&ResourceClass::Network)
        || resources.contains(&ResourceClass::Projection);
    let network_surface = if needs_network {
        NetworkSurface::WasiOnly
    } else {
        NetworkSurface::None
    };

    let needs_virtiofs = resources.contains(&ResourceClass::Filesystem) && !needs_block;
    let needs_pci = needs_block || needs_virtiofs || network_surface.needs_pci();

    KernelProfile {
        name: name.into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: needs_block,
            pci: needs_pci,
            network: network_surface,
            virtio_fs: needs_virtiofs,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: needs_block,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: network_surface.needs_kernel_net(),
        modules: false,
        debug: DebugLevel::None,
        optimization: OptimizationIntent::Size,
        overrides: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Profile registry
// ----------------------------------------------------------------

/// All named profiles available for kernel generation.
pub fn all_named_profiles() -> Vec<KernelProfile> {
    vec![
        minimal_direct_root(),
        debug_direct_root(),
        storage_profile(),
        network_profile(),
        agent_profile(),
        recovery_profile(),
        dev_virtionet_profile(),
    ]
}

// ----------------------------------------------------------------
// Additional standard profiles
// ----------------------------------------------------------------

/// Agent profile — filesystem + WASI sockets + virtio-fs workspace.
/// The standard workload kernel for agent execution.
///
/// Doctrine: tools use WASI sockets/HTTP via host capabilities.
/// No kernel NIC driver needed — network is an authority attachment,
/// not hardware emulation.
pub fn agent_profile() -> KernelProfile {
    KernelProfile {
        name: "agent".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: false,  // no disk — virtiofs is the filesystem
            pci: true,         // needed for virtio-pci (virtio-fs)
            network: NetworkSurface::WasiOnly,  // WASI sockets, no kernel NIC
            virtio_fs: true,   // paravirt filesystem
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: false,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: false,  // kernel doesn't need CONFIG_NET for WasiOnly
        modules: false,
        debug: DebugLevel::None,
        optimization: OptimizationIntent::Size,
        overrides: BTreeMap::new(),
    }
}

/// Recovery profile — minimal + restore/verify/inspect.
pub fn recovery_profile() -> KernelProfile {
    KernelProfile {
        name: "recovery".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: true,  // needs disk access for recovery
            pci: true,
            network: NetworkSurface::None,
            virtio_fs: false,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: true,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: false,
        modules: false,
        debug: DebugLevel::Minimal,
        optimization: OptimizationIntent::Balanced,
        overrides: BTreeMap::new(),
    }
}

/// Dev profile — agent + virtio-net paravirt NIC.
/// For workloads that need kernel-level networking with better
/// performance than NE2K (DMA vs port I/O).
pub fn dev_virtionet_profile() -> KernelProfile {
    KernelProfile {
        name: "dev-virtionet".into(),
        arch: "x86".into(),
        boot_mode: BootMode::InitramfsAssisted,
        device_surface: DeviceSurface {
            serial_console: true,
            block_ata: false,
            pci: true,
            network: NetworkSurface::VirtioNet,
            virtio_fs: true,
            framebuffer: false,
        },
        filesystem_support: FilesystemSupport {
            ext4: false,
            fat: false,
            tmpfs: true,
            proc: true,
            sysfs: true,
            devtmpfs: true,
        },
        networking: true,
        modules: false,
        debug: DebugLevel::Minimal,
        optimization: OptimizationIntent::Balanced,
        overrides: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Kernel Profile Catalog (standard profiles as references)
// ----------------------------------------------------------------

/// A reference to a standard kernel profile in the catalog.
///
/// This is what MachineSpec uses to declare which kind of kernel
/// the machine needs — without embedding the raw kernel binary.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KernelProfileRef {
    /// Profile name from the standard catalog.
    pub profile_name: String,
    /// Profile version (bumped when the profile's config changes).
    pub profile_version: u32,
    /// Hash of the resolved config requirements (deterministic).
    pub config_hash: String,
    /// Resolved artifact reference (if available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<crate::machine_model::artifact_ref::ArtifactRef>,
}

impl KernelProfileRef {
    /// Look up the KernelProfile for this ref from the catalog.
    pub fn resolve_profile(&self) -> Option<KernelProfile> {
        kernel_catalog().into_iter()
            .find(|r| r.profile_name == self.profile_name)
            .and_then(|_| profile_by_name(&self.profile_name))
    }
}

/// Get a KernelProfile by name.
pub fn profile_by_name(name: &str) -> Option<KernelProfile> {
    match name {
        "kernel-minimal" | "minimal-direct-root" => Some(minimal_direct_root()),
        "kernel-storage" | "storage" => Some(storage_profile()),
        "kernel-network" | "network" => Some(network_profile()),
        "kernel-agent" | "agent" => Some(agent_profile()),
        "kernel-dev" | "debug-direct-root" => Some(debug_direct_root()),
        "kernel-recovery" | "recovery" => Some(recovery_profile()),
        "kernel-virtionet" | "dev-virtionet" => Some(dev_virtionet_profile()),
        _ => None,
    }
}

/// The standard kernel profile catalog.
///
/// Returns references to all 6 standard profiles with their
/// config hashes. These are infrastructure, not identity.
pub fn kernel_catalog() -> Vec<KernelProfileRef> {
    let profiles = vec![
        ("kernel-minimal", minimal_direct_root()),
        ("kernel-storage", storage_profile()),
        ("kernel-network", network_profile()),
        ("kernel-agent", agent_profile()),
        ("kernel-dev", debug_direct_root()),
        ("kernel-recovery", recovery_profile()),
        ("kernel-virtionet", dev_virtionet_profile()),
    ];

    profiles.into_iter().map(|(name, profile)| {
        let (_, config_hash) = generate_profile_fragment(&profile);
        KernelProfileRef {
            profile_name: name.into(),
            profile_version: 1,
            config_hash,
            artifact_ref: None,
        }
    }).collect()
}

/// Generate fragment for a named profile and return (profile, fragment, config_hash).
pub fn generate_profile_fragment(profile: &KernelProfile) -> (String, String) {
    let requirements = resolve_config_requirements(profile);
    let fragment = synthesize_fragment(profile, &requirements);
    let config_hash = blake3::hash(fragment.as_bytes()).to_hex().to_string();
    (fragment, config_hash)
}

/// Materialize all named profile fragments to a directory.
/// Returns a list of (profile_name, fragment_path, config_hash).
pub fn materialize_all_fragments(
    output_dir: &std::path::Path,
) -> Vec<(String, String, String)> {
    let _ = std::fs::create_dir_all(output_dir);
    let mut results = Vec::new();

    for profile in all_named_profiles() {
        let (fragment, config_hash) = generate_profile_fragment(&profile);
        let filename = format!("kernel-{}.fragment", profile.name);
        let path = output_dir.join(&filename);
        let _ = std::fs::write(&path, &fragment);

        // Also write artifact metadata template
        let artifact = build_artifact_metadata(
            &profile, "6.8.12", "pending-build", &fragment,
        );
        let meta_path = output_dir.join(format!("kernel-{}.artifact.json", profile.name));
        let _ = std::fs::write(&meta_path, artifact.to_json());

        results.push((
            profile.name.clone(),
            path.to_string_lossy().into(),
            config_hash,
        ));
    }

    results
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Named profiles --

    #[test]
    fn minimal_profile_shape() {
        let p = minimal_direct_root();
        assert_eq!(p.name, "minimal-direct-root");
        assert!(!p.networking);
        assert!(!p.modules);
        assert!(p.device_surface.serial_console);
        assert!(!p.device_surface.block_ata);
        assert!(!p.device_surface.pci);
    }

    #[test]
    fn debug_profile_has_full_debug() {
        let p = debug_direct_root();
        assert_eq!(p.debug, DebugLevel::Full);
        assert_eq!(p.optimization, OptimizationIntent::Observability);
    }

    #[test]
    fn storage_profile_has_ata_and_ext4() {
        let p = storage_profile();
        assert!(p.device_surface.block_ata);
        assert!(p.device_surface.pci);
        assert!(p.filesystem_support.ext4);
        assert!(!p.networking);
    }

    #[test]
    fn network_profile_has_ne2k_and_net() {
        let p = network_profile();
        assert_eq!(p.device_surface.network, NetworkSurface::Ne2kPci);
        assert!(p.networking);
        assert!(p.device_surface.block_ata);
    }

    // -- Config resolution --

    #[test]
    fn minimal_config_has_no_smp() {
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        assert_eq!(config.get("CONFIG_SMP").map(|s| s.as_str()), Some("n"));
        assert_eq!(config.get("CONFIG_NET").map(|s| s.as_str()), Some("n"));
        assert_eq!(config.get("CONFIG_MODULES").map(|s| s.as_str()), Some("n"));
    }

    #[test]
    fn storage_config_has_ata() {
        let p = storage_profile();
        let config = resolve_config_requirements(&p);
        assert_eq!(config.get("CONFIG_ATA").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_PATA_LEGACY").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_EXT4_FS").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_PCI").map(|s| s.as_str()), Some("y"));
    }

    #[test]
    fn network_config_has_ne2k() {
        let p = network_profile();
        let config = resolve_config_requirements(&p);
        assert_eq!(config.get("CONFIG_NE2K_PCI").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_NET").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_INET").map(|s| s.as_str()), Some("y"));
    }

    #[test]
    fn debug_config_has_debug_symbols() {
        let p = debug_direct_root();
        let config = resolve_config_requirements(&p);
        assert_eq!(config.get("CONFIG_DEBUG_KERNEL").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_KALLSYMS").map(|s| s.as_str()), Some("y"));
    }

    #[test]
    fn overrides_applied_last() {
        let mut p = minimal_direct_root();
        p.overrides.insert("CONFIG_CUSTOM".into(), "y".into());
        p.overrides.insert("CONFIG_NET".into(), "y".into()); // override the unset
        let config = resolve_config_requirements(&p);
        assert_eq!(config.get("CONFIG_CUSTOM").map(|s| s.as_str()), Some("y"));
        assert_eq!(config.get("CONFIG_NET").map(|s| s.as_str()), Some("y"));
    }

    // -- Fragment synthesis --

    #[test]
    fn fragment_is_reproducible() {
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        let f1 = synthesize_fragment(&p, &config);
        let f2 = synthesize_fragment(&p, &config);
        assert_eq!(f1, f2);
    }

    #[test]
    fn fragment_contains_profile_header() {
        let p = storage_profile();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        assert!(fragment.contains("profile: storage"));
        assert!(fragment.contains("arch=x86"));
    }

    #[test]
    fn fragment_unset_uses_kconfig_syntax() {
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        assert!(fragment.contains("# CONFIG_SMP is not set"));
        assert!(fragment.contains("# CONFIG_NET is not set"));
    }

    #[test]
    fn fragment_matches_existing_p04() {
        // The generated minimal profile should produce config entries
        // compatible with the hand-maintained kernel-p0.4.fragment
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        // Key entries that must match p0.4
        assert_eq!(config["CONFIG_X86"], "y");
        assert_eq!(config["CONFIG_X86_32"], "y");
        assert_eq!(config["CONFIG_SMP"], "n");
        assert_eq!(config["CONFIG_PREEMPT_NONE"], "y");
        assert_eq!(config["CONFIG_HZ_100"], "y");
        assert_eq!(config["CONFIG_SERIAL_8250_CONSOLE"], "y");
        assert_eq!(config["CONFIG_MODULES"], "n");
        assert_eq!(config["CONFIG_BLK_DEV_INITRD"], "y");
    }

    // -- Artifact metadata --

    #[test]
    fn artifact_metadata_from_profile() {
        let p = storage_profile();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "abc123", &fragment);

        assert_eq!(artifact.profile_name, "storage");
        assert_eq!(artifact.kernel_version, "6.8.12");
        assert!(!artifact.config_hash.is_empty());
        assert!(artifact.supported_resources.contains(&"block-storage".to_string()));
        assert!(!artifact.networking);
    }

    #[test]
    fn artifact_json_roundtrip() {
        let p = network_profile();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "def456", &fragment);
        let json = artifact.to_json();
        let parsed: KernelArtifact = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.profile_name, "network");
        assert!(parsed.networking);
    }

    // -- Compatibility checking --

    #[test]
    fn compatible_kernel_passes() {
        let p = storage_profile();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "x", &fragment);

        let report = check_compatibility(&artifact, &[ResourceClass::BlockStorage]);
        assert!(report.compatible);
        assert!(report.missing.is_empty());
    }

    #[test]
    fn missing_network_detected() {
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "x", &fragment);

        let report = check_compatibility(&artifact, &[ResourceClass::Network]);
        assert!(!report.compatible);
        assert!(report.missing.iter().any(|m| m.contains("networking")));
    }

    #[test]
    fn missing_block_detected() {
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "x", &fragment);

        let report = check_compatibility(&artifact, &[ResourceClass::BlockStorage]);
        assert!(!report.compatible);
        assert!(report.missing.iter().any(|m| m.contains("block")));
    }

    #[test]
    fn projection_warns_about_networking() {
        let p = minimal_direct_root();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "x", &fragment);

        let report = check_compatibility(&artifact, &[ResourceClass::Projection]);
        assert!(report.compatible); // projection itself doesn't require kernel support
        assert!(report.warnings.iter().any(|w| w.contains("networking")));
    }

    #[test]
    fn extra_networking_reported() {
        let p = network_profile();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "x", &fragment);

        // Only require block — networking is extra
        let report = check_compatibility(&artifact, &[ResourceClass::BlockStorage]);
        assert!(report.compatible);
        assert!(report.extra.iter().any(|e| e.contains("networking")));
    }

    // -- Profile from resources --

    #[test]
    fn profile_from_block_resources() {
        let p = profile_from_resources("test", &[ResourceClass::BlockStorage]);
        assert!(p.device_surface.block_ata);
        assert!(p.device_surface.pci);
        assert!(p.filesystem_support.ext4);
        assert!(!p.networking);
    }

    #[test]
    fn profile_from_network_resources() {
        let p = profile_from_resources("test", &[ResourceClass::Network]);
        assert_eq!(p.device_surface.network, NetworkSurface::WasiOnly);
        assert!(!p.networking); // WasiOnly doesn't need kernel networking
    }

    #[test]
    fn profile_from_projection_enables_network() {
        let p = profile_from_resources("test", &[ResourceClass::Projection]);
        assert!(!p.networking); // WasiOnly doesn't need kernel networking
        assert_eq!(p.device_surface.network, NetworkSurface::WasiOnly);
    }

    #[test]
    fn profile_from_compute_minimal() {
        let p = profile_from_resources("test", &[ResourceClass::Compute]);
        assert!(!p.device_surface.block_ata);
        assert!(!p.networking);
        // Compute is control-plane, no kernel requirement
    }

    // -- Explain --

    #[test]
    fn profile_explain_readable() {
        let p = storage_profile();
        let explain = p.explain();
        assert!(explain.contains("storage"));
        assert!(explain.contains("ata=true"));
        assert!(explain.contains("net=None"));
        assert!(explain.contains("ext4=true"));
    }

    #[test]
    fn artifact_explain_readable() {
        let p = network_profile();
        let config = resolve_config_requirements(&p);
        let fragment = synthesize_fragment(&p, &config);
        let artifact = build_artifact_metadata(&p, "6.8.12", "abc", &fragment);
        let explain = artifact.explain();
        assert!(explain.contains("network"));
        assert!(explain.contains("6.8.12"));
        assert!(explain.contains("net:       true"));
        assert!(explain.contains("net=Ne2kPci"));
    }

    // -- K2: Fragment materialization --

    #[test]
    fn all_profiles_generate_valid_fragments() {
        for profile in all_named_profiles() {
            let (fragment, hash) = generate_profile_fragment(&profile);
            assert!(!fragment.is_empty(), "empty fragment for {}", profile.name);
            assert!(!hash.is_empty(), "empty hash for {}", profile.name);
            assert!(
                fragment.contains(&format!("profile: {}", profile.name)),
                "fragment missing profile header for {}",
                profile.name,
            );
            // Must contain arch and boot mode
            assert!(fragment.contains("CONFIG_X86=y"));
        }
    }

    #[test]
    fn materialize_writes_fragment_files() {
        let dir = std::env::temp_dir().join("v86-k2-materialize");
        let _ = std::fs::remove_dir_all(&dir);
        let results = materialize_all_fragments(&dir);

        assert_eq!(results.len(), 7); // 7 named profiles
        for (name, path, hash) in &results {
            assert!(!name.is_empty());
            assert!(!hash.is_empty());
            // Fragment file exists
            assert!(
                std::path::Path::new(path).exists(),
                "fragment file missing: {}",
                path,
            );
            // Artifact metadata file exists
            let meta_path = dir.join(format!("kernel-{}.artifact.json", name));
            assert!(meta_path.exists(), "metadata missing for {}", name);
            // Metadata is valid JSON
            let meta_json = std::fs::read_to_string(&meta_path).unwrap();
            let artifact: KernelArtifact = serde_json::from_str(&meta_json).unwrap();
            assert_eq!(artifact.profile_name, *name);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn materialized_fragments_are_reproducible() {
        let dir1 = std::env::temp_dir().join("v86-k2-repro-1");
        let dir2 = std::env::temp_dir().join("v86-k2-repro-2");
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);

        let r1 = materialize_all_fragments(&dir1);
        let r2 = materialize_all_fragments(&dir2);

        // Same hashes
        for i in 0..r1.len() {
            assert_eq!(r1[i].0, r2[i].0); // name
            assert_eq!(r1[i].2, r2[i].2); // hash
        }

        // Same file content
        for (name, path1, _) in &r1 {
            let path2 = dir2.join(format!("kernel-{}.fragment", name));
            let c1 = std::fs::read_to_string(path1).unwrap();
            let c2 = std::fs::read_to_string(&path2).unwrap();
            assert_eq!(c1, c2, "fragment differs for {}", name);
        }

        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }
}
