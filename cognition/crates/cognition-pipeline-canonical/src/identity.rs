//! [`PipelineIdentity`] — the content-addressed handle §7
//! prescribes.
//!
//! Ties together the canonical bytes + SHA-256 digest of a
//! [`PipelineGraph`] (or any Serialize type) into one value that
//! answers three questions:
//!
//! - What are the bytes?  (`identity.bytes`)
//! - What is the digest?  (`identity.digest`)
//! - What is the standard hex-encoded id?
//!   (`identity.hex_id()`)
//!
//! Two graphs with the same content share the same
//! [`PipelineIdentity`]; two graphs that differ have different
//! identities.  Consumers (resolver caches, lockfile writers,
//! §36 reproducibility check) use `hex_id()` as the primary key.

use crate::encode::{canonicalize, CanonicalError};
use crate::hash::{digest, digest_hex};
use serde::Serialize;

/// The content-addressed identity of a pipeline (§7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineIdentity {
    /// Canonical CBOR bytes produced by [`canonicalize`].
    /// Stored verbatim so downstream verifiers can re-derive the
    /// digest without re-encoding.
    pub bytes: Vec<u8>,
    /// SHA-256 of `bytes` — the content-addressed pipeline id.
    pub digest: [u8; 32],
}

impl PipelineIdentity {
    /// Build a [`PipelineIdentity`] from any Serialize-shaped
    /// value.  Applies [`canonicalize`] first, then hashes.
    pub fn from_graph<T: Serialize>(graph: &T) -> Result<Self, CanonicalError> {
        let bytes = canonicalize(graph)?;
        let d = digest(&bytes);
        Ok(Self { bytes, digest: d })
    }

    /// Build a [`PipelineIdentity`] from already-canonical bytes.
    /// Callers with cached bytes (e.g. read back from disk) use
    /// this to avoid re-encoding.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let d = digest(&bytes);
        Self { bytes, digest: d }
    }

    /// Build a [`PipelineIdentity`] from a
    /// [`cognition_typed_plan::TypedPlan`] — the B.0 sweep
    /// entry point at the identity layer.
    ///
    /// Uses the TypedPlan's own two-part canonical form
    /// ([`cognition_typed_plan::TypedPlan::canonical_bytes`])
    /// rather than round-tripping through serde: TypedPlan's
    /// underlying `wasmos_compose::PlanV1` does not derive
    /// `Serialize`, so [`Self::from_graph`] would refuse it.
    /// The returned identity's `bytes` and `digest` come from
    /// the TypedPlan's canonical bytes directly.
    pub fn from_typed_plan(
        plan: &cognition_typed_plan::TypedPlan,
    ) -> Result<Self, cognition_typed_plan::CanonicalError> {
        let bytes = plan.canonical_bytes()?;
        let d = digest(&bytes);
        Ok(Self { bytes, digest: d })
    }

    /// The 64-character lowercase hex id — the primary key
    /// content-addressed callers use.
    pub fn hex_id(&self) -> String {
        digest_hex(&self.digest)
    }

    /// Byte length of the canonical form.
    pub fn size(&self) -> usize {
        self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Payload {
        name: String,
        count: u32,
    }

    #[test]
    fn same_graph_produces_same_identity() {
        let a = Payload { name: "alpha".into(), count: 1 };
        let b = Payload { name: "alpha".into(), count: 1 };
        let ia = PipelineIdentity::from_graph(&a).unwrap();
        let ib = PipelineIdentity::from_graph(&b).unwrap();
        assert_eq!(ia, ib);
        assert_eq!(ia.hex_id(), ib.hex_id());
    }

    #[test]
    fn different_graph_produces_different_identity() {
        let a = Payload { name: "alpha".into(), count: 1 };
        let b = Payload { name: "alpha".into(), count: 2 };
        let ia = PipelineIdentity::from_graph(&a).unwrap();
        let ib = PipelineIdentity::from_graph(&b).unwrap();
        assert_ne!(ia.digest, ib.digest);
        assert_ne!(ia.hex_id(), ib.hex_id());
    }

    #[test]
    fn from_bytes_matches_from_graph() {
        let g = Payload { name: "same".into(), count: 7 };
        let via_graph = PipelineIdentity::from_graph(&g).unwrap();
        let via_bytes = PipelineIdentity::from_bytes(via_graph.bytes.clone());
        assert_eq!(via_graph.digest, via_bytes.digest);
        assert_eq!(via_graph.hex_id(), via_bytes.hex_id());
    }

    #[test]
    fn hex_id_is_64_chars() {
        let g = Payload { name: "any".into(), count: 0 };
        let id = PipelineIdentity::from_graph(&g).unwrap();
        assert_eq!(id.hex_id().len(), 64);
    }

    #[test]
    fn size_reports_canonical_byte_length() {
        let g = Payload { name: "yo".into(), count: 0 };
        let id = PipelineIdentity::from_graph(&g).unwrap();
        assert_eq!(id.size(), id.bytes.len());
        assert!(id.size() > 0);
    }

    #[test]
    fn from_typed_plan_produces_stable_identity() {
        // Build a minimally-valid PlanV1 by hand rather than
        // pulling `cognition-pipeline-validate` in as a
        // dev-dep — the identity path we're testing takes the
        // canonical bytes directly from TypedPlan, so a
        // hand-built plan exercises the same shape.
        use cognition_typed_plan::TypedPlan;
        use wasmos_compose::plan::{
            Capability, ComponentSpec, DeterminismMode, LinkageMode, PlanV1, Policy,
            ResourceLimits,
        };
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: Vec::new(),
                source: None,
            }],
            bindings: Vec::new(),
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: Vec::<Capability>::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: Vec::new(),
        };
        let tp_a = TypedPlan::from_plan(plan.clone());
        let tp_b = TypedPlan::from_plan(plan);
        let ia = PipelineIdentity::from_typed_plan(&tp_a).unwrap();
        let ib = PipelineIdentity::from_typed_plan(&tp_b).unwrap();
        // Same plan → same identity.
        assert_eq!(ia.digest, ib.digest);
        // Non-empty bytes + 64-char hex id.
        assert!(ia.size() > 0);
        assert_eq!(ia.hex_id().len(), 64);
    }
}
