//! Runtime manifest — declarative init layout derived from kernel profile.
//!
//! Replaces the hardcoded INIT_SCRIPT with a composable description
//! of what the initramfs should contain. The manifest is derived from
//! the kernel profile and machine spec, making init an artifact of
//! the machine's declared capabilities rather than a hand-edited script.

// ================================================================
// Runtime manifest
// ================================================================

/// Declarative description of the initramfs contents.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeManifest {
    /// Directories to create in the root filesystem.
    pub directories: Vec<String>,
    /// Device nodes to create.
    pub device_nodes: Vec<DeviceNode>,
    /// Filesystem mounts.
    pub mounts: Vec<MountSpec>,
    /// Binaries to install.
    pub binaries: Vec<BinarySpec>,
    /// Environment variables for the init process.
    pub environment: Vec<(String, String)>,
    /// Workspace configuration.
    pub workspace: WorkspaceConfig,
    /// What /init does after setup.
    pub init_behavior: InitBehavior,
    /// Banner text (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
}

/// A device node to create in the initramfs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeviceNode {
    pub path: String,
    pub kind: DeviceKind,
    pub major: u32,
    pub minor: u32,
    pub mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Char,
    Block,
}

/// A filesystem mount.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MountSpec {
    pub fstype: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub options: String,
}

/// A binary to install in the initramfs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BinarySpec {
    pub name: String,
    pub install_path: String,
    /// If true, run `busybox --install -s` to create applet symlinks.
    #[serde(default)]
    pub install_applets: bool,
}

/// How the workspace (persistent storage) is configured.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceConfig {
    /// Mount a virtiofs filesystem.
    VirtioFs { tag: String, mount_point: String },
    /// Mount a block device.
    Disk { device: String, fstype: String, mount_point: String },
    /// No workspace.
    None,
}

/// What the init process does after setup.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InitBehavior {
    /// Drop to an interactive shell.
    InteractiveShell,
    /// Run a specific command as init.
    Service { command: String },
    /// Custom init script body.
    Custom { script: String },
}

// ================================================================
// Default manifest (matches current hardcoded INIT_SCRIPT)
// ================================================================

/// Build the default runtime manifest matching the current initramfs behavior.
pub fn default_manifest() -> RuntimeManifest {
    RuntimeManifest {
        directories: vec![
            "/dev", "/dev/pts", "/tmp", "/run", "/bin", "/sbin",
            "/usr/bin", "/usr/sbin", "/proc", "/sys", "/root", "/workspace", "/etc",
        ].into_iter().map(String::from).collect(),

        device_nodes: vec![
            DeviceNode { path: "/dev/console".into(), kind: DeviceKind::Char, major: 5, minor: 1, mode: 0o600 },
            DeviceNode { path: "/dev/ttyS0".into(), kind: DeviceKind::Char, major: 4, minor: 64, mode: 0o600 },
            DeviceNode { path: "/dev/null".into(), kind: DeviceKind::Char, major: 1, minor: 3, mode: 0o666 },
            DeviceNode { path: "/dev/sda".into(), kind: DeviceKind::Block, major: 8, minor: 0, mode: 0o660 },
            DeviceNode { path: "/dev/sda1".into(), kind: DeviceKind::Block, major: 8, minor: 1, mode: 0o660 },
            DeviceNode { path: "/dev/sdb".into(), kind: DeviceKind::Block, major: 8, minor: 16, mode: 0o660 },
            DeviceNode { path: "/dev/sdb1".into(), kind: DeviceKind::Block, major: 8, minor: 17, mode: 0o660 },
        ],

        mounts: vec![
            MountSpec { fstype: "proc".into(), source: "proc".into(), target: "/proc".into(), options: String::new() },
            MountSpec { fstype: "sysfs".into(), source: "sysfs".into(), target: "/sys".into(), options: String::new() },
            MountSpec { fstype: "devpts".into(), source: "devpts".into(), target: "/dev/pts".into(), options: String::new() },
            MountSpec { fstype: "tmpfs".into(), source: "tmpfs".into(), target: "/tmp".into(), options: String::new() },
        ],

        binaries: vec![
            BinarySpec { name: "busybox".into(), install_path: "/bin/busybox".into(), install_applets: true },
        ],

        environment: vec![
            ("PATH".into(), "/bin:/sbin:/usr/bin:/usr/sbin".into()),
            ("HOME".into(), "/root".into()),
            ("TERM".into(), "xterm".into()),
        ],

        workspace: WorkspaceConfig::VirtioFs {
            tag: "workspace".into(),
            mount_point: "/workspace".into(),
        },

        init_behavior: InitBehavior::InteractiveShell,

        banner: None,
    }
}

// ================================================================
// Profile-derived manifests
// ================================================================

/// Derive a RuntimeManifest from a kernel profile.
pub fn manifest_for_profile(profile: &crate::kernel_gen::KernelProfile) -> RuntimeManifest {
    let mut m = default_manifest();

    // Adjust workspace based on capabilities
    if !profile.device_surface.pci {
        // No PCI → no virtio-fs → no workspace
        m.workspace = WorkspaceConfig::None;
    }

    // Remove block device nodes if no ATA
    if !profile.device_surface.block_ata {
        m.device_nodes.retain(|d| d.kind != DeviceKind::Block);
    }

    // Set banner based on profile
    m.banner = Some(format!("WasmMachine ({})", profile.name));

    m
}

// ================================================================
// Init script generation from manifest
// ================================================================

