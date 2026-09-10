//! Canonical envelope structs mirroring `wasm-continuity`'s serde layout.
//!
//! wit-bindgen emits its own record/variant types for `envelope-body` &
//! friends; those aren't `Serialize` and don't match the field naming the
//! native `wasm-continuity` crate uses for canonical JSON. The invariant
//! this module preserves: the bytes we hash here are byte-identical to
//! what `wasm_continuity::EnvelopeBody::canonical_bytes()` would produce
//! on the native side for the equivalent body. A wasmos host that
//! verifies with the native crate MUST see a matching digest.
//!
//! Keep this file in lockstep with the source-of-truth structs in
//! `wasm-continuity/crates/wasm-continuity/src/{envelope,state,identity}.rs`.
//! Field order does not matter (JSON keys are sorted before hashing) but
//! field *names* and `serde` attributes do.

use serde::{Deserialize, Serialize};

/// Envelope schema version this guest emits. Matches the source-of-truth
/// `wasm_continuity::ENVELOPE_VERSION` — bumped to 2 alongside the
/// workload-owned [`LogicalState::version`] field addition below. A
/// guest that hashes without that field mismatches a native destination
/// that recomputes with it: `logical_state.version` is the only byte-
/// level difference and it is enough to trip `verify_integrity` because
/// native's canonical form always emits the field (no
/// `skip_serializing_if`).
pub const ENVELOPE_VERSION: u32 = 2;
pub const PROFILE_VERSION: u32 = 1;

