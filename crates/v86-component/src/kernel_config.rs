//! Kernel config canonicalization — three-level serialization
//! for snapshot safety claims.
//!
//! ## Level 1: Raw Normalized Config
//! Deterministic text form: one symbol per line, sorted, explicit
//! unset, no comments/timestamps. Hashable and diffable.
//!
//! ## Level 2: Semantic Projection
//! Maps low-level symbols into WasmMachine-relevant dimensions:
//! concurrency, preemption, device surface, timer behavior, etc.
//!
//! ## Level 3: Contract Manifest
//! Compact JSON declaring the snapshot-safety-relevant subset,
//! attached to snapshot artifacts for policy gating.

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Level 1: Raw Normalized Config
// ----------------------------------------------------------------

/// A single kernel config entry.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ConfigValue {
    Bool(bool),
    Tristate(char), // 'y', 'm', 'n'
    String(String),
    Number(i64),
}

impl std::fmt::Display for ConfigValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bool(true) | Self::Tristate('y') => write!(f, "y"),
            Self::Bool(false) | Self::Tristate('n') => write!(f, "n"),
            Self::Tristate('m') => write!(f, "m"),
            Self::Tristate(c) => write!(f, "{}", c),
            Self::String(s) => write!(f, "\"{}\"", s),
            Self::Number(n) => write!(f, "{}", n),
        }
    }
}

/// Normalized kernel config: sorted BTreeMap of symbol → value.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NormalizedConfig {
    pub kernel_version: String,
    pub arch: String,
    pub symbols: BTreeMap<String, ConfigValue>,
}

impl NormalizedConfig {
    /// Parse a raw `.config` file into normalized form.
    pub fn parse(config_text: &str) -> Self {
        let mut symbols = BTreeMap::new();
        let mut kernel_version = String::new();
        let mut arch = String::new();

        for line in config_text.lines() {
            let line = line.trim();

            // Extract version from header comment.
            if line.starts_with("# Linux/") && line.contains("Kernel Configuration") {
                // "# Linux/x86 6.8.12 Kernel Configuration"
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 4 {
                    if let Some(a) = parts[1].strip_prefix("Linux/") {
                        arch = a.to_string();
                    }
                    kernel_version = parts[2].to_string();
                }
            }

            // "# CONFIG_FOO is not set" → FOO=n
            if let Some(rest) = line.strip_prefix("# CONFIG_") {
                if let Some(name) = rest.strip_suffix(" is not set") {
                    symbols.insert(
                        format!("CONFIG_{}", name),
                        ConfigValue::Tristate('n'),
                    );
                }
                continue;
            }

            // "CONFIG_FOO=value"
            if let Some(rest) = line.strip_prefix("CONFIG_") {
                if let Some((name, val)) = rest.split_once('=') {
                    let key = format!("CONFIG_{}", name);
                    let value = match val {
                        "y" => ConfigValue::Bool(true),
                        "n" => ConfigValue::Bool(false),
                        "m" => ConfigValue::Tristate('m'),
                        s if s.starts_with('"') && s.ends_with('"') => {
                            ConfigValue::String(s[1..s.len()-1].to_string())
                        }
                        s => {
                            if let Ok(n) = s.parse::<i64>() {
                                ConfigValue::Number(n)
                            } else {
                                ConfigValue::String(s.to_string())
                            }
                        }
                    };
                    symbols.insert(key, value);
                }
            }
        }

        Self { kernel_version, arch, symbols }
    }

    /// Render to canonical text form (sorted, one per line, no comments).
    pub fn to_canonical(&self) -> String {
        let mut lines = Vec::with_capacity(self.symbols.len() + 2);
        lines.push(format!("# kernel={} arch={}", self.kernel_version, self.arch));
        for (key, val) in &self.symbols {
            match val {
                ConfigValue::Bool(false) | ConfigValue::Tristate('n') => {
                    lines.push(format!("{}=n", key));
                }
                _ => {
                    lines.push(format!("{}={}", key, val));
                }
            }
        }
        lines.join("\n")
    }

    /// Compute BLAKE3 hash of the canonical form.
    pub fn digest(&self) -> String {
        let canonical = self.to_canonical();
        crate::trust::types::DigestAlgorithm::Blake3.digest(canonical.as_bytes())
    }

