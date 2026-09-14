//! Portable state carried across a continuity boundary.
//!
//! The contract:
//! * [`LogicalState`] — opaque bytes owned by the workload, meaningful only to
//!   the workload itself.
//! * [`ResourceState`] — one entry per continuity-capable resource the
//!   workload holds, tagged with a [`Disposition`] the destination must honour.
//! * [`EffectState`] — one entry per in-flight, completed, failed, or
//!   indeterminate side effect that crossed a semantic boundary.
//! * [`CapabilityRequirement`] — the authority the destination must (re)acquire
//!   before restoration is allowed to activate.
//!
//! Nothing in this module carries a native handle. Runtime resource-table
//! indexes, file descriptors, socket handles, and engine-private pointers are
//! excluded by construction — the semantic model has no place to put them.

use serde::{Deserialize, Serialize};

/// Opaque, workload-defined logical state.
///
/// The continuity substrate treats this as a black box: it moves it, hashes
/// it for integrity, but never inspects it. Encoding is the workload's
/// choice — a workload written in Rust may choose bincode, one written to
/// interoperate across engines will pick something canonical.
///
/// The [`version`](Self::version) field is the workload schema version the
/// bytes were produced at. It travels with the envelope so that a
/// destination running newer code can inspect it and either decode
/// directly (versions match) or dispatch a migration to bring the older
/// bytes up to the current shape. Substrate-side code never inspects the
/// version; it is workload-owned data that the substrate merely carries.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LogicalState {
    /// Advisory tag describing how [`bytes`](Self::bytes) is encoded.
    /// Consulted by the workload's [`hydrate`](crate::Snapshotable::hydrate)
    /// path to reject envelopes whose scheme it does not implement.
    pub encoding: LogicalEncoding,
    /// Schema version the [`bytes`](Self::bytes) were produced at.
    /// Workload-owned; the substrate never inspects it.
    #[serde(default = "LogicalState::default_version")]
    pub version: u32,
    /// Opaque, workload-defined bytes. The substrate moves and hashes them
    /// but never decodes them.
    pub bytes: Vec<u8>,
}

impl LogicalState {
    /// Construct a `LogicalState` at the default schema version
    /// ([`DEFAULT_VERSION`](Self::DEFAULT_VERSION) = 1). Use
    /// [`with_version`](Self::with_version) for workloads that have
    /// evolved past v1.
    #[must_use]
    pub fn new(encoding: LogicalEncoding, bytes: Vec<u8>) -> Self {
        Self {
            encoding,
            version: Self::DEFAULT_VERSION,
            bytes,
        }
    }

    /// Construct a `LogicalState` at an explicit schema version. Every
    /// workload that has evolved its state past v1 uses this shape (the
    /// `#[continuity_workload(version = N)]` macro emits it for free).
    #[must_use]
    pub fn with_version(encoding: LogicalEncoding, version: u32, bytes: Vec<u8>) -> Self {
        Self {
            encoding,
            version,
            bytes,
        }
    }

    /// Default schema version stamped on any `LogicalState` a workload
    /// has not explicitly versioned. Kept public so downstream tests
    /// and helpers can name it without repeating the literal.
    pub const DEFAULT_VERSION: u32 = 1;

    // Named function rather than a closure so `#[serde(default = ...)]`
    // can spell the path.
    fn default_version() -> u32 {
        Self::DEFAULT_VERSION
    }
}

/// Advisory tag naming how [`LogicalState::bytes`] is encoded. Advisory
/// because the substrate never decodes it — it exists so the workload's own
/// restore path can reject envelopes it does not understand.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LogicalEncoding {
    /// No advertised scheme — the workload takes full responsibility for
    /// figuring out what to do with the bytes.
    #[default]
    Opaque,
    /// UTF-8 JSON. Human-readable but not canonical unless the workload
    /// canonicalises before writing.
    Json,
    /// The [`postcard`](https://crates.io/crates/postcard) binary schema —
    /// the default the `#[continuity_workload]` macro emits.
    Postcard,
    /// The [`bincode`](https://crates.io/crates/bincode) binary schema.
    Bincode,
    /// Concise Binary Object Representation ([RFC 8949](https://www.rfc-editor.org/rfc/rfc8949)).
    Cbor,
    /// A workload-specific format identified by a stable string.
    Custom(String),
}

