//! [`CapabilityAuthority`] — the crate's public handle.
//!
//! Owns:
//!
//! - An `Arc<dyn GrantStore>` for durable grant persistence.
//! - A `Mutex<GrantIndex>` — an in-memory mirror of live grants
//!   populated on `open()` (via genesis replay + a `list()` sweep of
//!   any pre-existing store rows) and kept in step by `grant` /
//!   `revoke` calls.
//! - A precomputed `Vec<ProcedureDefinition>` — the four §17 CALLs
//!   under the `wasmos.capabilities` schema.
//!
//! `check(...)` is intentionally **permissive in S1** — always
//! returns `Decision::Permit`. ADR-0011 §Consequences documents this
//! as the shipping order: S1 lands the surface, S3 wires real
//! matching, S7 flips the SqlService central check from
//! present-but-permissive to `authority.check(...)`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;
use wasmos_capability::CapabilityId;
use wasmos_sql_types::procedures::{
    ExecutionClass, ParameterDefinition, ProcedureDefinition, ReturnShape,
};

use crate::grant::{Constraint, Grant};
use crate::principal::Principal;
use crate::store::{GrantStore, StoreError};

/// Schema every procedure this provider publishes lives under.
///
/// Fixed by ADR-0011 §The four procedures. Exposed as a constant so
/// tests can reference the canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.capabilities";

/// Central capability the mutating + list procedures gate on. Per
/// ADR-0012 grammar `<ns>:<subsystem>/<action>`; per ADR-0012
/// §Migration, the pre-grammar `wasmos.capability-authority` string
/// rewrites to this form.
pub const CAP_ADMIN: &str = "wasmos:capability-authority/admin";
/// Central capability the `check` procedure gates on (read-only
/// sibling — see ADR-0011 §The four procedures).
pub const CAP_READ: &str = "wasmos:capability-authority/read";

// ---------------------------------------------------------------------
// Decision + GenesisPolicy
// ---------------------------------------------------------------------

/// Answer returned by [`CapabilityAuthority::check`].
///
/// Slice S1 always returns [`Decision::Permit`] (matches the
/// present-but-permissive central check the SqlService still runs).
/// Slice S3 grows [`Decision::Deny`] with a reason attached and
/// switches [`CapabilityAuthority::check`] to real constraint
/// matching; the variants shipped here are the shape S7's central
/// check will pattern-match against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The principal is permitted to invoke a procedure that
    /// requires the requested capability under the given
    /// constraints.
    Permit,
    /// The principal is not permitted. Reason surfaces in the
    /// SqlService's central-check error message once S7 flips.
    Deny(String),
}

/// How the authority acquires its very first grants.
///
/// ADR-0011 §Resolution names three variants; S1 ships the two that
/// require no external plumbing:
///
/// - [`GenesisPolicy::None`] — empty seed. Store starts blank; used
///   by tests that populate grants explicitly.
/// - [`GenesisPolicy::Config`] — hand-supplied grant vector. The
///   configuration-provider wiring (S5) supplies the vector at boot;
///   S1 exposes the variant so tests can exercise the replay path
///   without needing the config-provider infra.
///
/// The `Recovery` variant sketched by ADR-0011 is deferred to S5.
#[derive(Debug, Clone, Default)]
pub enum GenesisPolicy {
    /// No seed grants.
    #[default]
    None,
    /// Replay these grants at `open()` time.
    Config(Vec<Grant>),
}

// ---------------------------------------------------------------------
// Index + errors
// ---------------------------------------------------------------------

/// In-memory mirror of the live grant set. Keyed by `grant_id` so
/// `revoke` is O(1); a secondary map keyed by `(principal,
/// capability)` is left for S3 when real `check(...)` matching
/// arrives.
#[derive(Debug, Default)]
pub(crate) struct GrantIndex {
    /// Every live (non-revoked) grant.
    pub(crate) by_id: HashMap<Uuid, Grant>,
}

impl GrantIndex {
    pub(crate) fn insert(&mut self, g: Grant) {
        self.by_id.insert(g.grant_id, g);
    }

    /// Stamp `revoked_at` on the in-memory copy. If the grant is
    /// absent, no-ops (the store will error separately).
    pub(crate) fn revoke(&mut self, id: Uuid, when: u64) {
        if let Some(g) = self.by_id.get_mut(&id) {
            g.revoked_at = Some(when);
        }
    }
}

/// Errors [`CapabilityAuthority::open`] can raise.
#[derive(Debug, thiserror::Error)]
pub enum AuthorityError {
    /// The genesis policy referenced grants that could not be
    /// persisted (id conflict, codec, sqlite failure).
    #[error("genesis replay: {0}")]
    Genesis(StoreError),
    /// The store's initial `list()` sweep failed.
    #[error("index bootstrap: {0}")]
    Bootstrap(StoreError),
}

// ---------------------------------------------------------------------
// CapabilityAuthority
// ---------------------------------------------------------------------

/// The authority handle. Wrap in `Arc` before handing to
/// [`crate::install`] / `SqlService::register_procedure_provider`.
pub struct CapabilityAuthority {
    store: Arc<dyn GrantStore>,
    pub(crate) index: Mutex<GrantIndex>,
    pub(crate) definitions: Vec<ProcedureDefinition>,
}

impl std::fmt::Debug for CapabilityAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapabilityAuthority")
            .field("store", &"<dyn GrantStore>")
            .field("definitions_len", &self.definitions.len())
            .finish()
    }
}

