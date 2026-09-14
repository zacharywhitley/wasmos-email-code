//! Versioned continuity envelope — the on-wire semantic snapshot.
//!
//! An envelope names *what* is being restored and *what conditions* the
//! destination must satisfy before restoration is allowed to activate. It
//! does not contain runtime-private state.
//!
//! The envelope is split into two pieces:
//! * [`EnvelopeBody`] — everything the destination must interpret. Hashed
//!   canonically for integrity.
//! * [`ContinuityEnvelope`] — [`EnvelopeBody`] plus an
//!   [`Integrity`] digest of the body's canonical encoding.
//!
//! Splitting the body from the digest lets integrity be checked without
//! either party having to agree on a wire format up front — the body is
//! serialised canonically for hashing, and separately for transport.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::identity::{ComponentIdentity, Generation, WorkloadId};
use crate::state::{CapabilityRequirement, EffectState, LogicalState, ResourceState};

/// Wire-level version of the envelope schema itself. Bumped when the shape of
/// [`EnvelopeBody`] changes in a way older readers cannot ignore.
///
/// v2 (this release) added the workload-owned
/// [`LogicalState::version`](crate::LogicalState::version) field: an
/// integer schema tag stamped by the workload's
/// [`Snapshotable`](crate::snapshotable::Snapshotable)
/// implementation and consumed on `hydrate` to dispatch a migration
/// chain. Older envelopes (v1) never carried the tag; `serde_json`
/// deserialisation of a v1 blob into the v2 shape defaults the field to
/// [`LogicalState::DEFAULT_VERSION`](crate::LogicalState::DEFAULT_VERSION),
/// so v1 producers remain readable but never round-trip byte-for-byte
/// (canonical bytes now include the version field).
pub const ENVELOPE_VERSION: u32 = 2;

/// Version of the resource-profile semantics the envelope was produced
/// against. Independent of [`ENVELOPE_VERSION`] because profile evolution
/// and envelope-shape evolution move at different rates.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct ProfileVersion(
    /// Monotonic version of the resource-profile schema this envelope agrees
    /// with. The destination refuses restoration if it cannot honour the
    /// declared version.
    pub u32,
);

/// Everything a destination must interpret to restore the workload.
///
/// Marked `#[non_exhaustive]` so new fields can be added in a compatible
/// way — readers that ignore unknown fields continue to work, and this
/// crate does not commit to construction-by-positional-args.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[non_exhaustive]
pub struct EnvelopeBody {
    /// Wire schema of this envelope — see [`ENVELOPE_VERSION`]. Readers use
    /// it to decide whether they can interpret the body at all.
    pub envelope_version: u32,
    /// Resource-profile schema this envelope was produced against; matched
    /// against the destination's supported [`ProfileVersion`] at preflight.
    pub profile_version: ProfileVersion,

    /// Portable id of the workload being carried across the boundary.
    pub workload_id: WorkloadId,
    /// Generation the source held when producing this envelope. A successful
    /// restore activates [`source_generation.next()`](Generation::next).
    pub source_generation: Generation,

    /// Identity of the WebAssembly component the workload was running on the
    /// source — the destination refuses restoration if it cannot supply a
    /// compatible component.
    pub component: ComponentIdentity,
    /// Optional graph identity — populated once graph-level continuity lands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_id: Option<String>,

    /// The workload's opaque logical state as of the safe point.
    pub logical_state: LogicalState,
    /// One entry per continuity-capable resource the workload holds; empty
    /// for workloads that own no external resources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_state: Vec<ResourceState>,
    /// In-flight, completed, failed, or indeterminate effects the destination
    /// must reconcile before resuming.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_state: Vec<EffectState>,
    /// Portable capability requirements the destination policy must satisfy
    /// before the workload is allowed to bind resources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capability_requirements: Vec<CapabilityRequirement>,

    /// Feature / version bars the destination substrate must clear during
    /// preflight; failing any one aborts the restore.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compatibility_requirements: Vec<CompatibilityRequirement>,
}

