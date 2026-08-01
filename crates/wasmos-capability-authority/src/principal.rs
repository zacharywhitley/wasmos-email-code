//! [`Principal`] — the actor a [`crate::grant::Grant`] is issued to
//! or by.
//!
//! Split into a `PrincipalKind` discriminator + an `id: String` per
//! ADR-0011 §The Principal type. The discriminator is a plain enum
//! rather than a data-carrying variant so the [`Principal`] shape is
//! flat over the wire (serde) and cheap to key on in the in-memory
//! grant index. What the `id` field means is contextual to the kind
//! and documented on each `PrincipalKind` variant.

use serde::{Deserialize, Serialize};

/// Which flavour of actor an [`Principal`] refers to.
///
/// The discriminator dictates how the paired `id` field is read; the
/// authority does not otherwise interpret `id` bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrincipalKind {
    /// The wasmos-runtime boot process. `id` is the configuration
    /// digest URI that seeded the runtime (e.g.
    /// `"configuration://sha256:…"`). Used by
    /// `GenesisPolicy::Config` when replaying config-signed grants.
    Boot,
    /// A live component instance. `id` is the instance UUID
    /// (component-manager fabricates this at `instantiate` time).
    Component,
    /// A single SQL session. `id` is the session UUID assigned when
    /// the SqlService opens the session. Session-scoped grants
    /// evaporate when the session closes.
    Session,
    /// A wasmos-owned service (e.g. `"wasmos-runtime"`,
    /// `"wasmos-scheduler"`). `id` is the service name.
    Service,
    /// An operator or downstream identity. `id` is the subject
    /// string (typically an operator username or a subject claim
    /// from an upstream identity provider).
    User,
}

/// The subject/object of a capability grant.
///
/// The pair `(kind, id)` is the grant-index key together with the
/// [`crate::grant::CapabilityId`] and the constraint set. Two grants
/// to the same principal for the same capability with disjoint
/// constraint sets coexist (see ADR-0011 §grant — the `Conflict`
/// arm fires on the `(principal, capability, constraints)` triple).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Principal {
    /// Discriminator — see [`PrincipalKind`].
    pub kind: PrincipalKind,
    /// Kind-specific identifier. Empty is legal at the type level
    /// but the authority rejects empty ids at [`crate::grant::Grant`]
    /// insertion time (an empty id would silently join every grant
    /// with the same kind).
    pub id: String,
}

impl Principal {
    /// Construct a principal.
    #[must_use]
    pub fn new(kind: PrincipalKind, id: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
        }
    }

    /// Convenience for `Principal::new(PrincipalKind::Service, name)`.
    #[must_use]
    pub fn service(name: impl Into<String>) -> Self {
        Self::new(PrincipalKind::Service, name)
    }

    /// Convenience for `Principal::new(PrincipalKind::User, subject)`.
    #[must_use]
    pub fn user(subject: impl Into<String>) -> Self {
        Self::new(PrincipalKind::User, subject)
    }

    /// Convenience for `Principal::new(PrincipalKind::Component, id)`.
    #[must_use]
    pub fn component(instance_id: impl Into<String>) -> Self {
        Self::new(PrincipalKind::Component, instance_id)
    }

    /// Convenience for `Principal::new(PrincipalKind::Session, id)`.
    #[must_use]
    pub fn session(session_id: impl Into<String>) -> Self {
        Self::new(PrincipalKind::Session, session_id)
    }

    /// Convenience for `Principal::new(PrincipalKind::Boot, uri)` —
    /// used by the `GenesisPolicy::Config` replay path.
    #[must_use]
    pub fn boot(uri: impl Into<String>) -> Self {
        Self::new(PrincipalKind::Boot, uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_serde_json() {
        let cases = [
            Principal::service("wasmos-runtime"),
            Principal::user("alice"),
            Principal::component("018f4c9a-1111-7abc-8ddd-eeeeeeeeeeee"),
            Principal::session("018f4c9a-2222-7abc-8ddd-eeeeeeeeeeee"),
            Principal::boot("configuration://sha256:deadbeef"),
        ];
        for p in cases {
            let s = serde_json::to_string(&p).expect("serialize");
            let back: Principal = serde_json::from_str(&s).expect("deserialize");
            assert_eq!(p, back, "round-trip mismatch for {p:?} -> {s}");
        }
    }

    #[test]
    fn kind_serializes_kebab_case() {
        let s = serde_json::to_string(&PrincipalKind::User).unwrap();
        assert_eq!(s, "\"user\"");
        let s = serde_json::to_string(&PrincipalKind::Boot).unwrap();
        assert_eq!(s, "\"boot\"");
    }
}
