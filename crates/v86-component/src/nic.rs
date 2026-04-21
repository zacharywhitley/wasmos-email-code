//! S2.0 — Network attachment model.
//!
//! A NIC is a session-scoped network device with a configurable
//! backend. Snapshots capture NIC device state but not the
//! external network. Restore reattaches the backend.
//!
//! Doctrine: snapshots reference network attachments but do not
//! capture the external network itself. Restore may reattach a
//! NIC but does not replay traffic or preserve peer state.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ----------------------------------------------------------------
// Enums
// ----------------------------------------------------------------

/// NIC bus type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NicBus {
    Pci,
}

/// Backend transport type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendType {
    /// No connectivity — TX frames dropped.
    Off,
    /// TX echoed back as RX (pipeline testing).
    Loopback,
    /// ARP + ICMP responder to synthetic bridge IP.
    Responder,
    /// Responder + NAT UDP forwarding to real network.
    Gateway,
}

impl BackendType {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Loopback => "loopback",
            Self::Responder => "responder",
            Self::Gateway => "gateway",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "loopback" => Self::Loopback,
            "responder" => Self::Responder,
            "gateway" => Self::Gateway,
            _ => Self::Off,
        }
    }

    pub fn has_connectivity(&self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// NIC lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NicLifecycle {
    /// Configuration persists in the NIC registry.
    Persistent,
    /// Configuration exists only for the current session.
    SessionScoped,
}

// ----------------------------------------------------------------
// NicManifest
// ----------------------------------------------------------------

/// Identity and configuration of a network attachment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NicManifest {
    /// Stable NIC identifier.
    pub id: String,
    /// Human-friendly name.
    pub name: String,
    /// Guest-visible MAC address.
    pub mac: [u8; 6],
    /// Bus type.
    pub bus: NicBus,
    /// PCI slot (bus, device, function).
    pub pci_slot: (u8, u8, u8),
    /// IRQ line.
    pub irq: u8,
    /// Backend transport type.
    pub backend: BackendType,
    /// Bridge IP (for responder/gateway modes).
    #[serde(default)]
    pub bridge_ip: String,
    /// Lifecycle.
    pub lifecycle: NicLifecycle,
    /// Creation timestamp.
    pub created_at: String,
    /// Metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl NicManifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse nic manifest: {}", e))
    }

    pub fn mac_string(&self) -> String {
        format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            self.mac[0], self.mac[1], self.mac[2],
            self.mac[3], self.mac[4], self.mac[5])
    }

    pub fn report(&self) {
        eprintln!("v86 nic: {} [{}]", self.id, self.name);
        eprintln!("  mac:     {}", self.mac_string());
        eprintln!("  bus:     {:?} slot={:?}", self.bus, self.pci_slot);
        eprintln!("  irq:     {}", self.irq);
        eprintln!("  backend: {}", self.backend.name());
        if !self.bridge_ip.is_empty() {
            eprintln!("  bridge:  {}", self.bridge_ip);
        }
        eprintln!("  lifecycle: {:?}", self.lifecycle);
    }
}

// ----------------------------------------------------------------
// NicAttachment — snapshot/session reference
// ----------------------------------------------------------------

/// Reference from a snapshot/session to a NIC.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NicAttachment {
    /// NIC ID.
    pub nic_id: String,
    /// Backend to use on restore.
    pub backend: BackendType,
    /// Whether this attachment is required.
    pub required: bool,
}

/// Set of NIC attachments for a machine state.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NicAttachmentSet {
    pub nics: Vec<NicAttachment>,
}

// ----------------------------------------------------------------
// NicRegistry
// ----------------------------------------------------------------

/// Persistent NIC configuration catalog.
pub struct NicRegistry {
    store: NicStore,
    path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct NicStore {
    nics: BTreeMap<String, NicManifest>,
}

static NIC_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

fn generate_nic_id(name: &str) -> String {
    let seq = NIC_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seed = format!("nic:{}:{}:{}", name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis()).unwrap_or(0),
        seq);
    format!("nic-{}", &blake3::hash(seed.as_bytes()).to_hex()[..12])
}