    /// Get a symbol value, or None if absent.
    pub fn get(&self, symbol: &str) -> Option<&ConfigValue> {
        self.symbols.get(symbol)
    }

    /// Check if a symbol is set to y or m.
    pub fn is_enabled(&self, symbol: &str) -> bool {
        matches!(
            self.get(symbol),
            Some(ConfigValue::Bool(true)) | Some(ConfigValue::Tristate('y')) | Some(ConfigValue::Tristate('m'))
        )
    }
}

// ----------------------------------------------------------------
// Level 2: Semantic Projection
// ----------------------------------------------------------------

/// WasmMachine-relevant semantic dimensions derived from kernel config.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SemanticProfile {
    pub cpu_model: String,       // "uniprocessor" | "smp"
    pub preemption: String,      // "none" | "voluntary" | "full"
    pub rcu_flavor: String,      // "tiny" | "tree" | "unknown"
    pub module_model: String,    // "builtin_only" | "loadable"
    pub initramfs: bool,
    pub timer_model: String,     // "periodic" | "tickless" | "unknown"
    pub hz: i64,
    pub console_surface: Vec<String>,  // ["serial_8250"]
    pub device_surface: Vec<String>,   // ["block", "serial"]
    pub networking: bool,
    pub framebuffer: bool,
    pub debug_surface: bool,
    pub snapshot_risk_flags: Vec<String>,
}

