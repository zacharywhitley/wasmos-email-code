//! [`Grant`] — one row of the capability authority's ground truth.
//!
//! A grant records that a [`Principal`] holds a capability (named by
//! its ADR-0012 grammar-compliant string) under some set of typed
//! [`Constraint`]s, optionally with an expiry and always with an
//! audit trail (`granted_by`, `granted_at`, opaque `provenance`).
//!
//! # Capability identifier
//!
//! The `capability` field is a [`wasmos_capability::CapabilityId`]
//! per ADR-0011 §Rationale ("reuses `wasmos_capability::CapabilityId`
//! verbatim"). That type does not carry serde derives today, so this
//! module serializes the capability as its display string — grants
//! flow through `serde_json` as a flat `{"capability": "wasmos:..."}`
//! field. When `wasmos-capability` grows a serde impl (or an extract
//! merges its grammar validation with this crate's), the manual
//! `serde(with = ...)` module below collapses onto its derive.
//!
//! # Constraint shape (Slice-A stopping point)
//!
//! [`Constraint`] is a `{ key: String, value: serde_json::Value }`
//! pair. ADR-0011 flagged the eventual typed variant (mirroring the
//! `host:grants` typed-KV) as a Slice-12+ concern; this crate ships
//! the string/JSON shape so the four §17 CALLs can round-trip
//! caller-supplied JSON immediately without gating on the WIT
//! bindgen typed-parameter migration.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wasmos_capability::CapabilityId;

use crate::principal::Principal;

/// One typed constraint attached to a grant.
///
/// Slice-A shape: opaque `key` + free-form JSON `value`. The
/// authority does not interpret constraints in S1 — grants are
/// simply stored and echoed back on `list`. Constraint matching
/// lands with the S3 real-check pass; ADR-0011 §Non-goals fixes
/// the typed-KV migration for Slice 12+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Constraint {
    /// Constraint discriminator. Kebab-case by convention (matches
    /// the ADR-0012 subsystem/action tone); no validation in S1 so
    /// grants can round-trip whatever key the caller supplied.
    pub key: String,
    /// Constraint payload — arbitrary JSON. Persisted as JSON in
    /// the SQLite store; forwarded verbatim to `list`.
    pub value: serde_json::Value,
}

impl Constraint {
    /// Convenience constructor for tests and hand-authored grants.
    #[must_use]
    pub fn new(key: impl Into<String>, value: serde_json::Value) -> Self {
        Self {
            key: key.into(),
            value,
        }
    }
}

/// A single capability grant.
///
/// Immutable modulo `revoked_at`, which S1 stamps on soft-revoke via
/// [`crate::store::GrantStore::delete`]. Every field's meaning is
/// fixed by ADR-0011 §Persistence and projections — the same shape
/// the future Slice-A projection provider will surface as columns
/// on `wasmos.grants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// UUIDv7 handle assigned at grant time. Also the primary key
    /// in the SQLite store.
    pub grant_id: Uuid,
    /// The principal the grant is issued to.
    pub principal: Principal,
    /// The capability the grant confers. Serialized as its display
    /// string; deserialized through
    /// [`CapabilityId::new`](wasmos_capability::CapabilityId::new)
    /// so grammar / whitespace rules are enforced at load time.
    #[serde(with = "cap_id_serde")]
    pub capability: CapabilityId,
    /// Attached constraints. Empty vector means "unconstrained".
    pub constraints: Vec<Constraint>,
    /// Absolute wall-clock nanoseconds since Unix epoch at which
    /// the grant expires; `None` means never. TTL sweep is deferred
    /// (ADR-0011 §S8) — S1 stores this verbatim but does not act
    /// on it.
    pub expires_at: Option<u64>,
    /// Which principal issued the grant. `Principal::Boot(...)` for
    /// genesis-replayed grants; the caller principal for
    /// CALL-issued ones.
    pub granted_by: Principal,
    /// Wall-clock nanoseconds since Unix epoch at grant time.
    pub granted_at: u64,
    /// If present, the wall-clock nanoseconds since Unix epoch at
    /// soft-revoke time. `None` while the grant is live.
    pub revoked_at: Option<u64>,
    /// Free-form provenance blob — configuration digest for
    /// genesis-replayed grants, arbitrary caller-supplied audit
    /// context for `CALL`-issued ones. Opaque to the authority.
    /// ADR-0011 §Persistence types this as `Option<Vec<u8>>`; S1
    /// takes `Option<String>` per the crate's Cargo scope
    /// (JSON-friendly, matches how the `CALL wasmos.capabilities.*`
    /// stringly-typed parameters arrive) — swap to bytes when the
    /// wasmos-native provenance sub-crate ships.
    pub provenance: Option<String>,
}