/// Default schema version tag stamped on a `LogicalState` when the
/// workload does not explicitly set one. Matches
/// `wasm_continuity::LogicalState::DEFAULT_VERSION` so the canonical
/// bytes agree byte-for-byte when a v1 workload freezes.
pub const LOGICAL_STATE_DEFAULT_VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkloadId(pub uuid_str::Uuid);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Generation(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProfileVersion(pub u32);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "algorithm", content = "digest", rename_all = "kebab-case")]
pub enum ComponentDigest {
    Blake3(#[serde(with = "hex_bytes32")] [u8; 32]),
}

impl ComponentDigest {
    #[must_use]
    pub fn blake3_of(bytes: &[u8]) -> Self {
        Self::Blake3(*blake3::hash(bytes).as_bytes())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ComponentIdentity {
    pub name: String,
    pub version: String,
    pub digest: ComponentDigest,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LogicalEncoding {
    #[default]
    Opaque,
    Json,
    Postcard,
    Bincode,
    Cbor,
    Custom(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalState {
    pub encoding: LogicalEncoding,
    /// Workload-owned schema version — mirrors
    /// `wasm_continuity::LogicalState::version` byte-for-byte. Native's
    /// serialisation always emits this field (no
    /// `skip_serializing_if`), so the guest's canonical form must too
    /// or `verify_integrity` fails with `IntegrityMismatch`. The serde
    /// `default` attribute keeps v1 blobs deserialising. Substrate
    /// never inspects the value; the workload owns it.
    #[serde(default = "LogicalState::default_version")]
    pub version: u32,
    pub bytes: Vec<u8>,
}

impl LogicalState {
    /// Named function rather than a closure so `#[serde(default = ...)]`
    /// can spell the path — matches `wasm_continuity`'s pattern.
    fn default_version() -> u32 {
        LOGICAL_STATE_DEFAULT_VERSION
    }
}

impl Default for LogicalState {
    fn default() -> Self {
        Self {
            encoding: LogicalEncoding::default(),
            version: LOGICAL_STATE_DEFAULT_VERSION,
            bytes: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Disposition {
    Revalidate,
    Recreate,
    Reconnect,
    Reject,
    Reauthorize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResourceState {
    pub profile: String,
    pub logical_id: String,
    pub disposition: Disposition,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profile_state: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectStatus {
    #[default]
    NotStarted,
    InFlight,
    Completed,
    Failed,
    Indeterminate,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReplayPolicy {
    Idempotent,
    Query,
    Compensate,
    #[default]
    Never,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectState {
    pub operation_id: String,
    pub profile: String,
    pub resource: String,
    pub status: EffectStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub replay_policy: ReplayPolicy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CapabilityRequirement {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub claims: serde_json::Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompatibilityRequirement {
    pub feature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeBody {
    pub envelope_version: u32,
    pub profile_version: ProfileVersion,
    pub workload_id: WorkloadId,
    pub source_generation: Generation,
    pub component: ComponentIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_id: Option<String>,
    pub logical_state: LogicalState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_state: Vec<ResourceState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_state: Vec<EffectState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capability_requirements: Vec<CapabilityRequirement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compatibility_requirements: Vec<CompatibilityRequirement>,
}

impl EnvelopeBody {
    /// Serialise as JSON with recursively-sorted keys and no
    /// insignificant whitespace. Matches `wasm_continuity::canonical_json`
    /// byte-for-byte for equal semantic input.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let v = serde_json::to_value(self)?;
        let sorted = sort_json(v);
        serde_json::to_vec(&sorted)
    }

    /// Return the 32-byte blake3 digest of `canonical_bytes()`.
    pub fn blake3_integrity(&self) -> Result<[u8; 32], serde_json::Error> {
        let bytes = self.canonical_bytes()?;
        Ok(*blake3::hash(&bytes).as_bytes())
    }
}

fn sort_json(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let sorted: serde_json::Map<_, _> = entries
                .into_iter()
                .map(|(k, v)| (k, sort_json(v)))
                .collect();
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.into_iter().map(sort_json).collect())
        }
        other => other,
    }
}

/// Minimal UUID newtype that serializes as its canonical hyphenated
/// string — mirrors what `uuid::Uuid` + `serde` produce on the native
/// side, without pulling `uuid` into this crate's dep graph.
pub mod uuid_str {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub struct Uuid(pub [u8; 16]);

    impl Uuid {
        #[must_use]
        pub const fn from_bytes(bytes: [u8; 16]) -> Self {
            Self(bytes)
        }

        #[must_use]
        pub fn hyphenated(&self) -> String {
            let b = self.0;
            format!(
                "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                b[0],
                b[1],
                b[2],
                b[3],
                b[4],
                b[5],
                b[6],
                b[7],
                b[8],
                b[9],
                b[10],
                b[11],
                b[12],
                b[13],
                b[14],
                b[15],
            )
        }
    }

    impl Serialize for Uuid {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_str(&self.hyphenated())
        }
    }

    impl<'de> Deserialize<'de> for Uuid {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let s = String::deserialize(d)?;
            let hex: String = s.chars().filter(|c| *c != '-').collect();
            if hex.len() != 32 {
                return Err(serde::de::Error::custom("expected 32 hex chars"));
            }
            let mut out = [0u8; 16];
            for i in 0..16 {
                let byte = &hex[i * 2..i * 2 + 2];
                out[i] = u8::from_str_radix(byte, 16).map_err(serde::de::Error::custom)?;
            }
            Ok(Uuid(out))
        }
    }
}

/// Hex serde helper for 32-byte digests — matches the source-of-truth
/// `wasm_continuity::hex_bytes32` module byte-for-byte.
mod hex_bytes32 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; 64];
        for (i, byte) in bytes.iter().enumerate() {
            buf[i * 2] = to_hex_nibble(byte >> 4);
            buf[i * 2 + 1] = to_hex_nibble(byte & 0x0f);
        }
        let hex = core::str::from_utf8(&buf).expect("hex output is ASCII");
        s.serialize_str(hex)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        if s.len() != 64 {
            return Err(serde::de::Error::custom("expected 64 hex chars"));
        }
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks_exact(2).enumerate() {
            let hi = from_hex_nibble(chunk[0]).map_err(serde::de::Error::custom)?;
            let lo = from_hex_nibble(chunk[1]).map_err(serde::de::Error::custom)?;
            out[i] = (hi << 4) | lo;
        }
        Ok(out)
    }

    const fn to_hex_nibble(n: u8) -> u8 {
        match n {
            0..=9 => b'0' + n,
            10..=15 => b'a' + (n - 10),
            _ => b'?',
        }
    }

    const fn from_hex_nibble(c: u8) -> Result<u8, &'static str> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err("invalid hex character"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_body() -> EnvelopeBody {
        EnvelopeBody {
            envelope_version: ENVELOPE_VERSION,
            profile_version: ProfileVersion(PROFILE_VERSION),
            workload_id: WorkloadId(uuid_str::Uuid::from_bytes([1u8; 16])),
            source_generation: Generation(0),
            component: ComponentIdentity {
                name: "kv-counter".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"kv-counter-component"),
            },
            graph_id: None,
            logical_state: LogicalState {
                encoding: LogicalEncoding::Json,
                version: LOGICAL_STATE_DEFAULT_VERSION,
                bytes: b"{\"value\":0,\"pending\":null}".to_vec(),
            },
            resource_state: vec![],
            effect_state: vec![],
            capability_requirements: vec![],
            compatibility_requirements: vec![],
        }
    }

    #[test]
    fn canonical_bytes_are_stable() {
        let a = sample_body().canonical_bytes().unwrap();
        let b = sample_body().canonical_bytes().unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn integrity_changes_when_body_changes() {
        let mut b = sample_body();
        let d1 = b.blake3_integrity().unwrap();
        b.logical_state.bytes = b"{\"value\":1,\"pending\":null}".to_vec();
        let d2 = b.blake3_integrity().unwrap();
        assert_ne!(d1, d2);
    }
}