impl SemanticProfile {
    /// Derive semantic profile from normalized config.
    pub fn from_config(config: &NormalizedConfig) -> Self {
        let cpu_model = if config.is_enabled("CONFIG_SMP") {
            "smp"
        } else {
            "uniprocessor"
        }.into();

        let preemption = if config.is_enabled("CONFIG_PREEMPT_NONE") {
            "none"
        } else if config.is_enabled("CONFIG_PREEMPT_VOLUNTARY") {
            "voluntary"
        } else if config.is_enabled("CONFIG_PREEMPT") {
            "full"
        } else {
            "unknown"
        }.into();

        let rcu_flavor = if config.is_enabled("CONFIG_TINY_RCU") {
            "tiny"
        } else if config.is_enabled("CONFIG_TREE_RCU") {
            "tree"
        } else {
            "unknown"
        }.into();

        let module_model = if config.is_enabled("CONFIG_MODULES") {
            "loadable"
        } else {
            "builtin_only"
        }.into();

        let initramfs = config.is_enabled("CONFIG_BLK_DEV_INITRD");

        let timer_model = if config.is_enabled("CONFIG_HZ_PERIODIC") {
            "periodic"
        } else if config.is_enabled("CONFIG_NO_HZ_IDLE") || config.is_enabled("CONFIG_NO_HZ_FULL") {
            "tickless"
        } else {
            "unknown"
        }.into();

        let hz = match config.get("CONFIG_HZ") {
            Some(ConfigValue::Number(n)) => *n,
            _ => 0,
        };

        let mut console_surface = Vec::new();
        if config.is_enabled("CONFIG_SERIAL_8250_CONSOLE") {
            console_surface.push("serial_8250".into());
        }
        if config.is_enabled("CONFIG_VT") {
            console_surface.push("vt".into());
        }

        let mut device_surface = Vec::new();
        if config.is_enabled("CONFIG_BLOCK") { device_surface.push("block".into()); }
        if config.is_enabled("CONFIG_SERIAL_8250") { device_surface.push("serial".into()); }
        if config.is_enabled("CONFIG_ATA") { device_surface.push("ata".into()); }
        if config.is_enabled("CONFIG_SCSI") { device_surface.push("scsi".into()); }
        if config.is_enabled("CONFIG_VIRTIO") { device_surface.push("virtio".into()); }

        let networking = config.is_enabled("CONFIG_NET");
        let framebuffer = config.is_enabled("CONFIG_FB") || config.is_enabled("CONFIG_DRM");
        let debug_surface = config.is_enabled("CONFIG_DEBUG_KERNEL");

        let mut snapshot_risk_flags = Vec::new();
        if config.is_enabled("CONFIG_SMP") { snapshot_risk_flags.push("smp".into()); }
        if config.is_enabled("CONFIG_TREE_RCU") { snapshot_risk_flags.push("tree_rcu".into()); }
        if config.is_enabled("CONFIG_MODULES") { snapshot_risk_flags.push("loadable_modules".into()); }
        if config.is_enabled("CONFIG_HOTPLUG_CPU") { snapshot_risk_flags.push("cpu_hotplug".into()); }
        if config.is_enabled("CONFIG_NO_HZ_FULL") { snapshot_risk_flags.push("tickless_full".into()); }
        if config.is_enabled("CONFIG_SUSPEND") { snapshot_risk_flags.push("suspend".into()); }
        if config.is_enabled("CONFIG_NET") { snapshot_risk_flags.push("networking".into()); }

        Self {
            cpu_model,
            preemption,
            rcu_flavor,
            module_model,
            initramfs,
            timer_model,
            hz,
            console_surface,
            device_surface,
            networking,
            framebuffer,
            debug_surface,
            snapshot_risk_flags,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Level 3: Contract Manifest
// ----------------------------------------------------------------

/// Snapshot-safety contract derived from the kernel profile.
/// This is what gets attached to snapshot artifacts for policy gating.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KernelContract {
    pub schema_version: u32,
    pub profile_name: String,
    pub kernel_version: String,
    pub arch: String,
    /// Core contract fields (policy-gating).
    pub smp: bool,
    pub preemption: String,
    pub rcu_flavor: String,
    pub modules: bool,
    pub networking: bool,
    pub initramfs: bool,
    pub hz: i64,
    pub timer_model: String,
    pub framebuffer: bool,
    /// Risk classification.
    pub risk_class: String,
    pub risk_flags: Vec<String>,
    /// Provenance.
    pub source_config_hash: String,
    pub profile_hash: String,
}

/// Current contract schema version.
pub const KERNEL_CONTRACT_VERSION: u32 = 1;

impl KernelContract {
    /// Build contract from normalized config + semantic profile.
    pub fn build(
        profile_name: &str,
        config: &NormalizedConfig,
        semantic: &SemanticProfile,
    ) -> Self {
        let risk_class = if semantic.snapshot_risk_flags.is_empty() {
            "snapshot-safe"
        } else if semantic.snapshot_risk_flags.len() <= 2
            && !semantic.snapshot_risk_flags.contains(&"smp".to_string())
            && !semantic.snapshot_risk_flags.contains(&"tree_rcu".to_string())
        {
            "snapshot-safe-with-caveats"
        } else {
            "snapshot-unsafe"
        }.into();

        let source_config_hash = config.digest();
        let profile_json = semantic.to_json();
        let profile_hash = crate::trust::types::DigestAlgorithm::Blake3
            .digest(profile_json.as_bytes());

        Self {
            schema_version: KERNEL_CONTRACT_VERSION,
            profile_name: profile_name.into(),
            kernel_version: config.kernel_version.clone(),
            arch: config.arch.clone(),
            smp: semantic.cpu_model == "smp",
            preemption: semantic.preemption.clone(),
            rcu_flavor: semantic.rcu_flavor.clone(),
            modules: semantic.module_model == "loadable",
            networking: semantic.networking,
            initramfs: semantic.initramfs,
            hz: semantic.hz,
            timer_model: semantic.timer_model.clone(),
            framebuffer: semantic.framebuffer,
            risk_class,
            risk_flags: semantic.snapshot_risk_flags.clone(),
            source_config_hash,
            profile_hash,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Is this contract snapshot-safe?
    pub fn is_snapshot_safe(&self) -> bool {
        self.risk_class == "snapshot-safe"
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CONFIG: &str = r#"
#
# Automatically generated file; DO NOT EDIT.
# Linux/x86 6.8.12 Kernel Configuration
#
CONFIG_X86=y
CONFIG_X86_32=y
# CONFIG_SMP is not set
CONFIG_PREEMPT_NONE=y
CONFIG_HZ=100
CONFIG_SERIAL_8250=y
CONFIG_SERIAL_8250_CONSOLE=y
CONFIG_TINY_RCU=y
CONFIG_BLK_DEV_INITRD=y
CONFIG_BLOCK=y
# CONFIG_NET is not set
# CONFIG_MODULES is not set
# CONFIG_DEBUG_KERNEL is not set
# CONFIG_FB is not set
CONFIG_TTY=y
CONFIG_INITRAMFS_SOURCE=""
CONFIG_PRINTK=y
"#;

    #[test]
    fn parse_basic_config() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        assert_eq!(config.kernel_version, "6.8.12");
        assert_eq!(config.arch, "x86");
        assert!(config.is_enabled("CONFIG_X86"));
        assert!(!config.is_enabled("CONFIG_SMP"));
        assert!(config.is_enabled("CONFIG_TINY_RCU"));
        assert_eq!(config.get("CONFIG_HZ"), Some(&ConfigValue::Number(100)));
    }

    #[test]
    fn canonical_form_is_sorted() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        let canonical = config.to_canonical();
        let lines: Vec<&str> = canonical.lines().skip(1).collect(); // skip header
        for i in 1..lines.len() {
            assert!(lines[i-1] <= lines[i], "not sorted: {} > {}", lines[i-1], lines[i]);
        }
    }

    #[test]
    fn canonical_unset_is_explicit() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        let canonical = config.to_canonical();
        assert!(canonical.contains("CONFIG_SMP=n"));
        assert!(canonical.contains("CONFIG_NET=n"));
        assert!(!canonical.contains("is not set"));
    }

    #[test]
    fn digest_is_deterministic() {
        let c1 = NormalizedConfig::parse(SAMPLE_CONFIG);
        let c2 = NormalizedConfig::parse(SAMPLE_CONFIG);
        assert_eq!(c1.digest(), c2.digest());
    }

    #[test]
    fn semantic_profile_from_config() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        let profile = SemanticProfile::from_config(&config);
        assert_eq!(profile.cpu_model, "uniprocessor");
        assert_eq!(profile.preemption, "none");
        assert_eq!(profile.rcu_flavor, "tiny");
        assert_eq!(profile.module_model, "builtin_only");
        assert!(profile.initramfs);
        assert_eq!(profile.hz, 100);
        assert!(!profile.networking);
        assert!(!profile.framebuffer);
        assert!(profile.snapshot_risk_flags.is_empty());
    }

    #[test]
    fn contract_snapshot_safe() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        let profile = SemanticProfile::from_config(&config);
        let contract = KernelContract::build("p0.4-minimal", &config, &profile);
        assert!(contract.is_snapshot_safe());
        assert_eq!(contract.risk_class, "snapshot-safe");
        assert!(!contract.smp);
        assert_eq!(contract.rcu_flavor, "tiny");
        assert!(!contract.modules);
        assert!(!contract.networking);
    }

