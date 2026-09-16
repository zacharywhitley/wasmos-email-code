//! Citadel vTPM — cryptographic authority personality for a machine.
//!
//! machine_id answers: "Which machine is this?"
//! vtpm_id answers: "Which authority personality is this machine using?"
//! key_id answers: "Which particular service credential is being used?"
//!
//! Binding: machine_id 1:1 primary vtpm_id.
//! Adding keys changes vTPM state, not machine identity.

use std::collections::BTreeMap;

// ================================================================
// vTPM identity
// ================================================================

/// A vTPM personality — the machine's cryptographic passport.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VtpmPersonality {
    /// Stable authority identity for this machine.
    pub vtpm_id: String,
    /// Machine this personality is bound to.
    pub bound_to: String,
    /// When this personality was created.
    pub created_at: u64,

    /// Key inventory — mutable under Citadel policy.
    pub keys: BTreeMap<String, VtpmKey>,

    /// PCR-like measurement state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measurements: Vec<Measurement>,

    /// Sealed blobs (encrypted to this personality).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sealed_blobs: Vec<SealedBlob>,
}

/// A key stored inside the vTPM.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VtpmKey {
    /// Key identifier within this vTPM.
    pub key_id: String,
    /// What kind of key this is.
    pub key_type: KeyType,
    /// Public portion (always available).
    pub public_key: Vec<u8>,
    /// Private portion — only available when vTPM is unsealed.
    /// Stored encrypted at rest, decrypted in memory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private_key_encrypted: Vec<u8>,
    /// When this key was created.
    pub created_at: u64,
    /// Rotation generation (incremented on rotation).
    pub generation: u32,
    /// Key purpose metadata.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose: String,
}

/// Key type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyType {
    /// Ed25519 signing key (SSH host key, code signing).
    Ed25519,
    /// X25519 key exchange (WireGuard).
    X25519,
    /// Sealing key (encrypt/decrypt sealed blobs).
    Seal,
    /// HMAC key (delegated token signing).
    Hmac,
}

/// A PCR-like measurement register.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Measurement {
    /// Register index (0-15).
    pub index: u8,
    /// Current value (hash).
    pub value: String,
    /// What was extended into this register.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<MeasurementEntry>,
}

/// An entry in the measurement log.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MeasurementEntry {
    pub description: String,
    pub digest: String,
    pub timestamp: u64,
}

/// A blob sealed to this vTPM personality.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SealedBlob {
    /// Blob identifier.
    pub name: String,
    /// Encrypted data.
    pub ciphertext: Vec<u8>,
    /// Policy: which PCR values must match to unseal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pcr_policy: Vec<u8>,
}

// ================================================================
// vTPM binding in machine spec
// ================================================================

/// vTPM binding — how the machine references its authority personality.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VtpmBinding {
    /// Current vTPM personality ID.
    pub current_vtpm_id: String,
    /// Previous personality IDs (for rotation tracking).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_vtpm_ids: Vec<String>,
    /// Rotation policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_policy: Option<RotationPolicy>,
}

/// Key rotation policy.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RotationPolicy {
    /// Maximum age of a personality before rotation (seconds).
    #[serde(default)]
    pub max_age_secs: u64,
    /// Whether automatic rotation is enabled.
    #[serde(default)]
    pub auto_rotate: bool,
    /// How many previous personalities to retain.
    #[serde(default = "default_retain")]
    pub retain_count: u32,
}

fn default_retain() -> u32 { 3 }

// ================================================================
// Operations
// ================================================================

impl VtpmPersonality {
    /// Create a new vTPM personality bound to a machine.
    pub fn new(machine_id: &str) -> Self {
        let vtpm_id = format!("vtpm-{}", &blake3::hash(
            format!("{}:{}", machine_id, now_ms()).as_bytes()
        ).to_hex()[..16]);

        Self {
            vtpm_id,
            bound_to: machine_id.into(),
            created_at: now_ms(),
            keys: BTreeMap::new(),
            measurements: Vec::new(),
            sealed_blobs: Vec::new(),
        }
    }

    /// Add a key to the inventory.
    pub fn add_key(&mut self, key_id: &str, key_type: KeyType, public_key: Vec<u8>, purpose: &str) {
        self.keys.insert(key_id.into(), VtpmKey {
            key_id: key_id.into(),
            key_type,
            public_key,
            private_key_encrypted: Vec::new(),
            created_at: now_ms(),
            generation: 1,
            purpose: purpose.into(),
        });
    }

    /// Get a key by ID.
    pub fn get_key(&self, key_id: &str) -> Option<&VtpmKey> {
        self.keys.get(key_id)
    }

