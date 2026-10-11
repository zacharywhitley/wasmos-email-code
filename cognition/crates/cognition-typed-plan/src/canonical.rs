//! Canonical serialization + SHA-256 digest for [`TypedPlan`].
//!
//! Two-part canonical form:
//!
//! 1. `plan.to_cbor()` — wasmos-compose's canonical CBOR
//!    encoding of the `PlanV1` core.  Already stable.
//! 2. Side-tables encoded as a canonical CBOR map keyed by
//!    kebab-case name (`"types"` / `"lifecycles"` / `"hints"`
//!    / `"modes"` / `"queues"` / `"node-determinism"` /
//!    `"execution-mode"` / `"trust-floor"`), values encoded
//!    via ciborium.
//!
//! The two byte blobs concatenate under a schema-tagged
//! header for the final canonical form.
//!
//! Content-addressed identity: `TypedPlan::digest()` returns
//! SHA-256 of the canonical bytes; two TypedPlans with the
//! same content produce the same digest.

use crate::plan::TypedPlan;
use sha2::{Digest, Sha256};

/// Schema tag prefix on canonical bytes.  Bump when the
/// canonical form's shape changes so downstream digest
/// consumers can detect mismatches early.
pub const SCHEMA_TAG: &[u8] = b"cognition-typed-plan:v1\n";

/// Errors surfaced by canonicalization.
#[derive(Debug)]
#[non_exhaustive]
pub enum CanonicalError {
    /// wasmos-compose's `PlanV1.to_cbor()` failed.
    PlanEncode(String),
    /// Side-table encoding via ciborium failed.
    SideTableEncode(String),
}

impl core::fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CanonicalError::PlanEncode(m) => write!(f, "plan CBOR encode failed: {m}"),
            CanonicalError::SideTableEncode(m) => write!(f, "side-table CBOR encode failed: {m}"),
        }
    }
}

impl std::error::Error for CanonicalError {}

impl TypedPlan {
    /// Canonical bytes for this TypedPlan.  Schema-tagged +
    /// deterministic; equal-content TypedPlans produce
    /// identical bytes.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, CanonicalError> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(SCHEMA_TAG);

        // Part 1: PlanV1 core.
        let plan_bytes = self
            .plan
            .to_cbor()
            .map_err(|e| CanonicalError::PlanEncode(e.to_string()))?;
        // Length-prefixed with a u32-BE header so the two
        // parts are unambiguously separated.
        let plan_len = u32::try_from(plan_bytes.len())
            .map_err(|_| CanonicalError::PlanEncode("plan too large".into()))?;
        out.extend_from_slice(&plan_len.to_be_bytes());
        out.extend_from_slice(&plan_bytes);

        // Part 2: side-tables, encoded via ciborium as a
        // sorted map.  Serde on TypedPlan itself isn't
        // available because wasmos_compose::PlanV1 isn't
        // Serialize; we serialize the side-tables directly.
        #[cfg(feature = "serde")]
        {
            let side_bytes = self.side_tables_cbor()?;
            let side_len = u32::try_from(side_bytes.len())
                .map_err(|_| CanonicalError::SideTableEncode("side-tables too large".into()))?;
            out.extend_from_slice(&side_len.to_be_bytes());
            out.extend_from_slice(&side_bytes);
        }
        #[cfg(not(feature = "serde"))]
        {
            // Without serde, emit an empty side-table blob
            // (length 0) so the framing stays consistent —
            // hosts consuming the canonical form still see
            // the two-part layout.
            out.extend_from_slice(&0u32.to_be_bytes());
        }