/// One continuity-capable resource the workload holds.
///
/// A resource has a [`logical_id`](Self::logical_id) meaningful to its
/// [`profile`](Self::profile), a [`disposition`](Self::disposition) telling
/// the destination how to reconstruct it, and optional
/// [`profile_state`](Self::profile_state) — profile-defined bytes such as a
/// KV cursor or a file position.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ResourceState {
    /// The [`ResourceProfile::name`](crate::profile::ResourceProfile::name)
    /// that knows how to rebind this resource on the destination.
    pub profile: String,
    /// Portable id of the resource — meaningful to the profile identified by
    /// [`profile`](Self::profile) and stable across the boundary.
    pub logical_id: String,
    /// How the destination is expected to restore the resource; see
    /// [`Disposition`].
    pub disposition: Disposition,
    /// Optional profile-defined bytes (cursor, offset, session token…) the
    /// profile needs to reconstruct the resource at the destination.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profile_state: Vec<u8>,
}

/// What the destination is expected to do with a resource on restore.
///
/// Directly mirrors the State Continuity Profile dispositions
/// (revalidate / recreate / reconnect / reject) with the addition of
/// [`Reauthorize`](Disposition::Reauthorize) for capability-bearing
/// resources whose portable identity survives but whose authority must be
/// re-established at the destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Disposition {
    /// Confirm the resource still exists and its identity still holds
    /// (e.g. a regular file at a known path with an expected content hash).
    Revalidate,
    /// Rebuild the resource from scratch (e.g. a timer, a GPU context).
    Recreate,
    /// Re-establish a session to a resource whose identity is remote
    /// (e.g. a KV namespace, a database).
    Reconnect,
    /// The resource cannot be carried across this boundary — a legitimate
    /// continuity outcome, not an error, but the workload must handle it.
    Reject,
    /// The resource's identity survives but its authority must be reissued
    /// by destination policy (e.g. a FortuneCookie).
    Reauthorize,
}

/// A side effect whose completion crossed a semantic boundary during freeze.
///
/// The [`status`](Self::status) is the whole point: continuity must not
/// silently assume completed or failed when the source cannot prove either.
/// [`Indeterminate`](EffectStatus::Indeterminate) is a first-class outcome.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EffectState {
    /// Unique id for this effect, stable across replay.
    pub operation_id: String,
    /// Which resource profile the effect belongs to (matches
    /// [`ResourceState::profile`]).
    pub profile: String,
    /// Logical id of the resource the effect targets (matches
    /// [`ResourceState::logical_id`]).
    pub resource: String,
    /// The source-side status of the effect at freeze time; see
    /// [`EffectStatus`].
    pub status: EffectStatus,
    /// Optional key the resource profile uses to deduplicate a replayed
    /// effect against one already applied by an earlier attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// What the destination is allowed to do with this effect during
    /// reconciliation; see [`ReplayPolicy`].
    #[serde(default)]
    pub replay_policy: ReplayPolicy,
    /// Profile-defined payload bytes needed to replay or compensate the
    /// effect (arguments, cursors, transaction ids…). Empty when the profile
    /// does not need them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payload: Vec<u8>,
}