/// Generate the /init shell script from a RuntimeManifest.
pub fn generate_init_script(manifest: &RuntimeManifest) -> Vec<u8> {
    let mut lines: Vec<String> = Vec::new();

    lines.push("#!/bin/busybox sh".into());

    // Create directories
    let dirs = manifest.directories.join(" ");
    lines.push(format!("/bin/busybox mkdir -p {}", dirs));

    // Create device nodes
    for dev in &manifest.device_nodes {
        let kind = match dev.kind {
            DeviceKind::Char => "c",
            DeviceKind::Block => "b",
        };
        lines.push(format!(
            "/bin/busybox mknod -m {:o} {} {} {} {} 2>/dev/null",
            dev.mode, dev.path, kind, dev.major, dev.minor
        ));
    }

    // Redirect I/O to serial
    lines.push("exec </dev/ttyS0 >/dev/ttyS0 2>&1".into());

    // Mount filesystems
    for mount in &manifest.mounts {
        if mount.options.is_empty() {
            lines.push(format!(
                "/bin/busybox mount -t {} {} {} 2>/dev/null",
                mount.fstype, mount.source, mount.target
            ));
        } else {
            lines.push(format!(
                "/bin/busybox mount -t {} -o {} {} {} 2>/dev/null",
                mount.fstype, mount.options, mount.source, mount.target
            ));
        }
    }

    // Install binaries
    for bin in &manifest.binaries {
        if bin.install_applets {
            lines.push(format!("{} --install -s /bin 2>/dev/null", bin.install_path));
            lines.push(format!("{} --install -s /sbin 2>/dev/null", bin.install_path));
        }
    }

    // Environment
    for (key, value) in &manifest.environment {
        lines.push(format!("export {}='{}'", key, value));
    }

    // PS1
    lines.push(r"export PS1='\[\033[1;35m\]wm\[\033[0m\] \[\033[1;34m\]\w\[\033[0m\]> '".into());

    // Workspace
    match &manifest.workspace {
        WorkspaceConfig::VirtioFs { tag, mount_point } => {
            lines.push(format!("if mount -t virtiofs {} {}; then", tag, mount_point));
            lines.push(format!("  echo \"  fs: virtiofs mounted at {}\"", mount_point));
            lines.push("elif [ -b /dev/sda ]; then".into());
            lines.push(format!("  mount -t ext2 -o noatime,sync /dev/sda {} 2>/dev/null", mount_point));
            lines.push(format!("  mountpoint -q {} && echo \"  fs: ext2 disk at {}\"", mount_point, mount_point));
            lines.push("fi".into());
        }
        WorkspaceConfig::Disk { device, fstype, mount_point } => {
            lines.push(format!("mount -t {} {} {} 2>/dev/null", fstype, device, mount_point));
        }
        WorkspaceConfig::None => {}
    }

    // Banner
    if let Some(ref banner) = manifest.banner {
        lines.push(format!("echo ''"));
        lines.push(format!("echo '  {}'", banner));
        lines.push(format!("echo ''"));
    }

    // Snapshot ready signal
    lines.push("echo 'SNAPSHOT_READY'".into());

    // Init behavior
    match &manifest.init_behavior {
        InitBehavior::InteractiveShell => {
            lines.push("while true; do sh; done".into());
        }
        InitBehavior::Service { command } => {
            lines.push(format!("exec {}", command));
        }
        InitBehavior::Custom { script } => {
            lines.push(script.clone());
        }
    }

    let script = lines.join("\n") + "\n";
    script.into_bytes()
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_manifest_valid() {
        let m = default_manifest();
        assert!(!m.directories.is_empty());
        assert!(!m.device_nodes.is_empty());
        assert!(!m.mounts.is_empty());
        assert!(!m.binaries.is_empty());
        assert!(!m.environment.is_empty());
    }

    #[test]
    fn default_manifest_json_roundtrip() {
        let m = default_manifest();
        let json = serde_json::to_string_pretty(&m).unwrap();
        let parsed: RuntimeManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.directories.len(), m.directories.len());
    }

    #[test]
    fn generate_init_script_contains_essentials() {
        let m = default_manifest();
        let script = generate_init_script(&m);
        let text = String::from_utf8(script).unwrap();

        assert!(text.contains("#!/bin/busybox sh"));
        assert!(text.contains("mkdir -p"));
        assert!(text.contains("mount -t proc"));
        assert!(text.contains("export PATH="));
        assert!(text.contains("SNAPSHOT_READY"));
        assert!(text.contains("while true"));
    }

    #[test]
    fn agent_profile_manifest_has_virtiofs() {
        let profile = crate::kernel_gen::agent_profile();
        let m = manifest_for_profile(&profile);
        match &m.workspace {
            WorkspaceConfig::VirtioFs { tag, .. } => assert_eq!(tag, "workspace"),
            _ => panic!("expected VirtioFs workspace"),
        }
    }

    #[test]
    fn minimal_profile_no_block_devices() {
        let profile = crate::kernel_gen::minimal_direct_root();
        let m = manifest_for_profile(&profile);
        // Minimal has no PCI → no virtiofs
        assert!(matches!(m.workspace, WorkspaceConfig::None));
        // No block device nodes
        assert!(!m.device_nodes.iter().any(|d| d.kind == DeviceKind::Block));
    }

    #[test]
    fn init_script_virtiofs_mount() {
        let m = default_manifest();
        let script = String::from_utf8(generate_init_script(&m)).unwrap();
        assert!(text_contains_virtiofs_mount(&script));
    }

    fn text_contains_virtiofs_mount(text: &str) -> bool {
        text.contains("mount -t virtiofs workspace /workspace")
    }

    #[test]
    fn manifest_deterministic() {
        let j1 = serde_json::to_string(&default_manifest()).unwrap();
        let j2 = serde_json::to_string(&default_manifest()).unwrap();
        assert_eq!(j1, j2);
    }
}