impl CapabilityAuthority {
    /// Open the authority against `store`, applying `genesis`.
    ///
    /// Genesis grants are inserted with a soft-conflict rule: if
    /// the store already carries a row with the same `grant_id`
    /// (re-open of a durable store) the pre-existing row wins and
    /// the seed is skipped. This keeps `open()` idempotent across
    /// restarts of a file-backed store.
    ///
    /// # Errors
    ///
    /// Wraps [`StoreError`]s from genesis replay / initial index
    /// sweep.
    pub fn open(
        store: Arc<dyn GrantStore>,
        genesis: GenesisPolicy,
    ) -> Result<Self, AuthorityError> {
        // Apply genesis first so the seeded rows land in the store
        // before the index sweep picks them up.
        if let GenesisPolicy::Config(grants) = genesis {
            for g in grants {
                match store.put(&g) {
                    Ok(()) => {}
                    Err(StoreError::IdConflict(_)) => {
                        // idempotent re-open — the durable store
                        // already carries this row.
                    }
                    Err(other) => return Err(AuthorityError::Genesis(other)),
                }
            }
        }
        // Hydrate the in-memory index from whatever the store now
        // holds (genesis rows + any pre-existing rows).
        let mut index = GrantIndex::default();
        let rows = store
            .list(crate::store::GrantFilter::any())
            .map_err(AuthorityError::Bootstrap)?;
        for g in rows {
            index.insert(g);
        }
        let definitions = build_definitions();
        Ok(Self {
            store,
            index: Mutex::new(index),
            definitions,
        })
    }

    /// Handle to the backing store — exposed so the [`crate::provider`]
    /// module can persist mutations without a second `Arc` clone.
    pub(crate) fn store(&self) -> &Arc<dyn GrantStore> {
        &self.store
    }

    /// Permissive decision — ADR-0011 §Consequences documents this
    /// as the S1 contract. Constraint / expiry matching lands with
    /// S3.
    ///
    /// The signature is the shape S7's central check will call
    /// against: `(principal, capability, constraints)`.
    #[must_use]
    pub fn check(
        &self,
        _principal: &Principal,
        _capability: &CapabilityId,
        _constraints: &[Constraint],
    ) -> Decision {
        Decision::Permit
    }

    /// Snapshot of the live grant count. Test-facing accessor;
    /// production consumers read the projection instead (Slice
    /// S4).
    #[must_use]
    pub fn grant_count(&self) -> usize {
        self.index
            .lock()
            .map(|i| i.by_id.len())
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------
// Procedure definitions.
// ---------------------------------------------------------------------

/// Build the four §17 procedure definitions.
///
/// Capabilities follow ADR-0012 grammar (see [`CAP_ADMIN`] /
/// [`CAP_READ`]). `list` is admin-gated per ADR-0011 §The four
/// procedures — the read-cap `check` is deliberately the only
/// broader-audience entry point.
pub(crate) fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        // grant(principal, capability, constraints_json, ttl_secs?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "grant".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "constraints".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "ttl_secs".into(),
                    parameter_type: "u32".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // revoke(grant_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "revoke".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "grant_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // list(principal?, capability?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "list".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: false,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // check(principal, capability, constraints_json)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "check".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "constraints".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_READ.into(),
            execution_class: ExecutionClass::Idempotent,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grant::Constraint;
    use crate::principal::Principal;
    use crate::store::SqliteGrantStore;

    fn open_empty() -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None).unwrap())
    }

    #[test]
    fn open_with_empty_policy_bootstraps_clean() {
        let auth = open_empty();
        assert_eq!(auth.grant_count(), 0);
        assert_eq!(auth.definitions.len(), 4);
    }

    #[test]
    fn open_with_config_replays_grants() {
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::service("wasmos-runtime"),
            capability: CapabilityId::new(CAP_ADMIN).unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::boot("configuration://sha256:test"),
            granted_at: 1,
            revoked_at: None,
            provenance: Some("configuration://sha256:test".into()),
        };
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = CapabilityAuthority::open(
            store,
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        assert_eq!(auth.grant_count(), 1);
    }

    #[test]
    fn open_is_idempotent_across_reopen() {
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::service("wasmos-runtime"),
            capability: CapabilityId::new(CAP_ADMIN).unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::boot("configuration://sha256:test"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        // First open seeds the row.
        let _first = CapabilityAuthority::open(
            store.clone(),
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        // Second open with the same seed must not error; the
        // pre-existing row wins on id conflict.
        let second = CapabilityAuthority::open(
            store,
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        assert_eq!(second.grant_count(), 1);
    }

    #[test]
    fn check_is_permissive_in_s1() {
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("nobody"),
            &CapabilityId::new("wasmos:whatever/whatever").unwrap(),
            &[Constraint::new("scope", serde_json::json!("*"))],
        );
        assert_eq!(d, Decision::Permit);
    }

    #[test]
    fn definitions_use_adr_0012_grammar() {
        let defs = build_definitions();
        let by_name: HashMap<&str, &ProcedureDefinition> =
            defs.iter().map(|d| (d.procedure_name.as_str(), d)).collect();
        assert_eq!(by_name["grant"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["revoke"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["list"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["check"].required_capability, CAP_READ);
        for d in &defs {
            assert_eq!(d.schema_name, SCHEMA);
        }
    }

    #[test]
    fn execution_classes_match_adr_0011() {
        let defs = build_definitions();
        let by_name: HashMap<&str, ExecutionClass> = defs
            .iter()
            .map(|d| (d.procedure_name.as_str(), d.execution_class))
            .collect();
        assert_eq!(by_name["grant"], ExecutionClass::Atomic);
        assert_eq!(by_name["revoke"], ExecutionClass::Atomic);
        assert_eq!(by_name["list"], ExecutionClass::Idempotent);
        assert_eq!(by_name["check"], ExecutionClass::Idempotent);
    }
}