/// Source-side status of an [`EffectState`] at freeze time.
///
/// The destination-side [`ReconciliationOutcome`](crate::audit::ReconciliationOutcome)
/// is a separate value produced later by the resource profile.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum EffectStatus {
    /// The effect was recorded but never issued to the resource. Nothing to
    /// reconcile — the destination may simply retry.
    #[default]
    NotStarted,
    /// The effect was issued but the source had no confirmation of its
    /// outcome by freeze time.
    InFlight,
    /// The source observed the effect succeed before the freeze.
    Completed,
    /// The source observed the effect fail before the freeze.
    Failed,
    /// The source cannot determine whether the effect succeeded or failed.
    /// Restoration policy must reconcile via the resource profile.
    Indeterminate,
}

/// What the destination is permitted to do with an [`EffectState`] whose
/// outcome must still be resolved.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReplayPolicy {
    /// The operation is safe to reissue verbatim; the resource profile will
    /// deduplicate via [`EffectState::idempotency_key`].
    Idempotent,
    /// The operation must be queried (not reissued) to discover its outcome.
    Query,
    /// A compensating operation must be issued before any retry.
    Compensate,
    /// Do not replay; treat as failed and let the workload react.
    #[default]
    Never,
}

/// Portable requirement for authority the destination must (re)acquire.
///
/// The source's raw capability handle never travels — only the *requirement*
/// travels. Destination policy issues a fresh capability that satisfies the
/// requirement, at equal or narrower scope.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CapabilityRequirement {
    /// Stable name of the capability class the destination must issue
    /// (e.g. `"kv:read-write"`, `"http:fetch"`). Substrate policy maps this
    /// to a concrete issuer.
    pub name: String,
    /// Optional narrower scope the reissued capability must be constrained
    /// to (e.g. `"namespace/demo"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Free-form profile-defined claims (e.g. `{"namespace": "demo"}`).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub claims: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_state_new_defaults_to_version_one() {
        let ls = LogicalState::new(LogicalEncoding::Json, b"{}".to_vec());
        assert_eq!(ls.version, LogicalState::DEFAULT_VERSION);
        assert_eq!(ls.version, 1);
    }

    #[test]
    fn logical_state_with_version_stamps_explicit_version() {
        let ls = LogicalState::with_version(LogicalEncoding::Postcard, 7, vec![0, 1, 2]);
        assert_eq!(ls.version, 7);
        assert_eq!(ls.bytes, vec![0, 1, 2]);
    }

    #[test]
    fn logical_state_v1_json_without_version_field_decodes_to_version_one() {
        // A LogicalState blob produced against ENVELOPE_VERSION = 1 does
        // not carry the `version` field. `#[serde(default)]` on the field
        // means the new deserializer defaults it to 1 — preserving the
        // one-way readability contract for older on-disk envelopes.
        let v1_json = r#"{"encoding":{"kind":"json"},"bytes":[123,125]}"#;
        let ls: LogicalState = serde_json::from_str(v1_json).unwrap();
        assert_eq!(ls.version, 1);
        assert_eq!(ls.bytes, b"{}".to_vec());
    }

    #[test]
    fn effect_status_indeterminate_is_serializable() {
        let e = EffectState {
            operation_id: "op-1".into(),
            profile: "kv".into(),
            resource: "demo".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: Some("k".into()),
            replay_policy: ReplayPolicy::Query,
            payload: b"hello".to_vec(),
        };
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("indeterminate"));
        let back: EffectState = serde_json::from_str(&json).unwrap();
        assert_eq!(e, back);
    }

    #[test]
    fn disposition_reject_is_a_first_class_variant() {
        let r = ResourceState {
            profile: "socket".into(),
            logical_id: "s-1".into(),
            disposition: Disposition::Reject,
            profile_state: vec![],
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("reject"));
    }

    #[test]
    fn capability_requirement_travels_without_handle() {
        let c = CapabilityRequirement {
            name: "kv:demo".into(),
            scope: Some("read-write".into()),
            claims: serde_json::json!({"namespace": "demo"}),
        };
        let json = serde_json::to_string(&c).unwrap();
        // Nothing that could resemble a native handle is present.
        assert!(!json.contains("fd"));
        assert!(!json.contains("handle"));
    }
}