    /// Rotate a key — increments generation, replaces public key.
    pub fn rotate_key(&mut self, key_id: &str, new_public: Vec<u8>) -> Result<u32, String> {
        let key = self.keys.get_mut(key_id)
            .ok_or_else(|| format!("key not found: {}", key_id))?;
        key.generation += 1;
        key.public_key = new_public;
        key.created_at = now_ms();
        Ok(key.generation)
    }

    /// Extend a measurement register (PCR-like).
    pub fn extend_measurement(&mut self, index: u8, description: &str, data: &[u8]) {
        let digest = format!("blake3:{}", blake3::hash(data).to_hex());

        let measurement = self.measurements.iter_mut()
            .find(|m| m.index == index);

        if let Some(m) = measurement {
            // Extend: new_value = hash(old_value || new_data)
            let combined = format!("{}:{}", m.value, digest);
            m.value = format!("blake3:{}", blake3::hash(combined.as_bytes()).to_hex());
            m.log.push(MeasurementEntry {
                description: description.into(),
                digest,
                timestamp: now_ms(),
            });
        } else {
            self.measurements.push(Measurement {
                index,
                value: digest.clone(),
                log: vec![MeasurementEntry {
                    description: description.into(),
                    digest,
                    timestamp: now_ms(),
                }],
            });
        }
    }

    /// Verify this personality is bound to the given machine.
    pub fn verify_binding(&self, machine_id: &str) -> bool {
        self.bound_to == machine_id
    }

    /// Create a VtpmBinding for inclusion in a machine spec.
    pub fn to_binding(&self) -> VtpmBinding {
        VtpmBinding {
            current_vtpm_id: self.vtpm_id.clone(),
            previous_vtpm_ids: Vec::new(),
            rotation_policy: None,
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_personality() {
        let vtpm = VtpmPersonality::new("blake3:test-machine");
        assert!(vtpm.vtpm_id.starts_with("vtpm-"));
        assert_eq!(vtpm.bound_to, "blake3:test-machine");
        assert!(vtpm.keys.is_empty());
    }

    #[test]
    fn add_and_get_key() {
        let mut vtpm = VtpmPersonality::new("machine-1");
        vtpm.add_key("ssh-host", KeyType::Ed25519, vec![1, 2, 3], "SSH host key");
        vtpm.add_key("wg-tunnel", KeyType::X25519, vec![4, 5, 6], "WireGuard");

        let ssh = vtpm.get_key("ssh-host").unwrap();
        assert_eq!(ssh.key_type, KeyType::Ed25519);
        assert_eq!(ssh.public_key, vec![1, 2, 3]);
        assert_eq!(ssh.generation, 1);

        let wg = vtpm.get_key("wg-tunnel").unwrap();
        assert_eq!(wg.key_type, KeyType::X25519);
    }

    #[test]
    fn rotate_key() {
        let mut vtpm = VtpmPersonality::new("machine-1");
        vtpm.add_key("ssh-host", KeyType::Ed25519, vec![1, 2, 3], "SSH");

        let gen = vtpm.rotate_key("ssh-host", vec![7, 8, 9]).unwrap();
        assert_eq!(gen, 2);

        let key = vtpm.get_key("ssh-host").unwrap();
        assert_eq!(key.public_key, vec![7, 8, 9]);
        assert_eq!(key.generation, 2);
    }

    #[test]
    fn extend_measurement() {
        let mut vtpm = VtpmPersonality::new("machine-1");
        vtpm.extend_measurement(0, "kernel loaded", b"kernel-hash-abc");
        vtpm.extend_measurement(0, "initramfs loaded", b"initramfs-hash-def");

        assert_eq!(vtpm.measurements.len(), 1);
        assert_eq!(vtpm.measurements[0].index, 0);
        assert_eq!(vtpm.measurements[0].log.len(), 2);
    }

    #[test]
    fn binding_verification() {
        let vtpm = VtpmPersonality::new("machine-a");
        assert!(vtpm.verify_binding("machine-a"));
        assert!(!vtpm.verify_binding("machine-b")); // policy violation
    }

    #[test]
    fn serialization_roundtrip() {
        let mut vtpm = VtpmPersonality::new("machine-1");
        vtpm.add_key("ssh", KeyType::Ed25519, vec![1, 2, 3], "host key");
        vtpm.extend_measurement(0, "boot", b"boot-data");

        let json = serde_json::to_string_pretty(&vtpm).unwrap();
        let parsed: VtpmPersonality = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.vtpm_id, vtpm.vtpm_id);
        assert_eq!(parsed.keys.len(), 1);
        assert_eq!(parsed.measurements.len(), 1);
    }

    #[test]
    fn to_binding() {
        let vtpm = VtpmPersonality::new("machine-1");
        let binding = vtpm.to_binding();
        assert_eq!(binding.current_vtpm_id, vtpm.vtpm_id);
        assert!(binding.previous_vtpm_ids.is_empty());
    }
}