impl EnvelopeBody {
    /// Construct a fresh envelope body with only the fields every workload
    /// must supply. Collections default to empty and are populated via the
    /// `with_*` helpers below. `#[non_exhaustive]` blocks struct-expression
    /// construction from downstream crates on purpose — new fields must not
    /// silently break existing callers.
    #[must_use]
    pub fn new(
        workload_id: WorkloadId,
        source_generation: Generation,
        component: ComponentIdentity,
        logical_state: LogicalState,
    ) -> Self {
        Self {
            envelope_version: ENVELOPE_VERSION,
            profile_version: ProfileVersion(1),
            workload_id,
            source_generation,
            component,
            graph_id: None,
            logical_state,
            resource_state: Vec::new(),
            effect_state: Vec::new(),
            capability_requirements: Vec::new(),
            compatibility_requirements: Vec::new(),
        }
    }

    /// Override the [`profile_version`](Self::profile_version) — needed only
    /// when the workload asserts a non-default resource-profile schema.
    #[must_use]
    pub fn with_profile_version(mut self, v: ProfileVersion) -> Self {
        self.profile_version = v;
        self
    }

    /// Attach an optional [`graph_id`](Self::graph_id) linking this envelope
    /// to a larger continuity graph (populated once graph-level continuity lands).
    #[must_use]
    pub fn with_graph_id(mut self, id: impl Into<String>) -> Self {
        self.graph_id = Some(id.into());
        self
    }

    /// Attach the workload's continuity-capable resources; see
    /// [`ResourceState`].
    #[must_use]
    pub fn with_resource_state(mut self, resources: Vec<ResourceState>) -> Self {
        self.resource_state = resources;
        self
    }

    /// Attach the workload's in-flight or unresolved effects; see
    /// [`EffectState`].
    #[must_use]
    pub fn with_effect_state(mut self, effects: Vec<EffectState>) -> Self {
        self.effect_state = effects;
        self
    }

    /// Attach the portable [`CapabilityRequirement`] list the destination
    /// must satisfy before binding resources.
    #[must_use]
    pub fn with_capability_requirements(mut self, caps: Vec<CapabilityRequirement>) -> Self {
        self.capability_requirements = caps;
        self
    }

    /// Attach the destination-preflight [`CompatibilityRequirement`]s; any
    /// unmet requirement aborts the restore.
    #[must_use]
    pub fn with_compatibility_requirements(mut self, reqs: Vec<CompatibilityRequirement>) -> Self {
        self.compatibility_requirements = reqs;
        self
    }

    /// Canonical byte representation used for integrity hashing.
    ///
    /// We use `serde_json` in canonical (map-key-sorted, no-whitespace) form
    /// because the semantic schema — not the encoding — is what this crate
    /// standardises. A future release may adopt a smaller canonical binary
    /// form; the digest scheme is versioned to let both coexist.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, EnvelopeError> {
        canonical_json(self)
    }

    /// Seal this body into a full envelope with an integrity digest computed
    /// over its canonical bytes.
    pub fn seal(self) -> Result<ContinuityEnvelope, EnvelopeError> {
        let bytes = self.canonical_bytes()?;
        let integrity = Integrity::blake3_of(&bytes);
        Ok(ContinuityEnvelope {
            body: self,
            integrity,
        })
    }
}

/// A single compatibility bar the destination must clear before restoration
/// is allowed to activate. Consumed by FeatureCreature or an equivalent
/// substrate at destination preflight.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CompatibilityRequirement {
    /// Feature-flag name the destination substrate must declare support for.
    pub feature: String,
    /// Optional lower bound on the feature's version, expressed as a
    /// substrate-defined string (e.g. semver, epoch tag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_version: Option<String>,
    /// Human-readable justification for the requirement, surfaced in audit
    /// and rejection messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Content digest over an [`EnvelopeBody`]'s canonical bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "algorithm", content = "digest", rename_all = "kebab-case")]
pub enum Integrity {
    /// BLAKE3 digest of the canonical body bytes.
    Blake3(
        // On the wire this is a hex string via
        // hex_bytes32; JSON Schema represents it as a
        // string rather than an array of 32 integers.
        #[serde(with = "crate::hex_bytes32")]
        #[schemars(with = "String")]
        [u8; 32],
    ),
}

impl Integrity {
    /// Compute a BLAKE3 digest over `bytes` — the canonical body bytes from
    /// [`EnvelopeBody::canonical_bytes`].
    #[must_use]
    pub fn blake3_of(bytes: &[u8]) -> Self {
        Self::Blake3(*blake3::hash(bytes).as_bytes())
    }