        Ok(out)
    }

    /// SHA-256 digest of the canonical bytes.  Same-content
    /// TypedPlans → identical digest.
    pub fn digest(&self) -> Result<[u8; 32], CanonicalError> {
        let bytes = self.canonical_bytes()?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(hasher.finalize().into())
    }

    /// Hex-encoded digest — the standard 64-char lowercase
    /// form callers pin as the primary key.
    pub fn hex_id(&self) -> Result<String, CanonicalError> {
        let d = self.digest()?;
        let mut s = String::with_capacity(64);
        for b in d {
            use core::fmt::Write;
            let _ = write!(s, "{b:02x}");
        }
        Ok(s)
    }

    #[cfg(feature = "serde")]
    fn side_tables_cbor(&self) -> Result<Vec<u8>, CanonicalError> {
        use ciborium::Value;
        // Build an alphabetically-sorted map so the encoding
        // is deterministic regardless of side-table insertion
        // order.
        let mut entries: Vec<(&'static str, Value)> = Vec::new();

        entries.push((
            "execution-mode",
            ciborium::value::Value::serialized(&self.execution_mode)
                .map_err(|e| CanonicalError::SideTableEncode(e.to_string()))?,
        ));
        entries.push((
            "trust-floor",
            ciborium::value::Value::serialized(&self.trust_floor)
                .map_err(|e| CanonicalError::SideTableEncode(e.to_string()))?,
        ));
        entries.push(("types", map_to_value(&self.types)?));
        entries.push(("lifecycles", map_to_value(&self.lifecycles)?));
        entries.push(("hints", map_to_value(&self.hints)?));
        entries.push(("modes", map_to_value(&self.modes)?));
        entries.push(("queues", map_to_value(&self.queues)?));
        entries.push(("node-determinism", map_to_value(&self.node_determinism)?));

        entries.sort_by_key(|(k, _)| *k);
        let map = Value::Map(
            entries
                .into_iter()
                .map(|(k, v)| (Value::Text(k.to_string()), v))
                .collect(),
        );

        let mut out = Vec::with_capacity(128);
        ciborium::ser::into_writer(&map, &mut out)
            .map_err(|e| CanonicalError::SideTableEncode(e.to_string()))?;
        Ok(out)
    }
}

#[cfg(feature = "serde")]
fn map_to_value<K, V>(
    m: &std::collections::HashMap<K, V>,
) -> Result<ciborium::Value, CanonicalError>
where
    K: serde::Serialize + Ord + Clone,
    V: serde::Serialize,
{
    use ciborium::Value;
    // Sort by key so the encoding is deterministic across
    // HashMap iteration order.
    let mut sorted: Vec<(&K, &V)> = m.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let entries: Result<Vec<(Value, Value)>, CanonicalError> = sorted
        .into_iter()
        .map(|(k, v)| {
            let kv = Value::serialized(k)
                .map_err(|e| CanonicalError::SideTableEncode(e.to_string()))?;
            let vv = Value::serialized(v)
                .map_err(|e| CanonicalError::SideTableEncode(e.to_string()))?;
            Ok((kv, vv))
        })
        .collect();
    Ok(Value::Map(entries?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::TypedPlan;
    use wasmos_compose::plan::{
        Capability, ComponentSpec, DeterminismMode, LinkageMode, PlanV1, Policy, ResourceLimits,
    };

    fn minimal() -> TypedPlan {
        TypedPlan::from_plan(PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: vec![],
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::<Capability>::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        })
    }

    #[test]
    fn canonical_bytes_starts_with_schema_tag() {
        let bytes = minimal().canonical_bytes().unwrap();
        assert!(bytes.starts_with(SCHEMA_TAG));
    }

    #[test]
    fn same_content_produces_same_digest() {
        let d1 = minimal().digest().unwrap();
        let d2 = minimal().digest().unwrap();
        assert_eq!(d1, d2);
    }

    #[test]
    fn different_content_produces_different_digest() {
        let a = minimal();
        let mut b = minimal();
        b.plan.root = "other-root".into();
        assert_ne!(a.digest().unwrap(), b.digest().unwrap());
    }

    #[test]
    fn hex_id_is_64_chars() {
        let id = minimal().hex_id().unwrap();
        assert_eq!(id.len(), 64);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn canonical_bytes_contain_both_parts() {
        let bytes = minimal().canonical_bytes().unwrap();
        // header + 4-byte plan len + plan bytes + 4-byte side len (+ side bytes).
        assert!(bytes.len() > SCHEMA_TAG.len() + 4);
    }
}