impl Grant {
    /// Whether the grant is currently soft-revoked.
    #[must_use]
    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }

    /// Whether the grant is expired at `now_ns`. TTL sweep is
    /// deferred; the S1 `check` path is permissive so this helper
    /// is currently only used by tests + the S3 real-matching hook.
    #[must_use]
    pub fn is_expired_at(&self, now_ns: u64) -> bool {
        matches!(self.expires_at, Some(exp) if now_ns >= exp)
    }
}

// ---------------------------------------------------------------------
// serde adapter for wasmos_capability::CapabilityId.
//
// The upstream type does not derive Serialize/Deserialize; keep the
// storage shape a flat string so migrating to a native impl later
// is a mechanical drop-in.
// ---------------------------------------------------------------------

mod cap_id_serde {
    use serde::{de::Error as _, Deserialize, Deserializer, Serializer};
    use wasmos_capability::CapabilityId;

    pub fn serialize<S: Serializer>(
        id: &CapabilityId,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.serialize_str(id.as_str())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<CapabilityId, D::Error> {
        let s = String::deserialize(d)?;
        CapabilityId::new(s).map_err(|e| D::Error::custom(format!("{e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_grant() -> Grant {
        Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::user("alice"),
            capability: CapabilityId::new("wasmos:capability-authority/admin")
                .expect("cap id"),
            constraints: vec![
                Constraint::new("scope", serde_json::json!("workspace-1")),
                Constraint::new("verbs", serde_json::json!(["read", "grant"])),
            ],
            expires_at: Some(1_800_000_000_000_000_000),
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1_700_000_000_000_000_000,
            revoked_at: None,
            provenance: Some("configuration://sha256:cafe".into()),
        }
    }

    #[test]
    fn round_trips_through_serde_json() {
        let g = mk_grant();
        let s = serde_json::to_string(&g).expect("serialize");
        assert!(
            s.contains("\"capability\":\"wasmos:capability-authority/admin\""),
            "capability must serialize as flat string: {s}"
        );
        let back: Grant = serde_json::from_str(&s).expect("deserialize");
        assert_eq!(g, back);
    }

    #[test]
    fn deserialization_rejects_invalid_capability() {
        let bad_json = r#"{
            "grant_id":"018f4c9a-3333-7abc-8ddd-eeeeeeeeeeee",
            "principal":{"kind":"user","id":"alice"},
            "capability":"has a space in it",
            "constraints":[],
            "expires_at":null,
            "granted_by":{"kind":"service","id":"wasmos-runtime"},
            "granted_at":0,
            "revoked_at":null,
            "provenance":null
        }"#;
        let err = serde_json::from_str::<Grant>(bad_json).expect_err(
            "CapabilityId::new must reject whitespace at deserialize time",
        );
        assert!(
            err.to_string().contains("whitespace"),
            "error must mention grammar violation: {err}"
        );
    }

    #[test]
    fn revoked_and_expiry_helpers() {
        let mut g = mk_grant();
        assert!(!g.is_revoked());
        g.revoked_at = Some(1);
        assert!(g.is_revoked());
        assert!(!g.is_expired_at(0));
        assert!(g.is_expired_at(1_800_000_000_000_000_000));
    }
}