    #[test]
    fn contract_smp_is_unsafe() {
        let smp_config = r#"
# Linux/x86 6.8.12 Kernel Configuration
CONFIG_SMP=y
CONFIG_TREE_RCU=y
CONFIG_PREEMPT=y
CONFIG_HZ=250
CONFIG_MODULES=y
CONFIG_NET=y
CONFIG_SERIAL_8250_CONSOLE=y
CONFIG_BLOCK=y
CONFIG_BLK_DEV_INITRD=y
"#;
        let config = NormalizedConfig::parse(smp_config);
        let profile = SemanticProfile::from_config(&config);
        let contract = KernelContract::build("generic-smp", &config, &profile);
        assert!(!contract.is_snapshot_safe());
        assert_eq!(contract.risk_class, "snapshot-unsafe");
        assert!(contract.smp);
        assert!(contract.risk_flags.contains(&"smp".into()));
        assert!(contract.risk_flags.contains(&"tree_rcu".into()));
    }

    #[test]
    fn contract_json_roundtrip() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        let profile = SemanticProfile::from_config(&config);
        let contract = KernelContract::build("test", &config, &profile);
        let json = contract.to_json();
        let parsed: KernelContract = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.profile_name, "test");
        assert_eq!(parsed.risk_class, "snapshot-safe");
    }

    #[test]
    fn string_config_values() {
        let config = NormalizedConfig::parse(SAMPLE_CONFIG);
        assert_eq!(
            config.get("CONFIG_INITRAMFS_SOURCE"),
            Some(&ConfigValue::String(String::new())),
        );
    }
}