fn timestamp_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_else(|_| "unknown".into())
}

impl NicRegistry {
    pub fn open(path: &Path) -> Self {
        let store: NicStore = std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self { store, path: path.to_path_buf() }
    }

    pub fn default_path() -> PathBuf {
        PathBuf::from("/tmp/.wasmmachine/nics.json")
    }

    /// Create a NIC with the default NE2K PCI configuration.
    pub fn create(
        &mut self,
        name: &str,
        backend: BackendType,
        bridge_ip: &str,
    ) -> NicManifest {
        let id = generate_nic_id(name);
        let nic = NicManifest {
            id: id.clone(),
            name: name.into(),
            mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x56],
            bus: NicBus::Pci,
            pci_slot: (0, 1, 0),
            irq: 11,
            backend,
            bridge_ip: bridge_ip.into(),
            lifecycle: NicLifecycle::Persistent,
            created_at: timestamp_now(),
            metadata: BTreeMap::new(),
        };
        self.store.nics.insert(id, nic.clone());
        self.save();
        nic
    }

    pub fn register(&mut self, nic: NicManifest) {
        self.store.nics.insert(nic.id.clone(), nic);
        self.save();
    }

    pub fn get(&self, id: &str) -> Option<&NicManifest> {
        self.store.nics.get(id)
    }

    pub fn get_by_name(&self, name: &str) -> Option<&NicManifest> {
        self.store.nics.values().find(|n| n.name == name)
    }

    pub fn list(&self) -> Vec<&NicManifest> {
        self.store.nics.values().collect()
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let removed = self.store.nics.remove(id).is_some();
        if removed { self.save(); }
        removed
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(&self.store).unwrap_or_default();
        let _ = std::fs::write(&self.path, json);
    }
}

/// Create the default NE2K NIC manifest (matches existing v86 hardware).
pub fn default_ne2k() -> NicManifest {
    NicManifest {
        id: "nic-ne2k-default".into(),
        name: "eth0".into(),
        mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x56],
        bus: NicBus::Pci,
        pci_slot: (0, 1, 0),
        irq: 11,
        backend: BackendType::Off,
        bridge_ip: "10.0.0.1".into(),
        lifecycle: NicLifecycle::SessionScoped,
        created_at: String::new(),
        metadata: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nic_id_unique() {
        let id1 = generate_nic_id("test");
        let id2 = generate_nic_id("test");
        assert_ne!(id1, id2);
        assert!(id1.starts_with("nic-"));
    }

    #[test]
    fn manifest_roundtrip() {
        let n = default_ne2k();
        let json = n.to_json();
        let parsed = NicManifest::from_json(&json).unwrap();
        assert_eq!(parsed.mac, n.mac);
        assert_eq!(parsed.irq, 11);
    }

    #[test]
    fn backend_semantics() {
        assert!(!BackendType::Off.has_connectivity());
        assert!(BackendType::Loopback.has_connectivity());
        assert!(BackendType::Responder.has_connectivity());
        assert!(BackendType::Gateway.has_connectivity());
    }

    #[test]
    fn mac_string_format() {
        let n = default_ne2k();
        assert_eq!(n.mac_string(), "52:54:00:12:34:56");
    }

    #[test]
    fn registry_create_and_list() {
        let tmp = std::env::temp_dir().join("v86-test-nics.json");
        let _ = std::fs::remove_file(&tmp);
        let mut reg = NicRegistry::open(&tmp);

        let n = reg.create("eth0", BackendType::Responder, "10.0.0.1");
        assert_eq!(reg.list().len(), 1);
        assert!(reg.get(&n.id).is_some());
        assert!(reg.get_by_name("eth0").is_some());

        assert!(reg.remove(&n.id));
        assert!(reg.list().is_empty());

        let _ = std::fs::remove_file(&tmp);
    }
}