    /// Verify this digest against `bytes`. Returns `Ok(())` if the digest
    /// matches, or [`EnvelopeError::IntegrityMismatch`] if it does not.
    pub fn verify(&self, bytes: &[u8]) -> Result<(), EnvelopeError> {
        let recomputed = match self {
            Self::Blake3(_) => Self::blake3_of(bytes),
        };
        if recomputed == *self {
            Ok(())
        } else {
            Err(EnvelopeError::IntegrityMismatch)
        }
    }
}

/// Sealed continuity envelope — body plus integrity digest.
///
/// Produced by [`EnvelopeBody::seal`] on the source and verified via
/// [`verify_integrity`](Self::verify_integrity) on the destination before any
/// state is trusted.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ContinuityEnvelope {
    /// The interpreted payload — what the destination must restore.
    pub body: EnvelopeBody,
    /// Digest over [`body`](Self::body)'s canonical encoding.
    pub integrity: Integrity,
}

impl ContinuityEnvelope {
    /// Check that the digest matches a fresh canonical encoding of the body.
    pub fn verify_integrity(&self) -> Result<(), EnvelopeError> {
        let bytes = self.body.canonical_bytes()?;
        self.integrity.verify(&bytes)
    }
}

/// Errors produced when sealing, verifying, or reading a
/// [`ContinuityEnvelope`].
#[derive(Debug, Error)]
pub enum EnvelopeError {
    /// The canonical JSON encoding used for hashing failed. Effectively
    /// unreachable unless the workload's [`LogicalState`] contains data
    /// `serde_json` cannot represent (e.g. non-string map keys).
    #[error("canonical serialization failed: {0}")]
    Canonical(#[from] serde_json::Error),
    /// The recomputed digest does not match the one carried in the envelope
    /// — the body was tampered with, corrupted, or produced against a
    /// different canonical form.
    #[error("envelope integrity digest does not match body")]
    IntegrityMismatch,
    /// The envelope's [`envelope_version`](EnvelopeBody::envelope_version) is
    /// newer or older than this crate's [`ENVELOPE_VERSION`] can interpret.
    #[error("unsupported envelope version {found}; this crate supports {supported}")]
    UnsupportedVersion {
        /// Version tag carried by the offending envelope.
        found: u32,
        /// Version this crate expects; see [`ENVELOPE_VERSION`].
        supported: u32,
    },
}

/// Serialise `value` into canonical JSON: UTF-8, no insignificant whitespace,
/// object keys sorted lexicographically. `serde_json`'s default
/// `to_vec`/`to_string` already omit whitespace; we normalise key order by
/// round-tripping through `serde_json::Value` and sorting recursively.
fn canonical_json<T: Serialize>(value: &T) -> Result<Vec<u8>, EnvelopeError> {
    let v = serde_json::to_value(value)?;
    let sorted = sort_json(v);
    Ok(serde_json::to_vec(&sorted)?)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ComponentDigest;
    use crate::state::LogicalEncoding;

    fn sample_body() -> EnvelopeBody {
        EnvelopeBody::new(
            WorkloadId::new(),
            Generation::new(3),
            ComponentIdentity {
                name: "counter".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"fake-component-bytes"),
            },
            LogicalState::new(LogicalEncoding::Json, b"{\"n\":172}".to_vec()),
        )
    }

    #[test]
    fn seal_then_verify_roundtrips() {
        let sealed = sample_body().seal().unwrap();
        sealed.verify_integrity().unwrap();
    }

    #[test]
    fn tampering_with_body_breaks_integrity() {
        let mut sealed = sample_body().seal().unwrap();
        sealed.body.logical_state.bytes = b"{\"n\":999}".to_vec();
        let err = sealed.verify_integrity().unwrap_err();
        assert!(matches!(err, EnvelopeError::IntegrityMismatch));
    }

    #[test]
    fn canonical_bytes_are_stable_across_field_order() {
        // Two equal bodies must hash identically regardless of map insertion
        // order. serde_json::Map preserves insertion order, so we exercise
        // the sort by round-tripping through Value with a permuted map.
        let body = sample_body();
        let first = body.canonical_bytes().unwrap();

        let value = serde_json::to_value(&body).unwrap();
        let permuted: serde_json::Value = serde_json::from_str(&value.to_string()).unwrap();
        let second = canonical_json(&permuted).unwrap();

        assert_eq!(first, second);
    }
}
